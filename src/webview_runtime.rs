use std::{
    fs::{self, OpenOptions},
    os::windows::{fs::OpenOptionsExt, process::CommandExt},
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail, ensure};
use dioxus::desktop::wry;
use reqwest::redirect::Policy;
use tokio::io::AsyncWriteExt;
use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;

use crate::authenticode::verify_microsoft_signature;

const BOOTSTRAPPER_URL: &str = "https://go.microsoft.com/fwlink/p/?LinkId=2124703";
const MAX_INSTALLER_BYTES: u64 = 16 * 1024 * 1024;
const CREATE_NO_WINDOW: u32 = 0x08000000;

pub fn ensure_installed(cache: &Path) -> Result<()> {
    // Wry uses the same WebView2 loader API to create the browser.
    if wry::webview_version().is_ok() {
        return Ok(());
    }

    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(cache.join(".webview2-install.lock"))?;
    lock.lock().context("等待 WebView2 安装锁失败")?;
    if wry::webview_version().is_ok() {
        return Ok(());
    }

    let installer = Bootstrapper::new(cache)?;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(download(&installer.path))
        .context("下载 Microsoft WebView2 安装程序失败")?;

    // Keep the verified file open without write/delete sharing while launching it.
    let verified = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(&installer.path)?;
    verify_microsoft_signature(&installer.path, &verified)?;
    let status = Command::new(&installer.path)
        .args(["/silent", "/install"])
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .context("无法运行 Microsoft WebView2 安装程序")?;

    // Another application or Windows Update could finish installing concurrently.
    if wry::webview_version().is_ok() {
        return Ok(());
    }
    bail!("Microsoft WebView2 安装后仍无法使用（{status}）")
}

struct Bootstrapper {
    path: PathBuf,
    directory: PathBuf,
}

impl Bootstrapper {
    fn new(cache: &Path) -> Result<Self> {
        let timestamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let directory = cache.join(format!("webview2-{}-{timestamp}", std::process::id()));
        fs::create_dir(&directory)?;
        let path = directory.join("MicrosoftEdgeWebview2Setup.exe");
        Ok(Self { path, directory })
    }
}

impl Drop for Bootstrapper {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
        let _ = fs::remove_dir(&self.directory);
    }
}

async fn download(path: &Path) -> Result<()> {
    let client = reqwest::Client::builder()
        .https_only(true)
        .redirect(Policy::custom(|attempt| {
            let host = attempt.url().host_str().unwrap_or_default();
            if attempt.previous().len() < 5
                && attempt.url().scheme() == "https"
                && (host == "microsoft.com" || host.ends_with(".microsoft.com"))
            {
                attempt.follow()
            } else {
                attempt.error("WebView2 下载重定向地址不受信任")
            }
        }))
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(90))
        .build()?;
    let mut response = client
        .get(BOOTSTRAPPER_URL)
        .send()
        .await?
        .error_for_status()?;
    let mut file = tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .await?;
    let mut size = 0;
    while let Some(chunk) = response.chunk().await? {
        size += chunk.len() as u64;
        ensure!(
            size <= MAX_INSTALLER_BYTES,
            "WebView2 安装程序超出下载大小限制"
        );
        file.write_all(&chunk).await?;
    }
    file.flush().await?;
    Ok(())
}

pub(crate) fn disable_autofill(
    webview: &dioxus::desktop::wry::WebView,
) -> windows_core::Result<()> {
    use dioxus::desktop::wry::WebViewExtWindows;
    use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Settings4;
    use windows_core::Interface;

    // Dioxus calls this on the window thread that owns the WebView2 controller.
    unsafe {
        webview
            .webview()
            .Settings()?
            .cast::<ICoreWebView2Settings4>()?
            .SetIsGeneralAutofillEnabled(false)
    }
}
