use crate::{
    game,
    startup::{ensure_data_dir, is_redirected, open_unredirected},
};
use anyhow::{Context, Result, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use regex::Regex;
use sha1::{Digest, Sha1};
#[cfg(windows)]
use std::os::windows::fs::OpenOptionsExt;
use std::{
    fs::{self, File, OpenOptions},
    io::{ErrorKind, Read, Write},
    mem::ManuallyDrop,
    path::{Path, PathBuf},
    sync::LazyLock,
};
#[cfg(windows)]
use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;

const MAX_HTML: u64 = 1024 * 1024;
const MAX_URL: usize = 2 * 1024 * 1024;
const URL_PREFIX: &str = "data:text/html;base64,";

pub(crate) fn import_web(data: &Path, source: &Path) -> Result<(String, String)> {
    ensure!(
        source.extension().is_some_and(|ext| {
            ext.eq_ignore_ascii_case("html") || ext.eq_ignore_ascii_case("htm")
        }),
        "请选择 .html 或 .htm 网页背景"
    );
    let (source, _source_dirs) = local_file(source, false)?;
    let html = read_html(&source)?;
    let url = data_url(&html)?;
    let name = file_name(&html);
    let (destination, _dirs) = local_file(&data.join("appearance").join(&name), true)?;
    // Only clean up a part file we actually created.
    let temporary = ManuallyDrop::new(game::TemporaryFile::beside(&destination));
    let mut options = OpenOptions::new();
    #[cfg(windows)]
    options.share_mode(0);
    let output = open_unredirected(options.write(true).create_new(true), &temporary.0)?;
    let temporary = ManuallyDrop::into_inner(temporary);
    let mut output = output;
    output
        .write_all(html.as_bytes())
        .context("写入网页背景失败")?;
    output.flush().context("保存网页背景失败")?;
    drop(output);

    match game::publish_new_file(&temporary.0, &destination) {
        Ok(()) => (),
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {
            ensure!(read_html(&destination)? == html, "已保存的网页背景内容不符");
        }
        Err(error) => return Err(error).context("保存网页背景失败"),
    }
    Ok((name, url))
}

pub(crate) fn load_web(data: &Path, name: &str) -> Result<String> {
    ensure!(
        name.strip_suffix(".html").is_some_and(|hash| {
            hash.len() == 40 && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        }),
        "网页背景文件名无效"
    );
    let (path, _dirs) = local_file(&data.join("appearance").join(name), false)?;
    let html = read_html(&path)?;
    ensure!(
        file_name(&html) == name,
        "网页背景已损坏或被修改，请重新导入"
    );
    data_url(&html)
}

fn file_name(html: &str) -> String {
    format!("{:x}.html", Sha1::digest(html.as_bytes()))
}

// Walk from the root before opening any child. Keep the Windows directory handles
// open without delete sharing so checked parents cannot be renamed underneath us.
fn local_file(path: &Path, create_parent: bool) -> Result<(PathBuf, Vec<File>)> {
    let path = std::path::absolute(path).context("网页背景路径无效")?;
    #[cfg(windows)]
    require_local_drive(&path)?;
    let parent = path.parent().context("网页背景路径缺少父目录")?;
    let mut dirs = Vec::new();
    for dir in parent.ancestors().collect::<Vec<_>>().into_iter().rev() {
        if create_parent && dir == parent {
            ensure_data_dir(dir)?;
        }
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(windows)]
        {
            use windows_sys::Win32::Storage::FileSystem::{
                FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
                FILE_SHARE_WRITE,
            };
            options
                .access_mode(FILE_READ_ATTRIBUTES)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT);
        }
        #[cfg(not(windows))]
        ensure!(
            fs::symlink_metadata(dir)?.is_dir(),
            "网页背景路径不是普通目录"
        );
        let handle = options
            .open(dir)
            .with_context(|| format!("打开网页背景目录 {}", dir.display()))?;
        let meta = handle.metadata()?;
        ensure!(
            meta.is_dir() && !is_redirected(&meta),
            "网页背景目录已重定向"
        );
        dirs.push(handle);
    }
    Ok((path, dirs))
}

#[cfg(windows)]
fn require_local_drive(path: &Path) -> Result<()> {
    use std::path::{Component, Prefix};
    use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;

    let mut parts = path.components();
    let drive = match parts.next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => letter,
            _ => anyhow::bail!("网页背景不支持网络或设备路径"),
        },
        _ => anyhow::bail!("网页背景缺少本地盘符"),
    };
    ensure!(
        parts.all(|part| !part.as_os_str().as_encoded_bytes().contains(&b':')),
        "网页背景不支持备用数据流"
    );
    let root = [drive as u16, b':' as u16, b'\\' as u16, 0];
    // NUL-terminated drive root. Accept removable, fixed, CD-ROM and RAM disks only.
    let kind = unsafe { GetDriveTypeW(root.as_ptr()) };
    ensure!(matches!(kind, 2 | 3 | 5 | 6), "网页背景必须位于本地磁盘");
    Ok(())
}

fn read_html(path: &Path) -> Result<String> {
    let meta = fs::symlink_metadata(path).context("无法读取网页背景文件信息")?;
    ensure!(
        meta.is_file() && !is_redirected(&meta),
        "网页背景不是普通文件"
    );
    let mut options = OpenOptions::new();
    #[cfg(windows)]
    options.share_mode(FILE_SHARE_READ);
    let file = open_unredirected(options.read(true), path)?;
    let size = file.metadata()?.len();
    ensure!(size > 0, "网页背景文件为空");
    ensure!(size <= MAX_HTML, "网页背景不能超过 1 MiB");
    let mut bytes = Vec::new();
    file.take(MAX_HTML + 1)
        .read_to_end(&mut bytes)
        .context("读取网页背景失败")?;
    ensure!(bytes.len() as u64 == size, "读取期间网页背景大小发生变化");
    String::from_utf8(bytes).context("网页背景必须使用 UTF-8 编码")
}

fn data_url(html: &str) -> Result<String> {
    // A file-type sanity check, not a sanitizer. All source markup is untrusted.
    static HTML_START: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?is)\A\s*(?:<!--.*?-->\s*)*(?:<!doctype\s+html\b[^>]*>\s*)?",
            r"(?:<!--.*?-->\s*)*<(?:html|head|meta|title|body|style|script|canvas|svg|div|main|section|img|video)(?:\s[^>]*|/)?>"
        ))
        .unwrap()
    });
    let html = html.strip_prefix('\u{feff}').unwrap_or(html);
    ensure!(
        !html.contains('\0') && HTML_START.is_match(html),
        "网页背景不是有效的自包含 HTML 文件"
    );

    // WebView2 also injects Wry's immutable ipc object into child frames. It
    // resolves window.chrome.webview at call time. Hide that bridge and the
    // WebRTC constructors before parsing any imported markup in this frame.
    const PRELUDE: &str = concat!(
        "<!doctype html><script>",
        "for (const key of ['chrome', 'RTCPeerConnection', 'webkitRTCPeerConnection']) {",
        "Object.defineProperty(window, key, {value: undefined, writable: false, configurable: false});",
        "}</script>"
    );
    // srcdoc inherits the wrapper's CSP; the wrapper's frame-src also limits
    // navigation of the inner frame. Neither sandbox grants same-origin access.
    let document = format!(
        concat!(
            r#"<!doctype html><meta charset="utf-8"><meta name="referrer" content="no-referrer">"#,
            r#"<meta http-equiv="x-dns-prefetch-control" content="off">"#,
            r#"<meta http-equiv="Content-Security-Policy" content="default-src 'none'; "#,
            "base-uri 'none'; form-action 'none'; object-src 'none'; frame-src 'none'; ",
            "connect-src 'none'; worker-src 'none'; script-src 'unsafe-inline'; ",
            r#"style-src 'unsafe-inline'; img-src data:; font-src data:; media-src data:">"#,
            r#"<style>iframe{{position:fixed;inset:0;width:100%;height:100%;border:0}}</style>"#,
            r#"<iframe sandbox="allow-scripts" referrerpolicy="no-referrer" srcdoc="{}"></iframe>"#
        ),
        format!("{PRELUDE}{html}")
            .replace('&', "&amp;")
            .replace('"', "&quot;")
            .replace('<', "&lt;")
    );
    ensure!(
        URL_PREFIX.len() + document.len().div_ceil(3) * 4 <= MAX_URL,
        "网页背景编码后过大，请精简 HTML 内容"
    );
    let mut url = String::from(URL_PREFIX);
    STANDARD.encode_string(document, &mut url);
    Ok(url)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let root = std::env::temp_dir()
                .canonicalize()
                .unwrap()
                .join(format!("lcl-web-{}-{now}", std::process::id()));
            fs::create_dir(&root).unwrap();
            Self(root)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn imports_original_bytes_and_rechecks_them_on_every_load() -> Result<()> {
        let dir = Scratch::new();
        let source = dir.0.join("动画.HtM");
        let html = "\u{feff}<!-- 画布 --><!DOCTYPE html>\n<canvas></canvas><script>draw()</script>";
        fs::write(&source, html)?;
        let (name, url) = import_web(&dir.0, &source)?;
        assert_eq!(name, format!("{:x}.html", Sha1::digest(html.as_bytes())));
        let saved = dir.0.join("appearance").join(&name);
        assert_eq!(fs::read(&saved)?, html.as_bytes());
        assert_eq!(import_web(&dir.0, &source)?.1, url);
        assert_eq!(load_web(&dir.0, &name)?, url);
        fs::write(&saved, "<body>changed</body>")?;
        assert!(load_web(&dir.0, &name).is_err());
        assert!(import_web(&dir.0, &source).is_err());
        assert_eq!(fs::read_to_string(&saved)?, "<body>changed</body>");
        assert_eq!(fs::read_dir(saved.parent().unwrap())?.count(), 1);
        Ok(())
    }

    #[test]
    fn rejects_noncanonical_names_before_accessing_the_directory() {
        let hash = "a".repeat(40);
        for name in [
            format!("../{hash}.html"),
            format!(r"..\{hash}.html"),
            format!("{hash}.html:stream"),
            format!("{hash}.htm"),
            format!("{hash}.HTML"),
            format!("{}.html", hash.to_uppercase()),
            format!("{hash}0.html"),
            format!("{}.html", &hash[1..]),
        ] {
            assert_eq!(
                load_web(Path::new("."), &name).unwrap_err().to_string(),
                "网页背景文件名无效"
            );
        }
    }

    #[test]
    fn bad_files_are_not_published() -> Result<()> {
        let dir = Scratch::new();
        let source = dir.0.join("invalid.html");
        for bytes in [
            b"".as_slice(),
            b"not html",
            b"<html>\0",
            b"<body>\xff",
            b"<script",
        ] {
            fs::write(&source, bytes)?;
            assert!(import_web(&dir.0, &source).is_err());
        }
        fs::write(&source, "<body>ok")?;
        File::options()
            .write(true)
            .open(&source)?
            .set_len(MAX_HTML + 1)?;
        assert!(import_web(&dir.0, &source).is_err());
        let other = dir.0.join("test.txt");
        fs::write(&other, "<html>ok</html>")?;
        assert!(import_web(&dir.0, &other).is_err());
        assert!(!dir.0.join("appearance").exists());
        assert!(data_url(&format!("<body>{}", "\"".repeat(300_000))).is_err());
        Ok(())
    }

    #[test]
    fn policy_precedes_and_is_separate_from_untrusted_markup() -> Result<()> {
        let url = data_url(
            r#"<style>body{color:red}</style><script>let s='"></iframe>&quot;'</script>"#,
        )?;
        let outer = String::from_utf8(STANDARD.decode(url.strip_prefix(URL_PREFIX).unwrap())?)?;
        let (policy, body) = outer.split_once("<iframe ").unwrap();
        for directive in [
            "default-src 'none'",
            "connect-src 'none'",
            "frame-src 'none'",
            "base-uri 'none'",
            "form-action 'none'",
            "worker-src 'none'",
            "script-src 'unsafe-inline'",
        ] {
            assert!(policy.contains(directive));
        }
        assert!(
            body.starts_with(r#"sandbox="allow-scripts" referrerpolicy="no-referrer" srcdoc=""#)
        );
        let prelude = body.split_once("&lt;style>").unwrap().0;
        assert!(prelude.contains("'chrome'"));
        assert!(prelude.contains("'RTCPeerConnection'"));
        assert!(prelude.ends_with("&lt;/script>"));
        assert!(body.contains("&lt;script>let s='&quot;>&lt;/iframe>&amp;quot;'&lt;/script>"));
        assert_eq!(outer.matches("</iframe>").count(), 1);
        assert!(!outer.contains("<script>"));
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn rejects_unc_device_and_stream_paths() {
        for path in [
            r"\\server\share\a.html",
            r"\\?\UNC\server\share\a.html",
            r"\\.\pipe\a.html",
            r"C:\file.txt:page.html",
        ] {
            assert!(require_local_drive(Path::new(path)).is_err());
        }
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn rejects_redirected_appearance_directory() -> Result<()> {
        #[cfg(unix)]
        use std::os::unix::fs::symlink as symlink_dir;
        #[cfg(windows)]
        use std::os::windows::fs::symlink_dir;

        let dir = Scratch::new();
        let other = dir.0.join("other");
        fs::create_dir(&other)?;
        let html = "<canvas></canvas>";
        let name = file_name(html);
        fs::write(other.join(&name), html)?;
        let link = symlink_dir(&other, dir.0.join("appearance"));
        #[cfg(windows)]
        if link.as_ref().is_err_and(|e| e.raw_os_error() == Some(1314)) {
            return Ok(()); // This Windows account cannot create symlinks.
        }
        link?;
        assert!(load_web(&dir.0, &name).is_err());
        assert!(import_web(&dir.0, &other.join(&name)).is_err());
        Ok(())
    }
}
