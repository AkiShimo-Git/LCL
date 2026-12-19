use super::{Release, client};
use crate::{authenticode, game::publish_new_file, startup};
use anyhow::{Context, Result, bail, ensure};
use sha2::{Digest, Sha256};
use std::{
    env,
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom},
    os::windows::{ffi::OsStrExt, fs::OpenOptionsExt},
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::io::AsyncWriteExt;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_SHARE_READ, GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
};

const LIMIT: u64 = 64 * 1024 * 1024;
const RESTART: &str = "--lcl-updated=";
const PREVIOUS_PREFIX: &str = ".lcl-previous-";
const PREVIOUS_SUFFIX: &str = ".exe";
const STALE_PREVIOUS_AGE: Duration = Duration::from_secs(24 * 60 * 60);

pub(crate) struct StagedUpdate {
    path: PathBuf,
    token: u128,
    digest: [u8; 32],
}

impl Drop for StagedUpdate {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

pub(crate) async fn download(
    cache: &Path,
    release: &Release,
    mut progress: impl FnMut(u64, Option<u64>),
) -> Result<StagedUpdate> {
    let mut response = client()?
        .get(release.url.clone())
        .send()
        .await?
        .error_for_status()?;
    ensure!(
        response.status() == reqwest::StatusCode::OK,
        "启动器下载源响应异常"
    );
    let total = response.content_length();
    ensure!(
        total.is_none_or(|len| (1..=LIMIT).contains(&len)),
        "启动器更新包大小异常"
    );
    let token = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let path = cache.join(format!(".lcl-update-{token}.exe"));
    let file = File::create_new(&path).context("无法创建启动器更新文件")?;
    let mut staged = StagedUpdate {
        path,
        token,
        digest: [0; 32],
    };
    let mut file = tokio::fs::File::from_std(file);
    let mut size = 0;
    let mut last_progress = Instant::now();
    while let Some(chunk) = response.chunk().await? {
        size += chunk.len() as u64;
        ensure!(size <= LIMIT, "启动器更新包过大");
        file.write_all(&chunk).await?;
        if last_progress.elapsed() >= Duration::from_millis(50) || total == Some(size) {
            progress(size, total);
            last_progress = Instant::now();
        }
    }
    ensure!(
        size > 0 && total.is_none_or(|len| size == len),
        "启动器更新包下载不完整"
    );
    file.flush().await?;
    file.sync_all().await?;
    drop(file);
    let expected = release.id.clone();
    tokio::task::spawn_blocking(move || {
        let current = env::current_exe()?;
        let original = locked(&current)?;
        let mut update = locked(&staged.path)?;
        verify_machine(&mut update)?;
        authenticode::verify_same_publisher(&current, &original, &staged.path, &update)?;
        verify_version(&staged.path, &expected)?;
        staged.digest = file_hash(&mut update)?;
        Ok(staged)
    })
    .await?
}

fn previous(cache: &Path, token: u128) -> PathBuf {
    cache.join(format!("{PREVIOUS_PREFIX}{token}{PREVIOUS_SUFFIX}"))
}

pub(crate) fn restart_token() -> Option<u128> {
    env::args_os()
        .nth(1)?
        .to_str()?
        .strip_prefix(RESTART)?
        .parse()
        .ok()
}

pub(crate) fn finish_restart(cache: &Path, token: u128) {
    let _ = fs::remove_file(previous(cache, token));
}

pub(crate) fn cleanup_stale_previous(cache: &Path) {
    cleanup_stale_previous_before(cache, SystemTime::now(), STALE_PREVIOUS_AGE);
}

fn cleanup_stale_previous_before(cache: &Path, now: SystemTime, max_age: Duration) {
    let Ok(entries) = fs::read_dir(cache) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(token) = name
            .to_str()
            .and_then(|name| name.strip_prefix(PREVIOUS_PREFIX))
            .and_then(|name| name.strip_suffix(PREVIOUS_SUFFIX))
        else {
            continue;
        };
        if token.is_empty()
            || !token.bytes().all(|byte| byte.is_ascii_digit())
            || token.parse::<u128>().is_err()
        {
            continue;
        }
        let path = entry.path();
        let Ok(metadata) = fs::symlink_metadata(&path) else {
            continue;
        };
        if !metadata.is_file() || startup::is_redirected(&metadata) {
            continue;
        }
        let stale = metadata
            .modified()
            .ok()
            .and_then(|modified| now.duration_since(modified).ok())
            .is_some_and(|age| age >= max_age);
        if stale {
            let _ = fs::remove_file(path);
        }
    }
}

impl StagedUpdate {
    pub(crate) fn restart(self) -> Result<()> {
        let current = env::current_exe()?;
        let backup = previous(self.path.parent().context("找不到更新目录")?, self.token);
        self.replace(&current, &backup, || {
            Command::new(&current)
                .arg(format!("{RESTART}{}", self.token))
                .spawn()
                .context("无法启动新版本")?;
            Ok(())
        })
    }

    fn replace(
        &self,
        current: &Path,
        backup: &Path,
        launch: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        // Windows permits renaming the running executable, but not overwriting it.
        publish_new_file(current, backup).context("无法备份启动器，请检查目录写入权限")?;
        let mut published = false;
        let result = (|| {
            publish_new_file(&self.path, current).context("无法替换启动器")?;
            published = true;
            // Recheck after moving and keep the verified file locked until CreateProcess returns.
            let mut installed = locked(current)?;
            ensure!(
                file_hash(&mut installed)? == self.digest,
                "更新文件已被更改"
            );
            launch()
        })();
        if let Err(error) = result {
            let restore = if published {
                publish_new_file(current, &self.path)
            } else {
                Ok(())
            }
            .and_then(|()| publish_new_file(backup, current));
            if let Err(restore) = restore {
                bail!(
                    "{error:#}；恢复失败：{restore}，原程序保留在 {}",
                    backup.display()
                );
            }
            return Err(error).context("启动器更新失败，已恢复原程序");
        }
        Ok(())
    }
}

fn locked(path: &Path) -> Result<File> {
    startup::open_unredirected(
        OpenOptions::new().read(true).share_mode(FILE_SHARE_READ),
        path,
    )
}

fn file_hash(file: &mut File) -> Result<[u8; 32]> {
    file.rewind()?;
    let mut hash = Sha256::new();
    ensure!(
        io::copy(&mut file.take(LIMIT + 1), &mut hash)? <= LIMIT,
        "启动器更新包过大"
    );
    Ok(hash.finalize().into())
}

fn verify_machine(file: &mut File) -> Result<()> {
    let mut header = [0u8; 64];
    file.read_exact(&mut header)?;
    ensure!(&header[..2] == b"MZ", "更新包不是 Windows 程序");
    let offset = u32::from_le_bytes(header[60..64].try_into()?);
    file.seek(SeekFrom::Start(u64::from(offset)))?;
    let mut pe = [0u8; 6];
    file.read_exact(&mut pe)?;
    let machine = if cfg!(target_arch = "x86_64") {
        0x8664
    } else {
        0x014c
    };
    ensure!(
        &pe[..4] == b"PE\0\0" && u16::from_le_bytes([pe[4], pe[5]]) == machine,
        "启动器更新包架构不符"
    );
    Ok(())
}

fn verify_version(path: &Path, expected: &str) -> Result<()> {
    let path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    // Query the ProductVersion written by build.rs and assets/launcher-icons.rc.
    let size = unsafe { GetFileVersionInfoSizeW(path.as_ptr(), std::ptr::null_mut()) };
    ensure!(
        (1..=1024 * 1024).contains(&size),
        "启动器更新包缺少版本信息"
    );
    let mut data = vec![0u32; size.div_ceil(4) as usize];
    let mut value = std::ptr::null_mut();
    let mut len = 0;
    let expected: Vec<_> = expected.encode_utf16().chain([0]).collect();
    // VerQueryValueW returns a UTF-16 string in the version buffer, including the NUL.
    let matches = unsafe {
        GetFileVersionInfoW(path.as_ptr(), 0, size, data.as_mut_ptr().cast()) != 0
            && VerQueryValueW(
                data.as_ptr().cast(),
                windows_sys::core::w!("\\StringFileInfo\\080404B0\\ProductVersion"),
                &mut value,
                &mut len,
            ) != 0
            && !value.is_null()
            && len as usize == expected.len()
            && std::slice::from_raw_parts(value.cast::<u16>(), len as usize) == expected
    };
    ensure!(matches, "启动器更新包的版本与清单不一致");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_only_stale_regular_previous_backups() -> Result<()> {
        let now = SystemTime::now();
        let token = now.duration_since(UNIX_EPOCH)?.as_nanos();
        let root = env::temp_dir().join(format!("lcl-stale-{}-{token}", std::process::id()));
        fs::create_dir(&root)?;
        let old = now - Duration::from_secs(7200);
        let preserved = [
            ".lcl-previous-456.exe",
            "other.exe",
            ".lcl-previous-abc.exe",
            ".lcl-previous-1.txt",
            ".lcl-previous-.exe",
            ".lcl-previous-340282366920938463463374607431768211456.exe",
            ".lcl-previous-１２３.exe",
            ".lcl-previous-789.exe",
        ];
        for name in std::iter::once(".lcl-previous-123.exe").chain(preserved) {
            File::create_new(root.join(name))?.set_modified(old)?;
        }
        File::options()
            .write(true)
            .open(root.join(".lcl-previous-456.exe"))?
            .set_modified(now)?;
        File::options()
            .write(true)
            .open(root.join(".lcl-previous-789.exe"))?
            .set_modified(now + Duration::from_secs(7200))?;
        let directory = root.join(".lcl-previous-999.exe");
        fs::create_dir(&directory)?;
        cleanup_stale_previous_before(&root, now, Duration::from_secs(3600));
        assert!(!root.join(".lcl-previous-123.exe").exists());
        for name in preserved {
            assert!(root.join(name).is_file(), "{name}");
            fs::remove_file(root.join(name))?;
        }
        assert!(directory.is_dir());
        fs::remove_dir(directory)?;
        fs::remove_dir(&root)?;
        cleanup_stale_previous_before(&root, now, Duration::from_secs(3600));
        Ok(())
    }

    #[test]
    fn checks_embedded_version_and_architecture() -> Result<()> {
        let path = env::current_exe()?;
        verify_machine(&mut File::open(&path)?)?;
        verify_version(&path, crate::launcher_update::CURRENT_ID)?;
        assert!(verify_version(&path, "not-this-version").is_err());
        Ok(())
    }

    #[test]
    fn replacement_preserves_original_on_failure_and_cleans_up_after_success() -> Result<()> {
        let token = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let root = env::temp_dir().join(format!("lcl-replace-{}-{token}", std::process::id()));
        fs::create_dir(&root)?;
        let current = root.join("LCL test.exe");
        let backup = previous(&root, token);
        let staged = StagedUpdate {
            path: root.join("staged.exe"),
            token,
            digest: Sha256::digest(b"new").into(),
        };
        fs::write(&current, b"old")?;
        assert!(
            staged
                .replace(&current, &backup, || panic!("missing file"))
                .is_err()
        );
        assert_eq!(fs::read(&current)?, b"old");
        fs::write(&staged.path, b"changed")?;
        assert!(
            staged
                .replace(&current, &backup, || panic!("changed file"))
                .is_err()
        );
        assert_eq!(fs::read(&current)?, b"old");
        fs::write(&staged.path, b"new")?;
        assert!(
            staged
                .replace(&current, &backup, || bail!("spawn failed"))
                .is_err()
        );
        assert_eq!(fs::read(&current)?, b"old");
        assert!(!backup.exists());
        staged.replace(&current, &backup, || Ok(()))?;
        assert_eq!(fs::read(&current)?, b"new");
        assert_eq!(fs::read(&backup)?, b"old");
        finish_restart(&root, token);
        fs::remove_file(&current)?;
        fs::remove_dir(&root)?;
        Ok(())
    }
}
