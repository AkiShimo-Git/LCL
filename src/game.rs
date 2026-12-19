use crate::{
    loaders::{self, LoaderKind},
    resources,
};
use anyhow::{Context, Result, bail, ensure};
use futures_util::{StreamExt, TryStreamExt, stream};
use reqwest::{Client, Url};
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};
use std::{
    collections::{HashMap, HashSet},
    env,
    fs::OpenOptions,
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
    process::Stdio,
    sync::{
        LazyLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    fs,
    io::{AsyncReadExt, AsyncWriteExt},
    process::{Child, Command},
};

mod download_source;
mod mcjre;
mod modpack;
mod vanilla_agent;
pub use download_source::DownloadSource;
pub(crate) use modpack::valid_component as valid_file_component;

#[path = "external_game.rs"]
mod external_game;
pub use external_game::{
    describe_external_instance, external_game_dir, external_instances, launch_external,
};

pub(crate) use external_game::client_jar as external_client_jar;

const VERSION_INDEX: &str = "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json";
const RUNTIME_INDEX: &str = "https://piston-meta.mojang.com/v1/products/java-runtime/2ec0cc96c44e5a76b9c8b7c39df7210883d12871/all.json";
const ASSET_CDN: &str = "https://resources.download.minecraft.net";
const WINDOWS_X64: &str = "windows-x64";
pub(crate) const INSTALL_MARKER: &str = ".lcl-installed";
const MODPACK_PREFIX: &str = "modpack-";
const LOADER_PROFILE: &str = "loader.json";
const FABRIC_MANIFEST_LIMIT: u64 = 256 * 1024;
static TEMP_ID: AtomicU64 = AtomicU64::new(0);
static GAME_INSTALL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct Version {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(rename = "releaseTime")]
    pub release_time: String,
    url: String,
    sha1: String,
}

impl Version {
    pub fn matches_category(&self, category: &str) -> bool {
        self.category() == category
    }

    pub(crate) fn category(&self) -> &str {
        match self.kind.as_str() {
            "old_alpha" | "old_beta" => "old",
            "snapshot" if is_april_fools(&self.id) => "april_fools",
            kind => kind,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Instance {
    pub id: String,
    pub name: Option<String>,
    pub game_version: String,
    pub loader: LoaderKind,
    pub loader_version: Option<String>,
    pub(crate) uses_optifine: bool,
    pub(crate) modpack_id: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum FabricApiChoice {
    #[default]
    Auto,
    Skip,
    Version(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress {
    pub stage: &'static str,
    pub done: usize,
    pub total: usize,
}

#[derive(Clone)]
pub struct LaunchOptions {
    pub java_path: String,
    pub data_dir: PathBuf,
    pub memory_mb: u32,
    pub download_source: DownloadSource,
    pub vanilla_optimized_launch: bool,
    pub mcjre_beta: bool,
}

pub struct Credentials {
    pub offline: bool,
    pub username: String,
    pub uuid: String,
    pub access_token: String,
    pub xuid: String,
    pub client_id: String,
}

pub struct RunningGame {
    pub child: Child,
    pub log_path: PathBuf,
    pub game_dir: PathBuf,
    pub started_at: SystemTime,
    pub warning: Option<String>,
    pub java: PathBuf,
}

#[derive(Deserialize)]
struct VersionIndex {
    versions: Vec<Version>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct VersionMetadata {
    id: String,
    #[serde(rename = "type")]
    kind: String,
    main_class: String,
    #[serde(default)]
    arguments: Arguments,
    minecraft_arguments: Option<String>,
    asset_index: AssetIndex,
    downloads: ClientDownloads,
    libraries: Vec<Library>,
    #[serde(default)]
    java_version: JavaVersion,
    logging: Option<Logging>,
}

#[derive(Deserialize)]
struct ClientDownloads {
    client: Artifact,
}

#[derive(Deserialize)]
struct Artifact {
    sha1: String,
    size: u64,
    url: String,
}

#[derive(Deserialize)]
struct ArtifactPath {
    path: String,
    #[serde(flatten)]
    artifact: Artifact,
}

#[derive(Deserialize)]
struct AssetIndex {
    id: String,
    #[serde(flatten)]
    artifact: Artifact,
}

#[derive(Deserialize)]
struct Assets {
    objects: HashMap<String, AssetObject>,
    #[serde(rename = "virtual", default)]
    virtual_assets: bool,
    #[serde(default)]
    map_to_resources: bool,
}

#[derive(Deserialize)]
struct AssetObject {
    hash: String,
    size: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct JavaVersion {
    component: String,
    major_version: u32,
}

impl Default for JavaVersion {
    fn default() -> Self {
        Self {
            component: "jre-legacy".into(),
            major_version: 8,
        }
    }
}

#[derive(Deserialize)]
struct Library {
    name: String,
    #[serde(default)]
    downloads: LibraryDownloads,
    url: Option<String>,
    sha1: Option<String>,
    size: Option<u64>,
    #[serde(default)]
    rules: Vec<Rule>,
    #[serde(default)]
    natives: HashMap<String, String>,
    #[serde(default)]
    extract: ExtractOptions,
}

#[derive(Default, Deserialize)]
struct LibraryDownloads {
    artifact: Option<ArtifactPath>,
    #[serde(default)]
    classifiers: HashMap<String, ArtifactPath>,
}

#[derive(Default, Deserialize)]
struct ExtractOptions {
    #[serde(default)]
    exclude: Vec<String>,
}

#[derive(Default, Deserialize)]
struct Arguments {
    #[serde(default)]
    game: Vec<ConditionalArgument>,
    #[serde(default)]
    jvm: Vec<ConditionalArgument>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LoaderProfile {
    id: String,
    inherits_from: String,
    main_class: String,
    #[serde(default)]
    arguments: Arguments,
    #[serde(default)]
    libraries: Vec<Library>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ConditionalArgument {
    Literal(String),
    Conditional {
        rules: Vec<Rule>,
        value: ArgumentValue,
    },
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ArgumentValue {
    Single(String),
    Multiple(Vec<String>),
}

#[derive(Deserialize)]
struct Rule {
    action: String,
    os: Option<OperatingSystem>,
    #[serde(default)]
    features: HashMap<String, bool>,
}

#[derive(Deserialize)]
struct OperatingSystem {
    name: Option<String>,
    arch: Option<String>,
    version: Option<String>,
}

#[derive(Deserialize)]
struct Logging {
    client: LogConfiguration,
}

#[derive(Deserialize)]
struct LogConfiguration {
    argument: String,
    file: AssetIndex,
}

#[derive(Deserialize)]
struct RuntimeRelease {
    manifest: Artifact,
    version: RuntimeVersion,
}

#[derive(Deserialize)]
struct RuntimeVersion {
    name: String,
}

#[derive(Deserialize)]
struct RuntimeManifest {
    files: HashMap<String, RuntimeFile>,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum RuntimeFile {
    Directory,
    File { downloads: RuntimeFileDownloads },
    Link,
}

#[derive(Deserialize)]
struct RuntimeFileDownloads {
    raw: Artifact,
}

pub fn official_dir() -> Option<PathBuf> {
    env::var_os("APPDATA")
        .filter(|path| !path.is_empty())
        .map(|path| PathBuf::from(path).join(".minecraft"))
}

pub fn versions_dir(root: &Path) -> PathBuf {
    root.join("versions")
}

fn is_plain_directory(path: &Path) -> bool {
    std::fs::symlink_metadata(path)
        .is_ok_and(|metadata| metadata.is_dir() && !crate::startup::is_redirected(&metadata))
}

fn installed_instance(root: &Path, id: &str) -> Option<(PathBuf, Instance)> {
    validate_instance_name(id).ok()?;
    let parents = [versions_dir(root), root.join("instances")];
    let find = |name: &str, generated: Option<&Instance>| {
        parents
            .iter()
            .filter(|parent| is_plain_directory(parent))
            .find_map(|parent| {
                let path = parent.join(name);
                let instance = read_instance(&path)?;
                generated
                    .is_none_or(|expected| {
                        instance.name.is_none() && instance.matches_install(expected)
                    })
                    .then_some((path, instance))
            })
    };
    find(id, None).or_else(|| {
        let generated = Instance::from_directory_name(id)?;
        let alternate = if generated.id == id {
            generated.legacy_id()?
        } else {
            generated.id.clone()
        };
        find(&alternate, Some(&generated))
    })
}

pub fn installed_instance_dir(root: &Path, id: &str) -> Option<PathBuf> {
    installed_instance(root, id).map(|(path, _)| path)
}

pub(crate) fn instance_files(directory: &Path) -> Option<(PathBuf, PathBuf)> {
    let name = directory.file_name()?.to_str()?;
    let marker = read_marker(directory)?;
    let named =
        serde_json::from_slice::<InstanceMarker>(&marker).is_ok_and(|marker| marker.named_files);
    Some(installation_files(directory, named.then_some(name)))
}

pub(crate) fn has_named_instance_files(directory: &Path) -> bool {
    read_marker(directory)
        .and_then(|marker| serde_json::from_slice::<InstanceMarker>(&marker).ok())
        .is_some_and(|marker| marker.named_files)
}

fn installation_files(directory: &Path, name: Option<&str>) -> (PathBuf, PathBuf) {
    match name {
        Some(name) => (
            directory.join(format!("{name}.json")),
            directory.join(format!("{name}.jar")),
        ),
        None => (directory.join("version.json"), directory.join("client.jar")),
    }
}

pub(crate) fn has_managed_instance_files(path: &Path) -> bool {
    path.join(INSTALL_MARKER).is_file()
        || (path.join("version.json").is_file() && !has_external_version_file(path))
}

fn has_external_version_file(path: &Path) -> bool {
    path.file_name().is_some_and(|name| {
        let mut file = name.to_os_string();
        file.push(".json");
        path.join(file).is_file()
    })
}

pub(crate) fn shader_loaders(
    game_dir: &Path,
    root: &Path,
    instance_id: &str,
    external: bool,
) -> Vec<&'static str> {
    let mut loaders = Vec::new();
    let uses_optifine = if external {
        external_game::uses_optifine(root, instance_id)
    } else {
        describe_instance(root, instance_id).is_some_and(|instance| instance.uses_optifine)
    };
    if uses_optifine {
        loaders.push("optifine");
    }
    for entry in std::fs::read_dir(game_dir.join("mods"))
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
    {
        if !entry.file_type().is_ok_and(|kind| kind.is_file()) {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        let Some(stem) = name.strip_suffix(".jar") else {
            continue;
        };
        let supported: &[_] = match stem.split(['-', '_']).next() {
            Some("iris") => &["iris"],
            Some("oculus") => &["iris", "oculus"],
            Some("optifine") => &["optifine"],
            Some("canvas") => &["canvas"],
            _ => continue,
        };
        for &loader in supported {
            if !loaders.contains(&loader) {
                loaders.push(loader);
            }
        }
    }
    loaders.sort_unstable();
    loaders
}

impl Instance {
    pub(crate) fn matches_install(&self, requested: &Self) -> bool {
        self.modpack_id.is_none()
            && self.game_version == requested.game_version
            && self.loader == requested.loader
            && self.loader_version == requested.loader_version
    }

    pub(crate) fn new(
        game_version: &str,
        loader: LoaderKind,
        version: Option<&str>,
    ) -> Result<Self> {
        ensure!(supported_kind(game_version).is_some(), "无效的游戏版本");
        if loader == LoaderKind::Vanilla {
            ensure!(version.is_none(), "原版无需选择加载器版本");
            return Ok(Self {
                id: game_version.into(),
                name: None,
                game_version: game_version.into(),
                loader,
                loader_version: None,
                uses_optifine: false,
                modpack_id: None,
            });
        }
        let version = version
            .filter(|version| valid_maven_segment(version))
            .context("请选择有效的加载器版本")?;
        ensure!(
            version.len() <= 100 && game_version.len() <= 40,
            "实例版本号过长"
        );
        Ok(Self {
            id: format!("{game_version}-{}-{version}", loader.slug()),
            name: None,
            game_version: game_version.into(),
            loader,
            loader_version: Some(version.into()),
            uses_optifine: loader == LoaderKind::OptiFine,
            modpack_id: None,
        })
    }

    pub(crate) fn from_legacy_id(id: &str) -> Option<Self> {
        let (game, suffix) = id.split_once('~')?;
        let (loader, version) = suffix.split_once('~')?;
        let loader = LoaderKind::ALL
            .into_iter()
            .find(|kind| *kind != LoaderKind::Vanilla && kind.slug() == loader)?;
        Self::new(game, loader, Some(version)).ok()
    }

    fn legacy_id(&self) -> Option<String> {
        let version = self.loader_version.as_deref()?;
        Some(format!(
            "{}~{}~{version}",
            self.game_version,
            self.loader.slug()
        ))
    }

    pub(crate) fn from_directory_name(name: &str) -> Option<Self> {
        if supported_kind(name).is_some() {
            return Self::new(name, LoaderKind::Vanilla, None).ok();
        }
        if let Some(instance) = Self::from_legacy_id(name) {
            return Some(instance);
        }
        LoaderKind::ALL
            .into_iter()
            .filter(|kind| *kind != LoaderKind::Vanilla)
            .find_map(|kind| {
                let (game, version) = name.split_once(&format!("-{}-", kind.slug()))?;
                Self::new(game, kind, Some(version)).ok()
            })
    }

    pub(crate) fn directory_name(&self) -> String {
        self.id.clone()
    }
}

pub fn describe_instance(root: &Path, id: &str) -> Option<Instance> {
    installed_instance(root, id).map(|(_, instance)| instance)
}

pub(crate) fn modpack_instance_id(project: &str, release: &str) -> Result<String> {
    ensure!(
        [project, release].iter().all(|id| {
            (1..=32).contains(&id.len()) && id.bytes().all(|byte| byte.is_ascii_alphanumeric())
        }),
        "整合包项目或版本 ID 无效"
    );
    let hash = Sha1::digest(format!("{project}/{release}").as_bytes());
    Ok(format!("{MODPACK_PREFIX}{hash:x}"))
}

pub(crate) fn validate_instance_name(name: &str) -> Result<()> {
    validate_version_directory_name(name)?;
    ensure!(
        !name.eq_ignore_ascii_case("loader"),
        "实例名称与启动器文件冲突"
    );
    Ok(())
}

fn validate_version_directory_name(name: &str) -> Result<()> {
    ensure!(
        name.encode_utf16().count() <= 180
            && !name.starts_with(['.', ' '])
            && !name.contains('/')
            && modpack::valid_component(name),
        "请输入有效的实例名称（最多 180 个字符，不包含路径符号或系统保留名称）"
    );
    Ok(())
}

pub(crate) fn default_modpack_name(title: &str) -> String {
    let mut name = String::new();
    let mut units = 0;
    for character in title.trim().chars() {
        let character = if character.is_control() || "<>:\"/\\|?*".contains(character) {
            '_'
        } else {
            character
        };
        units += character.len_utf16();
        if units > 160 {
            break;
        }
        name.push(character);
    }
    let name = name.trim_matches(['.', ' ']);
    if name.is_empty() {
        "整合包".to_owned()
    } else if validate_instance_name(name).is_err() {
        format!("_{name}")
    } else {
        name.to_owned()
    }
}

fn valid_modpack_id(id: &str) -> bool {
    id.strip_prefix(MODPACK_PREFIX).is_some_and(|digest| {
        digest.len() == 40
            && digest
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    })
}

#[derive(Deserialize, Serialize)]
struct InstanceMarker {
    name: Option<String>,
    game_version: String,
    loader: LoaderKind,
    loader_version: Option<String>,
    #[serde(default)]
    named_files: bool,
    #[serde(default)]
    modpack_id: Option<String>,
}

fn read_marker(directory: &Path) -> Option<Vec<u8>> {
    if !is_plain_directory(directory) {
        return None;
    }
    let marker = crate::startup::open_unredirected(
        OpenOptions::new().read(true),
        &directory.join(INSTALL_MARKER),
    )
    .ok()?;
    let mut bytes = Vec::new();
    marker.take(8193).read_to_end(&mut bytes).ok()?;
    (bytes.len() <= 8192).then_some(bytes)
}

pub(crate) fn read_instance(directory: &Path) -> Option<Instance> {
    let id = directory.file_name()?.to_str()?;
    validate_instance_name(id).ok()?;
    let marker = read_marker(directory)?;
    if !marker.starts_with(b"{") {
        let mut instance = Instance::from_directory_name(id)?;
        instance.id = id.to_owned();
        return (marker == instance.game_version.as_bytes()).then_some(instance);
    }
    let stored: InstanceMarker = serde_json::from_slice(&marker).ok()?;
    let mut instance = Instance::new(
        &stored.game_version,
        stored.loader,
        stored.loader_version.as_deref(),
    )
    .ok()?;
    instance.id = id.to_owned();
    instance.name = stored.name;
    instance.modpack_id = stored
        .modpack_id
        .filter(|origin| valid_modpack_id(origin))
        .or_else(|| (!stored.named_files && valid_modpack_id(id)).then(|| id.to_owned()));
    Some(instance)
}

fn marker_bytes(instance: &Instance) -> Result<Vec<u8>> {
    Ok(serde_json::to_vec(&InstanceMarker {
        name: instance.name.clone(),
        game_version: instance.game_version.clone(),
        loader: instance.loader,
        loader_version: instance.loader_version.clone(),
        named_files: true,
        modpack_id: instance.modpack_id.clone(),
    })?)
}

pub(crate) fn write_instance_marker(directory: &Path, instance: &Instance) -> Result<()> {
    let path = directory.join(INSTALL_MARKER);
    let partial = TemporaryFile::beside(&path);
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&partial.0)?;
    file.write_all(&marker_bytes(instance)?)?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&partial.0, path)?;
    Ok(())
}

fn installed_instances(root: &Path) -> impl Iterator<Item = Instance> {
    let mut seen = HashSet::new();
    [versions_dir(root), root.join("instances")]
        .into_iter()
        .filter(|path| is_plain_directory(path))
        .filter_map(|path| std::fs::read_dir(path).ok())
        .flatten()
        .filter_map(Result::ok)
        .filter_map(|entry| read_instance(&entry.path()))
        .filter(move |instance| seen.insert(instance.id.to_lowercase()))
}

pub(crate) fn installed_modpack(root: &Path, origin: &str) -> Option<Instance> {
    installed_instances(root).find(|instance| instance.modpack_id.as_deref() == Some(origin))
}

pub fn installed_versions(root: &Path) -> Vec<String> {
    let mut instances = installed_instances(root).collect::<Vec<_>>();
    sort_instances(&mut instances);
    instances.into_iter().map(|instance| instance.id).collect()
}

pub(crate) fn sort_instances(instances: &mut [Instance]) {
    instances.sort_by_cached_key(|instance| {
        let version = instance.game_version.as_str();
        let (base, stage, revision) = snapshot_parts(version).unwrap_or((version, 3, 0));
        (
            std::cmp::Reverse((release_parts(base), stage, revision)),
            instance.loader != LoaderKind::Vanilla,
            instance.id.clone(),
        )
    });
}

pub struct GameCatalog {
    pub downloadable: Vec<Version>,
    pub release_dates: HashMap<String, String>,
}

pub async fn fetch_versions(download_source: DownloadSource) -> Result<GameCatalog> {
    let index: VersionIndex = download_source
        .json(&http_client()?, VERSION_INDEX)
        .await
        .context("读取 Minecraft 版本清单失败")?;
    let release_dates = index
        .versions
        .iter()
        .map(|version| (version.id.clone(), version.release_time.clone()))
        .collect();
    let downloadable = index
        .versions
        .into_iter()
        .filter(|version| supports_version_kind(&version.id, &version.kind))
        .collect();
    Ok(GameCatalog {
        downloadable,
        release_dates,
    })
}

pub(crate) async fn fetch_official_version_metadata(
    client: &Client,
    id: &str,
    destination: &Path,
) -> Result<()> {
    let index: VersionIndex = DownloadSource::Official.json(client, VERSION_INDEX).await?;
    let version = index
        .versions
        .into_iter()
        .find(|version| version.id == id)
        .with_context(|| format!("官方清单中没有 Minecraft {id}"))?;
    fetch_file(client, &version.url, &version.sha1, None, destination).await
}

pub fn version_release_date<'a>(
    id: &str,
    release_dates: Option<&'a HashMap<String, String>>,
) -> Option<&'a str> {
    // Snapshot of Mojang's version manifest and Modrinth's game version tags for offline use.
    static BUNDLED_DATES: LazyLock<HashMap<&str, &str>> = LazyLock::new(|| {
        include_str!("../assets/minecraft-version-dates.tsv")
            .lines()
            .filter_map(|line| line.split_once('\t'))
            .collect()
    });
    release_dates
        .and_then(|dates| dates.get(id).and_then(|date| date.get(..19)))
        .or_else(|| BUNDLED_DATES.get(id).and_then(|date| date.get(..19)))
}

pub fn version_range(
    versions: &[String],
    release_dates: Option<&HashMap<String, String>>,
) -> String {
    let mut dated_count = 0;
    let mut known = versions.iter().filter_map(|id| {
        // Both sources use UTC. Compare the timestamp without its zone designator.
        let timestamp = version_release_date(id, release_dates)?;
        dated_count += 1;
        Some((timestamp, id.as_str()))
    });
    let dated_bounds = known.next().map(|first| {
        let (earliest, latest) = known.fold((first, first), |(earliest, latest), version| {
            (earliest.min(version), latest.max(version))
        });
        (earliest.1, latest.1)
    });
    let numeric_bounds = if dated_count < versions.len() {
        let versions: Option<Vec<_>> = versions
            .iter()
            .map(|id| {
                let (base, stage, revision) = snapshot_parts(id).unwrap_or((id, 3, 0));
                let parts = release_parts(base);
                (parts.len() >= 2).then_some((parts, stage, revision, id.as_str()))
            })
            .collect();
        versions.and_then(|versions| {
            let earliest = versions.iter().min()?.3;
            let latest = versions.iter().max()?.3;
            Some((earliest, latest))
        })
    } else {
        None
    };
    let bounds = numeric_bounds.or(dated_bounds).or_else(|| {
        versions
            .first()
            .zip(versions.last())
            .map(|(first, last)| (first.as_str(), last.as_str()))
    });
    match bounds {
        Some((first, last)) if first != last => format!("{first} - {last}"),
        Some((single, _)) => single.to_owned(),
        None => String::new(),
    }
}

pub async fn install_instance(
    root: &Path,
    cache: &Path,
    version: &Version,
    loader: LoaderKind,
    loader_version: Option<&str>,
    id: &str,
    fabric_api: &FabricApiChoice,
    options: &LaunchOptions,
    mut report: impl FnMut(Progress),
) -> Result<Instance> {
    validate_instance_name(id)?;
    let mut description = Instance::new(&version.id, loader, loader_version)?;
    let _install = GAME_INSTALL.lock().await;
    let versions = versions_dir(root);
    fs::create_dir_all(&versions).await?;
    ensure!(
        is_plain_directory(&versions),
        "实例目录不是普通文件夹：{}",
        versions.display()
    );
    if let Some((directory, installed)) = installed_instance(root, id) {
        ensure!(
            installed.matches_install(&description),
            "已有同名实例，请输入其他名称"
        );
        let files = instance_files(&directory).context("找不到实例的游戏文件路径")?;
        install_game_files(
            root,
            cache,
            &directory,
            files,
            version,
            &installed,
            fabric_api,
            options,
            &mut report,
        )
        .await?;
        return Ok(installed);
    }
    let destination = versions.join(id);
    ensure!(
        fs::symlink_metadata(&destination)
            .await
            .is_err_and(|error| error.kind() == io::ErrorKind::NotFound),
        "已有同名目录，请输入其他名称"
    );
    description.name = (id != description.directory_name()).then(|| id.to_owned());
    description.id = id.to_owned();
    let staging = InstanceStaging::create(&versions).await?;
    install_game_files(
        root,
        cache,
        &staging.0,
        installation_files(&staging.0, Some(id)),
        version,
        &description,
        fabric_api,
        options,
        &mut report,
    )
    .await?;
    write_atomic(
        &staging.0.join(INSTALL_MARKER),
        &marker_bytes(&description)?,
    )
    .await?;
    publish_instance(&staging.0, &destination).context("保存新实例失败")?;
    Ok(description)
}

pub(crate) async fn install_modpack(
    root: &Path,
    cache: &Path,
    archive: &Path,
    origin: &str,
    title: &str,
    custom_name: &str,
    options: &LaunchOptions,
    mut report: impl FnMut(Progress),
) -> Result<Instance> {
    ensure!(valid_modpack_id(origin), "无效的整合包实例 ID");
    let custom_name = custom_name.trim();
    if !custom_name.is_empty() {
        validate_instance_name(custom_name)?;
    }
    let versions = versions_dir(root);
    fs::create_dir_all(&versions).await?;
    ensure!(
        is_plain_directory(&versions),
        "实例目录不是普通文件夹：{}",
        versions.display()
    );
    if let Some(installed) = installed_modpack(root, origin) {
        return Ok(installed);
    }
    report(Progress {
        stage: "读取整合包清单",
        done: 0,
        total: 1,
    });
    let path = archive.to_owned();
    let pack = tokio::task::spawn_blocking(move || modpack::read(&path))
        .await
        .context("读取整合包任务中断")??;
    let mut instance = Instance::new(
        &pack.game_version,
        pack.loader,
        pack.loader_version.as_deref(),
    )?;
    let version = fetch_versions(options.download_source)
        .await?
        .downloadable
        .into_iter()
        .find(|version| version.id == pack.game_version)
        .with_context(|| format!("版本清单中找不到 Minecraft {}", pack.game_version))?;
    let staging = InstanceStaging::create(&versions).await?;
    {
        let _install = GAME_INSTALL.lock().await;
        install_game_files(
            root,
            cache,
            &staging.0,
            installation_files(&staging.0, None),
            &version,
            &instance,
            &FabricApiChoice::Skip,
            options,
            &mut report,
        )
        .await?;
    }
    pack.install_payload(archive, &staging.0, &mut report)
        .await?;
    let _install = GAME_INSTALL.lock().await;
    if let Some(installed) = installed_modpack(root, origin) {
        return Ok(installed);
    }
    let title = if title.trim().is_empty() {
        &pack.name
    } else {
        title
    };
    let name = if custom_name.is_empty() {
        modpack_destination(&versions, &staging.0, &default_modpack_name(title)).await?
    } else {
        ensure!(
            modpack_name_available(&versions, &staging.0, custom_name).await?,
            "已有同名实例或配置文件，请输入其他名称"
        );
        custom_name.to_owned()
    };
    let (old_json, old_jar) = installation_files(&staging.0, None);
    let (json, jar) = installation_files(&staging.0, Some(&name));
    if json != old_json {
        fs::rename(old_json, json).await?;
    }
    if jar != old_jar {
        fs::rename(old_jar, jar).await?;
    }
    instance.id = name.clone();
    instance.name = Some(name.clone());
    instance.modpack_id = Some(origin.to_owned());
    write_atomic(&staging.0.join(INSTALL_MARKER), &marker_bytes(&instance)?).await?;
    publish_instance(&staging.0, &versions.join(name)).context("保存整合包实例失败")?;
    Ok(instance)
}

async fn modpack_destination(versions: &Path, staging: &Path, title: &str) -> Result<String> {
    for number in 1..=1000 {
        let name = if number == 1 {
            title.to_owned()
        } else {
            format!("{title} ({number})")
        };
        if modpack_name_available(versions, staging, &name).await? {
            return Ok(name);
        }
    }
    bail!("同名实例过多，请输入其他名称")
}

async fn modpack_name_available(versions: &Path, staging: &Path, name: &str) -> Result<bool> {
    let (json, jar) = installation_files(staging, Some(name));
    let paths = [
        Some(versions.join(name)),
        (!name.eq_ignore_ascii_case("version")).then_some(json),
        (!name.eq_ignore_ascii_case("client")).then_some(jar),
    ];
    for path in paths.into_iter().flatten() {
        match fs::symlink_metadata(path).await {
            Ok(_) => return Ok(false),
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(error.into()),
        }
    }
    Ok(true)
}

fn publish_instance(staging: &Path, destination: &Path) -> io::Result<()> {
    match std::fs::symlink_metadata(destination) {
        Ok(_) => Err(io::ErrorKind::AlreadyExists.into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            std::fs::rename(staging, destination)
        }
        Err(error) => Err(error),
    }
}

struct InstanceStaging(PathBuf);

impl InstanceStaging {
    async fn create(versions: &Path) -> Result<Self> {
        loop {
            let nonce = TEMP_ID.fetch_add(1, Ordering::Relaxed);
            let path = versions.join(format!(".lcl-install-{}-{nonce}", std::process::id()));
            match fs::create_dir(&path).await {
                Ok(()) => return Ok(Self(path)),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
                Err(error) => return Err(error).context("创建实例临时目录失败"),
            }
        }
    }
}

impl Drop for InstanceStaging {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn install_game_files(
    root: &Path,
    cache: &Path,
    instance: &Path,
    (metadata_path, client_jar): (PathBuf, PathBuf),
    version: &Version,
    description: &Instance,
    fabric_api: &FabricApiChoice,
    options: &LaunchOptions,
    mut report: &mut impl FnMut(Progress),
) -> Result<()> {
    let loader = description.loader;
    ensure!(
        supports_version_kind(&version.id, &version.kind),
        "该版本不在支持范围内"
    );
    ensure!(
        loader == LoaderKind::Fabric || !matches!(fabric_api, FabricApiChoice::Version(_)),
        "指定 Fabric API 版本需要 Fabric Loader"
    );
    report(Progress {
        stage: "准备版本",
        done: 0,
        total: 1,
    });
    let client = http_client()?;
    let fabric_loader = description
        .loader_version
        .as_deref()
        .filter(|_| loader == LoaderKind::Fabric);
    let explicit_api = if let Some(loader_version) = fabric_loader
        && matches!(fabric_api, FabricApiChoice::Version(_))
    {
        prepare_fabric_api(
            cache,
            &client,
            &instance,
            &version.id,
            loader_version,
            fabric_api,
            &mut report,
        )
        .await?
    } else {
        None
    };
    let mut files = Vec::new();
    let mut native_archives = Vec::new();
    fetch_from_source(
        options.download_source,
        &client,
        &version.url,
        &version.sha1,
        None,
        &metadata_path,
    )
    .await
    .context("下载版本元数据失败")?;
    let metadata = read_metadata(&metadata_path, &version.id, Some(&version.kind)).await?;
    let core = &metadata.downloads.client;
    files.push((client_jar.clone(), core));

    let libraries = root.join("libraries");
    for library in active_libraries(&metadata) {
        if let Some(artifact) = &library.downloads.artifact {
            files.push((safe_join(&libraries, &artifact.path)?, &artifact.artifact));
        }
        if let Some(classifier) = library.natives.get("windows") {
            let classifier = classifier.replace("${arch}", "64");
            let native = library
                .downloads
                .classifiers
                .get(&classifier)
                .with_context(|| format!("缺少原生库 {classifier}"))?;
            let path = safe_join(&libraries, &native.path)?;
            native_archives.push((path.clone(), library.extract.exclude.clone()));
            files.push((path, &native.artifact));
        }
    }

    if let Some(logging) = &metadata.logging {
        files.push((
            safe_join(
                &root.join("assets").join("log_configs"),
                &logging.client.file.id,
            )?,
            &logging.client.file.artifact,
        ));
    }
    let index_path = safe_join(
        &root.join("assets").join("indexes"),
        &format!("{}.json", metadata.asset_index.id),
    )?;
    files.push((index_path.clone(), &metadata.asset_index.artifact));
    download_batch(
        options.download_source,
        &client,
        files,
        "下载游戏文件",
        &mut report,
    )
    .await?;
    download_assets(
        options.download_source,
        &client,
        &index_path,
        root,
        &mut report,
    )
    .await?;
    let java = ensure_java(
        root,
        None,
        &client,
        &metadata.java_version,
        options,
        &mut report,
    )
    .await?;

    if let Some(loader_version) = &description.loader_version {
        report(Progress {
            stage: "准备加载器",
            done: 0,
            total: 1,
        });
        let profile = match loader {
            LoaderKind::Fabric | LoaderKind::Quilt => {
                loaders::profile(&client, loader, &version.id, loader_version).await?
            }
            LoaderKind::Forge | LoaderKind::NeoForge => {
                crate::forge_loaders::install(
                    &client,
                    loader,
                    &version.id,
                    loader_version,
                    &java,
                    &metadata_path,
                    &client_jar,
                    &libraries,
                    &instance,
                )
                .await?
            }
            LoaderKind::OptiFine => {
                crate::optifine::install(
                    &client,
                    &version.id,
                    loader_version,
                    &java,
                    &client_jar,
                    &libraries,
                )
                .await?
            }
            LoaderKind::Vanilla => unreachable!("vanilla instances have no loader version"),
        };
        let metadata = parse_loader_profile(profile.clone(), &version.id)?;
        install_loader_libraries(&client, &libraries, &metadata.libraries, &mut report).await?;
        if matches!(loader, LoaderKind::Forge | LoaderKind::NeoForge) {
            let launch_jar = forge_launch_jar(&instance, &metadata.id)?;
            stage_launch_jar(&client_jar, &launch_jar, core).await?;
        }
        write_atomic(
            &instance.join(LOADER_PROFILE),
            &serde_json::to_vec(&profile)?,
        )
        .await?;
    }

    report(Progress {
        stage: "解压原生库",
        done: 0,
        total: 1,
    });
    let natives = instance.join("natives");
    tokio::task::spawn_blocking(move || extract_natives(&natives, native_archives))
        .await
        .context("原生库解压任务中断")??;
    report(Progress {
        stage: "解压原生库",
        done: 1,
        total: 1,
    });
    if let Some(loader_version) = fabric_loader {
        let prepared = if *fabric_api == FabricApiChoice::Auto {
            prepare_fabric_api(
                cache,
                &client,
                &instance,
                &version.id,
                loader_version,
                fabric_api,
                &mut report,
            )
            .await?
        } else {
            explicit_api
        };
        if let Some(prepared) = prepared {
            report(Progress {
                stage: "安装 Fabric API",
                done: 0,
                total: 1,
            });
            save_fabric_api(&instance, &prepared, loader_version)
                .await
                .context("安装 Fabric API 失败")?;
            report(Progress {
                stage: "安装 Fabric API",
                done: 1,
                total: 1,
            });
        }
    }
    Ok(())
}

struct PreparedFabricApi {
    staged: TemporaryFile,
    release: resources::FabricApiRelease,
    exact: bool,
}

async fn prepare_fabric_api(
    cache: &Path,
    client: &Client,
    instance: &Path,
    game_version: &str,
    loader_version: &str,
    choice: &FabricApiChoice,
    report: &mut impl FnMut(Progress),
) -> Result<Option<PreparedFabricApi>> {
    report(Progress {
        stage: "准备 Fabric API",
        done: 0,
        total: 1,
    });
    let result = stage_fabric_api(
        cache,
        client,
        instance,
        game_version,
        loader_version,
        choice,
    )
    .await
    .context("准备 Fabric API 失败")?;
    report(Progress {
        stage: "准备 Fabric API",
        done: 1,
        total: 1,
    });
    Ok(result)
}

async fn stage_fabric_api(
    cache: &Path,
    client: &Client,
    instance: &Path,
    game_version: &str,
    loader_version: &str,
    choice: &FabricApiChoice,
) -> Result<Option<PreparedFabricApi>> {
    if *choice == FabricApiChoice::Skip {
        return Ok(None);
    }
    let mods = instance.join("mods");
    if *choice == FabricApiChoice::Auto && installed_fabric_api(&mods, None, loader_version).await?
    {
        return Ok(None);
    }
    let releases = resources::fabric_api_releases(cache, game_version).await?;
    let (exact, candidates) = match choice {
        FabricApiChoice::Auto => (false, automatic_fabric_api_candidates(&releases)),
        FabricApiChoice::Version(id) => {
            let release = releases
                .iter()
                .find(|release| release.id == *id)
                .context("所选 Fabric API 版本不适用于当前 Minecraft 版本，或已下架")?;
            if installed_fabric_api(&mods, Some(release), loader_version).await? {
                return Ok(None);
            }
            (true, vec![release])
        }
        FabricApiChoice::Skip => return Ok(None),
    };
    for release in candidates {
        let file = &release.file;
        let url = file.validated_url()?;
        let staged = TemporaryFile::beside(&instance.join("fabric-api.jar"));
        fetch_file(
            client,
            url.as_str(),
            file.sha1(),
            Some(file.size),
            &staged.0,
        )
        .await
        .with_context(|| format!("下载 {} 失败", file.filename))?;

        let manifest_path = staged.0.clone();
        let manifest = tokio::task::spawn_blocking(move || read_fabric_manifest(&manifest_path))
            .await?
            .with_context(|| format!("读取 {} 的模组元数据失败", file.filename))?;
        ensure!(manifest.is_fabric_api(), "下载的 JAR 不是 Fabric API");
        if !manifest.supports_loader(loader_version) {
            if exact {
                bail!(
                    "Fabric API {} 与 Fabric Loader {loader_version} 不兼容",
                    release.version_number
                );
            }
            continue;
        }
        return Ok(Some(PreparedFabricApi {
            staged,
            release: release.clone(),
            exact,
        }));
    }
    Ok(None)
}

fn automatic_fabric_api_candidates(
    releases: &[resources::FabricApiRelease],
) -> Vec<&resources::FabricApiRelease> {
    let (mut stable, mut prereleases): (Vec<_>, Vec<_>) = releases
        .iter()
        .partition(|release| release.version_type == "release");
    // Modrinth returns newest first. Keep the oldest candidate for earlier loaders.
    for (entries, limit) in [(&mut stable, 8), (&mut prereleases, 4)] {
        if entries.len() > limit {
            let oldest = entries.pop();
            entries.truncate(limit - 1);
            entries.extend(oldest);
        }
    }
    stable.extend(prereleases);
    stable
}

async fn installed_fabric_api(
    mods: &Path,
    requested: Option<&resources::FabricApiRelease>,
    loader_version: &str,
) -> Result<bool> {
    let directory = mods.to_owned();
    let existing = tokio::task::spawn_blocking(move || scan_fabric_api(&directory)).await??;
    if let Some(release) = requested {
        for (path, manifest) in &existing {
            let filename = path.file_name().unwrap_or_default().to_string_lossy();
            ensure!(
                verify_file(path, release.file.sha1(), Some(release.file.size)).await?,
                "实例已安装另一版本的 Fabric API（{filename}）。请先在模组目录中移除或停用该文件，再安装 {}。",
                release.version_number
            );
            ensure!(
                manifest.supports_loader(loader_version),
                "Fabric API {} 与 Fabric Loader {loader_version} 不兼容",
                release.version_number
            );
        }
        ensure!(
            existing.len() <= 1,
            "实例中有多份 Fabric API，请保留一个文件后重试"
        );
    }
    Ok(!existing.is_empty())
}

async fn save_fabric_api(
    instance: &Path,
    prepared: &PreparedFabricApi,
    loader_version: &str,
) -> Result<()> {
    let lock_path = instance.join(".lcl-fabric-api.lock");
    let _lock = tokio::task::spawn_blocking(move || -> io::Result<_> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(lock_path)?;
        file.lock()?;
        Ok(file)
    })
    .await?
    .context("锁定实例的 Fabric API 安装失败")?;
    let requested = prepared.exact.then_some(&prepared.release);
    let mods = instance.join("mods");
    if installed_fabric_api(&mods, requested, loader_version).await? {
        return Ok(());
    }
    fs::create_dir_all(&mods).await?;
    let file = &prepared.release.file;
    for filename in [
        file.filename.clone(),
        format!("fabric-api-{}.jar", file.sha1()),
    ] {
        let destination = mods.join(filename);
        match publish_new_file(&prepared.staged.0, &destination) {
            Ok(()) => return Ok(()),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                if installed_fabric_api(&mods, requested, loader_version).await? {
                    return Ok(());
                }
            }
            Err(error) => return Err(error).context("保存 Fabric API 文件失败"),
        }
    }
    bail!("保存 Fabric API 文件失败，文件名已被占用")
}

#[derive(Deserialize)]
struct FabricManifest {
    id: String,
    #[serde(default)]
    depends: FabricDependencies,
}

#[derive(Default, Deserialize)]
struct FabricDependencies {
    fabricloader: Option<FabricDependency>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum FabricDependency {
    Range(String),
    Ranges(Vec<String>),
}

impl FabricManifest {
    fn is_fabric_api(&self) -> bool {
        matches!(self.id.as_str(), "fabric-api" | "fabric")
    }

    fn supports_loader(&self, loader: &str) -> bool {
        let matches = |range: &str| {
            range
                .split_ascii_whitespace()
                .all(|term| fabric_loader_term(loader, term))
        };
        match &self.depends.fabricloader {
            None => true,
            Some(FabricDependency::Range(range)) => matches(range),
            Some(FabricDependency::Ranges(ranges)) => ranges.iter().any(|range| matches(range)),
        }
    }
}

fn fabric_loader_term(loader: &str, term: &str) -> bool {
    if term == "*" {
        return true;
    }
    let operator = [">=", "<=", ">", "<", "=", "~", "^"]
        .into_iter()
        .find(|operator| term.starts_with(operator))
        .unwrap_or_default();
    let reference = &term[operator.len()..];
    let Ok(version) = semver::Version::parse(loader) else {
        return matches!(operator, "" | "=" | ">=" | "<=") && loader == reference;
    };
    if let Some(prefix) = reference
        .strip_suffix(['x', 'X', '*'])
        .and_then(|prefix| prefix.strip_suffix('.'))
    {
        let (major, minor) = prefix.split_once('.').unwrap_or((prefix, ""));
        return matches!(operator, "" | "=")
            && major.parse::<u64>() == Ok(version.major)
            && (minor.is_empty() || minor.parse::<u64>() == Ok(version.minor));
    }

    let suffix_index = reference.find(['-', '+']).unwrap_or(reference.len());
    let (core, suffix) = reference.split_at(suffix_index);
    let reference = match core.bytes().filter(|&byte| byte == b'.').count() {
        0 => semver::Version::parse(&format!("{core}.0.0{suffix}")),
        1 => semver::Version::parse(&format!("{core}.0{suffix}")),
        _ => semver::Version::parse(reference),
    };
    let Ok(reference) = reference else {
        return false;
    };
    let precedence = version.cmp_precedence(&reference);
    match operator {
        ">=" => !precedence.is_lt(),
        "<=" => !precedence.is_gt(),
        ">" => precedence.is_gt(),
        "<" => precedence.is_lt(),
        "~" => {
            !precedence.is_lt()
                && version.major == reference.major
                && version.minor == reference.minor
        }
        "^" => !precedence.is_lt() && version.major == reference.major,
        _ => precedence.is_eq(),
    }
}

fn scan_fabric_api(mods: &Path) -> Result<Vec<(PathBuf, FabricManifest)>> {
    let entries = match std::fs::read_dir(mods) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error).context("读取实例模组目录失败"),
    };
    let mut manifests = Vec::new();
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.ends_with(".jar") || name.starts_with('.') {
            continue;
        }
        let path = entry.path();
        let Ok(metadata) = std::fs::metadata(&path) else {
            continue;
        };
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_HIDDEN;

            if metadata.file_attributes() & FILE_ATTRIBUTE_HIDDEN != 0 {
                continue;
            }
        }
        if metadata.is_file()
            && let Ok(manifest) = read_fabric_manifest(&path)
            && manifest.is_fabric_api()
        {
            manifests.push((path, manifest));
        }
    }
    Ok(manifests)
}

fn read_fabric_manifest(path: &Path) -> Result<FabricManifest> {
    let mut archive = zip::ZipArchive::new(std::fs::File::open(path)?)?;
    let entry = archive.by_name("fabric.mod.json")?;
    ensure!(entry.size() <= FABRIC_MANIFEST_LIMIT, "模组元数据过大");
    let mut bytes = Vec::new();
    entry
        .take(FABRIC_MANIFEST_LIMIT + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= FABRIC_MANIFEST_LIMIT,
        "模组元数据过大"
    );
    Ok(serde_json::from_slice(&bytes)?)
}

#[cfg(windows)]
pub(crate) fn publish_new_file(source: &Path, destination: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::MoveFileExW;

    let wide_path = |path: &Path| {
        path.as_os_str()
            .encode_wide()
            .chain([0])
            .collect::<Vec<_>>()
    };
    let parent = destination.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let name = destination.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    let source = wide_path(&std::fs::canonicalize(source)?);
    let destination = wide_path(&std::fs::canonicalize(parent)?.join(name));
    // Source and destination are on the same volume. Zero flags disallow replacement.
    if unsafe { MoveFileExW(source.as_ptr(), destination.as_ptr(), 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(windows))]
pub(crate) fn publish_new_file(source: &Path, destination: &Path) -> io::Result<()> {
    std::fs::hard_link(source, destination)
}

pub async fn launch(
    root: &Path,
    id: &str,
    options: &LaunchOptions,
    credentials: &Credentials,
    mut report: impl FnMut(Progress),
) -> Result<RunningGame> {
    report(Progress { stage: "读取实例配置", done: 1, total: 5 });
    let (instance, description) = installed_instance(root, id).context("请先安装游戏实例")?;
    validate_launch(options, credentials)?;

    let (metadata_path, client_jar) =
        instance_files(&instance).context("找不到实例的游戏文件路径")?;
    let mut metadata = read_metadata(&metadata_path, &description.game_version, None).await?;
    let loader_profile = if description.loader_version.is_some() {
        let path = instance.join(LOADER_PROFILE);
        let bytes = fs::read(path)
            .await
            .context("读取加载器配置失败，请尝试修复实例")?;
        let profile =
            parse_loader_profile(serde_json::from_slice(&bytes)?, &description.game_version)?;
        metadata.arguments.jvm.extend(profile.arguments.jvm);
        metadata.arguments.game.extend(profile.arguments.game);
        metadata.main_class = profile.main_class;
        Some((profile.id, profile.libraries))
    } else {
        None
    };
    report(Progress { stage: "准备 Java", done: 2, total: 5 });
    let java = ensure_java(
        root,
        None,
        &http_client()?,
        &metadata.java_version,
        options,
        &mut report,
    )
    .await?;
    let game = instance;
    let assets = root.join("assets");
    let libraries = root.join("libraries");
    let natives = game.join("natives");
    let mut classpath = Vec::new();
    let mut overridden = HashSet::new();
    if let Some((_, loader_libraries)) = &loader_profile {
        for library in loader_libraries
            .iter()
            .filter(|library| library_active(library))
        {
            if let Some(path) = loader_library_path(&libraries, library)? {
                if overridden.insert(maven_identity(&library.name)?) {
                    classpath.push(path);
                }
            }
        }
    }
    for library in active_libraries(&metadata) {
        if overridden.contains(&maven_identity(&library.name)?) {
            continue;
        }
        if let Some(artifact) = &library.downloads.artifact {
            classpath.push(safe_join(&libraries, &artifact.path)?);
        }
    }
    let launch_jar = match (&loader_profile, description.loader) {
        (Some((profile, _)), LoaderKind::Forge | LoaderKind::NeoForge) => {
            forge_launch_jar(&game, profile)?
        }
        _ => client_jar.clone(),
    };
    classpath.push(launch_jar);
    ensure!(
        classpath.iter().all(|path| path.is_file()),
        "游戏文件缺失，请检查实例是否完整"
    );
    let version = loader_profile
        .as_ref()
        .map(|(id, _)| id)
        .unwrap_or(&metadata.id);
    spawn_game(
        &metadata,
        &description,
        version,
        &java,
        &LaunchPaths {
            logs: game.join("logs"),
            game,
            assets,
            libraries,
            natives,
            client_jar,
            classpath,
        },
        options,
        credentials,
        &mut report,
    )
    .await
}

fn validate_launch(options: &LaunchOptions, credentials: &Credentials) -> Result<()> {
    ensure!(
        credentials.offline
            || (!credentials.access_token.is_empty() && credentials.access_token != "0"),
        "请先登录 Minecraft 正版账号或选择离线账号"
    );
    ensure!(
        (512..=32768).contains(&options.memory_mb),
        "游戏内存应在 512 至 32768 MB 之间"
    );
    Ok(())
}

struct LaunchPaths {
    game: PathBuf,
    assets: PathBuf,
    libraries: PathBuf,
    natives: PathBuf,
    logs: PathBuf,
    client_jar: PathBuf,
    classpath: Vec<PathBuf>,
}

async fn spawn_game(
    metadata: &VersionMetadata,
    instance: &Instance,
    version: &str,
    java: &Path,
    paths: &LaunchPaths,
    options: &LaunchOptions,
    credentials: &Credentials,
    report: &mut impl FnMut(Progress),
) -> Result<RunningGame> {
    report(Progress { stage: "准备游戏文件", done: 3, total: 5 });
    let classpath = env::join_paths(&paths.classpath).context("游戏目录含有不支持的字符")?;
    fs::create_dir_all(&paths.game).await?;
    fs::create_dir_all(&paths.natives).await?;
    fs::create_dir_all(&paths.logs).await?;
    static NEXT_LOG: AtomicU64 = AtomicU64::new(0);
    let started_at = SystemTime::now();
    let timestamp = started_at.duration_since(UNIX_EPOCH)?.as_millis();
    let serial = NEXT_LOG.fetch_add(1, Ordering::Relaxed);
    let log_path = paths.logs.join(format!("lcl-{timestamp}-{}-{serial}.log", std::process::id()));
    let quick_play = std::path::absolute(log_path.with_extension("quickplay.json"))?;
    let game_dir = paths.game.clone();
    let mut warning = tokio::task::spawn_blocking(move || crate::datapacks::sync(&game_dir))
        .await
        .context("同步公共数据包任务中断")
        .and_then(|result| result)
        .err()
        .map(|error| format!("公共数据包同步失败：{error:#}"));

    let legacy_assets = if metadata.minecraft_arguments.is_some() {
        prepare_legacy_assets(&paths.assets, &paths.game, &metadata.asset_index.id).await?
    } else {
        paths.assets.clone()
    };
    let mut substitutions = HashMap::from([
        ("auth_player_name", credentials.username.clone()),
        ("auth_uuid", credentials.uuid.clone()),
        (
            "auth_access_token",
            if credentials.offline {
                "0".into()
            } else {
                credentials.access_token.clone()
            },
        ),
        (
            "auth_xuid",
            if credentials.offline {
                String::new()
            } else {
                credentials.xuid.clone()
            },
        ),
        (
            "clientid",
            if credentials.offline {
                String::new()
            } else {
                credentials.client_id.clone()
            },
        ),
        (
            "user_type",
            if credentials.offline {
                "legacy".into()
            } else {
                "msa".into()
            },
        ),
        ("version_name", version.to_string()),
        ("version_type", metadata.kind.clone()),
        ("game_directory", paths.game.to_string_lossy().into_owned()),
        ("assets_root", paths.assets.to_string_lossy().into_owned()),
        ("game_assets", legacy_assets.to_string_lossy().into_owned()),
        ("user_properties", "{}".into()),
        (
            "auth_session",
            if credentials.offline {
                "-".into()
            } else {
                format!("token:{}:{}", credentials.access_token, credentials.uuid)
            },
        ),
        ("assets_index_name", metadata.asset_index.id.clone()),
        (
            "library_directory",
            paths.libraries.to_string_lossy().into_owned(),
        ),
        (
            "natives_directory",
            paths.natives.to_string_lossy().into_owned(),
        ),
        ("launcher_name", "LightCraftLauncher".to_string()),
        ("launcher_version", env!("CARGO_PKG_VERSION").to_string()),
        ("classpath", classpath.to_string_lossy().into_owned()),
        ("classpath_separator", ";".to_string()),
        ("quickPlayPath", quick_play.to_string_lossy().into_owned()),
    ]);

    let mut command = java_command(java);
    command
        .current_dir(&paths.game)
        .arg(format!("-Xmx{}M", options.memory_mb));
    if metadata.minecraft_arguments.is_some() {
        command
            .arg(format!("-Djava.library.path={}", paths.natives.display()))
            .arg("-cp")
            .arg(&classpath);
    }
    command.args(expand_arguments(&metadata.arguments.jvm, &substitutions)?);
    if options.vanilla_optimized_launch
        && vanilla_agent::supports(instance, metadata.java_version.major_version)
    {
        match vanilla_agent::prepare(&options.data_dir, &paths.client_jar, java).await {
            Ok(agent) => {
                command.arg(vanilla_agent::argument(&agent));
            }
            Err(error) => {
                let detail = format!("原版优化启动未启用：{error:#}");
                if let Some(warning) = &mut warning {
                    warning.push('\n');
                    warning.push_str(&detail);
                } else {
                    warning = Some(detail);
                }
            }
        }
    }
    if let Some(logging) = &metadata.logging {
        let path = safe_join(&paths.assets.join("log_configs"), &logging.client.file.id)?;
        substitutions.insert("path", path.to_string_lossy().into_owned());
        command.arg(expand_argument(&logging.client.argument, &substitutions)?);
    }
    command.arg(&metadata.main_class);
    if let Some(legacy_arguments) = &metadata.minecraft_arguments {
        for argument in legacy_arguments.split_whitespace() {
            command.arg(expand_argument(argument, &substitutions)?);
        }
    }
    command.args(expand_arguments(&metadata.arguments.game, &substitutions)?);

    let game_dir = paths.game.clone();
    let client_jar = paths.client_jar.clone();
    let asset_index = safe_join(
        &paths.assets.join("indexes"),
        &format!("{}.json", metadata.asset_index.id),
    );
    let language_setup = tokio::task::spawn_blocking(move || {
        crate::instance_pack::initialize_language(&game_dir, &asset_index?, &client_jar)
    })
    .await
    .context("初始化游戏语言任务中断")
    .and_then(|result| result);

    let log = OpenOptions::new()
        .create_new(true)
        .append(true)
        .open(&log_path)?;
    if let Some(warning) = &warning {
        let _ = writeln!(&log, "[LCL] {warning}");
    }
    if let Err(error) = language_setup {
        let _ = writeln!(&log, "[LCL] 初始化游戏语言失败：{error:#}");
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::from(log.try_clone()?))
        .stderr(Stdio::from(log));
    report(Progress { stage: "启动 Java 进程", done: 4, total: 5 });
    let child = command.spawn().context("无法启动 Minecraft 的 Java 进程")?;
    Ok(RunningGame {
        child,
        log_path,
        game_dir: paths.game.clone(),
        started_at,
        warning,
        java: java.to_owned(),
    })
}

fn release_parts(id: &str) -> Vec<u32> {
    id.split('.')
        .map(str::parse)
        .collect::<std::result::Result<_, _>>()
        .unwrap_or_default()
}

fn supported_kind(id: &str) -> Option<&'static str> {
    if is_april_fools(id) || snapshot_parts(id).is_some() || is_historical_snapshot(id) {
        return Some("snapshot");
    }
    if is_dotted_version(id) {
        return Some("release");
    }
    legacy_kind(id)
}

fn supports_version_kind(id: &str, kind: &str) -> bool {
    match supported_kind(id) {
        // Mojang tags some older versions with a purely numeric ID as snapshots.
        Some("release") => matches!(kind, "release" | "snapshot"),
        supported => supported == Some(kind),
    }
}

fn is_dotted_version(id: &str) -> bool {
    id.len() <= 40
        && id.bytes().all(|byte| byte.is_ascii_digit() || byte == b'.')
        && release_parts(id).len() >= 2
}

fn is_historical_snapshot(id: &str) -> bool {
    if matches!(
        id.as_bytes(),
        [
            b'0'..=b'9',
            b'0'..=b'9',
            b'w',
            b'0'..=b'9',
            b'0'..=b'9',
            b'a'..=b'z'
        ]
    ) {
        return true;
    }
    if let Some((base, revision)) = id.split_once(" Pre-Release ") {
        return is_dotted_version(base) && revision.parse::<u32>().is_ok();
    }
    let Some((base, suffix)) = id.split_once('-') else {
        return false;
    };
    is_dotted_version(base)
        && suffix
            .strip_prefix("pre")
            .or_else(|| suffix.strip_prefix("rc"))
            .is_some_and(|revision| revision.parse::<u32>().is_ok())
}

fn is_april_fools(id: &str) -> bool {
    matches!(
        id,
        "26w14a"
            | "25w14craftmine"
            | "24w14potato"
            | "23w13a_or_b"
            | "22w13oneblockatatime"
            | "20w14infinite"
            | "3D Shareware v1.34"
            | "1.RV-Pre1"
            | "15w14a"
    )
}

fn legacy_kind(id: &str) -> Option<&'static str> {
    let (kind, suffix) = if let Some(suffix) = id.strip_prefix('b') {
        ("old_beta", suffix)
    } else {
        let suffix = ["a", "c", "inf-", "rd-"]
            .into_iter()
            .find_map(|prefix| id.strip_prefix(prefix))?;
        ("old_alpha", suffix)
    };
    (suffix.len() <= 24
        && suffix.starts_with(|c: char| c.is_ascii_digit())
        && suffix.ends_with(|c: char| c.is_ascii_alphanumeric())
        && suffix
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_')))
    .then_some(kind)
}

fn snapshot_parts(id: &str) -> Option<(&str, u8, u32)> {
    let (base, suffix) = id.split_once('-')?;
    if !matches!(release_parts(base).as_slice(), [major, _, ..] if *major >= 26) {
        return None;
    }
    let (stage, revision) = suffix.split_once('-')?;
    let stage = match stage {
        "snapshot" => 0,
        "pre" => 1,
        "rc" => 2,
        _ => return None,
    };
    Some((base, stage, revision.parse().ok()?))
}

fn http_client() -> Result<Client> {
    Client::builder()
        .https_only(true)
        .user_agent(crate::LAUNCHER_USER_AGENT)
        .connect_timeout(Duration::from_secs(12))
        .timeout(Duration::from_secs(150))
        .build()
        .context("无法初始化网络连接")
}

async fn read_metadata(
    path: &Path,
    id: &str,
    expected_kind: Option<&str>,
) -> Result<VersionMetadata> {
    let data = fs::read(path)
        .await
        .context("无法读取已安装版本，请尝试重新安装")?;
    let metadata: VersionMetadata =
        serde_json::from_slice(&data).context("Minecraft 版本元数据读取失败")?;
    ensure!(
        id == metadata.id
            && supports_version_kind(id, &metadata.kind)
            && expected_kind.is_none_or(|kind| metadata.kind == kind),
        "版本元数据与选择的版本不一致"
    );
    Ok(metadata)
}

pub(crate) fn safe_join(root: &Path, relative: &str) -> Result<PathBuf> {
    let path = Path::new(relative);
    ensure!(
        !relative.is_empty()
            && !relative.contains(':')
            && path
                .components()
                .all(|component| matches!(component, Component::Normal(_))),
        "元数据中存在无效的文件路径"
    );
    Ok(root.join(path))
}

fn active_libraries(metadata: &VersionMetadata) -> impl Iterator<Item = &Library> {
    metadata
        .libraries
        .iter()
        .filter(|library| library_active(library))
}

fn library_active(library: &Library) -> bool {
    // Some Mojang versions list every Windows architecture with the same OS rule.
    let classifier = library.name.split(':').nth(3);
    rules_allow(&library.rules)
        && !matches!(
            classifier,
            Some("natives-windows-x86" | "natives-windows-arm64")
        )
}

fn valid_maven_segment(segment: &str) -> bool {
    !segment.is_empty()
        && !segment.starts_with('.')
        && !segment.ends_with('.')
        && segment
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b".-_+".contains(&byte))
}

struct MavenCoordinate<'a> {
    group: &'a str,
    artifact: &'a str,
    version: &'a str,
    classifier: Option<&'a str>,
    extension: &'a str,
}

impl<'a> MavenCoordinate<'a> {
    fn parse(name: &'a str) -> Result<Self> {
        let (coordinate, extension) = name.split_once('@').unwrap_or((name, "jar"));
        let fields = coordinate.split(':').collect::<Vec<_>>();
        ensure!(
            (3..=4).contains(&fields.len())
                && fields.iter().all(|field| valid_maven_segment(field))
                && fields[0].split('.').all(valid_maven_segment)
                && valid_maven_segment(extension),
            "无效的加载器依赖坐标 {name}"
        );
        Ok(Self {
            group: fields[0],
            artifact: fields[1],
            version: fields[2],
            classifier: fields.get(3).copied(),
            extension,
        })
    }

    fn relative_path(&self) -> String {
        let group = self.group.replace('.', "/");
        let artifact = self.artifact;
        let version = self.version;
        let extension = self.extension;
        let classifier = self
            .classifier
            .map(|value| format!("-{value}"))
            .unwrap_or_default();
        format!("{group}/{artifact}/{version}/{artifact}-{version}{classifier}.{extension}")
    }
}

fn maven_identity(name: &str) -> Result<(&str, &str, Option<&str>, &str)> {
    let coordinates = MavenCoordinate::parse(name)?;
    Ok((
        coordinates.group,
        coordinates.artifact,
        coordinates.classifier,
        coordinates.extension,
    ))
}

fn loader_library_path(libraries: &Path, library: &Library) -> Result<Option<PathBuf>> {
    if let Some(artifact) = &library.downloads.artifact {
        return safe_join(libraries, &artifact.path).map(Some);
    }
    if !library.downloads.classifiers.is_empty() {
        return Ok(None);
    }
    let coordinate = MavenCoordinate::parse(&library.name)?;
    safe_join(libraries, &coordinate.relative_path()).map(Some)
}

fn parse_loader_profile(profile: serde_json::Value, game: &str) -> Result<LoaderProfile> {
    let profile: LoaderProfile = serde_json::from_value(profile).context("读取加载器配置失败")?;
    ensure!(
        profile.inherits_from == game
            && valid_maven_segment(&profile.id)
            && !profile.main_class.is_empty(),
        "加载器配置与 Minecraft {game} 不匹配"
    );
    Ok(profile)
}

fn forge_launch_jar(instance: &Path, profile: &str) -> Result<PathBuf> {
    safe_join(instance, &format!("{profile}.jar"))
}

async fn stage_launch_jar(original: &Path, location: &Path, artifact: &Artifact) -> Result<()> {
    if !verify_file(location, &artifact.sha1, Some(artifact.size)).await? {
        let partial = TemporaryFile::beside(location);
        if fs::hard_link(original, &partial.0).await.is_err() {
            fs::copy(original, &partial.0).await?;
        }
        fs::rename(&partial.0, location).await?;
    }
    Ok(())
}

async fn install_loader_libraries(
    client: &Client,
    libraries: &Path,
    entries: &[Library],
    report: &mut impl FnMut(Progress),
) -> Result<()> {
    let mut explicit = Vec::new();
    let mut maven = Vec::new();
    for library in entries.iter().filter(|library| library_active(library)) {
        let Some(path) = loader_library_path(libraries, library)? else {
            continue;
        };
        if let Some(artifact) = &library.downloads.artifact {
            if artifact.artifact.url.is_empty() {
                verify_generated_library(&path, &artifact.artifact).await?;
            } else {
                explicit.push((path, &artifact.artifact));
            }
        } else if let Some(repository) = &library.url {
            maven.push((path, repository, library));
        } else {
            ensure!(path.is_file(), "加载器未生成依赖 {}", library.name);
        }
    }
    download_batch(
        DownloadSource::Official,
        client,
        explicit,
        "下载加载器依赖",
        report,
    )
    .await?;
    let total = maven.len();
    let downloads = stream::iter(
        maven
            .into_iter()
            .map(|(path, repository, library)| async move {
                let relative = MavenCoordinate::parse(&library.name)?.relative_path();
                let url = Url::parse(&format!("{}/", repository.trim_end_matches('/')))?
                    .join(&relative)?;
                let hash = match library.sha1.as_ref() {
                    Some(hash) => hash.clone(),
                    None => maven_sha1(client, &url).await?,
                };
                fetch_file(client, url.as_str(), &hash, library.size, &path)
                    .await
                    .with_context(|| format!("无法下载加载器依赖 {}", library.name))
            }),
    )
    .buffer_unordered(12);
    tokio::pin!(downloads);
    let mut done = 0;
    while downloads.try_next().await?.is_some() {
        done += 1;
        report(Progress {
            stage: "下载加载器依赖",
            done,
            total,
        });
    }
    Ok(())
}

async fn maven_sha1(client: &Client, artifact: &Url) -> Result<String> {
    let digest = client
        .get(format!("{artifact}.sha1"))
        .send()
        .await?
        .error_for_status()
        .with_context(|| format!("依赖缺少服务端 SHA-1 {artifact}"))?
        .text()
        .await?;
    let hash = digest
        .split_whitespace()
        .next()
        .context("服务端返回空的依赖校验文件")?;
    ensure!(valid_hash(hash), "服务端返回无效的依赖 SHA-1");
    Ok(hash.to_owned())
}

async fn verify_generated_library(path: &Path, artifact: &Artifact) -> Result<()> {
    ensure!(
        verify_file(path, &artifact.sha1, Some(artifact.size)).await?,
        "加载器生成的依赖校验失败 {}",
        path.display()
    );
    Ok(())
}

async fn write_atomic(path: &Path, contents: &[u8]) -> Result<()> {
    let partial = TemporaryFile::beside(path);
    fs::write(&partial.0, contents).await?;
    fs::rename(&partial.0, path).await?;
    Ok(())
}

fn rules_allow(rules: &[Rule]) -> bool {
    rules_allow_with_quick_play(rules, false)
}

fn rules_allow_with_quick_play(rules: &[Rule], quick_play: bool) -> bool {
    if rules.is_empty() {
        return true;
    }
    rules
        .iter()
        .rfind(|rule| {
            rule.features.iter().all(|(feature, enabled)| {
                (quick_play && feature == "has_quick_plays_support") == *enabled
            })
                && rule.os.as_ref().is_none_or(|os| {
                    os.name.as_deref().is_none_or(|name| name == "windows")
                        && os.arch.as_deref().is_none_or(|arch| matches!(arch, "amd64" | "x86_64" | "x64"))
                        // Dioxus WebView2's supported Windows 10/11 hosts both report NT 10.0.
                        && os.version.as_ref().is_none_or(|version| {
                            regex::Regex::new(version).is_ok_and(|pattern| pattern.is_match("10.0"))
                        })
                })
        })
        .is_some_and(|rule| rule.action == "allow")
}

fn expand_arguments(
    template: &[ConditionalArgument],
    substitutions: &HashMap<&str, String>,
) -> Result<Vec<String>> {
    let mut output = Vec::new();
    for argument in template {
        let values = match argument {
            ConditionalArgument::Literal(value) => std::slice::from_ref(value),
            ConditionalArgument::Conditional { rules, value }
                if rules_allow_with_quick_play(rules, substitutions.contains_key("quickPlayPath")) => {
                match value {
                    ArgumentValue::Single(value) => std::slice::from_ref(value),
                    ArgumentValue::Multiple(values) => values,
                }
            }
            ConditionalArgument::Conditional { .. } => continue,
        };
        for value in values {
            output.push(expand_argument(value, substitutions)?);
        }
    }
    Ok(output)
}

fn expand_argument(template: &str, substitutions: &HashMap<&str, String>) -> Result<String> {
    let mut value = String::new();
    let mut rest = template;
    while let Some((prefix, after_open)) = rest.split_once("${") {
        let (key, suffix) = after_open.split_once('}').context("启动参数占位符未闭合")?;
        value.push_str(prefix);
        value.push_str(
            substitutions
                .get(key)
                .with_context(|| format!("未知启动参数 {key}"))?,
        );
        rest = suffix;
    }
    value.push_str(rest);
    Ok(value)
}

async fn prepare_legacy_assets(assets: &Path, game: &Path, index: &str) -> Result<PathBuf> {
    let index_path = safe_join(&assets.join("indexes"), &format!("{index}.json"))?;
    let data: Assets =
        serde_json::from_slice(&fs::read(index_path).await?).context("读取旧版游戏资源索引失败")?;
    let game_assets = if data.virtual_assets {
        safe_join(&assets.join("virtual"), index)?
    } else if data.map_to_resources {
        game.join("resources")
    } else {
        return Ok(assets.to_path_buf());
    };
    let objects = assets.join("objects");
    for (name, asset) in data.objects {
        ensure!(valid_hash(&asset.hash), "旧版资源索引包含无效校验值");
        let source = objects.join(&asset.hash[..2]).join(&asset.hash);
        let destination = safe_join(&game_assets, &name)?;
        if !verify_file(&destination, &asset.hash, Some(asset.size)).await? {
            fs::create_dir_all(destination.parent().context("资源缺少目录")?).await?;
            let partial = TemporaryFile::beside(&destination);
            fs::copy(&source, &partial.0)
                .await
                .with_context(|| format!("无法准备旧版游戏资源 {name}"))?;
            fs::rename(&partial.0, &destination).await?;
        }
    }
    Ok(game_assets)
}

async fn download_assets(
    download_source: DownloadSource,
    client: &Client,
    index: &Path,
    root: &Path,
    report: &mut impl FnMut(Progress),
) -> Result<()> {
    let index: Assets =
        serde_json::from_slice(&fs::read(index).await?).context("读取游戏资源索引失败")?;
    let root = root.join("assets").join("objects");
    let mut seen = HashSet::new();
    let mut assets = Vec::new();
    for asset in index.objects.into_values() {
        let hash = asset.hash;
        ensure!(valid_hash(&hash), "资源索引包含无效校验值");
        if !seen.insert(hash.clone()) {
            continue;
        }
        let prefix = &hash[..2];
        let path = root.join(prefix).join(&hash);
        let url = format!("{ASSET_CDN}/{prefix}/{hash}");
        assets.push((
            path,
            Artifact {
                sha1: hash,
                size: asset.size,
                url,
            },
        ));
    }
    let downloads = assets
        .iter()
        .map(|(path, artifact)| (path.clone(), artifact))
        .collect();
    download_batch(download_source, client, downloads, "下载游戏资源", report).await
}

async fn download_batch(
    download_source: DownloadSource,
    client: &Client,
    files: Vec<(PathBuf, &Artifact)>,
    stage: &'static str,
    report: &mut impl FnMut(Progress),
) -> Result<()> {
    let mut seen = HashSet::new();
    let files = files
        .into_iter()
        .filter(|(path, _)| seen.insert(path.clone()))
        .collect::<Vec<_>>();
    let total = files.len();
    let mut done = 0;
    report(Progress { stage, done, total });
    let work = stream::iter(files.into_iter().map(|(path, artifact)| async move {
        fetch_from_source(
            download_source,
            client,
            &artifact.url,
            &artifact.sha1,
            Some(artifact.size),
            &path,
        )
        .await
        .with_context(|| {
            format!(
                "无法准备 {}",
                path.file_name().unwrap_or_default().to_string_lossy()
            )
        })
    }))
    .buffer_unordered(16);
    tokio::pin!(work);
    while work.try_next().await?.is_some() {
        done += 1;
        if done == total || (done % (total / 100).max(1) == 0) {
            report(Progress { stage, done, total });
        }
    }
    Ok(())
}

fn valid_hash(value: &str) -> bool {
    value.len() == 40 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub(crate) async fn fetch_file(
    client: &Client,
    url: &str,
    hash: &str,
    size: Option<u64>,
    path: &Path,
) -> Result<()> {
    fetch_from_source(DownloadSource::Official, client, url, hash, size, path).await
}

async fn fetch_from_source(
    download_source: DownloadSource,
    client: &Client,
    url: &str,
    hash: &str,
    size: Option<u64>,
    path: &Path,
) -> Result<()> {
    ensure!(valid_hash(hash), "下载元数据缺少有效的 SHA-1");
    if verify_file(path, hash, size).await? {
        return Ok(());
    }
    fs::create_dir_all(path.parent().context("下载文件缺少目录")?).await?;
    for (attempt, url) in download_source.urls(url).cycle().take(3).enumerate() {
        match transfer::<Sha1>(client, url.as_ref(), hash, size, path, |_| {}).await {
            Ok(()) => return Ok(()),
            Err(error) if attempt == 2 => return Err(error),
            _ => tokio::time::sleep(Duration::from_millis(400 * (1 << attempt))).await,
        }
    }
    unreachable!("all download attempts handled")
}

pub(crate) async fn verify_file(path: &Path, hash: &str, size: Option<u64>) -> Result<bool> {
    verify_file_digest::<Sha1>(path, hash, size).await
}

async fn verify_file_digest<D: Digest>(path: &Path, hash: &str, size: Option<u64>) -> Result<bool>
where
    sha1::digest::Output<D>: std::fmt::LowerHex,
{
    let mut cached = match fs::File::open(path).await {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    let actual_size = cached.metadata().await?.len();
    if size.is_some_and(|expected| actual_size != expected) {
        return Ok(false);
    }
    let mut sha = D::new();
    let mut buffer = vec![0; 64 * 1024];
    loop {
        let bytes = cached.read(&mut buffer).await?;
        if bytes == 0 {
            break;
        }
        sha.update(&buffer[..bytes]);
    }
    Ok(format!("{:x}", sha.finalize()).eq_ignore_ascii_case(hash))
}

pub(super) struct TemporaryFile(pub(super) PathBuf);

impl TemporaryFile {
    pub(super) fn beside(path: &Path) -> Self {
        let nonce = TEMP_ID.fetch_add(1, Ordering::Relaxed);
        Self(path.with_extension(format!("{}.{}.part", std::process::id(), nonce)))
    }
}

impl Drop for TemporaryFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

async fn transfer<D: Digest>(
    client: &Client,
    url: &str,
    hash: &str,
    size: Option<u64>,
    path: &Path,
    mut report: impl FnMut(u64),
) -> Result<()>
where
    sha1::digest::Output<D>: std::fmt::LowerHex,
{
    let mut response = client.get(url).send().await?.error_for_status()?;
    let partial = TemporaryFile::beside(path);
    let mut file = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&partial.0)
        .await?;
    let mut sha = D::new();
    let mut received = 0u64;
    while let Some(chunk) = response.chunk().await? {
        received += chunk.len() as u64;
        ensure!(
            size.is_none_or(|expected| received <= expected),
            "下载长度超出清单记录"
        );
        sha.update(&chunk);
        file.write_all(&chunk).await?;
        report(received);
    }
    ensure!(
        size.is_none_or(|expected| received == expected),
        "下载长度与清单不一致"
    );
    ensure!(
        format!("{:x}", sha.finalize()).eq_ignore_ascii_case(hash),
        "下载文件的哈希校验失败"
    );
    file.flush().await?;
    drop(file);
    fs::rename(&partial.0, path).await?;
    Ok(())
}

fn extract_natives(root: &Path, archives: Vec<(PathBuf, Vec<String>)>) -> Result<()> {
    std::fs::create_dir_all(root)?;
    for (archive, excludes) in archives {
        let mut entries = zip::ZipArchive::new(std::fs::File::open(archive)?)?;
        for index in 0..entries.len() {
            let mut entry = entries.by_index(index)?;
            if !entry.is_file()
                || excludes
                    .iter()
                    .any(|prefix| entry.name().starts_with(prefix))
            {
                continue;
            }
            let Some(relative) = entry.enclosed_name() else {
                bail!("原生库压缩包包含无效路径");
            };
            if relative
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("dll"))
            {
                let path = root.join(relative.file_name().context("原生库缺少文件名")?);
                let partial = TemporaryFile::beside(&path);
                let mut file = OpenOptions::new()
                    .create_new(true)
                    .write(true)
                    .open(&partial.0)?;
                io::copy(&mut entry, &mut file)?;
                drop(file);
                std::fs::rename(&partial.0, path)?;
            }
        }
    }
    Ok(())
}

pub(crate) use mcjre::McjreRelease;

pub(crate) async fn mcjre_catalog(data: &Path, allow_beta: bool) -> Result<Vec<McjreRelease>> {
    mcjre::catalog(data, &http_client()?, allow_beta).await
}

pub(crate) fn refresh_mcjre_installation(data: &Path, release: &mut McjreRelease) {
    mcjre::refresh_installed(data, release);
}

pub(crate) fn uses_mcjre_runtime(data: &Path, major: u32, java: &Path) -> bool {
    mcjre::uses_runtime(data, major, java)
}

pub(crate) async fn mcjre_agent_update(data: &Path) -> Result<Option<(String, String)>> {
    let Some(installed) = vanilla_agent::installed_version(data) else {
        return Ok(None);
    };
    let available = vanilla_agent::available_version().await?;
    Ok(available
        .filter(|version| semver::Version::parse(version).ok().zip(semver::Version::parse(&installed).ok()).is_some_and(|(available, installed)| available > installed))
        .map(|available| (installed, available)))
}

pub(crate) async fn install_mcjre_agent(data: &Path, version: &str) -> Result<()> {
    vanilla_agent::install_version(data, version).await
}

pub(crate) async fn download_mcjre(
    data: &Path,
    release: &McjreRelease,
    mut report: impl FnMut(Progress),
) -> Result<PathBuf> {
    let major = release.major;
    mcjre::install(
        data,
        &http_client()?,
        major,
        release.beta,
        Some(&release.fingerprint),
        &mut report,
    )
    .await?
    .with_context(|| format!("MCJRE 没有提供 Windows x64 的 Java {major}"))
}

async fn ensure_java(
    root: &Path,
    external_root: Option<&Path>,
    client: &Client,
    required: &JavaVersion,
    options: &LaunchOptions,
    report: &mut impl FnMut(Progress),
) -> Result<PathBuf> {
    let configured = options.java_path.trim().trim_matches('"');
    if !configured.is_empty() {
        let path = PathBuf::from(configured);
        let path = if path.is_dir() {
            path.join("bin").join("java.exe")
        } else {
            path
        };
        let path = std::fs::canonicalize(&path).context("找不到设置中的 Java 路径")?;
        ensure!(
            matches_java(&path, required.major_version).await,
            "需要 64 位 Java {}，请检查设置中的 Java 路径",
            required.major_version
        );
        return Ok(path);
    }

    let optimized_error = match mcjre::ensure(
        &options.data_dir,
        client,
        required.major_version,
        options.mcjre_beta,
        report,
    )
    .await
    {
        Ok(Some(java)) => return Ok(java),
        Ok(None) => None,
        Err(error) => Some(error),
    };
    if let Some(external_root) = external_root
        && let Some(java) = external_game::external_java(external_root, required).await?
    {
        return Ok(java);
    }
    let result = ensure_standard_java(root, client, required, options.download_source, report).await;
    match optimized_error {
        Some(error) => result.with_context(|| format!("优化版 Java 不可用：{error:#}")),
        None => result,
    }
}

async fn ensure_standard_java(
    root: &Path,
    client: &Client,
    required: &JavaVersion,
    download_source: DownloadSource,
    report: &mut impl FnMut(Progress),
) -> Result<PathBuf> {
    let component = safe_join(&root.join("runtime"), &required.component)?;
    let available = std::fs::read_dir(&component)
        .into_iter()
        .flatten()
        .filter_map(Result::ok);
    for entry in available {
        let candidate = entry.path().join("bin").join("java.exe");
        if entry.path().join(INSTALL_MARKER).is_file()
            && candidate.is_file()
            && matches_java(&candidate, required.major_version).await
        {
            return Ok(candidate);
        }
    }

    let java_home =
        env::var_os("JAVA_HOME").map(|home| PathBuf::from(home).join("bin").join("java.exe"));
    let java_path = env::var_os("PATH")
        .into_iter()
        .flat_map(|path| env::split_paths(&path).collect::<Vec<_>>())
        .map(|dir| dir.join("java.exe"));
    for candidate in java_home.into_iter().chain(java_path) {
        if candidate.is_file() && matches_java(&candidate, required.major_version).await {
            return Ok(candidate);
        }
    }

    report(Progress {
        stage: "下载 Java",
        done: 0,
        total: 1,
    });
    let index: HashMap<String, HashMap<String, Vec<RuntimeRelease>>> = download_source
        .json(client, RUNTIME_INDEX)
        .await
        .context("读取 Mojang Java 运行时清单失败")?;
    let release = index
        .get(WINDOWS_X64)
        .and_then(|platform| platform.get(&required.component))
        .and_then(|releases| releases.first())
        .with_context(|| {
            format!(
                "找不到 Java {}，请在设置中指定 Java 路径",
                required.major_version
            )
        })?;

    let runtime = safe_join(&component, &release.version.name)?;
    let manifest_path = runtime.join(".manifest.json");
    let manifest = &release.manifest;
    fetch_file(
        client,
        &manifest.url,
        &manifest.sha1,
        Some(manifest.size),
        &manifest_path,
    )
    .await
    .context("下载 Java 运行时清单失败")?;
    let manifest: RuntimeManifest = serde_json::from_slice(&fs::read(manifest_path).await?)
        .context("解析 Java 运行时清单失败")?;
    let mut files = Vec::new();
    for (name, entry) in &manifest.files {
        let path = safe_join(&runtime, name)?;
        match entry {
            RuntimeFile::Directory => fs::create_dir_all(path).await?,
            RuntimeFile::File { downloads } => files.push((path, &downloads.raw)),
            RuntimeFile::Link => bail!("Java 运行时包含不支持的符号链接"),
        }
    }
    download_batch(download_source, client, files, "下载 Java", report).await?;
    let java = runtime.join("bin").join("java.exe");
    ensure!(
        matches_java(&java, required.major_version).await,
        "下载的 Java 运行时无法启动"
    );
    fs::write(runtime.join(INSTALL_MARKER), b"ok").await?;
    Ok(java)
}

pub(crate) fn java_command(path: &Path) -> Command {
    let mut command = Command::new(path);
    #[cfg(windows)]
    command.creation_flags(0x08000000); // CREATE_NO_WINDOW
    command
}

async fn matches_java(path: &Path, major: u32) -> bool {
    crate::java_discovery::probe_java(path)
        .await
        .is_some_and(|(actual, _)| actual == major)
}

#[cfg(test)]
mod instance_layout_tests {
    use super::*;

    #[test]
    fn admits_historical_official_versions_without_changing_loader_inference() {
        for (id, kind) in [
            ("1.12.2", "release"),
            ("1.7.1", "snapshot"),
            ("20w28a", "snapshot"),
            ("1.16.5-rc1", "snapshot"),
            ("1.14.2 Pre-Release 4", "snapshot"),
            ("25w14craftmine", "snapshot"),
            ("a1.2.6", "old_alpha"),
            ("b1.7.3", "old_beta"),
        ] {
            assert!(supports_version_kind(id, kind), "{id} ({kind})");
            assert_eq!(
                Instance::from_directory_name(id).unwrap().loader,
                LoaderKind::Vanilla
            );
        }
        assert!(!supports_version_kind("20w28a", "release"));
        assert!(!supports_version_kind("1.12.2", "old_alpha"));
        assert!(Instance::from_directory_name("my-world").is_none());
        assert!(Instance::from_directory_name("../1.12.2").is_none());
        let instance = Instance::from_directory_name("1.12.2-forge-14.23.5.2860").unwrap();
        assert_eq!(instance.loader, LoaderKind::Forge);
        assert_eq!(instance.game_version, "1.12.2");
    }

    #[test]
    fn validates_selected_manifest_kind_and_defaults_legacy_java() -> Result<()> {
        tokio::runtime::Builder::new_current_thread()
            .build()?
            .block_on(async {
                let staging = InstanceStaging::create(&env::temp_dir()).await?;
                let path = staging.0.join("1.7.1.json");
                let fixture = serde_json::json!({
                    "id": "1.7.1", "type": "snapshot", "mainClass": "example.Main",
                    "minecraftArguments": "${auth_player_name}", "libraries": [],
                    "assetIndex": { "id": "legacy", "sha1": "", "size": 1, "url": "" },
                    "downloads": { "client": { "sha1": "", "size": 1, "url": "" } }
                });
                fs::write(&path, serde_json::to_vec(&fixture)?).await?;
                let metadata = read_metadata(&path, "1.7.1", Some("snapshot")).await?;
                assert_eq!(metadata.java_version.component, "jre-legacy");
                assert_eq!(metadata.java_version.major_version, 8);
                assert!(
                    read_metadata(&path, "1.7.1", Some("release"))
                        .await
                        .is_err()
                );
                assert!(read_metadata(&path, "1.7.2", None).await.is_err());
                Ok(())
            })
    }

    #[test]
    fn reads_named_instances_and_legacy_layouts() -> Result<()> {
        tokio::runtime::Builder::new_current_thread()
            .build()?
            .block_on(async {
                let root = InstanceStaging::create(&env::temp_dir()).await?;
                let versions = versions_dir(&root.0);
                fs::create_dir(&versions).await?;

                let mut instance = Instance::new("26.3", LoaderKind::Fabric, Some("0.20.1"))?;
                let legacy_directory = versions.join(instance.directory_name());
                fs::create_dir(&legacy_directory).await?;
                fs::write(legacy_directory.join(INSTALL_MARKER), b"26.3").await?;
                assert_eq!(
                    describe_instance(&root.0, &instance.id),
                    Some(instance.clone())
                );
                assert_eq!(
                    instance_files(&legacy_directory),
                    Some(installation_files(&legacy_directory, None))
                );

                let name = "方块收藏";
                let named_directory = versions.join(name);
                fs::create_dir(&named_directory).await?;
                instance.id = name.to_owned();
                instance.name = Some(name.to_owned());
                instance.modpack_id = Some(modpack_instance_id("project", "release")?);
                write_instance_marker(&named_directory, &instance)?;
                assert_eq!(describe_instance(&root.0, name), Some(instance.clone()));
                assert_eq!(
                    instance_files(&named_directory),
                    Some((
                        named_directory.join("方块收藏.json"),
                        named_directory.join("方块收藏.jar")
                    ))
                );
                assert_eq!(
                    installed_modpack(&root.0, instance.modpack_id.as_deref().unwrap()),
                    Some(instance)
                );
                Ok(())
            })
    }

    #[test]
    fn allocates_modpack_names_without_replacing_instances_or_payload() -> Result<()> {
        tokio::runtime::Builder::new_current_thread()
            .build()?
            .block_on(async {
                let root = InstanceStaging::create(&env::temp_dir()).await?;
                let staging = InstanceStaging::create(&root.0).await?;
                let name = default_modpack_name("方块:收藏");
                assert_eq!(name, "方块_收藏");
                assert!(validate_instance_name("LPT1.example").is_err());
                assert!(validate_instance_name("../other").is_err());
                fs::create_dir(root.0.join(&name)).await?;
                fs::write(staging.0.join(format!("{name} (2).json")), "config").await?;
                assert_eq!(
                    modpack_destination(&root.0, &staging.0, &name).await?,
                    "方块_收藏 (3)"
                );
                Ok(())
            })
    }
}
