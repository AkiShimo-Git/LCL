use crate::{game, instance_files::resolve_directory, startup::open_unredirected};
use anyhow::{Context, Result, ensure};
use sha1::{Digest, Sha1};
use std::{
    fs::{File, OpenOptions},
    io::{self, ErrorKind, Read, Seek},
    path::Path,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

mod mp4;
#[cfg(test)]
mod tests;

const MAX_BYTES: u64 = 256 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// Synchronous; the caller runs the entire import on its blocking worker.
pub(crate) fn import_video(data: &Path, source: &Path) -> Result<String> {
    let extension = source.extension().and_then(|s| s.to_str()).unwrap_or("");
    let is_mp4 = extension.eq_ignore_ascii_case("mp4");
    ensure!(
        is_mp4 || extension.eq_ignore_ascii_case("avi"),
        "请选择 MP4 或 AVI 视频"
    );
    let mut input = open_video(source)?;
    let size = checked_size(&input)?;
    let format = if is_mp4 {
        (!mp4::native(&mut input, size)?).then_some("mov")
    } else {
        let mut header = [0; 32];
        input.read_exact(&mut header).context("AVI 文件不完整")?;
        let riff_size = u32::from_le_bytes(header[4..8].try_into()?) as u64;
        let list_size = u32::from_le_bytes(header[16..20].try_into()?) as u64;
        ensure!(
            &header[..4] == b"RIFF"
                && &header[8..16] == b"AVI LIST"
                && &header[20..28] == b"hdrlavih"
                && header[28..] == 56u32.to_le_bytes()
                && list_size >= 68
                && list_size + 12 <= riff_size
                && riff_size + 8 <= size,
            "无效的 AVI 视频"
        );
        Some("avi")
    };
    let converter = if let Some(format) = format {
        let executable = super::ffmpeg::executable(data)?;
        ensure!(executable.is_absolute(), "FFmpeg 路径无效");
        Some(command(&executable, format))
    } else {
        None
    };
    input.rewind()?;

    let directory =
        resolve_directory(data, Path::new("appearance"), true)?.context("无法建立背景视频目录")?;
    let mut part = game::TemporaryFile::beside(&directory.join("video.mp4"));
    let mut options = OpenOptions::new();
    options.read(true).write(true).create_new(true);
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::share_mode(&mut options, 0);
    // Don't let the cleanup guard delete a pre-existing part on create_new failure.
    let mut output = options
        .open(&part.0)
        .inspect_err(|_| part.0.clear())
        .context("无法创建临时视频文件")?;
    if let Some(mut converter) = converter {
        let mut child = converter
            .stdin(input)
            .stdout(output.try_clone()?)
            .spawn()
            .context("无法启动 FFmpeg")?;
        drop(converter);
        wait(&mut child, &output, TIMEOUT)?;
        let size = checked_size(&output)?;
        ensure!(
            mp4::native(&mut output, size)?,
            "转码未生成可播放的 H.264 视频"
        );
    } else {
        let copied = io::copy(&mut input.take(size + 1), &mut output)?;
        ensure!(copied == size, "导入期间视频文件发生变化");
    }

    let name = filename(output)?;
    let destination = directory.join(&name);
    match game::publish_new_file(&part.0, &destination) {
        Ok(()) => (),
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {
            ensure!(
                filename(open_video(&destination)?)? == name,
                "已保存的背景视频内容不完整"
            );
        }
        Err(error) => return Err(error).context("保存背景视频失败"),
    }
    Ok(name)
}

fn open_video(path: &Path) -> Result<File> {
    let mut options = OpenOptions::new();
    #[cfg(windows)]
    {
        use std::{
            os::windows::fs::OpenOptionsExt,
            path::{Component, Prefix},
        };
        // Exclude UNC, device namespaces and alternate data streams, and lock out writers.
        for component in path.components() {
            match component {
                Component::Prefix(p) => ensure!(
                    matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)),
                    "请选择本地视频文件"
                ),
                Component::Normal(s) => {
                    ensure!(!s.as_encoded_bytes().contains(&b':'), "视频文件路径无效")
                }
                _ => (),
            }
        }
        options.share_mode(windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ);
    }
    #[cfg(not(windows))]
    ensure!(path.symlink_metadata()?.is_file(), "请选择普通视频文件");
    open_unredirected(options.read(true), path)
}

fn checked_size(file: &File) -> Result<u64> {
    let size = file.metadata()?.len();
    ensure!(size != 0, "视频文件为空");
    ensure!(size <= MAX_BYTES, "背景视频大小不能超过 256 MiB");
    Ok(size)
}

fn filename(mut file: File) -> Result<String> {
    let size = checked_size(&file)?;
    file.rewind()?;
    let mut hash = Sha1::new();
    ensure!(
        io::copy(&mut file.take(size + 1), &mut hash)? == size,
        "视频文件读取不完整"
    );
    Ok(format!("{:x}.mp4", hash.finalize()))
}

#[rustfmt::skip]
fn command(executable: &Path, format: &str) -> Command {
    let mut cmd = Command::new(executable);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x08000000); // CREATE_NO_WINDOW
    // fd: keeps both regular files seekable (including a trailing moov) without
    // granting the demuxer access to paths, playlists or network protocols.
    cmd.env_remove("FFREPORT").stderr(Stdio::null()).args([
        "-nostdin", "-hide_banner", "-loglevel", "error", "-xerror", "-abort_on", "empty_output",
        "-max_alloc", "134217728", "-filter_threads", "2", "-threads", "2",
        "-max_pixels", "16777216", "-max_streams", "16",
        "-protocol_whitelist", "fd", "-format_whitelist", format, "-f", format,
    ]);
    if format == "mov" {
        cmd.args(["-enable_drefs", "0", "-use_absolute_path", "0"]);
    }
    cmd.args([
        "-i", "fd:", "-map", "0:V:0", "-an", "-sn", "-dn", "-map_metadata", "-1", "-map_chapters", "-1",
        "-vf", "scale='min(1920,iw)':'min(1080,ih)':force_original_aspect_ratio=decrease:force_divisible_by=2",
        "-fpsmax", "30", "-c:v", "libx264", "-threads", "2", "-preset", "veryfast", "-crf", "23",
        "-pix_fmt", "yuv420p", "-fs",
    ])
    // -fs may report success on truncation. Force that case above our acceptance limit.
    .arg((MAX_BYTES + 1).to_string())
    .args(["-f", "mp4", "fd:"]);
    cmd
}

fn wait(child: &mut Child, output: &File, timeout: Duration) -> Result<()> {
    let started = Instant::now();
    let result = (|| loop {
        if let Some(status) = child.try_wait()? {
            ensure!(
                status.success(),
                "FFmpeg 视频转码失败，请检查视频文件或编码格式（{status}）"
            );
            return Ok(());
        }
        ensure!(started.elapsed() < timeout, "背景视频转码超时");
        ensure!(
            output.metadata()?.len() <= MAX_BYTES,
            "转码后的视频超过 256 MiB"
        );
        thread::sleep(Duration::from_millis(100));
    })();
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}
