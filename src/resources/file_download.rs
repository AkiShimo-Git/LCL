use std::{
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::OnceLock,
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail, ensure};
use reqwest::{Client, Response, StatusCode, Url, header::CONTENT_DISPOSITION};
use tokio::fs;

use super::{open_download_part, write_download};

pub(crate) fn file_download_url(input: &str) -> Result<Url> {
    let mut url = Url::parse(input.trim()).context("请输入有效的 HTTP 或 HTTPS 下载链接")?;
    ensure!(
        matches!(url.scheme(), "http" | "https")
            && url.has_host()
            && url.username().is_empty()
            && url.password().is_none(),
        "请输入有效的 HTTP 或 HTTPS 下载链接"
    );
    url.set_fragment(None);
    Ok(url)
}

pub(crate) async fn download_link(
    url: Url,
    directory: &Path,
    on_filename: impl FnOnce(String),
    progress: impl FnMut(u64, u64),
) -> Result<PathBuf> {
    static CLIENT: OnceLock<Result<Client, reqwest::Error>> = OnceLock::new();
    let client = CLIENT
        .get_or_init(|| {
            Client::builder()
                .connect_timeout(Duration::from_secs(12))
                .read_timeout(Duration::from_secs(60))
                .user_agent(concat!("LightCraftLauncher/", env!("CARGO_PKG_VERSION")))
                .build()
        })
        .as_ref()
        .map_err(|error| anyhow!("初始化下载请求失败：{error}"))?;
    fs::create_dir_all(directory)
        .await
        .context("无法创建下载目录")?;
    let response = client
        .get(url)
        .send()
        .await
        .and_then(Response::error_for_status)
        .map_err(reqwest::Error::without_url)
        .context("获取文件失败")?;
    ensure!(
        response.status().is_success() && response.status() != StatusCode::PARTIAL_CONTENT,
        "服务器未返回完整文件（HTTP {}）",
        response.status()
    );
    let filename = response_filename(&response);
    on_filename(filename.clone());
    let total = response.content_length();
    let (part, output) = open_download_part(directory).await?;
    let result = async {
        write_download(response, output, total, progress, |_| {}).await?;
        let temp = part.clone();
        let directory = directory.to_owned();
        tokio::task::spawn_blocking(move || publish(&temp, &directory, &filename)).await?
    }
    .await;
    let _ = fs::remove_file(part).await;
    result
}

fn response_filename(response: &Response) -> String {
    let disposition = response
        .headers()
        .get(CONTENT_DISPOSITION)
        .and_then(|header| header.to_str().ok());
    let from_url = || {
        response
            .url()
            .path_segments()?
            .rfind(|segment| !segment.is_empty())
            .and_then(decode)
    };
    disposition
        .and_then(disposition_filename)
        .or_else(|| from_url().filter(|name| valid_filename(name)))
        .unwrap_or_else(|| "download".to_owned())
}

fn disposition_filename(header: &str) -> Option<String> {
    static PARAMETER: OnceLock<regex::Regex> = OnceLock::new();
    let parameter = PARAMETER.get_or_init(|| {
        regex::Regex::new(r#";\s*([^\s=;]+)\s*=\s*(?:"((?:[^"\\]|\\.)*)"|([^;]*))"#).unwrap()
    });
    let mut fallback = None;
    for capture in parameter.captures_iter(header) {
        let key = &capture[1];
        let value = capture.get(2).or_else(|| capture.get(3))?.as_str().trim();
        if key.eq_ignore_ascii_case("filename*") {
            if let Some((charset, rest)) = value.split_once('\'')
                && charset.eq_ignore_ascii_case("utf-8")
                && let Some((_, encoded)) = rest.split_once('\'')
                && let Some(name) = decode(encoded).filter(|name| valid_filename(name))
            {
                return Some(name);
            }
        } else if key.eq_ignore_ascii_case("filename") && valid_filename(value) {
            fallback.get_or_insert_with(|| value.to_owned());
        }
    }
    fallback
}

fn decode(value: &str) -> Option<String> {
    let mut decoded = Vec::with_capacity(value.len());
    let mut bytes = value.bytes();
    while let Some(byte) = bytes.next() {
        decoded.push(if byte == b'%' {
            let high = (bytes.next()? as char).to_digit(16)?;
            let low = (bytes.next()? as char).to_digit(16)?;
            (high * 16 + low) as u8
        } else {
            byte
        });
    }
    String::from_utf8(decoded).ok()
}

fn valid_filename(name: &str) -> bool {
    name.encode_utf16().count() <= 240
        && !name.starts_with(['.', ' '])
        && !name.contains('/')
        && crate::game::valid_file_component(name)
}

fn publish(part: &Path, directory: &Path, filename: &str) -> Result<PathBuf> {
    let file = Path::new(filename);
    for index in 0..10_000 {
        let destination = if index == 0 {
            directory.join(file)
        } else {
            let stem = file
                .file_stem()
                .and_then(|name| name.to_str())
                .unwrap_or(filename);
            let mut name = format!("{stem} ({index})");
            if let Some(extension) = file.extension().and_then(|ext| ext.to_str()) {
                name.push('.');
                name.push_str(extension);
            }
            directory.join(name)
        };
        match crate::game::publish_new_file(part, &destination) {
            Ok(()) => return Ok(destination),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error).context("保存下载文件失败"),
        }
    }
    bail!("目标目录中的同名文件过多")
}

#[cfg(test)]
mod tests {
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
        sync::atomic::{AtomicU64, Ordering},
        thread,
    };

    use super::*;

    #[test]
    fn file_download_handles_names_retries_and_partial_responses() {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        const COMPLETE: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nContent-Disposition: attachment; filename=old.zip; filename*=UTF-8''%E6%96%87%E4%BB%B6.zip\r\nConnection: close\r\n\r\ndata";
        const TRUNCATED: &[u8] =
            b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\nConnection: close\r\n\r\nshort";
        const PARTIAL: &[u8] = b"HTTP/1.1 206 Partial Content\r\nContent-Length: 4\r\nContent-Range: bytes 0-3/8\r\nConnection: close\r\n\r\npart";
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = file_download_url(&format!(
            "http://{}/asset.zip",
            server.local_addr().unwrap()
        ))
        .unwrap();
        let thread = thread::spawn(move || {
            for response in [COMPLETE, COMPLETE, TRUNCATED, PARTIAL] {
                let (mut socket, _) = server.accept().unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                for line in BufReader::new(&mut socket).lines() {
                    if line.unwrap().is_empty() {
                        break;
                    }
                }
                socket.write_all(response).unwrap();
            }
        });
        let directory = std::env::temp_dir().join(format!(
            "lcl-download-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            let mut progress = (0, 0);
            for filename in ["文件.zip", "文件 (1).zip"] {
                let path = download_link(
                    url.clone(),
                    &directory,
                    |_| {},
                    |done, total| progress = (done, total),
                )
                .await
                .unwrap();
                assert_eq!(path, directory.join(filename));
                assert_eq!(fs::read(path).await.unwrap(), b"data");
                assert_eq!(progress, (4, 4));
            }
            for _ in 0..2 {
                assert!(
                    download_link(url.clone(), &directory, |_| {}, |_, _| {})
                        .await
                        .is_err()
                );
            }
        });
        thread.join().unwrap();
        assert_eq!(std::fs::read_dir(&directory).unwrap().count(), 2);
        std::fs::remove_file(directory.join("文件.zip")).unwrap();
        std::fs::remove_file(directory.join("文件 (1).zip")).unwrap();
        std::fs::remove_dir(directory).unwrap();
    }

    #[test]
    fn rejects_paths_and_reserved_names_from_responses() {
        assert!(file_download_url("file:///C:/root.txt").is_err());
        for name in [
            "../test",
            "sub/test",
            "C:test",
            "COM1.dat",
            "lpt².dat",
            "name.txt.",
        ] {
            assert!(!valid_filename(name), "{name}");
        }
        assert_eq!(
            disposition_filename(r#"attachment; filename="a;b.txt""#).as_deref(),
            Some("a;b.txt")
        );
        assert!(disposition_filename("attachment; filename*=UTF-8''..%2Fexample.txt").is_none());
    }
}
