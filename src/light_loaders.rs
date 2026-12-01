use anyhow::{Context, Result, bail, ensure};
use reqwest::{Client, Response, StatusCode, Url};
use serde::Deserialize;
use serde_json::Value;

use crate::loaders::{LoaderKind, LoaderVersion};

const FABRIC_META: &str = "https://meta.fabricmc.net/v2/versions/loader/";
const QUILT_META: &str = "https://meta.quiltmc.org/v3/versions/loader/";

#[derive(Deserialize)]
struct MetadataEntry {
    loader: LoaderMetadata,
    #[serde(rename = "launcherMeta")]
    launcher: Option<LauncherMetadata>,
}

#[derive(Deserialize)]
struct LoaderMetadata {
    version: String,
    stable: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LauncherMetadata {
    main_class: ClientClass,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ClientClass {
    Shared(String),
    Split { client: String },
}

impl ClientClass {
    fn name(&self) -> &str {
        match self {
            Self::Shared(name) => name,
            Self::Split { client } => client,
        }
    }
}

pub async fn versions(client: &Client, kind: LoaderKind, game: &str) -> Result<Vec<LoaderVersion>> {
    let (base, name) = provider(kind)?;
    let response = request(client, base, &[game]).await?;
    if kind == LoaderKind::Quilt && response.status() == StatusCode::NOT_FOUND {
        return Ok(Vec::new());
    }
    if kind == LoaderKind::Fabric && response.status() == StatusCode::BAD_REQUEST {
        let status = response.status();
        let entries = response.json::<Vec<MetadataEntry>>().await;
        if entries.is_ok_and(|entries| entries.is_empty()) {
            return Ok(Vec::new());
        }
        bail!("{name} 版本列表返回 {status}");
    }
    let entries = response
        .error_for_status()
        .with_context(|| format!("获取 {name} 版本列表失败"))?
        .json::<Vec<MetadataEntry>>()
        .await
        .with_context(|| format!("无法读取 {name} 版本列表"))?;
    let mut versions: Vec<_> = entries
        .into_iter()
        .filter(|entry| {
            entry.launcher.as_ref().is_some_and(|launcher| {
                supports(
                    kind,
                    game,
                    &entry.loader.version,
                    launcher.main_class.name(),
                )
            })
        })
        .map(|entry| {
            let id = entry.loader.version;
            LoaderVersion {
                stable: entry.loader.stable.unwrap_or_else(|| !id.contains('-')),
                id,
            }
        })
        .collect();
    if kind == LoaderKind::Quilt {
        versions.sort_by_cached_key(|version| std::cmp::Reverse(version_key(&version.id)));
    }
    Ok(versions)
}

pub async fn profile(
    client: &Client,
    kind: LoaderKind,
    game: &str,
    version: &str,
) -> Result<Value> {
    let (base, name) = provider(kind)?;
    let data = request(client, base, &[game, version, "profile", "json"])
        .await?
        .error_for_status()
        .with_context(|| format!("获取 {name} {version} 安装配置失败"))?
        .json::<Value>()
        .await
        .with_context(|| format!("无法读取 {name} {version} 安装配置"))?;
    let expected_id = format!("{}-loader-{version}-{game}", name.to_ascii_lowercase());
    ensure!(
        data.get("id").and_then(Value::as_str) == Some(&expected_id)
            && data.get("inheritsFrom").and_then(Value::as_str) == Some(game)
            && data.get("libraries").is_some_and(Value::is_array),
        "{name} 安装配置与选择的版本不一致"
    );
    ensure!(
        data.get("mainClass")
            .and_then(Value::as_str)
            .is_some_and(|main_class| supports(kind, game, version, main_class)),
        "{name} {version} 不支持此 Minecraft 版本"
    );
    Ok(data)
}

fn provider(kind: LoaderKind) -> Result<(&'static str, &'static str)> {
    match kind {
        LoaderKind::Fabric => Ok((FABRIC_META, "Fabric")),
        LoaderKind::Quilt => Ok((QUILT_META, "Quilt")),
        _ => bail!("该加载器不使用 Fabric 或 Quilt 的版本接口"),
    }
}

async fn request(client: &Client, base: &str, segments: &[&str]) -> Result<Response> {
    ensure!(
        segments.iter().all(|segment| {
            !segment.is_empty()
                && segment.len() <= 100
                && !matches!(*segment, "." | "..")
                && segment
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'+'))
        }),
        "加载器版本格式无效"
    );
    let mut url = Url::parse(base)?;
    url.path_segments_mut()
        .map_err(|()| anyhow::anyhow!("加载器版本请求地址格式无效"))?
        .pop_if_empty()
        .extend(segments.iter().copied());
    let response = client
        .get(url.clone())
        .send()
        .await
        .context("无法连接加载器版本服务器")?;
    ensure!(
        response.url().scheme() == "https" && response.url().host_str() == url.host_str(),
        "加载器版本服务器返回了意外的重定向"
    );
    Ok(response)
}

fn supports(kind: LoaderKind, game: &str, version: &str, main_class: &str) -> bool {
    let unobfuscated = game
        .split('.')
        .next()
        .and_then(|major| major.parse::<u32>().ok())
        .is_some_and(|major| major >= 26);
    let (core, release, _, _) = version_key(version);
    match kind {
        LoaderKind::Fabric => {
            matches!(
                main_class,
                "net.fabricmc.loader.impl.launch.knot.KnotClient"
                    | "net.fabricmc.loader.launch.knot.KnotClient"
            ) && (!unobfuscated || core.as_slice() >= &[0, 18, 4])
        }
        LoaderKind::Quilt => {
            main_class == "org.quiltmc.loader.impl.launch.knot.KnotClient"
                && (!unobfuscated || (core.as_slice(), release) >= (&[0, 30, 0][..], true))
        }
        _ => false,
    }
}

fn version_key(version: &str) -> (Vec<u32>, bool, String, u32) {
    let version = version.split('+').next().unwrap_or(version);
    let (core, suffix) = version.split_once('-').unwrap_or((version, ""));
    let core = core
        .split('.')
        .filter_map(|part| part.parse().ok())
        .collect();
    let (stage, revision) = suffix.split_once('.').unwrap_or((suffix, ""));
    (
        core,
        suffix.is_empty(),
        stage.into(),
        revision.parse().unwrap_or(0),
    )
}
