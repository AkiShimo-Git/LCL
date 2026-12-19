use super::{
    INSTALL_MARKER, InstanceStaging, Progress, is_plain_directory, matches_java, publish_instance,
    valid_file_component,
};
use anyhow::{Context, Result, ensure};
use flate2::read::GzDecoder;
use futures_util::{StreamExt, pin_mut, stream};
use reqwest::{
    Client, Response, StatusCode, Url,
    header::{ACCEPT_ENCODING, CONTENT_RANGE, RANGE},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{File, OpenOptions},
    io::{self, Read},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use tokio::{fs, io::AsyncWriteExt, sync::Mutex, time::timeout};

const MANIFEST_URL: &str = "https://files.akishimo.com/MCJRE/manifest.json";
const MANIFEST_LIMIT: usize = 64 * 1024;
const ARCHIVE_LIMIT: u64 = 256 * 1024 * 1024;
const UNPACKED_LIMIT: u64 = 512 * 1024 * 1024;
const DOWNLOAD_PART_SIZE: usize = 2 * 1024 * 1024;
const DOWNLOAD_CONNECTIONS: usize = 6;
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(900);
const DOWNLOAD_STALL_TIMEOUT: Duration = Duration::from_secs(25);
const JAVA: &str = "bin/java.exe";
static INSTALL: Mutex<()> = Mutex::const_new(());

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ManifestDocument {
    schema_version: u32,
    product: String,
    channels: Option<Channels>,
    channel: Option<String>,
    release_version: Option<String>,
    manifest_version: Option<u64>,
    packages: Option<Vec<Package>>,
}

#[derive(Deserialize)]
struct Channels {
    stable: Channel,
    beta: Option<Channel>,
    latest: Option<Channel>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Channel {
    release_version: String,
    manifest_version: u64,
    manifest: ManifestReference,
}

#[derive(Deserialize)]
struct ManifestReference {
    file: String,
    bytes: usize,
    sha256: String,
}

struct Manifest {
    url: Url,
    beta: bool,
    manifest_version: Option<u64>,
    packages: Vec<Package>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct McjreRelease {
    pub major: u32,
    pub version: String,
    pub revision: Option<String>,
    pub beta: bool,
    pub fingerprint: String,
    pub installed: bool,
    pub update_available: bool,
    manifest_version: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Package {
    java_major: u32,
    version: String,
    revision: Option<String>,
    channel: Option<String>,
    os: String,
    arch: String,
    file: String,
    bytes: u64,
    sha256: String,
    console_executable: String,
    archive_format: Option<ArchiveFormat>,
}

impl Package {
    fn is_supported(&self, beta: bool) -> bool {
        self.os == "windows"
            && self.arch == "x64"
            && self
                .channel
                .as_deref()
                .is_none_or(|channel| channel == "stable" || (beta && channel == "beta"))
    }
}

#[derive(Clone, Copy, Default, Deserialize)]
enum ArchiveFormat {
    #[default]
    #[serde(rename = "zip")]
    Zip,
    #[serde(rename = "tar.gz")]
    TarGz,
}

#[derive(Deserialize, Serialize)]
struct InstalledPackage {
    sha256: String,
    manifest_version: Option<u64>,
}

enum Installation<'a> {
    Automatic,
    Explicit {
        expected_fingerprint: Option<&'a str>,
    },
}

pub(super) async fn catalog(
    data: &Path,
    client: &Client,
    allow_beta: bool,
) -> Result<Vec<McjreRelease>> {
    let manifest = fetch_manifest(client, allow_beta).await?;
    let mut releases: Vec<_> = manifest
        .packages
        .into_iter()
        .map(|package| {
            let mut release = McjreRelease {
                major: package.java_major,
                version: package.version,
                revision: package.revision,
                beta: manifest.beta,
                fingerprint: package.sha256,
                installed: false,
                update_available: false,
                manifest_version: manifest.manifest_version,
            };
            refresh_installed(data, &mut release);
            release
        })
        .collect();
    releases.sort_unstable_by_key(|release| std::cmp::Reverse(release.major));
    Ok(releases)
}

pub(super) fn refresh_installed(data: &Path, release: &mut McjreRelease) {
    let installed = installed_runtime(data, release.major);
    release.installed = installed.is_some();
    release.update_available = installed.is_some_and(|runtime| {
        read_receipt(&runtime).is_none_or(|receipt| {
            release.manifest_version >= receipt.manifest_version
                && !receipt.sha256.eq_ignore_ascii_case(&release.fingerprint)
        })
    });
}

fn install_root(data: &Path) -> PathBuf {
    data.join("runtime/mcjre")
}

fn installed_runtime(data: &Path, major: u32) -> Option<PathBuf> {
    let root = install_root(data);
    [root.join(major.to_string()), previous_runtime(&root, major)]
        .into_iter()
        .find(|runtime| is_installed(runtime))
}

pub(super) fn uses_runtime(data: &Path, major: u32, java: &Path) -> bool {
    let root = install_root(data);
    let Some(runtime) = java.parent().and_then(Path::parent) else {
        return false;
    };
    [root.join(major.to_string()), previous_runtime(&root, major)]
        .iter()
        .any(|candidate| crate::app::paths_match(candidate, runtime))
}

fn is_installed(runtime: &Path) -> bool {
    is_plain_directory(runtime)
        && runtime.join(INSTALL_MARKER).is_file()
        && runtime.join(JAVA).is_file()
}

fn read_receipt(runtime: &Path) -> Option<InstalledPackage> {
    File::open(runtime.join(INSTALL_MARKER))
        .ok()
        .and_then(|file| serde_json::from_reader::<_, InstalledPackage>(file.take(4096)).ok())
}

fn previous_runtime(root: &Path, major: u32) -> PathBuf {
    root.join(format!("{major}.previous"))
}

pub(super) async fn ensure(
    data: &Path,
    client: &Client,
    major: u32,
    allow_beta: bool,
    report: &mut impl FnMut(Progress),
) -> Result<Option<PathBuf>> {
    resolve(
        data,
        client,
        major,
        allow_beta,
        Installation::Automatic,
        report,
    )
    .await
}

pub(super) async fn install(
    data: &Path,
    client: &Client,
    major: u32,
    allow_beta: bool,
    expected_fingerprint: Option<&str>,
    report: &mut impl FnMut(Progress),
) -> Result<Option<PathBuf>> {
    resolve(
        data,
        client,
        major,
        allow_beta,
        Installation::Explicit {
            expected_fingerprint,
        },
        report,
    )
    .await
}

async fn resolve(
    data: &Path,
    client: &Client,
    major: u32,
    allow_beta: bool,
    installation: Installation<'_>,
    report: &mut impl FnMut(Progress),
) -> Result<Option<PathBuf>> {
    if !cfg!(windows) {
        return Ok(None);
    }
    let _install = INSTALL.lock().await;
    let root = install_root(data);
    let runtime = root.join(major.to_string());
    let java = runtime.join(JAVA);
    let previous = previous_runtime(&root, major);
    if is_installed(&previous)
        && std::fs::symlink_metadata(&runtime)
            .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
    {
        publish_instance(&previous, &runtime).context("恢复上次安装的 MCJRE 失败")?;
    }
    let installed = is_installed(&runtime) && matches_java(&java, major).await;
    if installed && matches!(installation, Installation::Automatic) {
        return Ok(Some(java));
    }

    let manifest = fetch_manifest(client, allow_beta)
        .await
        .context("读取 MCJRE 清单失败")?;
    let Some(package) = manifest
        .packages
        .iter()
        .find(|package| package.java_major == major)
    else {
        return Ok(None);
    };
    if let Installation::Explicit {
        expected_fingerprint: Some(fingerprint),
    } = installation
    {
        ensure!(
            package.sha256.eq_ignore_ascii_case(fingerprint),
            "MCJRE 发布包已变更，请重新检查更新"
        );
    }
    if installed && let Some(receipt) = read_receipt(&runtime) {
        if manifest.manifest_version < receipt.manifest_version
            || receipt.sha256.eq_ignore_ascii_case(&package.sha256)
        {
            return Ok(Some(java));
        }
    }

    install_package(
        client, package, &manifest, &root, &runtime, &previous, report,
    )
    .await?;
    Ok(Some(java))
}

async fn install_package(
    client: &Client,
    package: &Package,
    manifest: &Manifest,
    root: &Path,
    runtime: &Path,
    previous: &Path,
    report: &mut impl FnMut(Progress),
) -> Result<()> {
    let url = manifest.url.join(&package.file)?;
    fs::create_dir_all(root).await?;
    ensure!(is_plain_directory(root), "MCJRE 安装目录不是普通文件夹");
    let staging = InstanceStaging::create(root).await?;
    let archive = staging.0.join(&package.file);
    let total = package.bytes.div_ceil(1024) as usize;
    let mut last_progress = Instant::now();
    let mut report_download = |received: u64| {
        if received != 0
            && received != package.bytes
            && last_progress.elapsed() < Duration::from_millis(50)
        {
            return;
        }
        last_progress = Instant::now();
        report(Progress {
            stage: "下载 Java（KiB）",
            done: received.div_ceil(1024) as usize,
            total,
        });
    };
    report_download(0);
    download_archive(client, &url, package, &archive, report_download)
        .await
        .context("下载或校验 MCJRE 压缩包失败")?;
    report(Progress {
        stage: "安装优化版 Java",
        done: 0,
        total: 1,
    });
    let staged_runtime = staging.0.join("runtime");
    let unpack_to = staged_runtime.clone();
    let format = package.archive_format.unwrap_or_default();
    let staging = tokio::task::spawn_blocking(move || -> Result<_> {
        match format {
            ArchiveFormat::Zip => unpack_zip(&archive, &unpack_to),
            ArchiveFormat::TarGz => unpack_tar(&archive, &unpack_to),
        }
        .context("解压 MCJRE 失败")?;
        Ok(staging)
    })
    .await??;
    let major = package.java_major;
    ensure!(
        matches_java(&staged_runtime.join(JAVA), major).await,
        "MCJRE 压缩包未提供可运行的 64 位 Java {major}"
    );
    let receipt = InstalledPackage {
        sha256: package.sha256.clone(),
        manifest_version: manifest.manifest_version,
    };
    fs::write(
        staged_runtime.join(INSTALL_MARKER),
        serde_json::to_vec(&receipt)?,
    )
    .await?;
    publish_runtime(&staged_runtime, runtime, previous, &staging.0)?;
    report(Progress {
        stage: "安装优化版 Java",
        done: 1,
        total: 1,
    });
    Ok(())
}

async fn download_archive(
    client: &Client,
    url: &Url,
    package: &Package,
    archive: &Path,
    mut report: impl FnMut(u64),
) -> Result<()> {
    let part_end = |start: u64| (start + DOWNLOAD_PART_SIZE as u64).min(package.bytes) - 1;
    let first = request_part(client, url, 0, part_end(0)).await?;
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(archive)
        .await?;
    let mut hash = Sha256::new();
    let mut received = 0;
    if first.status() == StatusCode::OK {
        let mut response = first;
        while let Some(chunk) = timeout(DOWNLOAD_STALL_TIMEOUT, response.chunk()).await?? {
            received += chunk.len() as u64;
            ensure!(received <= package.bytes, "MCJRE 下载长度超出清单记录");
            file.write_all(&chunk).await?;
            hash.update(&chunk);
            report(received);
        }
    } else {
        let mut first = Some(first);
        let parts = stream::iter((0..package.bytes).step_by(DOWNLOAD_PART_SIZE).map(|start| {
            let initial = first.take();
            async move {
                let end = part_end(start);
                let response = match initial {
                    Some(response) => response,
                    None => request_part(client, url, start, end).await?,
                };
                read_part(response, start, end, package.bytes).await
            }
        }))
        .buffered(DOWNLOAD_CONNECTIONS);
        pin_mut!(parts);
        while let Some(chunk) = parts.next().await {
            let chunk = chunk?;
            received += chunk.len() as u64;
            file.write_all(&chunk).await?;
            hash.update(&chunk);
            report(received);
        }
    }
    ensure!(received == package.bytes, "MCJRE 下载长度与清单不一致");
    ensure!(
        format!("{:x}", hash.finalize()).eq_ignore_ascii_case(&package.sha256),
        "MCJRE 压缩包的 SHA-256 校验失败"
    );
    file.flush().await?;
    Ok(())
}

async fn request_part(client: &Client, url: &Url, start: u64, end: u64) -> Result<Response> {
    Ok(timeout(
        DOWNLOAD_STALL_TIMEOUT,
        client
            .get(url.clone())
            .timeout(DOWNLOAD_TIMEOUT)
            .header(RANGE, format!("bytes={start}-{end}"))
            .header(ACCEPT_ENCODING, "identity")
            .send(),
    )
    .await??
    .error_for_status()?)
}

async fn read_part(mut response: Response, start: u64, end: u64, total: u64) -> Result<Vec<u8>> {
    let range = format!("bytes {start}-{end}/{total}");
    ensure!(
        response.status() == StatusCode::PARTIAL_CONTENT
            && response
                .headers()
                .get(CONTENT_RANGE)
                .and_then(|header| header.to_str().ok())
                == Some(range.as_str()),
        "MCJRE 下载源返回的分段范围不符"
    );
    let size = (end - start + 1) as usize;
    let mut bytes = Vec::with_capacity(size);
    while let Some(chunk) = timeout(DOWNLOAD_STALL_TIMEOUT, response.chunk()).await?? {
        ensure!(chunk.len() <= size - bytes.len(), "MCJRE 下载分段大小不符");
        bytes.extend_from_slice(&chunk);
    }
    ensure!(bytes.len() == size, "MCJRE 下载分段大小不符");
    Ok(bytes)
}

async fn read_manifest(client: &Client, url: &Url) -> Result<Vec<u8>> {
    let mut response = client
        .get(url.clone())
        .timeout(Duration::from_secs(8))
        .send()
        .await?
        .error_for_status()?;
    let mut data = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(data.len() + chunk.len() <= MANIFEST_LIMIT, "MCJRE 清单过大");
        data.extend_from_slice(&chunk);
    }
    Ok(data)
}

impl Channels {
    fn select(self, allow_beta: bool) -> (Channel, bool) {
        if allow_beta
            && let Some(beta) = self.beta.or(self.latest)
            && beta.manifest_version > self.stable.manifest_version
        {
            return (beta, true);
        }
        (self.stable, false)
    }
}

impl Channel {
    fn url(&self, root: &Url) -> Result<Url> {
        let file = &self.manifest.file;
        ensure!(
            file.ends_with(".json")
                && file.split('/').all(|part| !matches!(part, "" | "." | "..")
                    && part
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b".-_+".contains(&c)))
                && (1..=MANIFEST_LIMIT).contains(&self.manifest.bytes)
                && !self.release_version.is_empty(),
            "MCJRE 渠道清单信息无效"
        );
        Ok(root.join(file)?)
    }

    fn verify(&self, data: &[u8]) -> Result<ManifestDocument> {
        ensure!(
            data.len() == self.manifest.bytes
                && format!("{:x}", Sha256::digest(data))
                    .eq_ignore_ascii_case(&self.manifest.sha256),
            "MCJRE 渠道清单长度或 SHA-256 校验失败"
        );
        let document: ManifestDocument = serde_json::from_slice(data)?;
        ensure!(
            document.schema_version == 2
                && document.manifest_version == Some(self.manifest_version)
                && document.release_version.as_ref() == Some(&self.release_version),
            "MCJRE 渠道清单版本与索引不一致"
        );
        Ok(document)
    }
}

async fn fetch_manifest(client: &Client, allow_beta: bool) -> Result<Manifest> {
    let url = Url::parse(MANIFEST_URL)?;
    let root: ManifestDocument = serde_json::from_slice(&read_manifest(client, &url).await?)?;
    if let Some(channels) = root.channels {
        ensure!(
            root.schema_version == 2 && root.product == "MCJRE" && root.packages.is_none(),
            "不支持的 MCJRE 清单索引"
        );
        let (channel, beta) = channels.select(allow_beta);
        let url = channel.url(&url)?;
        let data = read_manifest(client, &url)
            .await
            .context("读取 MCJRE 渠道清单失败")?;
        parse_packages(channel.verify(&data)?, url, beta)
    } else {
        parse_packages(root, url, false)
    }
}

fn parse_packages(manifest: ManifestDocument, url: Url, beta: bool) -> Result<Manifest> {
    // The published beta manifest and its packages can still be labelled "stable".
    ensure!(
        (manifest.schema_version == 1
            || (manifest.schema_version == 2 && manifest.manifest_version.is_some()))
            && manifest.product == "MCJRE"
            && manifest.channels.is_none()
            && manifest
                .channel
                .as_deref()
                .is_none_or(|c| c == "stable" || (beta && c == "beta")),
        "不支持的 MCJRE 清单格式"
    );
    let mut packages = manifest.packages.context("MCJRE 清单缺少压缩包列表")?;
    packages.retain(|package| package.is_supported(beta));
    let mut majors = std::collections::HashSet::new();
    for package in &packages {
        ensure!(
            majors.insert(package.java_major),
            "MCJRE 清单包含重复的 Java 版本"
        );
        ensure!(
            manifest.schema_version == 1
                || (package.revision.is_some() && package.archive_format.is_some()),
            "MCJRE 清单缺少修订或压缩格式"
        );
        validate_package(package)?;
    }
    Ok(Manifest {
        url,
        beta,
        manifest_version: manifest.manifest_version,
        packages,
    })
}

fn validate_package(package: &Package) -> Result<()> {
    let suffix = match package.archive_format.unwrap_or_default() {
        ArchiveFormat::Zip => "-windows-x64.zip",
        ArchiveFormat::TarGz => "-windows-x64.tar.gz",
    };
    ensure!(
        package.file.starts_with("MCJRE-")
            && package.file.ends_with(suffix)
            && package
                .file
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b".-_+".contains(&byte))
            && (1..=ARCHIVE_LIMIT).contains(&package.bytes)
            && package.sha256.len() == 64
            && package.sha256.bytes().all(|byte| byte.is_ascii_hexdigit())
            && package.console_executable == JAVA,
        "MCJRE 压缩包信息无效"
    );
    Ok(())
}

fn publish_runtime(staged: &Path, runtime: &Path, previous: &Path, staging: &Path) -> Result<()> {
    match std::fs::symlink_metadata(runtime) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return publish_instance(staged, runtime).context("安装 MCJRE 失败");
        }
        Err(error) => return Err(error).context("读取当前 MCJRE 安装目录失败"),
        Ok(_) => ensure!(
            is_plain_directory(runtime),
            "当前 MCJRE 安装目录不是普通文件夹"
        ),
    }
    match std::fs::symlink_metadata(previous) {
        Ok(metadata) => {
            ensure!(
                metadata.is_dir() && !crate::startup::is_redirected(&metadata),
                "MCJRE 安装备份不是普通文件夹"
            );
            publish_instance(previous, &staging.join("stale"))
                .context("移除上次 MCJRE 安装备份失败")?;
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error).context("读取 MCJRE 安装备份失败"),
    }
    publish_instance(runtime, previous).context("暂存当前 MCJRE 失败，请先关闭使用它的游戏")?;
    if let Err(error) = publish_instance(staged, runtime) {
        if let Err(restore) = publish_instance(previous, runtime) {
            return Err(error).context(format!(
                "安装 MCJRE 失败，原安装保留在 {}（恢复失败：{restore}）",
                previous.display()
            ));
        }
        return Err(error).context("安装 MCJRE 失败，已恢复原安装");
    }
    let _ = publish_instance(previous, &staging.join("replaced"));
    Ok(())
}

fn unpack_zip(archive: &Path, root: &Path) -> Result<()> {
    let mut archive = zip::ZipArchive::new(File::open(archive)?)?;
    ensure!(archive.len() <= 4096, "MCJRE 压缩包文件过多");
    let mut total = 0;
    for index in 0..archive.len() {
        let entry = archive.by_index(index)?;
        ensure!(!entry.is_symlink(), "MCJRE 压缩包包含符号链接");
        let path = entry.enclosed_name().context("MCJRE 压缩包包含无效路径")?;
        let path = unpack_path(root, &path)?;
        if entry.is_dir() {
            std::fs::create_dir_all(path)?;
            continue;
        }
        let size = entry.size();
        unpack_file(entry, &path, size, &mut total)?;
    }
    Ok(())
}

fn unpack_tar(archive: &Path, root: &Path) -> Result<()> {
    let mut archive = tar::Archive::new(GzDecoder::new(File::open(archive)?));
    let mut total = 0;
    for (index, entry) in archive.entries()?.enumerate() {
        ensure!(index < 4096, "MCJRE 压缩包文件过多");
        let entry = entry?;
        let kind = entry.header().entry_type();
        ensure!(
            kind.is_dir() || kind.is_file(),
            "MCJRE 压缩包包含不支持的条目"
        );
        let path = unpack_path(root, &entry.path()?)?;
        if kind.is_dir() {
            std::fs::create_dir_all(path)?;
            continue;
        }
        let size = entry.size();
        unpack_file(entry, &path, size, &mut total)?;
    }
    Ok(())
}

fn unpack_path(root: &Path, path: &Path) -> Result<PathBuf> {
    ensure!(
        !path.as_os_str().is_empty()
            && path.components().all(|part| matches!(part, std::path::Component::Normal(name) if name.to_str().is_some_and(valid_file_component))),
        "MCJRE 压缩包包含无效路径"
    );
    Ok(root.join(path))
}

fn unpack_file(entry: impl Read, path: &Path, size: u64, total: &mut u64) -> Result<()> {
    ensure!(size <= UNPACKED_LIMIT - *total, "MCJRE 解压后超出大小限制");
    std::fs::create_dir_all(path.parent().context("MCJRE 文件缺少目录")?)?;
    let mut output = OpenOptions::new().write(true).create_new(true).open(path)?;
    ensure!(
        io::copy(&mut entry.take(size + 1), &mut output)? == size,
        "MCJRE 解压文件长度不一致"
    );
    *total += size;
    Ok(())
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn failed_replacement_restores_previous_runtime() -> Result<()> {
        tokio::runtime::Builder::new_current_thread()
            .build()?
            .block_on(async {
                let temp = InstanceStaging::create(&std::env::temp_dir()).await?;
                let runtime = temp.0.join("25");
                let previous = previous_runtime(&temp.0, 25);
                fs::create_dir(&runtime).await?;
                fs::write(runtime.join(INSTALL_MARKER), b"ok").await?;
                let staging = InstanceStaging::create(&temp.0).await?;
                let error =
                    publish_runtime(&staging.0.join("missing"), &runtime, &previous, &staging.0)
                        .expect_err("the replacement directory does not exist");
                assert!(error.to_string().contains("已恢复原安装"));
                assert_eq!(fs::read(runtime.join(INSTALL_MARKER)).await?, b"ok");
                assert!(!previous.exists());
                Ok(())
            })
    }

    #[test]
    #[ignore = "downloads and runs the published Windows x64 MCJRE"]
    fn installs_updates_and_reuses_live_runtime() -> Result<()> {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(async {
                let temp = InstanceStaging::create(&std::env::temp_dir()).await?;
                let client = super::super::http_client()?;
                let release = |catalog: Vec<McjreRelease>| {
                    catalog
                        .into_iter()
                        .find(|release| release.major == 25)
                        .context("Java 25 missing from MCJRE")
                };
                assert!(!release(catalog(&temp.0, &client, false).await?)?.installed);
                let runtime = temp.0.join("runtime/mcjre/25");
                let java = runtime.join(JAVA);
                fs::create_dir_all(java.parent().context("runtime directory missing")?).await?;
                fs::write(&java, b"legacy runtime placeholder").await?;
                fs::write(runtime.join(INSTALL_MARKER), b"ok").await?;
                let legacy = release(catalog(&temp.0, &client, false).await?)?;
                assert!(legacy.installed && legacy.update_available);
                let changed = install(&temp.0, &client, 25, false, Some("stale"), &mut |_| {
                    panic!("a changed release was downloaded")
                })
                .await
                .expect_err("changed release must be rejected");
                assert!(changed.to_string().contains("发布包已变更"));
                assert_eq!(fs::read(runtime.join(INSTALL_MARKER)).await?, b"ok");
                let installed = install(
                    &temp.0,
                    &client,
                    25,
                    false,
                    Some(&legacy.fingerprint),
                    &mut |_| {},
                )
                .await?
                .context("Java 25 missing from MCJRE")?;
                assert_eq!(installed, java);
                assert!(matches_java(&java, 25).await);
                let updated = release(catalog(&temp.0, &client, false).await?)?;
                assert!(updated.installed && !updated.update_available);
                let cache_client = Client::builder().timeout(Duration::from_nanos(1)).build()?;
                assert_eq!(
                    ensure(&temp.0, &cache_client, 25, false, &mut |_| panic!(
                        "cache miss"
                    ))
                    .await?,
                    Some(java)
                );
                assert!(
                    ensure(&temp.0, &client, 999, false, &mut |_| panic!(
                        "unsupported download"
                    ))
                    .await?
                    .is_none()
                );
                Ok(())
            })
    }

    fn channel_entry(dir: &str, version: u64, data: &[u8]) -> serde_json::Value {
        serde_json::json!({
            "releaseVersion": format!("r{version}"),
            "manifestVersion": version,
            "manifest": {
                "file": format!("{dir}/manifest.json"),
                "bytes": data.len(),
                "sha256": format!("{:X}", Sha256::digest(data)),
            },
        })
    }

    fn v2_manifest() -> serde_json::Value {
        serde_json::json!({
            "schemaVersion": 2, "product": "MCJRE", "channel": "stable",
            "releaseVersion": "r11", "manifestVersion": 11,
            "packages": [{
                "javaMajor": 25, "version": "25+1", "revision": "1", "channel": "stable",
                "os": "windows", "arch": "x64", "consoleExecutable": "bin/java.exe",
                "file": "MCJRE-25+1-windows-x64.tar.gz", "archiveFormat": "tar.gz",
                "bytes": 123, "sha256": "ab".repeat(32),
            }],
        })
    }

    #[test]
    fn selects_only_newer_opted_in_beta_or_latest_alias() -> Result<()> {
        use serde_json::json;

        let stable = channel_entry("stable", 10, b"{}");
        let beta = channel_entry("beta", 11, b"{}");
        let latest = channel_entry("latest", 12, b"{}");
        let tied = channel_entry("beta", 10, b"{}");
        let older = channel_entry("beta", 9, b"{}");
        for (entries, allow_beta, expected) in [
            (json!({"stable": stable, "beta": beta}), false, "stable"),
            (
                json!({"stable": stable, "beta": beta, "latest": latest}),
                true,
                "beta",
            ),
            (json!({"stable": stable, "latest": latest}), true, "latest"),
            (json!({"stable": stable, "beta": tied}), true, "stable"),
            (json!({"stable": stable, "beta": older}), true, "stable"),
            (json!({"stable": stable}), true, "stable"),
        ] {
            let channels: Channels = serde_json::from_value(entries)?;
            let (selected, is_beta) = channels.select(allow_beta);
            assert_eq!(selected.manifest.file, format!("{expected}/manifest.json"));
            assert_eq!(is_beta, expected != "stable");
        }
        Ok(())
    }

    #[test]
    fn beta_keeps_stable_labels_and_resolves_packages_beside_child_manifest() -> Result<()> {
        let data = serde_json::to_vec(&v2_manifest())?;
        let index: ManifestDocument = serde_json::from_value(serde_json::json!({
            "schemaVersion": 2, "product": "MCJRE",
            "channels": {
                "stable": channel_entry("stable", 10, b"{}"),
                "beta": channel_entry("beta/r11+1", 11, &data),
            },
        }))?;
        let (channel, beta) = index.channels.context("missing channels")?.select(true);
        let url = channel.url(&Url::parse(MANIFEST_URL)?)?;
        assert_eq!(url.path(), "/MCJRE/beta/r11+1/manifest.json");
        let manifest = parse_packages(channel.verify(&data)?, url, beta)?;
        assert!(manifest.beta);
        assert_eq!(manifest.manifest_version, Some(11));
        assert_eq!(manifest.packages.len(), 1);
        let package = &manifest.packages[0];
        assert_eq!(package.java_major, 25);
        assert_eq!(package.channel.as_deref(), Some("stable"));
        assert_eq!(
            manifest.url.join(&package.file)?.path(),
            "/MCJRE/beta/r11+1/MCJRE-25+1-windows-x64.tar.gz"
        );
        Ok(())
    }

    #[test]
    fn rejects_invalid_child_manifest_paths_and_sizes() -> Result<()> {
        let root = Url::parse(MANIFEST_URL)?;
        let mut channel: Channel = serde_json::from_value(channel_entry("beta", 11, b"{}"))?;
        for file in [
            "/manifest.json",
            "https://example.invalid/manifest.json",
            "beta/../manifest.json",
            "beta//manifest.json",
            r"beta\manifest.json",
            "beta/%2e%2e/manifest.json",
            "beta/manifest.zip",
        ] {
            channel.manifest.file = file.into();
            assert!(channel.url(&root).is_err(), "{file}");
        }
        channel.manifest.file = "beta/manifest.json".into();
        for bytes in [0, MANIFEST_LIMIT + 1] {
            channel.manifest.bytes = bytes;
            assert!(channel.url(&root).is_err(), "{bytes}");
        }
        Ok(())
    }

    #[test]
    fn verifies_child_manifest_length_digest_and_versions_independently() -> Result<()> {
        use serde_json::json;

        let data = serde_json::to_vec(&v2_manifest())?;
        let mut channel: Channel = serde_json::from_value(channel_entry("beta", 11, &data))?;
        channel.verify(&data)?;
        channel.manifest.bytes += 1;
        assert!(channel.verify(&data).is_err());
        channel.manifest.bytes = data.len();
        channel.manifest.sha256 = "00".repeat(32);
        assert!(channel.verify(&data).is_err());

        for (field, value) in [
            ("schemaVersion", json!(1)),
            ("manifestVersion", json!(10)),
            ("releaseVersion", json!("r10")),
        ] {
            let mut child = v2_manifest();
            child[field] = value;
            let data = serde_json::to_vec(&child)?;
            let channel: Channel = serde_json::from_value(channel_entry("beta", 11, &data))?;
            assert!(channel.verify(&data).is_err(), "{field}");
        }
        Ok(())
    }

    #[test]
    fn legacy_flat_manifests_resolve_packages_beside_root() -> Result<()> {
        let root = Url::parse(MANIFEST_URL)?;
        let v1 = serde_json::json!({
            "schemaVersion": 1, "product": "MCJRE",
            "packages": [{
                "javaMajor": 17, "version": "17", "os": "windows", "arch": "x64",
                "file": "MCJRE-17-windows-x64.zip", "consoleExecutable": "bin/java.exe",
                "bytes": 123, "sha256": "ab".repeat(32),
            }],
        });
        let legacy = parse_packages(serde_json::from_value(v1)?, root.clone(), false)?;
        assert!(!legacy.beta);
        assert_eq!(legacy.manifest_version, None);
        assert_eq!(legacy.packages.len(), 1);
        assert_eq!(
            legacy.url.join(&legacy.packages[0].file)?.path(),
            "/MCJRE/MCJRE-17-windows-x64.zip"
        );

        let mut v2 = v2_manifest();
        let mut beta = v2["packages"][0].clone();
        beta["channel"] = serde_json::json!("beta");
        v2["packages"]
            .as_array_mut()
            .context("missing packages")?
            .push(beta);
        let stable = parse_packages(serde_json::from_value(v2)?, root, false)?;
        assert_eq!(stable.manifest_version, Some(11));
        assert_eq!(stable.packages.len(), 1);
        assert_eq!(stable.packages[0].channel.as_deref(), Some("stable"));
        Ok(())
    }

    #[test]
    fn installed_beta_does_not_offer_an_older_stable_as_an_update() -> Result<()> {
        tokio::runtime::Builder::new_current_thread()
            .build()?
            .block_on(async {
                let temp = InstanceStaging::create(&std::env::temp_dir()).await?;
                let runtime = install_root(&temp.0).join("25");
                fs::create_dir_all(runtime.join("bin")).await?;
                fs::write(runtime.join(JAVA), b"placeholder").await?;
                let receipt = InstalledPackage {
                    sha256: "ab".repeat(32),
                    manifest_version: Some(11),
                };
                fs::write(runtime.join(INSTALL_MARKER), serde_json::to_vec(&receipt)?).await?;
                for (manifest_version, hash, update) in [
                    (None, "cd", false),
                    (Some(10), "cd", false),
                    (Some(11), "cd", true),
                    (Some(12), "cd", true),
                    (Some(12), "AB", false),
                ] {
                    let mut release = McjreRelease {
                        major: 25,
                        version: "25+1".into(),
                        revision: None,
                        beta: false,
                        fingerprint: hash.repeat(32),
                        installed: false,
                        update_available: false,
                        manifest_version,
                    };
                    refresh_installed(&temp.0, &mut release);
                    assert!(release.installed);
                    assert_eq!(
                        release.update_available, update,
                        "{manifest_version:?} {hash}"
                    );
                }
                Ok(())
            })
    }

    #[test]
    #[ignore = "queries the published stable and beta catalogs without installing Java"]
    fn queries_live_stable_and_beta_catalogs() -> Result<()> {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(async {
                let temp = InstanceStaging::create(&std::env::temp_dir()).await?;
                let client = super::super::http_client()?;
                for allow_beta in [false, true] {
                    let releases = catalog(&temp.0, &client, allow_beta).await?;
                    println!("allow_beta={allow_beta}: {releases:#?}");
                    let first = releases.first().context("empty MCJRE catalog")?;
                    assert!(allow_beta || !first.beta);
                    assert!(releases.iter().all(|release| release.beta == first.beta));
                }
                Ok(())
            })
    }
}
