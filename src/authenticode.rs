use std::{
    fs::File,
    mem::size_of,
    os::windows::{ffi::OsStrExt, io::AsRawHandle},
    path::Path,
    ptr::null_mut,
    slice,
};

use anyhow::{Context, Result, ensure};
use windows_sys::Win32::{
    Foundation::CERT_E_UNTRUSTEDROOT,
    Security::{
        Cryptography::{
            CERT_CONTEXT, CERT_NAME_ATTR_TYPE, CERT_TRUST_IS_UNTRUSTED_ROOT,
            CRYPT_VERIFY_CERT_SIGN_ISSUER_CERT, CRYPT_VERIFY_CERT_SIGN_SUBJECT_CERT,
            CertGetNameStringW, CryptVerifyCertificateSignatureEx, X509_ASN_ENCODING,
            szOID_ORGANIZATION_NAME,
        },
        WinTrust::{
            CRYPT_PROVIDER_CERT, CRYPT_PROVIDER_DATA, CRYPT_PROVIDER_SGNR,
            WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_DATA, WINTRUST_DATA_0, WINTRUST_FILE_INFO,
            WTD_CHOICE_FILE, WTD_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT, WTD_STATEACTION_CLOSE,
            WTD_STATEACTION_VERIFY, WTD_UI_NONE, WTHelperGetProvCertFromChain,
            WTHelperGetProvSignerFromChain, WTHelperProvDataFromStateData, WinVerifyTrust,
        },
    },
};

/// Keep both files open without write/delete sharing through verification and use.
pub(crate) fn verify_same_publisher(
    current_path: &Path,
    current: &File,
    update_path: &Path,
    update: &File,
) -> Result<()> {
    let current = launcher_signer(current_path, current).context("当前启动器签名校验失败")?;
    let update = launcher_signer(update_path, update).context("更新程序签名校验失败")?;
    ensure!(current == update, "更新程序与当前启动器的签名证书不一致");
    Ok(())
}

fn launcher_signer(path: &Path, file: &File) -> Result<Vec<u8>> {
    with_verified_signer(path, file, Trust::AllowSelfSigned, |cert| {
        let len = cert.cbCertEncoded as usize;
        ensure!(
            !cert.pbCertEncoded.is_null() && len > 0 && len <= isize::MAX as usize,
            "签名证书编码无效"
        );
        // Copy the entire leaf DER before WinTrust releases the certificate context.
        Ok(unsafe { slice::from_raw_parts(cert.pbCertEncoded, len) }.to_vec())
    })
}

pub(crate) fn verify_microsoft_signature(path: &Path, file: &File) -> Result<()> {
    let is_microsoft = with_verified_signer(path, file, Trust::WindowsOnly, |cert| {
        let mut organization = [0_u16; 64];
        let length = unsafe {
            CertGetNameStringW(
                cert,
                CERT_NAME_ATTR_TYPE,
                0,
                szOID_ORGANIZATION_NAME.cast(),
                organization.as_mut_ptr(),
                organization.len() as u32,
            )
        } as usize;
        Ok((1..=organization.len()).contains(&length)
            && organization[..length - 1]
                .iter()
                .copied()
                .eq("Microsoft Corporation".encode_utf16()))
    })
    .context("WebView2 安装程序签名校验失败")?;
    ensure!(
        is_microsoft,
        "WebView2 安装程序签名者不是 Microsoft Corporation"
    );
    Ok(())
}

enum Trust {
    WindowsOnly,
    AllowSelfSigned,
}

struct TrustState {
    policy: windows_sys::core::GUID,
    options: WINTRUST_DATA,
}

impl TrustState {
    fn invoke(&mut self, action: u32) -> i32 {
        self.options.dwStateAction = action;
        unsafe { WinVerifyTrust(null_mut(), &mut self.policy, (&raw mut self.options).cast()) }
    }
}

impl Drop for TrustState {
    fn drop(&mut self) {
        self.invoke(WTD_STATEACTION_CLOSE);
    }
}

fn with_verified_signer<T>(
    path: &Path,
    file: &File,
    trust: Trust,
    inspect: impl FnOnce(&CERT_CONTEXT) -> Result<T>,
) -> Result<T> {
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
    // Drop the state before the filename, target and borrowed file handle go away.
    let mut state = TrustState {
        policy: WINTRUST_ACTION_GENERIC_VERIFY_V2,
        options: WINTRUST_DATA {
            cbStruct: size_of::<WINTRUST_DATA>() as u32,
            dwUIChoice: WTD_UI_NONE,
            dwUnionChoice: WTD_CHOICE_FILE,
            Anonymous: WINTRUST_DATA_0 { pFile: &mut target },
            dwProvFlags: WTD_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT,
            ..Default::default()
        },
    };
    let status = state.invoke(WTD_STATEACTION_VERIFY);
    ensure!(
        status == 0 || (matches!(trust, Trust::AllowSelfSigned) && status == CERT_E_UNTRUSTEDROOT),
        "Authenticode 校验失败（0x{:08X}）",
        status as u32
    );
    let handle = state.options.hWVTStateData;
    ensure!(!handle.is_null(), "缺少签名校验状态");

    // Use the primary signer from this verification, never a timestamp or a separately parsed cert.
    unsafe {
        let provider = WTHelperProvDataFromStateData(handle);
        ensure!(!provider.is_null(), "缺少签名校验数据");
        let signer = WTHelperGetProvSignerFromChain(provider, 0, 0, 0);
        ensure!(!signer.is_null(), "缺少签名者");
        if matches!(trust, Trust::AllowSelfSigned) {
            ensure!(
                (*provider).csSigners == 1
                    && (*signer).dwError == 0
                    && !(*signer).psSigner.is_null(),
                "无法确认唯一有效的启动器签名者"
            );
        }
        let leaf = WTHelperGetProvCertFromChain(signer, 0)
            .as_ref()
            .context("缺少签名证书")?;
        let cert = leaf.pCert.as_ref().context("缺少签名证书上下文")?;
        if status == CERT_E_UNTRUSTEDROOT {
            verify_self_signed(provider, &*signer, leaf)?;
        }
        inspect(cert)
    }
}

// All pointers must belong to the same live WinTrust state, with a non-null leaf.pCert.
unsafe fn verify_self_signed(
    provider: *mut CRYPT_PROVIDER_DATA,
    signer: &CRYPT_PROVIDER_SGNR,
    leaf: &CRYPT_PROVIDER_CERT,
) -> Result<()> {
    let data = unsafe { &*provider };
    let chain = unsafe { signer.pChainContext.as_ref() }.context("缺少签名者证书链")?;
    // An untrusted CA issuing a leaf is not the local self-signed release case.
    ensure!(
        signer.csCertChain == 1 && leaf.fSelfSigned != 0,
        "不受信任的签名者并非自签证书"
    );
    ensure!(
        data.dwError == 0
            && data.dwFinalError == CERT_E_UNTRUSTEDROOT as u32
            && leaf.dwError == CERT_E_UNTRUSTEDROOT as u32
            && leaf.dwCtlError == 0
            && chain.TrustStatus.dwErrorStatus == CERT_TRUST_IS_UNTRUSTED_ROOT,
        "自签证书链存在其他校验错误"
    );
    ensure!(
        !data.padwTrustStepErrors.is_null() && data.cdwTrustStepErrors > 0,
        "缺少签名校验步骤状态"
    );
    let steps = unsafe {
        slice::from_raw_parts(data.padwTrustStepErrors, data.cdwTrustStepErrors as usize)
    };
    ensure!(steps.iter().all(|&error| error == 0), "签名校验步骤失败");
    for index in 0..signer.csCounterSigners {
        let counter = unsafe { WTHelperGetProvSignerFromChain(provider, 0, 1, index).as_ref() }
            .context("缺少时间戳签名者")?;
        let chain = unsafe { counter.pChainContext.as_ref() }.context("缺少时间戳证书链")?;
        ensure!(
            counter.dwError == 0 && chain.TrustStatus.dwErrorStatus == 0,
            "时间戳签名校验失败"
        );
    }
    // Verify the leaf's own signature with its own public key, not just issuer/subject names.
    let valid = unsafe {
        CryptVerifyCertificateSignatureEx(
            0,
            X509_ASN_ENCODING,
            CRYPT_VERIFY_CERT_SIGN_SUBJECT_CERT,
            leaf.pCert.cast(),
            CRYPT_VERIFY_CERT_SIGN_ISSUER_CERT,
            leaf.pCert.cast(),
            0,
            null_mut(),
        )
    };
    ensure!(valid != 0, "签名证书的自签名无效");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs::{self, OpenOptions},
        io::Write,
        os::windows::fs::OpenOptionsExt,
        time::{SystemTime, UNIX_EPOCH},
    };
    use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;

    #[test]
    #[ignore = "requires both signed build-release.ps1 outputs in target/release"]
    fn signed_releases_and_tampered_copy() -> Result<()> {
        let release = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/release");
        let current_path = release.join("Light Craft Launcher.exe");
        let update_path = release.join("Light Craft Launcher x86.exe");
        let mut open = OpenOptions::new();
        open.read(true).share_mode(FILE_SHARE_READ);
        let current = open.open(&current_path)?;
        let update = open.open(&update_path)?;
        verify_same_publisher(&current_path, &current, &update_path, &update)?;
        assert!(verify_microsoft_signature(&current_path, &current).is_err());

        // Change the signed DOS stub, leaving the PE signature and certificate table intact.
        let mut bytes = fs::read(&update_path)?;
        bytes[0x50] ^= 1;
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let path =
            std::env::temp_dir().join(format!("lcl-sign-{}-{nonce}.exe", std::process::id()));
        File::create_new(&path)?.write_all(&bytes)?;
        let tampered = open.open(&path)?;
        let as_update = verify_same_publisher(&current_path, &current, &path, &tampered);
        let as_current = verify_same_publisher(&path, &tampered, &update_path, &update);
        drop(tampered);
        fs::remove_file(&path)?;
        assert!(as_update.is_err() && as_current.is_err());
        Ok(())
    }
}
