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
struct Manifest {
    schema_version: u32,
    product: String,
    manifest_version: Option<u64>,
    packages: Vec<Package>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct McjreRelease {
    pub major: u32,
    pub version: String,
    pub revision: Option<String>,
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
    fn is_supported(&self) -> bool {
        self.os == "windows"
            && self.arch == "x64"
            && self
                .channel
                .as_deref()
                .is_none_or(|channel| channel == "stable")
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

pub(super) async fn catalog(data: &Path, client: &Client) -> Result<Vec<McjreRelease>> {
    let manifest = fetch_manifest(client).await?;
    let mut releases: Vec<_> = manifest
        .packages
        .into_iter()
        .map(|package| {
            let mut release = McjreRelease {
                major: package.java_major,
                version: package.version,
                revision: package.revision,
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
    report: &mut impl FnMut(Progress),
) -> Result<Option<PathBuf>> {
    resolve(data, client, major, Installation::Automatic, report).await
}

pub(super) async fn install(
    data: &Path,
    client: &Client,
    major: u32,
    expected_fingerprint: Option<&str>,
    report: &mut impl FnMut(Progress),
) -> Result<Option<PathBuf>> {
    resolve(
        data,
        client,
        major,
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

    let manifest = fetch_manifest(client)
        .await
        .context("读取 MCJRE 清单失败")?;
    let Some(package) = manifest
        .packages
        .into_iter()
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
        client,
        package,
        manifest.manifest_version,
        &root,
        &runtime,
        &previous,
        report,
    )
    .await?;
    Ok(Some(java))
}

async fn install_package(
    client: &Client,
    package: Package,
    manifest_version: Option<u64>,
    root: &Path,
    runtime: &Path,
    previous: &Path,
    report: &mut impl FnMut(Progress),
) -> Result<()> {
    let url = package_url(&package)?;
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
    download_archive(client, &url, &package, &archive, report_download)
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
        sha256: package.sha256,
        manifest_version,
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

async fn fetch_manifest(client: &Client) -> Result<Manifest> {
    let mut response = client
        .get(MANIFEST_URL)
        .timeout(Duration::from_secs(8))
        .send()
        .await?
        .error_for_status()?;
    let mut data = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(data.len() + chunk.len() <= MANIFEST_LIMIT, "MCJRE 清单过大");
        data.extend_from_slice(&chunk);
    }
    let mut manifest: Manifest = serde_json::from_slice(&data)?;
    ensure!(
        (manifest.schema_version == 1
            || (manifest.schema_version == 2 && manifest.manifest_version.is_some()))
            && manifest.product == "MCJRE",
        "不支持的 MCJRE 清单格式"
    );
    manifest.packages.retain(Package::is_supported);
    let mut majors = std::collections::HashSet::new();
    for package in &manifest.packages {
        ensure!(
            majors.insert(package.java_major),
            "MCJRE 清单包含重复的 Java 版本"
        );
        ensure!(
            manifest.schema_version == 1
                || (package.revision.is_some() && package.archive_format.is_some()),
            "MCJRE 清单缺少修订或压缩格式"
        );
        package_url(package)?;
    }
    Ok(manifest)
}

fn package_url(package: &Package) -> Result<Url> {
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
    let mut url = Url::parse(MANIFEST_URL)?;
    url.path_segments_mut()
        .expect("MCJRE manifest URL has path segments")
        .pop()
        .push(&package.file);
    Ok(url)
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
                assert!(!release(catalog(&temp.0, &client).await?)?.installed);
                let runtime = temp.0.join("runtime/mcjre/25");
                let java = runtime.join(JAVA);
                fs::create_dir_all(java.parent().context("runtime directory missing")?).await?;
                fs::write(&java, b"legacy runtime placeholder").await?;
                fs::write(runtime.join(INSTALL_MARKER), b"ok").await?;
                let legacy = release(catalog(&temp.0, &client).await?)?;
                assert!(legacy.installed && legacy.update_available);
                let changed = install(&temp.0, &client, 25, Some("stale"), &mut |_| {
                    panic!("a changed release was downloaded")
                })
                .await
                .expect_err("changed release must be rejected");
                assert!(changed.to_string().contains("发布包已变更"));
                assert_eq!(fs::read(runtime.join(INSTALL_MARKER)).await?, b"ok");
                let installed =
                    install(&temp.0, &client, 25, Some(&legacy.fingerprint), &mut |_| {})
                        .await?
                        .context("Java 25 missing from MCJRE")?;
                assert_eq!(installed, java);
                assert!(matches_java(&java, 25).await);
                let updated = release(catalog(&temp.0, &client).await?)?;
                assert!(updated.installed && !updated.update_available);
                let cache_client = Client::builder().timeout(Duration::from_nanos(1)).build()?;
                assert_eq!(
                    ensure(&temp.0, &cache_client, 25, &mut |_| panic!("cache miss")).await?,
                    Some(java)
                );
                assert!(
                    ensure(&temp.0, &client, 999, &mut |_| panic!(
                        "unsupported download"
                    ))
                    .await?
                    .is_none()
                );
                Ok(())
            })
    }
}
