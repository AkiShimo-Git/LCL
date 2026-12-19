use std::{
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::OnceLock,
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail, ensure};
use reqwest::{Client, Response, StatusCode, Url, header::CONTENT_DISPOSITION, redirect::Policy};
use tokio::fs;

use super::{open_download_part, write_download};

// 用户自定义下载的保护上限为 4 GiB。
const MAX_FILE_DOWNLOAD_BYTES: u64 = 4 * 1024 * 1024 * 1024;

fn allowed_download_url(url: &Url) -> bool {
    let loopback = url.host_str().is_some_and(|host| {
        matches!(host, "localhost" | "127.0.0.1")
            || host
                .trim_matches(['[', ']'])
                .parse::<std::net::Ipv6Addr>()
                .is_ok_and(|ip| ip.is_loopback())
    });
    url.has_host()
        && url.username().is_empty()
        && url.password().is_none()
        && (url.scheme() == "https" || (url.scheme() == "http" && loopback))
}

pub(crate) fn file_download_url(input: &str) -> Result<Url> {
    let mut url = Url::parse(input.trim()).context("请输入有效的 HTTPS 下载链接")?;
    ensure!(
        allowed_download_url(&url),
        "仅支持 HTTPS 下载链接（本地回环地址除外），且链接不能包含用户名或密码"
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
    download_link_with_limit(
        url,
        directory,
        MAX_FILE_DOWNLOAD_BYTES,
        on_filename,
        progress,
    )
    .await
}

async fn download_link_with_limit(
    url: Url,
    directory: &Path,
    limit: u64,
    on_filename: impl FnOnce(String),
    progress: impl FnMut(u64, u64),
) -> Result<PathBuf> {
    let url = file_download_url(url.as_str())?;
    static CLIENT: OnceLock<Result<Client, reqwest::Error>> = OnceLock::new();
    let client = CLIENT
        .get_or_init(|| {
            Client::builder()
                .connect_timeout(Duration::from_secs(12))
                .read_timeout(Duration::from_secs(60))
                .user_agent(crate::LAUNCHER_USER_AGENT)
                .redirect(Policy::custom(|attempt| {
                    if !allowed_download_url(attempt.url()) {
                        attempt.error("下载重定向地址不受支持")
                    } else if attempt.previous().len() > 5 {
                        attempt.error("下载重定向次数过多")
                    } else {
                        attempt.follow()
                    }
                }))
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
    ensure!(
        total.is_none_or(|length| length <= limit),
        "下载文件超过大小限制（最大 {} 字节）",
        limit
    );
    let (part, output) = open_download_part(directory).await?;
    let result = async {
        write_download(response, output, total, Some(limit), progress, |_| {}).await?;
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

    fn serve_downloads(responses: Vec<String>) -> (Url, thread::JoinHandle<()>) {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = file_download_url(&format!(
            "http://{}/asset.zip",
            server.local_addr().unwrap()
        ))
        .unwrap();
        let thread = thread::spawn(move || {
            for response in responses {
                let (mut socket, _) = server.accept().unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                for line in BufReader::new(&mut socket).lines() {
                    if line.unwrap().is_empty() {
                        break;
                    }
                }
                socket.write_all(response.as_bytes()).unwrap();
            }
        });
        (url, thread)
    }

    fn test_directory() -> PathBuf {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        std::env::temp_dir().join(format!(
            "lcl-download-limits-{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ))
    }

    #[test]
    fn file_download_validates_protocols_and_credentials() {
        for input in [
            "https://example.com/file#fragment",
            "http://127.0.0.1:1234/file",
            "http://localhost:1234/file",
            "http://[::1]:1234/file",
        ] {
            let url = file_download_url(input).unwrap();
            assert!(url.fragment().is_none());
        }
        for input in [
            "http://example.com/file",
            "http://[2001:db8::1]/file",
            "https://user:password@example.com/file",
            "https://user@example.com/file",
            "http://user:password@127.0.0.1/file",
            "file:///C:/file",
            "ftp://example.com/file",
        ] {
            assert!(file_download_url(input).is_err());
        }
    }

    #[test]
    fn file_download_rejects_unsafe_redirects_and_redirect_loops() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let directory = test_directory();
        let (url, server) = serve_downloads(vec![
            "HTTP/1.1 302 Found\r\nLocation: http://example.com/file\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned(),
        ]);
        let error = runtime
            .block_on(download_link_with_limit(
                url,
                &directory,
                4,
                |_| {},
                |_, _| {},
            ))
            .unwrap_err();
        assert!(format!("{error:#}").contains("下载重定向地址不受支持"));
        server.join().unwrap();
        let (url, server) = serve_downloads(vec![
            "HTTP/1.1 302 Found\r\nLocation: /loop\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned(); 6
        ]);
        let error = runtime
            .block_on(download_link_with_limit(
                url,
                &directory,
                4,
                |_| {},
                |_, _| {},
            ))
            .unwrap_err();
        assert!(format!("{error:#}").contains("下载重定向次数过多"));
        server.join().unwrap();
        assert_eq!(std::fs::read_dir(&directory).unwrap().count(), 0);
        std::fs::remove_dir(directory).unwrap();
    }

    #[test]
    fn file_download_limits_declared_and_streamed_sizes_and_cleans_parts() {
        let (url, server) = serve_downloads(vec![
            "HTTP/1.1 200 OK\r\nContent-Length: 4294967297\r\nConnection: close\r\n\r\n".to_owned(),
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n8\r\n12345678\r\n0\r\n\r\n".to_owned(),
            "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n12345678".to_owned(),
            "HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\ndata".to_owned(),
        ]);
        let directory = test_directory();
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            for limit in [MAX_FILE_DOWNLOAD_BYTES, 4, 4] {
                let error =
                    download_link_with_limit(url.clone(), &directory, limit, |_| {}, |_, _| {})
                        .await
                        .unwrap_err();
                assert!(format!("{error:#}").contains("下载文件超过大小限制"));
                assert_eq!(std::fs::read_dir(&directory).unwrap().count(), 0);
            }
            let path = download_link_with_limit(url, &directory, 4, |_| {}, |_, _| {})
                .await
                .unwrap();
            assert_eq!(fs::read(&path).await.unwrap(), b"data");
            assert_eq!(std::fs::read_dir(&directory).unwrap().count(), 1);
            fs::remove_file(path).await.unwrap();
        });
        server.join().unwrap();
        std::fs::remove_dir(directory).unwrap();
    }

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
