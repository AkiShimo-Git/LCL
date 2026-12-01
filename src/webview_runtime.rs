use std::{
    fs::{self, File, OpenOptions},
    mem::size_of,
    os::windows::{ffi::OsStrExt, fs::OpenOptionsExt, io::AsRawHandle, process::CommandExt},
    path::{Path, PathBuf},
    process::Command,
    ptr::null_mut,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail, ensure};
use dioxus::desktop::wry;
use reqwest::redirect::Policy;
use tokio::io::AsyncWriteExt;
use windows_sys::Win32::{
    Security::{
        Cryptography::{CERT_NAME_ATTR_TYPE, CertGetNameStringW, szOID_ORGANIZATION_NAME},
        WinTrust::{
            WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_DATA, WINTRUST_DATA_0, WINTRUST_FILE_INFO,
            WTD_CHOICE_FILE, WTD_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT, WTD_STATEACTION_CLOSE,
            WTD_STATEACTION_VERIFY, WTD_UI_NONE, WTHelperGetProvCertFromChain,
            WTHelperGetProvSignerFromChain, WTHelperProvDataFromStateData, WinVerifyTrust,
        },
    },
    Storage::FileSystem::FILE_SHARE_READ,
};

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

fn verify_microsoft_signature(path: &Path, file: &File) -> Result<()> {
    let filename = path
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect::<Vec<_>>();
    let mut target = WINTRUST_FILE_INFO {
        cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: filename.as_ptr(),
        hFile: file.as_raw_handle(),
        ..Default::default()
    };
    let mut options = WINTRUST_DATA {
        cbStruct: size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        dwUnionChoice: WTD_CHOICE_FILE,
        Anonymous: WINTRUST_DATA_0 { pFile: &mut target },
        dwStateAction: WTD_STATEACTION_VERIFY,
        dwProvFlags: WTD_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT,
        ..Default::default()
    };
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    // The filename, read handle, and target remain valid through both WinVerifyTrust calls.
    let (status, is_microsoft) = unsafe {
        let status = WinVerifyTrust(null_mut(), &mut action, (&raw mut options).cast());
        let is_microsoft = status == 0 && microsoft_signer(options.hWVTStateData);
        options.dwStateAction = WTD_STATEACTION_CLOSE;
        WinVerifyTrust(null_mut(), &mut action, (&raw mut options).cast());
        (status, is_microsoft)
    };
    ensure!(
        status == 0,
        "WebView2 安装程序签名校验失败（0x{:08X}）",
        status as u32
    );
    ensure!(
        is_microsoft,
        "WebView2 安装程序签名者不是 Microsoft Corporation"
    );
    Ok(())
}

unsafe fn microsoft_signer(state: windows_sys::Win32::Foundation::HANDLE) -> bool {
    // Trust-provider data and certificates are owned by the verification state.
    unsafe {
        let provider = WTHelperProvDataFromStateData(state);
        if provider.is_null() {
            return false;
        }
        let signer = WTHelperGetProvSignerFromChain(provider, 0, 0, 0);
        if signer.is_null() {
            return false;
        }
        let certificate = WTHelperGetProvCertFromChain(signer, 0);
        if certificate.is_null() || (*certificate).pCert.is_null() {
            return false;
        }
        let mut organization = [0_u16; 64];
        let length = CertGetNameStringW(
            (*certificate).pCert,
            CERT_NAME_ATTR_TYPE,
            0,
            szOID_ORGANIZATION_NAME.cast(),
            organization.as_mut_ptr(),
            organization.len() as u32,
        ) as usize;
        length > 0
            && String::from_utf16_lossy(&organization[..length - 1]) == "Microsoft Corporation"
    }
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

