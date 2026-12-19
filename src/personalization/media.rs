use crate::{
    instance_files::resolve_directory,
    startup::{is_redirected, open_unredirected},
};
use anyhow::{Context, Result, ensure};
use dioxus::desktop::{
    Config,
    wry::http::{Method, Request, Response, StatusCode, Uri, header, response::Builder},
};
use std::{
    fs::{File, OpenOptions},
    io::{Cursor, Read, Seek, SeekFrom},
    ops::Range,
    path::{Path, PathBuf},
};

const PROTOCOL: &str = "lcl-media";
const MAX_CHUNK: u64 = 1024 * 1024;
pub(crate) const STARRY_VIDEO: &str = "starry-night.mp4";
pub(crate) const STARRY_POSTER: &str = "starry-night.webp";

pub(crate) fn configure(config: Config, data: PathBuf) -> Config {
    config.with_asynchronous_custom_protocol(PROTOCOL, move |_, request, responder| {
        let data = data.clone();
        tokio::task::spawn_blocking(move || {
            responder.respond(serve(&data, &request));
        });
    })
}

pub(crate) fn video_url(data: &Path, name: &str) -> Result<String> {
    let (mut file, _) = open_video(data, name)?;
    file.read_exact(&mut [0]).context("无法读取背景视频")?;
    Ok(local_url(name))
}

pub(crate) fn local_url(name: &str) -> String {
    // Wry maps the WebView2 HTTP URL back to the custom scheme before dispatch.
    #[cfg(windows)]
    let url = format!("http://{PROTOCOL}.localhost/{name}");
    #[cfg(not(windows))]
    let url = format!("{PROTOCOL}://localhost/{name}");
    url
}

fn valid_name(name: &str) -> bool {
    name.strip_suffix(".mp4").is_some_and(|hash| {
        hash.len() == 40 && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    })
}

fn open_video(data: &Path, name: &str) -> Result<(File, u64)> {
    ensure!(valid_name(name), "背景视频文件名无效");
    ensure!(
        !is_redirected(&data.symlink_metadata()?),
        "数据目录已重定向"
    );
    let directory =
        resolve_directory(data, Path::new("appearance"), false)?.context("找不到背景视频目录")?;
    let path = directory.join(name);
    let mut options = OpenOptions::new();
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_DELETE, FILE_SHARE_READ};
        options.share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE);
    }
    #[cfg(not(windows))]
    ensure!(path.symlink_metadata()?.is_file(), "背景视频不是普通文件");
    let file = open_unredirected(options.read(true), &path)?;
    let size = file.metadata()?.len();
    ensure!(size > 0, "背景视频为空");
    Ok((file, size))
}

fn request_name(uri: &Uri) -> Option<&str> {
    if uri.scheme_str()? != PROTOCOL || uri.authority()? != "localhost" || uri.query().is_some() {
        return None;
    }
    uri.path().strip_prefix('/')
}

fn serve(data: &Path, request: &Request<Vec<u8>>) -> Response<Vec<u8>> {
    let response = Response::builder()
        .header(header::CACHE_CONTROL, "no-store")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    if !matches!(*request.method(), Method::GET | Method::HEAD) {
        return response
            .status(StatusCode::METHOD_NOT_ALLOWED)
            .header(header::ALLOW, "GET, HEAD")
            .body(Vec::new())
            .unwrap();
    }
    // Only the two exact built-in paths bypass the hashed user-file lookup.
    let name = request_name(request.uri());
    if name == Some(STARRY_POSTER) {
        let poster = include_bytes!("../../assets/starry-night.webp");
        return response
            .header(header::CONTENT_TYPE, "image/webp")
            .header(header::CONTENT_LENGTH, poster.len())
            .body(if request.method() == Method::HEAD {
                Vec::new()
            } else {
                poster.to_vec()
            })
            .unwrap();
    }
    if name == Some(STARRY_VIDEO) {
        let bytes = include_bytes!("../../assets/starry-night.mp4").as_slice();
        return serve_video(request, response, Cursor::new(bytes), bytes.len() as u64);
    }
    let Some((file, size)) = name.and_then(|n| open_video(data, n).ok()) else {
        return response
            .status(StatusCode::NOT_FOUND)
            .body(Vec::new())
            .unwrap();
    };

    serve_video(request, response, file, size)
}

fn serve_video(
    request: &Request<Vec<u8>>,
    response: Builder,
    mut file: impl Read + Seek,
    size: u64,
) -> Response<Vec<u8>> {
    let mut response = response
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_TYPE, "video/mp4");
    if request.method() == Method::HEAD {
        return response
            .header(header::CONTENT_LENGTH, size)
            .body(Vec::new())
            .unwrap();
    }

    // Wry buffers each response in memory. Even a GET without Range gets at most one chunk.
    let mut ranges = request.headers().get_all(header::RANGE).iter();
    let range = if let Some(value) = ranges.next() {
        let Some(range) = value
            .to_str()
            .ok()
            .filter(|_| ranges.next().is_none())
            .and_then(|value| parse_range(value, size))
        else {
            return response
                .status(StatusCode::RANGE_NOT_SATISFIABLE)
                .header(header::CONTENT_RANGE, format!("bytes */{size}"))
                .header(header::CONTENT_LENGTH, 0)
                .body(Vec::new())
                .unwrap();
        };
        range
    } else {
        0..size.min(MAX_CHUNK)
    };

    let mut bytes = vec![0; (range.end - range.start) as usize];
    if file
        .seek(SeekFrom::Start(range.start))
        .and_then(|_| file.read_exact(&mut bytes))
        .is_err()
    {
        return response
            .status(StatusCode::INTERNAL_SERVER_ERROR)
            .body(Vec::new())
            .unwrap();
    }
    if request.headers().contains_key(header::RANGE) || range.end < size {
        response = response.status(StatusCode::PARTIAL_CONTENT).header(
            header::CONTENT_RANGE,
            format!("bytes {}-{}/{size}", range.start, range.end - 1),
        );
    }
    response
        .header(header::CONTENT_LENGTH, bytes.len())
        .body(bytes)
        .unwrap()
}

// HTTP end offsets are inclusive; return a nonempty, bounded Rust half-open range.
fn parse_range(value: &str, size: u64) -> Option<Range<u64>> {
    fn decimal(s: &str) -> Option<u64> {
        if !s.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        s.parse().ok()
    }

    let (unit, bounds) = value.trim().split_once('=')?;
    if size == 0 || !unit.eq_ignore_ascii_case("bytes") {
        return None;
    }
    let (first, last) = bounds.split_once('-')?;
    if first.is_empty() {
        let suffix = decimal(last)?.min(MAX_CHUNK);
        return (suffix > 0).then_some(size.saturating_sub(suffix)..size);
    }
    let start = decimal(first)?;
    let mut end = size.min(start.saturating_add(MAX_CHUNK));
    if !last.is_empty() {
        end = end.min(decimal(last)?.saturating_add(1));
    }
    (start < end).then_some(start..end)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        time::{SystemTime, UNIX_EPOCH},
    };

    const NAME: &str = "0123456789abcdef0123456789abcdef01234567.mp4";

    #[test]
    fn starry_night_is_embedded_and_not_a_user_file() -> Result<()> {
        let data = Path::new("unused");
        let uri = |name: &str| format!("{PROTOCOL}://localhost/{name}");
        assert!(!valid_name(STARRY_VIDEO));
        let poster = serve(data, &Request::get(uri(STARRY_POSTER)).body(vec![])?);
        assert_eq!(poster.headers()[header::CONTENT_TYPE], "image/webp");
        assert_eq!(&poster.body()[8..12], b"WEBP");

        let request = Request::get(uri(STARRY_VIDEO))
            .header(header::RANGE, "bytes=4-7")
            .body(vec![])?;
        let frame = serve(data, &request);
        assert_eq!(frame.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(frame.headers()[header::CONTENT_TYPE], "video/mp4");
        assert_eq!(frame.body(), b"ftyp");
        for invalid in [
            "starry-night.mp4?x",
            "sub/starry-night.webp",
            "starry-night.avi",
        ] {
            let response = serve(data, &Request::get(uri(invalid)).body(vec![])?);
            assert_eq!(response.status(), StatusCode::NOT_FOUND);
        }
        Ok(())
    }

    #[test]
    fn only_local_lowercase_mp4_names_are_allowed() {
        assert!(valid_name(NAME));
        for name in [
            NAME[1..].to_string(),
            format!("0{NAME}"),
            format!("../{NAME}"),
            format!("%2f{NAME}"),
            format!("{NAME}:stream"),
            NAME.replace('f', "F"),
            NAME.replace('a', "g"),
            NAME.replace("mp4", "MP4"),
            NAME.replace("mp4", "avi"),
        ] {
            assert!(!valid_name(&name), "{name}");
        }
        for url in [
            format!("{PROTOCOL}://other/{NAME}"),
            format!("{PROTOCOL}://localhost:8080/{NAME}"),
            format!("{PROTOCOL}://localhost/{NAME}?extra"),
            format!("http://localhost/{NAME}"),
        ] {
            assert!(request_name(&url.parse().unwrap()).is_none(), "{url}");
        }
    }

    #[test]
    fn parses_inclusive_open_and_suffix_ranges() {
        assert_eq!(parse_range("bytes=0-0", 10), Some(0..1));
        assert_eq!(parse_range("bytes=2-5", 10), Some(2..6));
        assert_eq!(parse_range("bytes=8-15", 10), Some(8..10));
        assert_eq!(parse_range("Bytes=7-", 10), Some(7..10));
        assert_eq!(parse_range("bytes=-3", 10), Some(7..10));
        assert_eq!(parse_range("bytes=-20", 10), Some(0..10));
    }

    #[test]
    fn rejects_invalid_or_unsatisfiable_ranges() {
        for value in [
            "items=0-1",
            "bytes=",
            "bytes=-",
            "bytes=-0",
            "bytes=+1-2",
            "bytes=1--2",
            "bytes=5-4",
            "bytes=10-",
            "bytes=0-1,3-4",
            "bytes=18446744073709551616-",
        ] {
            assert_eq!(parse_range(value, 10), None, "{value}");
        }
        assert_eq!(parse_range("bytes=0-", 0), None);
    }

    #[test]
    fn caps_each_range_without_overflow() {
        let size = MAX_CHUNK * 2;
        assert_eq!(parse_range("bytes=1-", size), Some(1..1 + MAX_CHUNK));
        assert_eq!(parse_range("bytes=-9999999", size), Some(MAX_CHUNK..size));
        assert_eq!(
            parse_range("bytes=18446744073709551614-18446744073709551615", u64::MAX),
            Some(u64::MAX - 1..u64::MAX)
        );
    }

    #[test]
    fn verifies_files_and_serves_only_requested_bytes() -> Result<()> {
        let id = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let data = std::env::temp_dir().join(format!("lcl-media-{}-{id}", std::process::id()));
        let directory = data.join("appearance");
        let path = directory.join(NAME);
        fs::create_dir(&data)?;
        assert!(video_url(&data, NAME).is_err());
        fs::create_dir(&directory)?;
        fs::write(&path, b"")?;
        assert!(video_url(&data, NAME).is_err());
        fs::write(&path, b"0123456789")?;
        let url = video_url(&data, NAME)?;
        #[cfg(windows)]
        assert_eq!(url, format!("http://{PROTOCOL}.localhost/{NAME}"));
        #[cfg(not(windows))]
        assert_eq!(url, format!("{PROTOCOL}://localhost/{NAME}"));

        let uri = format!("{PROTOCOL}://localhost/{NAME}");
        let get = Request::get(&uri).body(Vec::new())?;
        let full = serve(&data, &get);
        assert_eq!(full.status(), StatusCode::OK);
        assert_eq!(full.body(), b"0123456789");
        assert!(!full.headers().contains_key(header::CONTENT_RANGE));

        let head = serve(&data, &Request::head(&uri).body(Vec::new())?);
        assert_eq!(head.status(), StatusCode::OK);
        assert_eq!(head.headers()[header::CONTENT_LENGTH], "10");
        assert_eq!(head.headers()[header::ACCEPT_RANGES], "bytes");
        assert_eq!(head.headers()[header::CONTENT_TYPE], "video/mp4");
        assert!(head.body().is_empty());

        let mut range = Request::get(&uri)
            .header(header::RANGE, "bytes=3-5")
            .body(Vec::new())?;
        let part = serve(&data, &range);
        assert_eq!(part.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(part.headers()[header::CONTENT_RANGE], "bytes 3-5/10");
        assert_eq!(part.headers()[header::CONTENT_LENGTH], "3");
        assert_eq!(part.body(), b"345");

        range
            .headers_mut()
            .append(header::RANGE, "bytes=8-".parse()?);
        let invalid = serve(&data, &range);
        assert_eq!(invalid.status(), StatusCode::RANGE_NOT_SATISFIABLE);
        assert_eq!(invalid.headers()[header::CONTENT_RANGE], "bytes */10");
        assert!(invalid.body().is_empty());
        let post = serve(&data, &Request::post(&uri).body(Vec::new())?);
        assert_eq!(post.status(), StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(post.headers()[header::ALLOW], "GET, HEAD");

        File::options()
            .write(true)
            .open(&path)?
            .set_len(MAX_CHUNK + 1)?;
        let first = serve(&data, &get);
        assert_eq!(first.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(first.body().len() as u64, MAX_CHUNK);
        let next = Request::get(&uri)
            .header(header::RANGE, format!("bytes={MAX_CHUNK}-"))
            .body(Vec::new())?;
        assert_eq!(serve(&data, &next).body(), &[0]);
        fs::remove_file(path)?;
        assert_eq!(serve(&data, &get).status(), StatusCode::NOT_FOUND);
        fs::remove_dir(directory)?;
        fs::remove_dir(data)?;
        Ok(())
    }
}
