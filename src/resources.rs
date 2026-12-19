use std::{
    fs::OpenOptions,
    io::{ErrorKind, Read},
    path::{Path, PathBuf},
    sync::{
        OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, SystemTime},
};

use anyhow::{Context, Result, anyhow, bail, ensure};
use reqwest::{Client, Url};
use serde::{Deserialize, de::DeserializeOwned};
use sha1::{Digest, Sha1};
use tokio::{
    fs,
    io::{AsyncReadExt, AsyncWriteExt, BufWriter},
    sync::Mutex,
};

mod dependencies;
pub(crate) use dependencies::ReleaseDependency;
mod localization;

pub use dependencies::{ProjectDependency, project_dependencies};

const CACHE_TTL: Duration = Duration::from_secs(30 * 60);
const CACHE_FILE_LIMIT: usize = 8 * 1024 * 1024;
const CACHE_TOTAL_LIMIT: u64 = 64 * 1024 * 1024;
const CACHE_ENTRY_LIMIT: usize = 128;
const API_RESPONSE_LIMIT: usize = 32 * 1024 * 1024;
const DOWNLOAD_BUFFER_SIZE: usize = 256 * 1024;
const FABRIC_API_VERSIONS: &str = "https://api.modrinth.com/v2/project/P7dR8mSH/version";
const HASH_LEN: usize = 20;
pub(crate) const DATA_PACK_DIRECTORY: &str = "datapacks";
static CACHE_WRITE: Mutex<()> = Mutex::const_new(());
static CACHE_TEMP_ID: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResourceKind {
    Game,
    Mod,
    Modpack,
    DataPack,
    ResourcePack,
    Shader,
}

impl ResourceKind {
    pub const ALL: [Self; 6] = [
        Self::Game,
        Self::Mod,
        Self::Modpack,
        Self::DataPack,
        Self::ResourcePack,
        Self::Shader,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Game => "游戏",
            Self::Mod => "模组",
            Self::Modpack => "整合包",
            Self::DataPack => "数据包",
            Self::ResourcePack => "资源包",
            Self::Shader => "光影",
        }
    }

    fn facet(self) -> &'static str {
        match self {
            Self::Game => "",
            Self::Mod => "project_type:mod",
            Self::Modpack => "project_type:modpack",
            Self::DataPack => "project_type:datapack",
            Self::ResourcePack => "project_type:resourcepack",
            Self::Shader => "project_type:shader",
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Project {
    #[serde(rename = "project_id")]
    pub id: String,
    pub title: String,
    pub description: String,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub icon_url: Option<String>,
    #[serde(default)]
    pub categories: Vec<String>,
    #[serde(default)]
    pub display_categories: Vec<String>,
    #[serde(default)]
    pub versions: Vec<String>,
    pub downloads: Option<u64>,
    #[serde(rename = "date_modified")]
    pub updated_at: Option<String>,
}

impl Project {
    pub fn localized_title(&self) -> Option<&'static str> {
        localization::title(&self.id).filter(|&title| title != self.title)
    }

    pub fn cdn_icon_url(&self) -> Option<String> {
        cdn_image_url(self.icon_url.as_deref()?)
    }
}

fn cdn_image_url(value: &str) -> Option<String> {
    let url = Url::parse(value).ok()?;
    (url.scheme() == "https"
        && url.host_str() == Some("cdn.modrinth.com")
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none())
    .then(|| url.into())
}

pub async fn fetch_project_icon(url: Option<String>) -> Option<Vec<u8>> {
    let url = cdn_image_url(url.as_deref()?)?;
    let mut response = client()
        .ok()?
        .get(url)
        .timeout(Duration::from_secs(4))
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?;
    cdn_image_url(response.url().as_str())?;

    let limit = crate::mod_index::MAX_ICON_BYTES;
    if response
        .content_length()
        .is_some_and(|length| length > limit as u64)
    {
        return None;
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if chunk.len() > limit - bytes.len() {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    Some(bytes)
}

pub fn validated_external_url(value: &str) -> Option<String> {
    let url = Url::parse(value).ok()?;
    (matches!(url.scheme(), "https" | "http")
        && url.host_str().is_some()
        && url.username().is_empty()
        && url.password().is_none())
    .then(|| url.into())
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct ProjectDetails {
    pub client_side: Option<String>,
    pub server_side: Option<String>,
    #[serde(rename = "followers")]
    pub follows: Option<u64>,
    #[serde(default)]
    pub game_versions: Vec<String>,
    #[serde(default)]
    pub loaders: Vec<String>,
    pub published: Option<String>,
    pub updated: Option<String>,
    pub license: Option<ProjectLicense>,
    issues_url: Option<String>,
    source_url: Option<String>,
    wiki_url: Option<String>,
    discord_url: Option<String>,
    donation_urls: Option<Vec<ProjectDonation>>,
}

impl ProjectDetails {
    pub fn links(&self) -> impl Iterator<Item = (&'static str, String)> {
        [
            ("问题追踪", self.issues_url.as_deref()),
            ("源代码", self.source_url.as_deref()),
            ("文档", self.wiki_url.as_deref()),
            ("Discord", self.discord_url.as_deref()),
        ]
        .into_iter()
        .chain(
            self.donation_urls
                .iter()
                .flatten()
                .map(|donation| ("赞助", Some(donation.url.as_str()))),
        )
        .filter_map(|(label, url)| Some((label, validated_external_url(url?)?)))
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct ProjectLicense {
    pub id: String,
    #[serde(default)]
    pub name: String,
    pub url: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct ProjectDonation {
    url: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct ProjectMember {
    pub user: ProjectMemberUser,
    pub role: String,
}

impl ProjectMember {
    pub fn profile_url(&self) -> Option<String> {
        let mut url = Url::parse("https://modrinth.com/user/").ok()?;
        let username = &self.user.username;
        if username.is_empty()
            || !username
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        {
            return None;
        }
        url.path_segments_mut().ok()?.pop_if_empty().push(username);
        Some(url.into())
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct ProjectMemberUser {
    pub username: String,
    pub name: Option<String>,
    avatar_url: Option<String>,
}

impl ProjectMemberUser {
    pub fn cdn_avatar_url(&self) -> Option<String> {
        let value = self.avatar_url.as_deref()?;
        if let Some(url) = cdn_image_url(value) {
            return Some(url);
        }
        let url = Url::parse(value).ok()?;
        (url.scheme() == "https"
            && matches!(
                url.host_str(),
                Some("avatars.githubusercontent.com" | "avatars3.githubusercontent.com")
            )
            && url.username().is_empty()
            && url.password().is_none()
            && url.port().is_none())
        .then(|| url.into())
    }
}

#[derive(Deserialize)]
struct Hits {
    hits: Vec<Project>,
    total_hits: usize,
}

#[derive(Clone)]
pub struct Projects {
    pub items: Vec<Project>,
    pub total: usize,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Release {
    pub id: String,
    pub project_id: Option<String>,
    #[serde(default)]
    pub name: String,
    pub version_number: String,
    pub game_versions: Vec<String>,
    pub loaders: Vec<String>,
    pub files: Vec<ResourceFile>,
    #[serde(default)]
    pub dependencies: Vec<ReleaseDependency>,
    pub date_published: Option<String>,
    pub downloads: Option<u64>,
    #[serde(default)]
    pub version_type: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FabricApiRelease {
    pub id: String,
    pub version_number: String,
    pub version_type: String,
    pub file: ResourceFile,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct ResourceFile {
    pub url: String,
    pub filename: String,
    pub primary: bool,
    pub size: u64,
    hashes: Hashes,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct Hashes {
    sha1: String,
}

pub const PAGE_SIZE: usize = 20;

pub(crate) fn client() -> Result<&'static Client> {
    static CLIENT: OnceLock<Result<Client, reqwest::Error>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            Client::builder()
                .https_only(true)
                .connect_timeout(Duration::from_secs(12))
                .timeout(Duration::from_secs(180))
                .user_agent(concat!(
                    "LightCraftLauncher/",
                    env!("LCL_VERSION_ID"),
                    " (Minecraft launcher)"
                ))
                .build()
        })
        .as_ref()
        .map_err(|error| anyhow!("初始化 Modrinth 请求失败：{error}"))
}

pub async fn search(
    root: &Path,
    kind: ResourceKind,
    query: &str,
    page: usize,
    refresh: bool,
) -> Result<Projects> {
    let offset = page.checked_mul(PAGE_SIZE).context("Modrinth 页码过大")?;
    let query = query.trim();
    let facet = vec![kind.facet().to_owned()];
    let candidates = localization::matching_ids(kind, query);
    if candidates.is_empty() {
        let payload = search_hits(root, query, &[facet], PAGE_SIZE, offset, refresh).await?;
        return Ok(Projects {
            items: payload.hits,
            total: payload.total_hits,
        });
    }

    let localized_facets = vec![
        facet.clone(),
        candidates
            .iter()
            .map(|id| format!("project_id:{id}"))
            .collect(),
    ];
    let mut remote_facets = vec![facet];
    remote_facets.extend(
        candidates
            .iter()
            .map(|id| vec![format!("project_id!={id}")]),
    );
    // Fetch the exact project IDs through search so Modrinth applies its own resource type filter.
    let localized = search_hits(root, "", &localized_facets, candidates.len(), 0, refresh);
    // The remote offset on page one is known before the localized results arrive.
    let (localized, first_page) = if offset == 0 {
        let (localized, remote) = tokio::try_join!(
            localized,
            search_hits(root, query, &remote_facets, PAGE_SIZE, 0, refresh),
        )?;
        (localized, Some(remote))
    } else {
        (localized.await?, None)
    };
    let mut localized_by_id: std::collections::HashMap<_, _> = localized
        .hits
        .into_iter()
        .map(|project| (project.id.clone(), project))
        .collect();
    let localized: Vec<_> = candidates
        .into_iter()
        .filter_map(|id| localized_by_id.remove(id))
        .collect();

    let localized_count = localized.len();
    let mut items: Vec<_> = localized.into_iter().skip(offset).take(PAGE_SIZE).collect();
    let remote = match first_page {
        Some(remote) => remote,
        None => {
            // A full local page still needs the remote match count for the pagination controls.
            let remote_limit = (PAGE_SIZE - items.len()).max(1);
            let remote_offset = offset.saturating_sub(localized_count);
            search_hits(
                root,
                query,
                &remote_facets,
                remote_limit,
                remote_offset,
                refresh,
            )
            .await?
        }
    };
    items.extend(remote.hits.into_iter().take(PAGE_SIZE - items.len()));
    Ok(Projects {
        items,
        total: localized_count.saturating_add(remote.total_hits),
    })
}

async fn search_hits(
    root: &Path,
    query: &str,
    facets: &[Vec<String>],
    limit: usize,
    offset: usize,
    refresh: bool,
) -> Result<Hits> {
    let facets = serde_json::to_string(facets)?;
    let mut url = Url::parse("https://api.modrinth.com/v2/search")?;
    url.query_pairs_mut()
        .append_pair("query", query)
        .append_pair("facets", &facets)
        .append_pair("limit", &limit.to_string())
        .append_pair("offset", &offset.to_string());
    cached_metadata(root, url, refresh)
        .await
        .context("读取 Modrinth 搜索结果失败")
}

fn project_api_url(project: &Project, suffix: &str) -> Result<Url> {
    ensure!(valid_project_id(&project.id), "Modrinth 项目 ID 无效");
    Ok(Url::parse(&format!(
        "https://api.modrinth.com/v2/project/{}{suffix}",
        project.id
    ))?)
}

fn valid_project_id(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_alphanumeric())
}

pub fn project_permalink(kind: ResourceKind, project: &Project) -> Option<String> {
    let slug = kind.facet().strip_prefix("project_type:")?;
    valid_project_id(&project.id).then(|| format!("https://modrinth.com/{slug}/{}", project.id))
}

pub fn mcmod_url(kind: ResourceKind, project: &Project) -> Option<String> {
    let entry = localization::mcmod_entry(kind, &project.id)?;
    Some(format!("https://www.mcmod.cn/class/{entry}.html"))
}

pub async fn project_details(
    root: &Path,
    project: &Project,
    refresh: bool,
) -> Result<ProjectDetails> {
    let mut details: ProjectDetails = cached_metadata(root, project_api_url(project, "")?, refresh)
        .await
        .context("读取 Modrinth 项目详情失败")?;
    if let Some(license) = &mut details.license {
        license.url = license.url.as_deref().and_then(validated_external_url);
    }
    Ok(details)
}

pub async fn project_members(
    root: &Path,
    project: &Project,
    refresh: bool,
) -> Result<Vec<ProjectMember>> {
    cached_metadata(root, project_api_url(project, "/members")?, refresh)
        .await
        .context("读取 Modrinth 项目成员失败")
}

pub async fn releases(root: &Path, project: &Project, refresh: bool) -> Result<Vec<Release>> {
    cached_metadata(root, project_api_url(project, "/version")?, refresh)
        .await
        .context("解析 Modrinth 文件列表失败")
}

pub(crate) async fn installed_mod_release(cache: &Path, sha1: &str) -> Result<Release> {
    ensure!(
        sha1.len() == 40 && sha1.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "已安装模组的校验值无效"
    );
    let url = Url::parse(&format!(
        "https://api.modrinth.com/v2/version_file/{sha1}?algorithm=sha1"
    ))?;
    let release: Release = cached_metadata(cache, url, false)
        .await
        .context("无法通过文件校验值在 Modrinth 确认已安装模组")?;
    ensure!(
        release
            .files
            .iter()
            .any(|file| file.sha1().eq_ignore_ascii_case(sha1)),
        "Modrinth 返回的版本与已安装文件不匹配"
    );
    Ok(release)
}

pub(crate) async fn compatible_mod_releases(
    cache: &Path,
    project_id: &str,
    game: &str,
    loader: &str,
) -> Result<Vec<Release>> {
    ensure!(valid_project_id(project_id), "Modrinth 项目 ID 无效");
    let mut url = Url::parse(&format!(
        "https://api.modrinth.com/v2/project/{project_id}/version"
    ))?;
    url.query_pairs_mut()
        .append_pair("game_versions", &serde_json::to_string(&[game])?)
        .append_pair("loaders", &serde_json::to_string(&[loader])?);
    let mut releases: Vec<Release> = cached_metadata(cache, url, false)
        .await
        .context("读取 Modrinth 兼容模组版本失败")?;
    releases.retain(|release| {
        release.project_id.as_deref() == Some(project_id)
            && release.game_versions.iter().any(|version| version == game)
            && release.loaders.iter().any(|kind| kind == loader)
    });
    releases.sort_by(|left, right| right.date_published.cmp(&left.date_published));
    Ok(releases)
}

pub async fn fabric_api_releases(root: &Path, game_version: &str) -> Result<Vec<FabricApiRelease>> {
    let mut url = Url::parse(FABRIC_API_VERSIONS)?;
    url.query_pairs_mut()
        .append_pair("game_versions", &serde_json::to_string(&[game_version])?)
        .append_pair("loaders", r#"["fabric"]"#);
    let releases: Vec<Release> = cached_metadata(root, url, false)
        .await
        .context("读取 Fabric API 版本列表失败")?;
    Ok(releases
        .into_iter()
        .filter_map(|release| {
            if !release
                .game_versions
                .iter()
                .any(|game| game == game_version)
                || !release.loaders.iter().any(|loader| loader == "fabric")
                || !matches!(release.version_type.as_str(), "release" | "beta" | "alpha")
            {
                return None;
            }
            let file = release.files.into_iter().find(|file| {
                file.primary
                    && file.filename.ends_with(".jar")
                    && !file.filename.starts_with('.')
                    && file.size > 0
                    && file.validated_url().is_ok()
            })?;
            Some(FabricApiRelease {
                id: release.id,
                version_number: release.version_number,
                version_type: release.version_type,
                file,
            })
        })
        .collect())
}

async fn cached_metadata<T: DeserializeOwned>(cache: &Path, url: Url, refresh: bool) -> Result<T> {
    let directory = cache.join("modrinth-v1");
    let key = format!("{:x}", Sha1::digest(url.as_str().as_bytes()));
    let path = directory.join(format!("{key}.cache"));
    let fallback = if refresh {
        None
    } else {
        match read_cache(&path).await {
            Some((data, true)) => return Ok(data),
            Some((data, false)) => Some(data),
            None => None,
        }
    };
    match request_metadata(url).await {
        Ok((data, bytes)) => {
            if bytes.len() <= CACHE_FILE_LIMIT {
                let _ = write_cache(&directory, &path, &bytes).await;
            }
            Ok(data)
        }
        Err(error) => fallback.ok_or(error),
    }
}

async fn read_cache<T: DeserializeOwned>(path: &Path) -> Option<(T, bool)> {
    let file = fs::File::open(path).await.ok()?;
    let metadata = file.metadata().await.ok()?;
    let maximum = (CACHE_FILE_LIMIT + HASH_LEN) as u64;
    if metadata.len() > maximum {
        return None;
    }
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(maximum + 1).read_to_end(&mut bytes).await.ok()?;
    if bytes.len() > maximum as usize {
        return None;
    }
    let (hash, payload) = bytes.split_at_checked(HASH_LEN)?;
    if &Sha1::digest(payload)[..] != hash {
        return None;
    }
    let data = serde_json::from_slice(payload).ok()?;
    let fresh = metadata
        .modified()
        .ok()
        .and_then(|modified| SystemTime::now().duration_since(modified).ok())
        .is_some_and(|age| age < CACHE_TTL);
    Some((data, fresh))
}

async fn request_metadata<T: DeserializeOwned>(url: Url) -> Result<(T, Vec<u8>)> {
    let mut response = client()?
        .get(url)
        .timeout(Duration::from_secs(20))
        .send()
        .await
        .context("无法连接 Modrinth")?
        .error_for_status()
        .context("Modrinth 请求失败")?;
    ensure!(
        response
            .content_length()
            .is_none_or(|length| length <= API_RESPONSE_LIMIT as u64),
        "Modrinth 响应过大"
    );
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(
            chunk.len() <= API_RESPONSE_LIMIT - bytes.len(),
            "Modrinth 响应过大"
        );
        bytes.extend_from_slice(&chunk);
    }
    let data = serde_json::from_slice(&bytes).context("解析 Modrinth 响应失败")?;
    Ok((data, bytes))
}

async fn write_cache(directory: &Path, path: &Path, bytes: &[u8]) -> Result<()> {
    let _write_guard = CACHE_WRITE.lock().await;
    fs::create_dir_all(directory).await?;
    let nonce = CACHE_TEMP_ID.fetch_add(1, Ordering::Relaxed);
    let part = path.with_extension(format!("{}.{}.part", std::process::id(), nonce));
    let result = async {
        let mut file = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&part)
            .await?;
        file.write_all(&Sha1::digest(bytes)).await?;
        file.write_all(bytes).await?;
        file.flush().await?;
        drop(file);
        fs::rename(&part, path).await?;
        prune_cache(directory).await
    }
    .await;
    if result.is_err() {
        let _ = fs::remove_file(&part).await;
    }
    result
}

async fn prune_cache(directory: &Path) -> Result<()> {
    let mut entries = fs::read_dir(directory).await?;
    let mut caches = Vec::new();
    while let Some(entry) = entries.next_entry().await? {
        let name = entry.file_name();
        let digest = name.to_str().and_then(|name| name.strip_suffix(".cache"));
        if !digest.is_some_and(|digest| {
            digest.len() == 40 && digest.bytes().all(|b| b.is_ascii_hexdigit())
        }) {
            continue;
        }
        if let Ok(metadata) = entry.metadata().await {
            if metadata.is_file() {
                let modified = metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                caches.push((modified, entry.path(), metadata.len()));
            }
        }
    }
    caches.sort_unstable_by_key(|(modified, _, _)| std::cmp::Reverse(*modified));
    let mut total = 0;
    let mut retained = 0;
    for (_, path, len) in caches {
        if retained < CACHE_ENTRY_LIMIT && len <= CACHE_TOTAL_LIMIT - total {
            total += len;
            retained += 1;
        } else {
            let _ = fs::remove_file(path).await;
        }
    }
    Ok(())
}

impl ResourceFile {
    pub(crate) fn is_modpack_archive(&self) -> bool {
        Path::new(&self.filename)
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("mrpack"))
    }

    pub(crate) fn sha1(&self) -> &str {
        &self.hashes.sha1
    }

    pub(crate) fn validated_url(&self) -> Result<Url> {
        ensure!(
            !self.filename.is_empty()
                && !self.filename.ends_with([' ', '.'])
                && !self
                    .filename
                    .chars()
                    .any(|c| c.is_control() || "/\\:*?\"<>|".contains(c)),
            "Modrinth 返回了无效文件名"
        );
        let reserved = self
            .filename
            .split('.')
            .next()
            .unwrap_or_default()
            .to_ascii_uppercase();
        ensure!(
            !matches!(reserved.as_str(), "CON" | "PRN" | "AUX" | "NUL")
                && !(reserved.len() == 4
                    && (reserved.starts_with("COM") || reserved.starts_with("LPT"))
                    && reserved.as_bytes()[3].is_ascii_digit()),
            "Modrinth 返回了保留文件名"
        );
        let url = Url::parse(&self.url).context("Modrinth 返回了无效下载地址")?;
        ensure!(
            url.scheme() == "https"
                && url.host_str() == Some("cdn.modrinth.com")
                && url.username().is_empty()
                && url.password().is_none()
                && url.port().is_none(),
            "Modrinth 返回了无效下载地址"
        );
        ensure!(
            self.sha1().len() == 40 && self.sha1().bytes().all(|byte| byte.is_ascii_hexdigit()),
            "Modrinth 返回了无效文件校验值"
        );
        Ok(url)
    }
}

pub(crate) async fn download_modpack_archive(
    cache: &Path,
    file: &ResourceFile,
    progress: impl FnMut(u64, u64),
) -> Result<PathBuf> {
    file.validated_url()?;
    let directory = cache
        .join("modpacks")
        .join(file.sha1().to_ascii_lowercase());
    download_to(&directory, file, None, progress).await
}

pub async fn install(
    directory: &Path,
    kind: ResourceKind,
    file: &ResourceFile,
    progress: impl FnMut(u64, u64),
) -> Result<PathBuf> {
    download_to(directory, file, Some(kind), progress).await
}

async fn download_to(
    directory: &Path,
    file: &ResourceFile,
    install: Option<ResourceKind>,
    mut progress: impl FnMut(u64, u64),
) -> Result<PathBuf> {
    let url = file.validated_url()?;
    fs::create_dir_all(directory).await?;
    let destination = directory.join(&file.filename);
    match existing_resource(&destination, file).await? {
        Some(true) => {
            progress(file.size, file.size);
            return Ok(destination);
        }
        Some(false) if install.is_some() => bail!("目标目录已有同名资源：{}", file.filename),
        _ => {}
    }
    let response = client()?
        .get(url)
        .send()
        .await?
        .error_for_status()
        .context("下载资源文件失败")?;
    ensure!(
        response
            .content_length()
            .is_none_or(|length| length == file.size),
        "资源文件大小与 Modrinth 记录不符"
    );
    let (part, output) = open_download_part(directory).await?;
    let outcome = async {
        let mut hash = Sha1::new();
        let done = write_download(
            response,
            output,
            Some(file.size),
            Some(file.size),
            progress,
            |chunk| {
                hash.update(chunk);
            },
        )
        .await?;
        ensure!(
            done == file.size
                && format!("{:x}", hash.finalize()).eq_ignore_ascii_case(&file.hashes.sha1),
            "资源文件校验失败"
        );
        if let Some(kind) = install {
            match publish_install(kind, &part, &destination).await {
                Ok(()) => (),
                Err(error)
                    if error
                        .downcast_ref::<std::io::Error>()
                        .is_some_and(|error| error.kind() == ErrorKind::AlreadyExists) =>
                {
                    ensure!(
                        existing_resource(&destination, file).await? == Some(true),
                        "目标目录已有同名资源：{}",
                        file.filename
                    );
                }
                Err(error) => return Err(error).context("保存资源文件失败"),
            }
        } else if let Err(error) = fs::rename(&part, &destination).await {
            // Another directory's install may have already cached and opened this archive.
            if existing_resource(&destination, file).await? != Some(true) {
                return Err(error).context("保存资源文件失败");
            }
        }
        Ok(destination)
    }
    .await;
    let _ = fs::remove_file(&part).await;
    outcome
}

async fn open_download_part(directory: &Path) -> Result<(PathBuf, fs::File)> {
    static DOWNLOAD_TEMP_ID: AtomicU64 = AtomicU64::new(0);
    loop {
        let part = directory.join(format!(
            ".lcl-{}-{}.part",
            std::process::id(),
            DOWNLOAD_TEMP_ID.fetch_add(1, Ordering::Relaxed)
        ));
        match fs::File::create_new(&part).await {
            Ok(file) => return Ok((part, file)),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error).context("创建下载临时文件失败"),
        }
    }
}

async fn write_download(
    mut response: reqwest::Response,
    output: fs::File,
    expected: Option<u64>,
    max_bytes: Option<u64>,
    mut progress: impl FnMut(u64, u64),
    mut on_chunk: impl FnMut(&[u8]),
) -> Result<u64> {
    let mut output = BufWriter::with_capacity(DOWNLOAD_BUFFER_SIZE, output);
    let total = expected.unwrap_or_default();
    let mut done = 0u64;
    let mut last_update = std::time::Instant::now();
    progress(0, total);
    while let Some(chunk) = response.chunk().await? {
        done = done
            .checked_add(chunk.len() as u64)
            .context("下载文件过大")?;
        ensure!(
            max_bytes.is_none_or(|limit| done <= limit),
            "下载文件超过大小限制"
        );
        ensure!(
            expected.is_none_or(|length| done <= length),
            "下载文件大小与预期不符"
        );
        on_chunk(&chunk);
        output.write_all(&chunk).await?;
        if last_update.elapsed() >= Duration::from_millis(50) || done == total {
            progress(done, total);
            last_update = std::time::Instant::now();
        }
    }
    ensure!(
        expected.is_none_or(|length| done == length),
        "下载文件大小与预期不符"
    );
    output.flush().await?;
    progress(done, expected.unwrap_or(done));
    Ok(done)
}

mod file_download;
pub(crate) use file_download::{download_link, file_download_url};

async fn publish_install(kind: ResourceKind, part: &Path, destination: &Path) -> Result<()> {
    let part = part.to_owned();
    let destination = destination.to_owned();
    tokio::task::spawn_blocking(move || match kind {
        ResourceKind::ResourcePack => crate::instance_pack::publish_disabled(&part, &destination),
        ResourceKind::Shader => crate::instance_shader::publish_disabled(&part, &destination),
        _ => Ok(crate::game::publish_new_file(&part, &destination)?),
    })
    .await?
}

async fn existing_resource(destination: &Path, file: &ResourceFile) -> Result<Option<bool>> {
    let destination = destination.to_owned();
    let size = file.size;
    let expected_hash = file.sha1().to_owned();
    tokio::task::spawn_blocking(move || {
        verify_existing_resource(&destination, size, &expected_hash)
    })
    .await?
    .context("读取已有资源失败")
}

fn verify_existing_resource(
    destination: &Path,
    size: u64,
    expected_hash: &str,
) -> Result<Option<bool>> {
    let metadata = match std::fs::symlink_metadata(destination) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    if !metadata.is_file() || crate::startup::is_redirected(&metadata) || metadata.len() != size {
        return Ok(Some(false));
    }
    let mut existing =
        match crate::startup::open_unredirected(OpenOptions::new().read(true), destination) {
            Ok(file) => file,
            Err(error)
                if error
                    .downcast_ref::<std::io::Error>()
                    .is_some_and(|io| io.kind() == ErrorKind::NotFound) =>
            {
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
    let mut buffer = vec![0; DOWNLOAD_BUFFER_SIZE];
    let mut hash = Sha1::new();
    let mut remaining = size;
    loop {
        let read = existing.read(&mut buffer)?;
        if read == 0 {
            return Ok(Some(
                remaining == 0
                    && format!("{:x}", hash.finalize()).eq_ignore_ascii_case(expected_hash),
            ));
        }
        let Some(next) = remaining.checked_sub(read as u64) else {
            return Ok(Some(false));
        };
        remaining = next;
        hash.update(&buffer[..read]);
    }
}
