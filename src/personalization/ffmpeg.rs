use crate::{game::TemporaryFile, startup};
use anyhow::{Context, Result, ensure};
use reqwest::{Client, StatusCode, Url, redirect::Policy};
use sha2::{Digest, Sha256};
#[cfg(windows)]
use std::os::windows::fs::OpenOptionsExt;
use std::{
    fmt,
    fs::{self, File, OpenOptions},
    io::{self, BufReader, ErrorKind, Read, Seek},
    mem::ManuallyDrop,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{io::AsyncWriteExt, task::spawn_blocking};
#[cfg(windows)]
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
    FILE_SHARE_READ, FILE_SHARE_WRITE,
};

const URL: &str =
    "https://github.com/GyanD/codexffmpeg/releases/download/9.1/ffmpeg-9.1-essentials_build.zip";
const ZIP_SIZE: u64 = 119_467_219;
const ZIP_SHA256: &str = "b9bbbb3acece000cbeec994f856649354e52c773807841e78908374b24d658fd";
const ENTRY: &str = "ffmpeg-9.1-essentials_build/bin/ffmpeg.exe";
const EXE_SIZE: u64 = 110_590_976;
const EXE_SHA256: &str = "ed8f66cb877087a96f5bbb40a2944f0e764f2ad8870d5cb647360d912e62bc07";

#[derive(Debug)]
pub(crate) struct DownloadRequired;

impl fmt::Display for DownloadRequired {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("视频转码需要下载 FFmpeg 9.1")
    }
}

impl std::error::Error for DownloadRequired {}

fn windows_x64() -> bool {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::SystemInformation::{
            GetNativeSystemInfo, PROCESSOR_ARCHITECTURE_AMD64, SYSTEM_INFO,
        };
        // The 32-bit launcher can also run on x64 Windows.
        let mut info = SYSTEM_INFO::default();
        unsafe {
            GetNativeSystemInfo(&mut info);
            info.Anonymous.Anonymous.wProcessorArchitecture == PROCESSOR_ARCHITECTURE_AMD64
        }
    }
    #[cfg(not(windows))]
    false
}

// Hold each checked directory without delete sharing until the file operation finishes.
fn cache_path(data: &Path, create: bool) -> Result<(PathBuf, Vec<File>)> {
    ensure!(windows_x64(), "视频转码仅支持 Windows x64");
    let data = std::path::absolute(data)?;
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        ensure!(
            matches!(data.components().next(), Some(Component::Prefix(p))
                if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))),
            "FFmpeg 缓存必须位于本地磁盘"
        );
    }
    let directory = data.join("tools").join("ffmpeg-9.1");
    let mut dirs = Vec::new();
    for dir in directory.ancestors().collect::<Vec<_>>().into_iter().rev() {
        if create && dir.starts_with(&data) {
            startup::ensure_data_dir(dir)?;
        }
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(windows)]
        options
            .access_mode(FILE_READ_ATTRIBUTES)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT);
        let handle = match options.open(dir) {
            Err(e) if !create && e.kind() == ErrorKind::NotFound => {
                return Err(DownloadRequired.into());
            }
            result => result.with_context(|| format!("打开 FFmpeg 缓存目录 {}", dir.display()))?,
        };
        let meta = handle.metadata()?;
        ensure!(
            meta.is_dir() && !startup::is_redirected(&meta),
            "FFmpeg 缓存路径不是普通目录"
        );
        dirs.push(handle);
    }
    Ok((directory.join("ffmpeg.exe"), dirs))
}

fn verified(file: &mut File, size: u64, sha256: &str) -> Result<bool> {
    if file.metadata()?.len() != size {
        return Ok(false);
    }
    file.rewind()?;
    let mut hash = Sha256::new();
    let bytes = io::copy(&mut file.take(size + 1), &mut hash)?;
    Ok(bytes == size && format!("{:x}", hash.finalize()) == sha256)
}

fn cached(path: &Path) -> Result<bool> {
    let mut options = OpenOptions::new();
    #[cfg(windows)]
    options.share_mode(FILE_SHARE_READ);
    match startup::open_unredirected(options.read(true), path) {
        Ok(mut file) => verified(&mut file, EXE_SIZE, EXE_SHA256),
        Err(e)
            if e.downcast_ref::<io::Error>()
                .is_some_and(|e| e.kind() == ErrorKind::NotFound) =>
        {
            Ok(false)
        }
        Err(e) => Err(e),
    }
}

pub(crate) fn executable(data: &Path) -> Result<PathBuf> {
    let (path, _dirs) = cache_path(data, false)?;
    if !cached(&path)? {
        return Err(DownloadRequired.into());
    }
    Ok(path)
}

fn allowed_redirect(url: &Url) -> bool {
    url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
        && matches!(
            url.host_str(),
            Some("release-assets.githubusercontent.com" | "objects.githubusercontent.com")
        )
}

fn temporary(path: &Path) -> Result<(TemporaryFile, File)> {
    // A pre-existing part is not ours to remove if create_new fails.
    let part = ManuallyDrop::new(TemporaryFile::beside(path));
    let mut options = OpenOptions::new();
    #[cfg(windows)]
    options.share_mode(0);
    let file =
        startup::open_unredirected(options.read(true).write(true).create_new(true), &part.0)?;
    Ok((ManuallyDrop::into_inner(part), file))
}

/// Called only after the user approves downloading the transcoder.
pub(crate) async fn download(data: &Path) -> Result<()> {
    let (path, dirs) = cache_path(data, true)?;
    let check = path.clone();
    if spawn_blocking(move || cached(&check)).await?? {
        return Ok(());
    }
    let mut response = Client::builder()
        .https_only(true)
        .referer(false)
        .redirect(Policy::custom(|attempt| {
            if attempt.previous().len() <= 3 && allowed_redirect(attempt.url()) {
                attempt.follow()
            } else {
                attempt.error("FFmpeg 下载重定向地址不受信任")
            }
        }))
        .user_agent(crate::LAUNCHER_USER_AGENT)
        .connect_timeout(Duration::from_secs(12))
        .read_timeout(Duration::from_secs(30))
        .timeout(Duration::from_secs(600))
        .build()?
        .get(URL)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(reqwest::Error::without_url)
        .context("下载 FFmpeg 失败")?;
    ensure!(response.status() == StatusCode::OK, "FFmpeg 下载响应异常");
    ensure!(
        response.content_length().is_none_or(|n| n == ZIP_SIZE),
        "FFmpeg 压缩包大小异常"
    );
    let (part, file) = temporary(&path)?;
    let mut output =
        tokio::io::BufWriter::with_capacity(128 * 1024, tokio::fs::File::from_std(file));
    let mut size = 0;
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(reqwest::Error::without_url)?
    {
        size += chunk.len() as u64;
        ensure!(size <= ZIP_SIZE, "FFmpeg 压缩包过大");
        output.write_all(&chunk).await?;
    }
    ensure!(size == ZIP_SIZE, "FFmpeg 压缩包下载不完整");
    output.flush().await?;
    let archive = output.into_inner().into_std().await;
    spawn_blocking(move || {
        let _dirs = dirs;
        let _part = part;
        install(&path, archive)
    })
    .await?
}

fn install(path: &Path, mut file: File) -> Result<()> {
    ensure!(
        verified(&mut file, ZIP_SIZE, ZIP_SHA256)?,
        "FFmpeg 压缩包校验失败"
    );
    let mut archive = zip::ZipArchive::new(BufReader::new(file))?;
    let entry = archive.by_name(ENTRY)?;
    ensure!(
        entry.is_file() && entry.size() == EXE_SIZE,
        "FFmpeg 程序条目无效"
    );
    let (part, mut output) = temporary(path)?;
    let bytes = io::copy(&mut entry.take(EXE_SIZE + 1), &mut output)?;
    ensure!(
        bytes == EXE_SIZE && verified(&mut output, EXE_SIZE, EXE_SHA256)?,
        "FFmpeg 程序校验失败"
    );
    output.sync_all()?;
    if !cached(path)? {
        drop(output);
        fs::rename(&part.0, path).context("保存 FFmpeg 程序失败")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_allows_https_release_assets() {
        let allowed = |s| allowed_redirect(&Url::parse(s).unwrap());
        assert!(allowed(
            "https://release-assets.githubusercontent.com/a?sig=1"
        ));
        assert!(allowed("https://objects.githubusercontent.com/a"));
        for url in [
            "http://release-assets.githubusercontent.com/a",
            "https://objects.githubusercontent.com.invalid/a",
            "https://objects.githubusercontent.com:8443/a",
            "https://user@objects.githubusercontent.com/a",
        ] {
            assert!(!allowed(url), "{url}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn lookup_never_creates_or_repairs_files() -> Result<()> {
        if !windows_x64() {
            return Ok(());
        }
        let root = std::env::temp_dir().join(format!("lcl-ffmpeg-{}", std::process::id()));
        fs::create_dir(&root)?;
        assert!(executable(&root).unwrap_err().is::<DownloadRequired>());
        assert!(fs::read_dir(&root)?.next().is_none());
        let path = cache_path(&root, true)?.0;
        assert!(executable(&root).unwrap_err().is::<DownloadRequired>());
        fs::write(&path, b"invalid")?;
        assert!(executable(&root).unwrap_err().is::<DownloadRequired>());
        assert_eq!(fs::read(&path)?, b"invalid");
        fs::remove_file(&path)?;
        fs::create_dir(&path)?;
        assert!(!executable(&root).unwrap_err().is::<DownloadRequired>());
        fs::remove_dir(&path)?;
        fs::remove_dir(path.parent().unwrap())?;
        fs::remove_dir(root.join("tools"))?;
        fs::remove_dir(root)?;
        Ok(())
    }
}
