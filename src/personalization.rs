use crate::{game, instance_files::resolve_directory, startup::open_unredirected};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use sha1::{Digest, Sha1};
use std::{
    fs::{self, OpenOptions},
    io::{ErrorKind, Read, Write},
    path::Path,
};

pub(crate) const DEFAULT_THEME: &str = "#ffb347";
const MAX_BACKGROUND_SIZE: u64 = 12 * 1024 * 1024;

pub(crate) fn theme_color(value: &str) -> Option<String> {
    let hex = value.strip_prefix('#')?;
    (hex.len() == 6 && hex.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .then(|| value.to_ascii_lowercase())
}

pub(crate) fn load_background(data: &Path, name: &str) -> Result<String> {
    ensure!(valid_background_name(name), "背景图片文件名无效");
    let directory =
        resolve_directory(data, Path::new("appearance"), false)?.context("找不到背景图片目录")?;
    let (image, mime, _) = read_background(&directory.join(name))?;
    Ok(data_url(mime, &image))
}

pub(crate) fn import_background(data: &Path, source: &Path) -> Result<(String, String)> {
    let (image, mime, extension) = read_background(source)?;
    let name = format!("{:x}.{extension}", Sha1::digest(&image));
    let directory =
        resolve_directory(data, Path::new("appearance"), true)?.context("无法建立背景图片目录")?;
    let destination = directory.join(&name);
    let temporary = game::TemporaryFile::beside(&destination);
    let mut output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary.0)?;
    output.write_all(&image)?;
    output.flush()?;
    drop(output);

    match game::publish_new_file(&temporary.0, &destination) {
        Ok(()) => (),
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {
            ensure!(
                read_background(&destination)?.0 == image,
                "已保存的背景图片内容不完整"
            );
        }
        Err(error) => return Err(error).context("保存背景图片失败"),
    }
    Ok((name, data_url(mime, &image)))
}

pub(crate) fn remove_background(data: &Path, name: &str) {
    if valid_background_name(name)
        && let Ok(Some(directory)) = resolve_directory(data, Path::new("appearance"), false)
    {
        let _ = fs::remove_file(directory.join(name));
    }
}

fn valid_background_name(name: &str) -> bool {
    name.split_once('.').is_some_and(|(hash, extension)| {
        hash.len() == 40
            && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
            && matches!(extension, "jpg" | "png" | "webp")
    })
}

fn read_background(path: &Path) -> Result<(Vec<u8>, &'static str, &'static str)> {
    let file = open_unredirected(OpenOptions::new().read(true), path)?;
    ensure!(
        file.metadata()?.len() <= MAX_BACKGROUND_SIZE,
        "背景图片大小不能超过 12 MB"
    );
    let mut image = Vec::new();
    file.take(MAX_BACKGROUND_SIZE + 1).read_to_end(&mut image)?;
    ensure!(
        image.len() as u64 <= MAX_BACKGROUND_SIZE,
        "背景图片大小不能超过 12 MB"
    );
    let (mime, extension) = match image.as_slice() {
        [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, ..] if image.len() >= 33 => {
            ("image/png", "png")
        }
        [0xff, 0xd8, 0xff, ..] if image.ends_with(&[0xff, 0xd9]) => ("image/jpeg", "jpg"),
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] if image.len() >= 20 => ("image/webp", "webp"),
        _ => bail!("请选择有效的 PNG、JPEG 或 WebP 图片"),
    };
    Ok((image, mime, extension))
}

fn data_url(mime: &str, image: &[u8]) -> String {
    format!("data:{mime};base64,{}", STANDARD.encode(image))
}
