use anyhow::{Context, Result, bail, ensure};
use futures_util::{StreamExt, TryStreamExt, stream};
use reqwest::{Client, Url};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::Value;
use std::{
    collections::HashMap,
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::{fs, process::Command, sync::Mutex, time::timeout};
use zip::ZipArchive;

use crate::{
    game::{fetch_file, safe_join, verify_file},
    loaders::{LoaderKind, LoaderVersion},
};

const FORGE_INDEX: &str =
    "https://files.minecraftforge.net/net/minecraftforge/forge/maven-metadata.json";
const FORGE_MAVEN: &str = "https://maven.minecraftforge.net/net/minecraftforge/forge";
const NEOFORGE_INDEX: &str =
    "https://maven.neoforged.net/api/maven/versions/releases/net/neoforged/neoforge";
const NEOFORGE_MAVEN: &str = "https://maven.neoforged.net/releases/net/neoforged/neoforge";
const INDEX_TTL: Duration = Duration::from_secs(30 * 60);
static NEXT_STAGE: AtomicU64 = AtomicU64::new(0);

type ForgeIndex = HashMap<String, Vec<String>>;
type CachedIndex<T> = Mutex<Option<(Instant, Arc<T>)>>;
static FORGE_CACHE: CachedIndex<ForgeIndex> = Mutex::const_new(None);
static NEOFORGE_CACHE: CachedIndex<NeoForgeIndex> = Mutex::const_new(None);

#[derive(Deserialize)]
struct NeoForgeIndex {
    versions: Vec<String>,
}

pub async fn preload(client: &Client, kind: LoaderKind) -> Result<()> {
    match kind {
        LoaderKind::Forge => forge_index(client).await.map(|_| ()),
        LoaderKind::NeoForge => neoforge_index(client).await.map(|_| ()),
        _ => bail!("该加载器不使用 Forge 安装器"),
    }
}

async fn forge_index(client: &Client) -> Result<Arc<ForgeIndex>> {
    cached_index(client, &FORGE_CACHE, LoaderKind::Forge, FORGE_INDEX).await
}

async fn neoforge_index(client: &Client) -> Result<Arc<NeoForgeIndex>> {
    cached_index(
        client,
        &NEOFORGE_CACHE,
        LoaderKind::NeoForge,
        NEOFORGE_INDEX,
    )
    .await
}

async fn cached_index<T: DeserializeOwned>(
    client: &Client,
    cache: &CachedIndex<T>,
    kind: LoaderKind,
    url: &str,
) -> Result<Arc<T>> {
    let mut entry = cache.lock().await;
    if let Some((_, index)) = entry
        .as_ref()
        .filter(|(loaded_at, _)| loaded_at.elapsed() < INDEX_TTL)
    {
        return Ok(Arc::clone(index));
    }
    let index = Arc::new(
        client
            .get(url)
            .send()
            .await
            .with_context(|| format!("无法连接 {} 版本服务器", kind.label()))?
            .error_for_status()?
            .json()
            .await
            .with_context(|| format!("无法读取 {} 版本列表", kind.label()))?,
    );
    *entry = Some((Instant::now(), Arc::clone(&index)));
    Ok(index)
}

pub async fn versions(client: &Client, kind: LoaderKind, game: &str) -> Result<Vec<LoaderVersion>> {
    ensure!(valid_version(game), "Minecraft 版本格式无效");
    let mut builds = match kind {
        LoaderKind::Forge => {
            let prefix = format!("{game}-");
            forge_index(client)
                .await?
                .get(game)
                .into_iter()
                .flatten()
                .filter_map(|build| build.strip_prefix(&prefix).map(str::to_owned))
                .collect::<Vec<_>>()
        }
        LoaderKind::NeoForge => {
            if neoforge_target(game).is_none() {
                return Ok(Vec::new());
            }
            neoforge_index(client)
                .await?
                .versions
                .iter()
                .filter(|build| neoforge_compatible(game, build))
                .cloned()
                .collect()
        }
        _ => bail!("该加载器不使用 Forge 安装器"),
    };
    builds.retain(|build| valid_version(build));
    builds.sort_by_cached_key(|build| {
        let core = build.split('-').next().unwrap_or(build);
        let parts: Vec<u32> = core
            .split('.')
            .filter_map(|part| part.parse().ok())
            .collect();
        let revision = build
            .split_once('-')
            .map(|(_, suffix)| suffix.split('+').next().unwrap_or(suffix))
            .and_then(|suffix| suffix.rsplit_once('.'))
            .and_then(|(_, value)| value.parse::<u32>().ok())
            .unwrap_or_default();
        std::cmp::Reverse((parts, !build.contains('-'), revision, build.clone()))
    });
    builds.dedup();
    Ok(builds
        .into_iter()
        .map(|id| LoaderVersion {
            stable: !game.contains('-') && !id.contains('-'),
            id,
        })
        .collect())
}

fn valid_version(version: &str) -> bool {
    !version.is_empty()
        && version.len() <= 100
        && version.as_bytes()[0].is_ascii_digit()
        && version.as_bytes()[version.len() - 1].is_ascii_alphanumeric()
        && version
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b".-+_".contains(&byte))
}

fn neoforge_target(game: &str) -> Option<(String, Option<&str>)> {
    let (release, preview) = game
        .split_once('-')
        .map_or((game, None), |(release, preview)| (release, Some(preview)));
    let parts = release
        .split('.')
        .map(str::parse::<u32>)
        .collect::<std::result::Result<Vec<_>, _>>()
        .ok()?;
    let prefix = match *parts.as_slice() {
        [1, minor, patch] if minor >= 20 => format!("{minor}.{patch}."),
        [1, minor] if minor >= 20 => format!("{minor}.0."),
        [major, minor, patch] if major >= 26 => format!("{major}.{minor}.{patch}."),
        [major, minor] if major >= 26 => format!("{major}.{minor}.0."),
        _ => return None,
    };
    Some((prefix, preview))
}

fn neoforge_compatible(game: &str, version: &str) -> bool {
    let Some((prefix, expected_preview)) = neoforge_target(game) else {
        return false;
    };
    let Some(build) = version.strip_prefix(&prefix) else {
        return false;
    };
    let number = build.split(['-', '+']).next().unwrap_or(build);
    number.parse::<u32>().is_ok()
        && build.split_once('+').map(|(_, preview)| preview) == expected_preview
}

fn installer(kind: LoaderKind, game: &str, version: &str) -> Result<(String, String)> {
    ensure!(
        valid_version(game) && valid_version(version),
        "加载器版本格式无效"
    );
    match kind {
        LoaderKind::Forge => {
            let full = format!("{game}-{version}");
            Ok((
                format!("{FORGE_MAVEN}/{full}/forge-{full}-installer.jar"),
                format!("{game}-forge-{version}"),
            ))
        }
        LoaderKind::NeoForge => {
            ensure!(
                neoforge_compatible(game, version),
                "NeoForge 与此 Minecraft 版本不兼容"
            );
            Ok((
                format!("{NEOFORGE_MAVEN}/{version}/neoforge-{version}-installer.jar"),
                format!("neoforge-{version}"),
            ))
        }
        _ => bail!("该加载器不使用 Forge 安装器"),
    }
}

#[derive(Deserialize)]
struct InstallerProfile {
    minecraft: String,
    version: String,
    json: String,
    libraries: Vec<ManifestLibrary>,
    #[serde(default)]
    data: HashMap<String, SidedData>,
    #[serde(default)]
    processors: Vec<Processor>,
}

#[derive(Deserialize)]
struct SidedData {
    client: Option<String>,
}

#[derive(Deserialize)]
struct Processor {
    sides: Option<Vec<String>>,
    args: Vec<String>,
}

#[derive(Deserialize)]
struct ManifestLibrary {
    downloads: ManifestDownloads,
}

#[derive(Deserialize)]
struct ManifestDownloads {
    artifact: Option<Dependency>,
}

#[derive(Clone, Deserialize)]
struct Dependency {
    path: String,
    url: String,
    sha1: String,
    size: u64,
}

struct Stage(PathBuf);

impl Stage {
    async fn create(instance: &Path) -> Result<Self> {
        loop {
            let id = NEXT_STAGE.fetch_add(1, Ordering::Relaxed);
            let path = instance.join(format!(".loader-{}-{id}", std::process::id()));
            match fs::create_dir(&path).await {
                Ok(()) => return Ok(Self(std::path::absolute(path)?)),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error).context("无法创建加载器安装目录"),
            }
        }
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        let path = std::mem::take(&mut self.0);
        tokio::task::spawn_blocking(move || {
            let _ = std::fs::remove_dir_all(path);
        });
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn install(
    client: &Client,
    kind: LoaderKind,
    game: &str,
    version: &str,
    java: &Path,
    base_json: &Path,
    base_jar: &Path,
    libraries: &Path,
    install_dir: &Path,
) -> Result<Value> {
    let (url, id) = installer(kind, game, version)?;
    let stage = Stage::create(install_dir).await?;
    let installer_jar = stage.0.join("installer.jar");
    let sha1 = client
        .get(format!("{url}.sha1"))
        .send()
        .await
        .with_context(|| format!("无法连接 {} 安装服务器", kind.label()))?
        .error_for_status()?
        .text()
        .await?;
    let sha1 = sha1.split_whitespace().next().context("安装器缺少 SHA-1")?;
    fetch_file(client, &url, sha1, None, &installer_jar)
        .await
        .with_context(|| format!("下载 {} 安装器失败", kind.label()))?;

    let jar = installer_jar.clone();
    let (profile, child) = tokio::task::spawn_blocking(move || read_installer(&jar))
        .await
        .context("读取安装器的任务中断")??;
    ensure!(
        profile.minecraft == game
            && profile.version == id
            && child.get("id").and_then(Value::as_str) == Some(&id)
            && child.get("inheritsFrom").and_then(Value::as_str) == Some(game),
        "{} 安装器与选择的 Minecraft 版本不匹配",
        kind.label()
    );

    let base_location = stage.0.join("versions").join(game);
    fs::create_dir_all(&base_location).await?;
    fs::copy(base_json, base_location.join(format!("{game}.json"))).await?;
    fs::copy(base_jar, base_location.join(format!("{game}.jar"))).await?;
    fs::write(
        stage.0.join("launcher_profiles.json"),
        br#"{"profiles":{},"settings":{},"version":3}"#,
    )
    .await?;

    let child_libraries: Vec<ManifestLibrary> = serde_json::from_value(
        child
            .get("libraries")
            .context("加载器配置缺少依赖库")?
            .clone(),
    )?;
    let mut dependencies = HashMap::new();
    let artifacts = profile
        .libraries
        .iter()
        .chain(&child_libraries)
        .filter_map(|entry| entry.downloads.artifact.as_ref());
    for artifact in artifacts {
        if let Some(previous) = dependencies.insert(artifact.path.clone(), artifact.clone()) {
            ensure!(
                artifact.sha1.eq_ignore_ascii_case(&previous.sha1)
                    && artifact.size == previous.size,
                "加载器的依赖清单包含相互冲突的文件 {}",
                artifact.path
            );
        }
    }
    if let Some(mappings) = client_mappings(&profile, base_json).await? {
        dependencies.insert(mappings.path.clone(), mappings);
    }

    let staged_libraries = stage.0.join("libraries");
    stream::iter(
        dependencies
            .values()
            .filter(|artifact| !artifact.url.is_empty()),
    )
    .map(|artifact| prepare_dependency(client, libraries, &staged_libraries, artifact))
    .buffer_unordered(12)
    .try_collect::<Vec<()>>()
    .await?;

    execute_installer(java, &installer_jar, &stage.0, install_dir, kind).await?;
    let child_file = stage
        .0
        .join("versions")
        .join(&id)
        .join(format!("{id}.json"));
    let installed: Value =
        serde_json::from_slice(&fs::read(child_file).await.context("安装器未写入游戏配置")?)?;
    ensure!(installed == child, "安装器生成的游戏配置与清单不一致");
    for artifact in dependencies.values() {
        let path = safe_join(&staged_libraries, &artifact.path)?;
        ensure!(
            verify_file(&path, &artifact.sha1, Some(artifact.size)).await?,
            "安装器生成的加载器文件缺失或校验失败 {}",
            artifact.path
        );
    }
    publish_libraries(&staged_libraries, libraries, &dependencies).await?;
    Ok(installed)
}

fn read_installer(path: &Path) -> Result<(InstallerProfile, Value)> {
    let mut zip = ZipArchive::new(File::open(path)?).context("加载器安装器不是有效的 JAR 文件")?;
    let profile: InstallerProfile = serde_json::from_reader(
        zip.by_name("install_profile.json")
            .context("加载器安装器缺少安装配置")?
            .take(4 * 1024 * 1024),
    )?;
    let child_name = profile.json.trim_start_matches('/');
    safe_join(Path::new(""), child_name)?;
    let child = serde_json::from_reader(
        zip.by_name(child_name)
            .context("加载器安装器缺少游戏配置")?
            .take(4 * 1024 * 1024),
    )?;
    Ok((profile, child))
}

async fn client_mappings(
    profile: &InstallerProfile,
    base_json: &Path,
) -> Result<Option<Dependency>> {
    let processor = profile.processors.iter().find(|processor| {
        processor
            .sides
            .as_ref()
            .is_none_or(|sides| sides.iter().any(|side| side == "client"))
            && processor
                .args
                .windows(2)
                .any(|pair| pair == ["--task", "DOWNLOAD_MOJMAPS"])
    });
    let Some(processor) = processor else {
        return Ok(None);
    };
    let reference = processor
        .args
        .windows(2)
        .find(|pair| pair[0] == "--output")
        .and_then(|pair| pair[1].strip_prefix('{')?.strip_suffix('}'))
        .and_then(|key| profile.data.get(key)?.client.as_deref())
        .and_then(|value| value.strip_prefix('[')?.strip_suffix(']'))
        .context("安装器缺少客户端映射文件位置")?;
    let (coordinate, extension) = reference.split_once('@').unwrap_or((reference, "jar"));
    let fields: Vec<_> = coordinate.split(':').collect();
    let [group, name, version, classifier] = fields.as_slice() else {
        bail!("安装器的客户端映射文件坐标无效");
    };
    let base: Value = serde_json::from_slice(&fs::read(base_json).await?)?;
    let mut mappings = base
        .pointer("/downloads/client_mappings")
        .cloned()
        .context("Minecraft 版本缺少客户端映射文件")?;
    mappings["path"] = Value::String(format!(
        "{}/{name}/{version}/{name}-{version}-{classifier}.{extension}",
        group.replace('.', "/")
    ));
    Ok(Some(serde_json::from_value(mappings)?))
}

async fn prepare_dependency(
    client: &Client,
    libraries: &Path,
    staged_libraries: &Path,
    artifact: &Dependency,
) -> Result<()> {
    let url = Url::parse(&artifact.url)?;
    ensure!(url.scheme() == "https", "加载器依赖地址必须使用 HTTPS");
    let path = safe_join(staged_libraries, &artifact.path)?;
    let cached = safe_join(libraries, &artifact.path)?;
    if verify_file(&cached, &artifact.sha1, Some(artifact.size)).await? {
        fs::create_dir_all(path.parent().context("加载器依赖缺少目录")?).await?;
        fs::copy(cached, path).await?;
    } else {
        fetch_file(
            client,
            url.as_str(),
            &artifact.sha1,
            Some(artifact.size),
            &path,
        )
        .await
        .with_context(|| format!("下载加载器依赖失败 {}", artifact.path))?;
    }
    Ok(())
}

async fn execute_installer(
    java: &Path,
    installer: &Path,
    stage: &Path,
    instance: &Path,
    kind: LoaderKind,
) -> Result<()> {
    let java = if java
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("javaw.exe"))
    {
        java.with_file_name("java.exe")
    } else {
        java.to_path_buf()
    };
    let mut command = Command::new(std::path::absolute(java)?);
    command
        .current_dir(stage)
        .kill_on_drop(true)
        .args(["-Djava.awt.headless=true", "-Djava.io.tmpdir=.", "-jar"])
        .arg(installer)
        .args(["--offline", "--installClient"])
        .arg(stage);
    #[cfg(windows)]
    command.creation_flags(0x08000000); // CREATE_NO_WINDOW
    let output = timeout(Duration::from_secs(600), command.output())
        .await
        .with_context(|| format!("{} 安装器执行超时", kind.label()))?
        .with_context(|| format!("无法运行 {} 安装器", kind.label()))?;
    if !output.status.success() {
        let log = instance.join("loader-install.log");
        let mut contents = output.stdout;
        contents.extend(output.stderr);
        fs::write(&log, contents).await?;
        bail!(
            "{} 安装器执行失败，日志位于 {}",
            kind.label(),
            log.display()
        );
    }
    Ok(())
}

async fn publish_libraries(
    staging: &Path,
    libraries: &Path,
    manifest: &HashMap<String, Dependency>,
) -> Result<()> {
    let mut directories = vec![staging.to_path_buf()];
    while let Some(path) = directories.pop() {
        let mut entries = fs::read_dir(path).await?;
        while let Some(entry) = entries.next_entry().await? {
            let source = entry.path();
            let kind = entry.file_type().await?;
            if kind.is_dir() {
                directories.push(source);
                continue;
            }
            ensure!(kind.is_file(), "安装器生成了无效的依赖文件");
            let relative = source
                .strip_prefix(staging)?
                .to_str()
                .context("加载器依赖文件名无效")?;
            let destination = safe_join(libraries, relative)?;
            let maven_path = relative.replace('\\', "/");
            if let Some(artifact) = manifest.get(&maven_path) {
                if verify_file(&destination, &artifact.sha1, Some(artifact.size)).await? {
                    continue;
                }
            }
            fs::create_dir_all(destination.parent().context("加载器依赖缺少目录")?).await?;
            fs::rename(&source, &destination)
                .await
                .with_context(|| format!("无法保存加载器依赖 {maven_path}"))?;
        }
    }
    Ok(())
}
