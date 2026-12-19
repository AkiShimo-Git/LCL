use super::{LoaderKind, Progress, TemporaryFile, valid_hash};
use anyhow::{Context, Result, bail, ensure};
use futures_util::{StreamExt, TryStreamExt, stream};
use reqwest::{Client, Url, redirect};
use serde::Deserialize;
use sha1::{Digest, Sha1};
use sha2::Sha512;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{fs as async_fs, io::AsyncWriteExt};
use zip::ZipArchive;

const MANIFEST_LIMIT: u64 = 16 * 1024 * 1024;
const OVERRIDE_COUNT_LIMIT: usize = 20_000;
const OVERRIDE_TOTAL_LIMIT: u64 = 2 * 1024 * 1024 * 1024;

pub(super) struct Pack {
    pub(super) name: String,
    pub(super) game_version: String,
    pub(super) loader: LoaderKind,
    pub(super) loader_version: Option<String>,
    files: Vec<Download>,
    overrides: Vec<Override>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Manifest {
    format_version: u32,
    game: String,
    name: String,
    files: Vec<ManifestFile>,
    dependencies: HashMap<String, String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ManifestFile {
    path: String,
    hashes: Hashes,
    #[serde(default)]
    env: Environments,
    downloads: Vec<String>,
    file_size: u64,
}

#[derive(Deserialize)]
struct Hashes {
    sha1: String,
    sha512: String,
}

#[derive(Default, Deserialize)]
struct Environments {
    client: Option<Availability>,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Availability {
    Required,
    Optional,
    Unsupported,
}

struct Download {
    path: PathBuf,
    hashes: Hashes,
    urls: Vec<Url>,
    size: u64,
}

#[derive(Clone)]
struct Override {
    entry: String,
    path: PathBuf,
    size: u64,
}

pub(super) fn read(archive: &Path) -> Result<Pack> {
    read_pack(open(archive)?)
}

fn read_pack(mut archive: ZipArchive<impl Read + Seek>) -> Result<Pack> {
    let manifest: Manifest = {
        let entry = archive
            .by_name("modrinth.index.json")
            .context("整合包缺少 modrinth.index.json")?;
        ensure!(
            entry.is_file() && entry.size() <= MANIFEST_LIMIT,
            "整合包清单无效或过大"
        );
        let mut bytes = Vec::new();
        entry.take(MANIFEST_LIMIT + 1).read_to_end(&mut bytes)?;
        ensure!(bytes.len() as u64 <= MANIFEST_LIMIT, "整合包清单过大");
        serde_json::from_slice(&bytes).context("读取整合包清单失败")?
    };
    ensure!(manifest.format_version == 1, "暂不支持此整合包格式版本");
    ensure!(manifest.game == "minecraft", "此整合包不适用于 Minecraft");
    let name = manifest.name.trim();
    ensure!(!name.is_empty(), "整合包缺少名称");
    let mut dependencies = manifest.dependencies;
    let game_version = dependencies
        .remove("minecraft")
        .context("整合包缺少 Minecraft 版本")?;
    let mut loader = LoaderKind::Vanilla;
    let mut loader_version = None;
    for (key, version) in dependencies {
        let kind = match key.as_str() {
            "fabric-loader" => LoaderKind::Fabric,
            "quilt-loader" => LoaderKind::Quilt,
            "forge" => LoaderKind::Forge,
            "neoforge" => LoaderKind::NeoForge,
            _ => bail!("整合包依赖暂不支持的加载器：{key}"),
        };
        ensure!(loader_version.is_none(), "整合包同时声明了多个加载器");
        loader = kind;
        loader_version = Some(version);
    }
    super::Instance::new(&game_version, loader, loader_version.as_deref())?;

    let overrides = collect_overrides(&mut archive)?;
    validate_override_budget(overrides.values())?;
    let mut seen = HashSet::new();
    let mut files = Vec::new();
    for file in manifest.files {
        if matches!(file.env.client, Some(Availability::Unsupported)) {
            continue;
        }
        let path = relative_path(&file.path)?;
        let key = file.path.to_lowercase();
        ensure!(
            seen.insert(key.clone()),
            "整合包存在重复文件：{}",
            file.path
        );
        if overrides.contains_key(&key) {
            continue;
        }
        ensure!(
            valid_hash(&file.hashes.sha1)
                && file.hashes.sha512.len() == 128
                && file
                    .hashes
                    .sha512
                    .bytes()
                    .all(|byte| byte.is_ascii_hexdigit()),
            "整合包文件缺少有效的校验值：{}",
            file.path
        );
        let urls: Vec<_> = file
            .downloads
            .iter()
            .filter_map(|url| Url::parse(url).ok())
            .filter(allowed_url)
            .collect();
        ensure!(
            !urls.is_empty(),
            "整合包文件缺少受支持的下载地址：{}",
            file.path
        );
        files.push(Download {
            path,
            hashes: file.hashes,
            urls,
            size: file.file_size,
        });
    }
    Ok(Pack {
        name: name.to_owned(),
        game_version,
        loader,
        loader_version,
        files,
        overrides: overrides.into_values().collect(),
    })
}

impl Pack {
    pub(super) async fn install_payload(
        &self,
        archive: &Path,
        staging: &Path,
        report: &mut impl FnMut(Progress),
    ) -> Result<()> {
        validate_override_budget(&self.overrides)?;
        if !self.files.is_empty() {
            let client = download_client()?;
            let total = self.files.len();
            let stage = "下载整合包资源";
            report(Progress {
                stage,
                done: 0,
                total,
            });
            let downloads = stream::iter(self.files.iter().map(|file| {
                let client = &client;
                async move {
                    download_file(client, staging, file)
                        .await
                        .with_context(|| format!("下载整合包文件 {} 失败", file.path.display()))
                }
            }))
            .buffer_unordered(12);
            tokio::pin!(downloads);
            let mut done = 0;
            while downloads.try_next().await?.is_some() {
                done += 1;
                if done == total || done % (total / 100).max(1) == 0 {
                    report(Progress { stage, done, total });
                }
            }
        }
        if !self.overrides.is_empty() {
            let archive = archive.to_owned();
            let staging = staging.to_owned();
            let overrides = self.overrides.clone();
            let total = overrides.len();
            let stage = "安装整合包配置";
            report(Progress {
                stage,
                done: 0,
                total,
            });
            tokio::task::spawn_blocking(move || extract_overrides(&archive, &staging, &overrides))
                .await
                .context("整合包解压任务中断")??;
            report(Progress {
                stage,
                done: total,
                total,
            });
        }
        Ok(())
    }
}

fn open(path: &Path) -> Result<ZipArchive<File>> {
    let file = crate::startup::open_unredirected(OpenOptions::new().read(true), path)?;
    ZipArchive::new(file).context("无法打开整合包压缩文件")
}

fn collect_overrides(
    archive: &mut ZipArchive<impl Read + Seek>,
) -> Result<BTreeMap<String, Override>> {
    let mut common = BTreeMap::new();
    let mut client = BTreeMap::new();
    for index in 0..archive.len() {
        let entry = archive.by_index(index)?;
        let (layer, relative) = match entry.name().split_once('/') {
            Some(("overrides", path)) => (&mut common, path),
            Some(("client-overrides", path)) => (&mut client, path),
            _ => continue,
        };
        if entry.is_dir() {
            let relative = relative.trim_end_matches('/');
            if !relative.is_empty() {
                relative_path(relative)?;
            }
            continue;
        }
        ensure!(entry.is_file(), "整合包配置包含链接：{}", entry.name());
        let path = relative_path(relative)?;
        let value = Override {
            entry: entry.name().to_owned(),
            path,
            size: entry.size(),
        };
        ensure!(
            layer.insert(relative.to_lowercase(), value).is_none(),
            "整合包存在重复配置：{}",
            entry.name()
        );
    }
    common.extend(client);
    Ok(common)
}

fn extract_overrides(archive: &Path, staging: &Path, overrides: &[Override]) -> Result<()> {
    validate_override_budget(overrides)?;
    let mut archive = open(archive)?;
    for config in overrides {
        let path = staging.join(&config.path);
        let entry = archive.by_name(&config.entry)?;
        ensure!(
            entry.is_file() && entry.size() == config.size,
            "整合包文件在安装时发生变化"
        );
        fs::create_dir_all(path.parent().context("整合包配置缺少目录")?)?;
        let mut output = File::create_new(&path)
            .with_context(|| format!("保存整合包配置 {} 失败", config.path.display()))?;
        let bytes = io::copy(&mut entry.take(config.size.saturating_add(1)), &mut output)?;
        ensure!(
            bytes == config.size,
            "整合包配置长度无效：{}",
            config.path.display()
        );
    }
    Ok(())
}

fn validate_override_budget<'a>(overrides: impl IntoIterator<Item = &'a Override>) -> Result<()> {
    let mut count = 0usize;
    let mut total = 0u64;
    for config in overrides {
        count += 1;
        ensure!(count <= OVERRIDE_COUNT_LIMIT, "整合包覆盖文件过多");
        total = total
            .checked_add(config.size)
            .context("整合包覆盖文件总大小过大")?;
        ensure!(total <= OVERRIDE_TOTAL_LIMIT, "整合包覆盖文件总大小过大");
    }
    Ok(())
}

fn relative_path(value: &str) -> Result<PathBuf> {
    let mut path = PathBuf::new();
    for component in value.split('/') {
        ensure!(valid_component(component), "整合包包含无效路径：{value}");
        ensure!(
            !component.to_ascii_lowercase().starts_with(".lcl-"),
            "整合包路径与启动器数据冲突：{value}"
        );
        path.push(component);
    }
    let root = value
        .split('/')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    ensure!(
        !matches!(
            root.as_str(),
            "version.json" | "loader.json" | "natives" | "launcher_profiles.json"
        ) && !root.ends_with(".jar"),
        "整合包路径与启动器数据冲突：{value}"
    );
    Ok(path)
}

pub(crate) fn valid_component(component: &str) -> bool {
    if component.is_empty()
        || component.ends_with([' ', '.'])
        || component
            .chars()
            .any(|c| c.is_control() || matches!(c, '\\' | ':' | '"' | '<' | '>' | '|' | '?' | '*'))
    {
        return false;
    }
    let stem = component
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    !matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) && !stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|suffix| {
            matches!(
                suffix,
                "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
}

fn allowed_url(url: &Url) -> bool {
    url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
        && matches!(
            url.host_str(),
            Some(
                "cdn.modrinth.com"
                    | "cdn-raw.modrinth.com"
                    | "github.com"
                    | "raw.githubusercontent.com"
                    | "gitlab.com"
                    | "objects.githubusercontent.com"
                    | "release-assets.githubusercontent.com"
                    | "media.githubusercontent.com"
            )
        )
}

fn download_client() -> Result<Client> {
    Client::builder()
        .https_only(true)
        .user_agent(crate::LAUNCHER_USER_AGENT)
        .connect_timeout(Duration::from_secs(12))
        .timeout(Duration::from_secs(150))
        .redirect(redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 8 || !allowed_url(attempt.url()) {
                return attempt.error("整合包下载重定向无效");
            }
            attempt.follow()
        }))
        .build()
        .context("无法初始化整合包下载连接")
}

async fn download_file(client: &Client, staging: &Path, file: &Download) -> Result<()> {
    let path = staging.join(&file.path);
    async_fs::create_dir_all(path.parent().context("整合包文件缺少目录")?).await?;
    let mut last_error = None;
    for url in &file.urls {
        match download_from(client, url, &path, file).await {
            Ok(()) => return Ok(()),
            Err(error) => last_error = Some(error),
        }
    }
    Err(last_error.context("整合包文件无可用下载地址")?)
}

async fn download_from(client: &Client, source: &Url, path: &Path, file: &Download) -> Result<()> {
    let mut response = client
        .get(source.clone())
        .send()
        .await?
        .error_for_status()?;
    ensure!(
        response
            .content_length()
            .is_none_or(|length| length == file.size),
        "下载长度与清单记录不符"
    );
    let part = TemporaryFile::beside(path);
    let mut output = async_fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&part.0)
        .await?;
    let mut sha1 = Sha1::new();
    let mut sha512 = Sha512::new();
    let mut remaining = file.size;
    while let Some(bytes) = response.chunk().await? {
        remaining = remaining
            .checked_sub(bytes.len() as u64)
            .context("下载长度超出清单记录")?;
        sha1.update(&bytes);
        sha512.update(&bytes);
        output.write_all(&bytes).await?;
    }
    ensure!(
        remaining == 0
            && format!("{:x}", sha1.finalize()).eq_ignore_ascii_case(&file.hashes.sha1)
            && format!("{:x}", sha512.finalize()).eq_ignore_ascii_case(&file.hashes.sha512),
        "整合包文件校验失败"
    );
    output.flush().await?;
    drop(output);
    super::publish_new_file(&part.0, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write};
    use zip::{ZipWriter, write::SimpleFileOptions};

    fn config(size: u64) -> Override {
        Override {
            entry: "overrides/config/settings.txt".to_owned(),
            path: PathBuf::from("config/settings.txt"),
            size,
        }
    }

    #[test]
    fn override_budget_accepts_normal_and_exact_limits() {
        assert!(validate_override_budget(&[]).is_ok());
        assert!(validate_override_budget(&[config(4), config(8)]).is_ok());
        assert!(validate_override_budget(&[config(OVERRIDE_TOTAL_LIMIT)]).is_ok());
        let empty = config(0);
        assert!(
            validate_override_budget(std::iter::repeat_n(&empty, OVERRIDE_COUNT_LIMIT)).is_ok()
        );
    }

    #[test]
    fn override_budget_rejects_excessive_count_and_total() {
        let empty = config(0);
        let count = validate_override_budget(std::iter::repeat_n(&empty, OVERRIDE_COUNT_LIMIT + 1))
            .unwrap_err();
        assert_eq!(count.to_string(), "整合包覆盖文件过多");
        for configs in [
            vec![config(OVERRIDE_TOTAL_LIMIT + 1)],
            vec![config(OVERRIDE_TOTAL_LIMIT), config(1)],
            vec![config(u64::MAX)],
        ] {
            let size = validate_override_budget(&configs).unwrap_err();
            assert_eq!(size.to_string(), "整合包覆盖文件总大小过大");
        }
    }

    #[test]
    fn extraction_checks_override_budget_before_opening_archive() {
        let error = extract_overrides(
            Path::new("missing-modpack.mrpack"),
            Path::new("missing-staging"),
            &[config(OVERRIDE_TOTAL_LIMIT + 1)],
        )
        .unwrap_err();
        assert_eq!(error.to_string(), "整合包覆盖文件总大小过大");
    }

    #[test]
    fn installs_optional_client_files_and_prefers_client_overrides() {
        let file = |path, client| {
            serde_json::json!({
                "path": path,
                "env": {"client": client, "server": "required"},
                "downloads": ["https://cdn.modrinth.com/data/file.jar"],
                "hashes": {"sha1": "0".repeat(40), "sha512": "0".repeat(128)},
                "fileSize": 1
            })
        };
        let manifest = serde_json::json!({
            "formatVersion": 1,
            "game": "minecraft",
            "name": "Fixture",
            "dependencies": {"minecraft": "1.21.1", "fabric-loader": "0.16.10"},
            "files": [
                file("mods/optional.jar", "optional"),
                file("mods/server.jar", "unsupported"),
                file("config/settings.txt", "required")
            ]
        });
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        zip.start_file("modrinth.index.json", SimpleFileOptions::default())
            .unwrap();
        serde_json::to_writer(&mut zip, &manifest).unwrap();
        for entry in [
            "overrides/config/settings.txt",
            "client-overrides/config/settings.txt",
            "server-overrides/config/server.txt",
        ] {
            zip.start_file(entry, SimpleFileOptions::default()).unwrap();
            zip.write_all(entry.as_bytes()).unwrap();
        }
        let pack = read_pack(ZipArchive::new(zip.finish().unwrap()).unwrap()).unwrap();
        assert_eq!(pack.name, "Fixture");
        assert_eq!(pack.game_version, "1.21.1");
        assert_eq!(pack.loader, LoaderKind::Fabric);
        assert_eq!(pack.loader_version.as_deref(), Some("0.16.10"));
        assert_eq!(pack.files.len(), 1);
        assert_eq!(pack.files[0].path, Path::new("mods/optional.jar"));
        assert_eq!(pack.overrides.len(), 1);
        assert_eq!(
            pack.overrides[0].entry,
            "client-overrides/config/settings.txt"
        );
    }

    #[test]
    fn refuses_unsafe_paths() {
        for invalid in [
            "../outside.jar",
            "/outside.jar",
            "../mods",
            "mods\\bad.jar",
            "mods/COM1.jar",
            "mods/NUL .jar",
            "mods/foo.jar:alternate",
            "mods/trailing./foo.jar",
            "LOADER.JSON",
            "client.jar",
            "NATIVES/override.dll",
            "mods/.lcl-resource-trash/file.jar",
        ] {
            assert!(relative_path(invalid).is_err(), "{invalid}");
        }
        assert!(relative_path("mods/example-1.0.jar").is_ok());
    }
}
