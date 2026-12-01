use std::{
    collections::HashMap,
    fs::File,
    io::{self, Read},
    path::Path,
    process::Stdio,
    sync::{Arc, LazyLock},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use regex::Regex;
use reqwest::{Client, Response, Url};
use serde_json::{Value, json};
use tokio::{fs, io::AsyncWriteExt, sync::Mutex, time::timeout};
use zip::ZipArchive;

use crate::{
    game::{TemporaryFile, java_command},
    loaders::LoaderVersion,
};

const OFFICIAL: &str = "https://optifine.net";
const INDEX_TTL: Duration = Duration::from_secs(30 * 60);
const INSTALLER_LIMIT: u64 = 64 * 1024 * 1024;
const TWEAKER: &str = "optifine/OptiFineTweaker.class";
const PATCHER: &str = "optifine/Patcher.class";

type Index = HashMap<String, Vec<Release>>;
static INDEX: Mutex<Option<(Instant, Arc<Index>)>> = Mutex::const_new(None);
static MIRROR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"href\s*=\s*["'](?:https?://(?:www\.)?optifine\.net)?/?adloadx\?f=((preview_)?OptiFine_([0-9][A-Za-z0-9.\-]*)_([A-Za-z0-9_]+)\.jar)["']"#,
    )
    .expect("valid OptiFine mirror link pattern")
});
static DOWNLOAD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"href\s*=\s*["'](?:https?://(?:www\.)?optifine\.net)?/?downloadx\?f=([A-Za-z0-9_.\-]+)(?:&amp;|&)x=([A-Za-z0-9]+)["']"#,
    )
    .expect("valid OptiFine download link pattern")
});

struct Release {
    version: LoaderVersion,
    file: String,
}

fn parse_index(html: &str) -> Index {
    let mut index = Index::new();
    for link in MIRROR.captures_iter(html) {
        let game = &link[3];
        let id = &link[4];
        let stable = link.get(2).is_none();
        let releases = index.entry(game.to_owned()).or_default();
        if !releases.iter().any(|release| release.version.id == id) {
            releases.push(Release {
                version: LoaderVersion {
                    id: id.into(),
                    stable,
                },
                file: link[1].into(),
            });
        }
    }
    for releases in index.values_mut() {
        releases.sort_by_key(|release| !release.version.stable);
    }
    index
}

async fn official(client: &Client, route: &str, query: &[(&str, &str)]) -> Result<Response> {
    let mut url = Url::parse(OFFICIAL)?.join(route)?;
    if !query.is_empty() {
        url.query_pairs_mut().extend_pairs(query);
    }
    let response = client
        .get(url)
        .send()
        .await
        .context("无法连接 OptiFine 官网")?
        .error_for_status()?;
    ensure!(
        response.url().scheme() == "https"
            && matches!(
                response.url().host_str(),
                Some("optifine.net" | "www.optifine.net")
            ),
        "OptiFine 下载地址不属于官网"
    );
    Ok(response)
}

async fn index(client: &Client) -> Result<Arc<Index>> {
    let mut cache = INDEX.lock().await;
    if let Some((_, index)) = cache
        .as_ref()
        .filter(|(loaded, _)| loaded.elapsed() < INDEX_TTL)
    {
        return Ok(Arc::clone(index));
    }
    let page = official(client, "downloads", &[]).await?.text().await?;
    let index = Arc::new(parse_index(&page));
    ensure!(!index.is_empty(), "无法读取 OptiFine 官网的版本列表");
    *cache = Some((Instant::now(), Arc::clone(&index)));
    Ok(index)
}

pub(crate) async fn preload(client: &Client) -> Result<()> {
    index(client).await.map(|_| ())
}

pub(crate) async fn versions(client: &Client, game: &str) -> Result<Vec<LoaderVersion>> {
    Ok(index(client)
        .await?
        .get(game)
        .into_iter()
        .flatten()
        .map(|release| release.version.clone())
        .collect())
}

async fn download_installer(client: &Client, file: &str, path: &Path) -> Result<()> {
    let mirror = official(client, "adloadx", &[("f", file)])
        .await?
        .text()
        .await?;
    let download = DOWNLOAD
        .captures_iter(&mirror)
        .find(|link| &link[1] == file)
        .context("OptiFine 官网未返回所选版本的下载地址")?;
    let mut response = official(client, "downloadx", &[("f", file), ("x", &download[2])]).await?;
    let expected = response.content_length();
    ensure!(
        expected.is_none_or(|size| size > 0 && size <= INSTALLER_LIMIT),
        "OptiFine 安装包大小超出范围"
    );
    let mut output = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .await?;
    let mut size = 0;
    while let Some(chunk) = response.chunk().await? {
        size += chunk.len() as u64;
        ensure!(size <= INSTALLER_LIMIT, "OptiFine 安装包大小超出范围");
        output.write_all(&chunk).await?;
    }
    ensure!(
        size > 0 && expected.is_none_or(|expected| expected == size),
        "OptiFine 安装包不完整"
    );
    output.flush().await?;
    Ok(())
}

pub(crate) async fn install(
    client: &Client,
    game: &str,
    version: &str,
    java: &Path,
    client_jar: &Path,
    libraries: &Path,
) -> Result<Value> {
    let index = index(client).await?;
    let release = index
        .get(game)
        .into_iter()
        .flatten()
        .find(|release| release.version.id == version)
        .context("OptiFine 官网已不再提供所选版本")?;
    let build = format!("{game}_{version}");
    let directory = libraries.join("optifine").join("OptiFine").join(&build);
    fs::create_dir_all(&directory).await?;
    let installed_jar = directory.join(format!("OptiFine-{build}.jar"));
    let installer = TemporaryFile::beside(&installed_jar);
    let patched = TemporaryFile::beside(&installed_jar);
    download_installer(client, &release.file, &installer.0).await?;

    let installer_path = installer.0.clone();
    let libraries_path = libraries.to_owned();
    let (needs_patch, launch_wrapper) =
        tokio::task::spawn_blocking(move || prepare_wrapper(&installer_path, &libraries_path))
            .await??;

    if needs_patch {
        let output = timeout(
            Duration::from_secs(120),
            java_command(java)
                .kill_on_drop(true)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .args(["-cp"])
                .arg(&installer.0)
                .arg("optifine.Patcher")
                .arg(client_jar)
                .arg(&installer.0)
                .arg(&patched.0)
                .output(),
        )
        .await
        .context("OptiFine 补丁处理超时")?
        .context("无法启动 OptiFine 补丁程序")?;
        ensure!(
            output.status.success(),
            "OptiFine 补丁处理失败（{}）：{}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
                .chars()
                .take(500)
                .collect::<String>()
        );
        let patch_path = patched.0.clone();
        tokio::task::spawn_blocking(move || validate_jar(&patch_path, TWEAKER)).await??;
        fs::rename(&patched.0, &installed_jar).await?;
    } else {
        fs::rename(&installer.0, &installed_jar).await?;
    }

    Ok(json!({
        "id": format!("{game}-optifine-{version}"),
        "inheritsFrom": game,
        "mainClass": "net.minecraft.launchwrapper.Launch",
        "arguments": { "game": ["--tweakClass", "optifine.OptiFineTweaker"] },
        "libraries": [
            { "name": format!("optifine:OptiFine:{build}") },
            launch_wrapper,
        ],
    }))
}

fn validate_jar(path: &Path, required: &str) -> Result<()> {
    let mut archive =
        ZipArchive::new(File::open(path)?).context("OptiFine 安装包或补丁不是有效的 JAR")?;
    archive
        .by_name(required)
        .context("OptiFine JAR 缺少启动所需的类")?;
    Ok(())
}

fn prepare_wrapper(installer: &Path, libraries: &Path) -> Result<(bool, Value)> {
    let mut archive =
        ZipArchive::new(File::open(installer)?).context("OptiFine 下载内容不是有效的 JAR")?;
    let needs_patch = archive.index_for_name(PATCHER).is_some();
    ensure!(
        needs_patch || archive.index_for_name(TWEAKER).is_some(),
        "OptiFine 安装包缺少启动所需的类"
    );
    let wrapper = if archive.index_for_name("launchwrapper-of.txt").is_some() {
        let mut value = String::new();
        archive
            .by_name("launchwrapper-of.txt")?
            .take(32)
            .read_to_string(&mut value)?;
        let version = value.trim();
        ensure!(
            !version.is_empty()
                && version.len() < 32
                && version
                    .split('.')
                    .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit())),
            "OptiFine 内置的 LaunchWrapper 版本无效"
        );
        Some(("launchwrapper-of", version.to_owned()))
    } else if archive.index_for_name("launchwrapper-2.0.jar").is_some() {
        Some(("launchwrapper", "2.0".to_owned()))
    } else {
        None
    };
    let library = if let Some((artifact, version)) = wrapper {
        let file_name = format!("{artifact}-{version}.jar");
        let directory = libraries.join("optifine").join(artifact).join(&version);
        std::fs::create_dir_all(&directory)?;
        let destination = directory.join(&file_name);
        let partial = TemporaryFile::beside(&destination);
        let mut content = archive
            .by_name(&file_name)
            .context("OptiFine 安装包缺少内置的 LaunchWrapper")?;
        ensure!(
            content.size() <= 8 * 1024 * 1024,
            "OptiFine LaunchWrapper 大小超出范围"
        );
        io::copy(&mut content, &mut File::create_new(&partial.0)?)?;
        validate_jar(&partial.0, "net/minecraft/launchwrapper/Launch.class")?;
        std::fs::rename(&partial.0, &destination)?;
        json!({ "name": format!("optifine:{artifact}:{version}") })
    } else {
        json!({ "name": "net.minecraft:launchwrapper:1.12", "url": "https://libraries.minecraft.net/" })
    };
    Ok((needs_patch, library))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_unique_official_releases_and_keeps_stable_builds_first() {
        let index = parse_index(
            r#"<a href="http://optifine.net/adloadx?f=preview_OptiFine_26.3_HD_U_K3_pre2.jar">(Mirror)</a>
               <a href="http://optifine.net/adloadx?f=OptiFine_26.3_HD_U_K3.jar">(Mirror)</a>
               <a href="http://optifine.net/adloadx?f=OptiFine_26.3_HD_U_K3.jar">(Mirror)</a>
               <a href="https://example.com/adloadx?f=OptiFine_26.3_HD_U_FAKE.jar">(Mirror)</a>
               <a href='/adloadx?f=OptiFine_1.8.9_HD_U_M5.jar'>(Mirror)</a>"#,
        );
        let versions = index["26.3"]
            .iter()
            .map(|release| (release.version.id.as_str(), release.version.stable))
            .collect::<Vec<_>>();
        assert_eq!(versions, [("HD_U_K3", true), ("HD_U_K3_pre2", false)]);
        assert_eq!(index["1.8.9"][0].file, "OptiFine_1.8.9_HD_U_M5.jar");
    }
}
