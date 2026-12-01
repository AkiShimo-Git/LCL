use std::{
    collections::BTreeMap,
    fs::OpenOptions,
    io::{Read, Seek},
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use reqwest::{Client, Url, redirect::Policy};
use serde::{Deserialize, de::DeserializeOwned};
use sha1::{Digest, Sha1};
use zip::ZipArchive;

use super::{FlatBlock, FlatChoice, open_unredirected, read_entry, vanilla_name};
use crate::game;

const CHINESE_LANGUAGE: &str = "minecraft/lang/zh_cn.json";
const LANGUAGE_LIMIT: u64 = 8 * 1024 * 1024;
const INDEX_LIMIT: u64 = 32 * 1024 * 1024;

pub(super) type Language = BTreeMap<String, String>;

#[derive(Deserialize)]
struct JarVersion {
    id: String,
}

#[derive(Deserialize)]
struct LauncherVersion {
    id: String,
    #[serde(rename = "assetIndex")]
    asset_index: AssetIndexRef,
}

#[derive(Deserialize)]
struct AssetIndexRef {
    id: String,
    url: String,
    sha1: String,
    size: u64,
}

#[derive(Deserialize)]
struct AssetIndex {
    objects: BTreeMap<String, AssetObject>,
}

#[derive(Deserialize)]
struct AssetObject {
    hash: String,
    size: u64,
}

pub(super) fn block_label<'a>(language: &'a Language, name: &str) -> Option<&'a str> {
    let banner = name.strip_suffix("_wall_banner");
    language
        .get(&format!("block.minecraft.{name}"))
        .or_else(|| {
            banner.and_then(|color| language.get(&format!("block.minecraft.{color}_banner")))
        })
        .or_else(|| language.get(&format!("item.minecraft.{name}")))
        .map(String::as_str)
}

pub(super) fn local_language(
    archive: &mut ZipArchive<impl Read + Seek>,
    client_jar: &Path,
    assets: &Path,
) -> Result<Language> {
    let version: JarVersion = read_entry(archive, "version.json")?;
    let settings = read_version(&client_jar.with_extension("json"), &version.id)?;
    let asset = installed_asset(&index_path(assets, &settings.id)?)?;
    read_language(assets, &asset)
}

pub(crate) async fn localize_flat_choices(
    mut blocks: Vec<FlatBlock>,
    mut biomes: Vec<FlatChoice>,
    client_jar: &Path,
    assets: &Path,
    cache: &Path,
) -> Result<(Vec<FlatBlock>, Vec<FlatChoice>)> {
    let language = load_chinese_language(client_jar, assets, cache).await?;
    for block in &mut blocks {
        if let Some(label) = vanilla_name(&block.id).and_then(|name| block_label(&language, name)) {
            block.label = label.to_owned();
        }
    }
    for biome in &mut biomes {
        if let Some(label) = vanilla_name(&biome.id)
            .and_then(|name| language.get(&format!("biome.minecraft.{name}")))
        {
            biome.label.clone_from(label);
        }
    }
    Ok((blocks, biomes))
}

async fn load_chinese_language(client_jar: &Path, assets: &Path, cache: &Path) -> Result<Language> {
    let cache = cache.join("minecraft-language");
    let jar = client_jar.to_owned();
    let version = tokio::task::spawn_blocking(move || {
        let file = open_unredirected(OpenOptions::new().read(true), &jar)?;
        let mut archive = ZipArchive::new(file)?;
        read_entry::<JarVersion>(&mut archive, "version.json")
    })
    .await??;

    let client = Client::builder()
        .https_only(true)
        .redirect(Policy::none())
        .connect_timeout(Duration::from_secs(4))
        .timeout(Duration::from_secs(8))
        .build()?;
    let version_path = game::safe_join(&cache.join("versions"), &format!("{}.json", version.id))?;
    let settings = match read_version(&client_jar.with_extension("json"), &version.id)
        .or_else(|_| read_version(&version_path, &version.id))
    {
        Ok(settings) => settings,
        Err(_) => {
            game::fetch_official_version_metadata(&client, &version.id, &version_path).await?;
            read_version(&version_path, &version.id)?
        }
    };

    let installed_index = index_path(assets, &settings.id)?;
    let cached_index = index_path(&cache, &settings.sha1)?;
    let official_assets = game::official_dir()
        .map(|root| root.join("assets"))
        .filter(|root| root != assets);
    let official_index = official_assets
        .as_deref()
        .map(|root| index_path(root, &settings.id))
        .transpose()?;
    let asset = match [Some(installed_index), official_index]
        .into_iter()
        .flatten()
        .find_map(|path| installed_asset(&path).ok())
        .or_else(|| cached_asset(&cached_index, &settings).ok())
    {
        Some(asset) => asset,
        None => {
            game::fetch_file(
                &client,
                &settings.url,
                &settings.sha1,
                Some(settings.size),
                &cached_index,
            )
            .await?;
            cached_asset(&cached_index, &settings)?
        }
    };

    let roots = [
        Some(assets),
        official_assets.as_deref(),
        Some(cache.as_path()),
    ];
    if let Some(language) = roots
        .into_iter()
        .flatten()
        .find_map(|root| read_language(root, &asset).ok())
    {
        return Ok(language);
    }
    let prefix = &asset.hash[..2];
    let url = format!(
        "https://resources.download.minecraft.net/{prefix}/{}",
        asset.hash
    );
    game::fetch_file(
        &client,
        &url,
        &asset.hash,
        Some(asset.size),
        &asset_path(&cache, &asset),
    )
    .await?;
    read_language(&cache, &asset)
}

fn index_path(assets: &Path, id: &str) -> Result<PathBuf> {
    ensure!(
        !id.is_empty()
            && id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.')),
        "客户端语言索引 ID 无效"
    );
    Ok(assets.join("indexes").join(format!("{id}.json")))
}

fn read_version(path: &Path, expected_version: &str) -> Result<AssetIndexRef> {
    let metadata: LauncherVersion = serde_json::from_slice(&read_bytes(path, LANGUAGE_LIMIT)?)?;
    ensure!(
        metadata.id == expected_version,
        "语言索引与客户端版本不一致"
    );
    let settings = metadata.asset_index;
    let url = Url::parse(&settings.url)?;
    ensure!(
        url.scheme() == "https"
            && matches!(
                url.host_str(),
                Some("piston-meta.mojang.com" | "launchermeta.mojang.com")
            )
            && url.username().is_empty()
            && url.password().is_none()
            && url.port().is_none()
            && valid_hash(&settings.sha1)
            && (1..=INDEX_LIMIT).contains(&settings.size),
        "客户端语言索引信息无效"
    );
    Ok(settings)
}

fn installed_asset(index: &Path) -> Result<AssetObject> {
    // The game launcher can refresh a shared index ID after a version was installed.
    chinese_asset(serde_json::from_slice(&read_bytes(index, INDEX_LIMIT)?)?)
}

fn cached_asset(index: &Path, settings: &AssetIndexRef) -> Result<AssetObject> {
    chinese_asset(read_verified(index, &settings.sha1, settings.size)?)
}

fn chinese_asset(mut index: AssetIndex) -> Result<AssetObject> {
    let mut asset = index
        .objects
        .remove(CHINESE_LANGUAGE)
        .context("资产索引缺少简体中文语言文件")?;
    ensure!(
        valid_hash(&asset.hash) && (1..=LANGUAGE_LIMIT).contains(&asset.size),
        "客户端语言资源信息无效"
    );
    asset.hash.make_ascii_lowercase();
    Ok(asset)
}

fn asset_path(root: &Path, asset: &AssetObject) -> PathBuf {
    root.join("objects")
        .join(&asset.hash[..2])
        .join(&asset.hash)
}

fn read_language(root: &Path, asset: &AssetObject) -> Result<Language> {
    read_verified(&asset_path(root, asset), &asset.hash, asset.size)
}

fn valid_hash(value: &str) -> bool {
    value.len() == 40 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn read_verified<T: DeserializeOwned>(path: &Path, hash: &str, size: u64) -> Result<T> {
    let bytes = read_bytes(path, size)?;
    ensure!(
        bytes.len() as u64 == size
            && format!("{:x}", Sha1::digest(&bytes)).eq_ignore_ascii_case(hash),
        "语言资源校验失败"
    );
    Ok(serde_json::from_slice(&bytes)?)
}

fn read_bytes(path: &Path, limit: u64) -> Result<Vec<u8>> {
    let file = open_unredirected(OpenOptions::new().read(true), path)?;
    let len = file.metadata()?.len();
    ensure!(len <= limit, "客户端语言数据过大");
    let mut data = Vec::with_capacity(len as usize);
    file.take(limit + 1).read_to_end(&mut data)?;
    ensure!(data.len() as u64 <= limit, "客户端语言数据过大");
    Ok(data)
}
