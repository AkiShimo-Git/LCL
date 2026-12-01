use std::{
    fs::OpenOptions,
    io::{ErrorKind, Read, Write},
    path::Path,
    sync::OnceLock,
};

use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use sha2::{Digest, Sha256};

use crate::{
    game, instance_files::resolve_directory, loaders::LoaderKind, startup::open_unredirected,
};

pub(crate) const MAX_ICON_SIZE: usize = 4 * 1024 * 1024;
const DIRECTORY: &str = "instance-icons";

pub(crate) fn store_icon(data: &Path, bytes: &[u8]) -> Result<String> {
    let (_, extension) = image_format(bytes)?;
    let name = format!("{:x}.{extension}", Sha256::digest(bytes));
    let directory =
        resolve_directory(data, Path::new(DIRECTORY), true)?.context("无法建立实例图标目录")?;
    let destination = directory.join(&name);
    let temporary = game::TemporaryFile::beside(&destination);
    let mut file = open_unredirected(
        OpenOptions::new().write(true).create_new(true),
        &temporary.0,
    )?;
    file.write_all(bytes)?;
    file.flush()?;
    drop(file);
    match game::publish_new_file(&temporary.0, &destination) {
        Ok(()) => {}
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {
            ensure!(
                read_image(&destination)? == bytes,
                "已保存的实例图标内容不完整"
            );
        }
        Err(error) => return Err(error).context("保存实例图标失败"),
    }
    Ok(name)
}

pub(crate) fn import_icon(data: &Path, source: &Path) -> Result<String> {
    store_icon(data, &read_image(source)?)
}

pub(crate) fn load_icon(data: &Path, name: &str) -> Result<String> {
    let (hash, extension) = name.split_once('.').context("实例图标文件名无效")?;
    ensure!(
        hash.len() == 64
            && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
            && matches!(extension, "png" | "jpg" | "webp" | "gif" | "ico" | "avif"),
        "实例图标文件名无效"
    );
    let directory =
        resolve_directory(data, Path::new(DIRECTORY), false)?.context("找不到实例图标目录")?;
    let bytes = read_image(&directory.join(name))?;
    let (mime, _) = image_format(&bytes)?;
    Ok(data_url(mime, &bytes))
}

fn read_image(path: &Path) -> Result<Vec<u8>> {
    let file = open_unredirected(OpenOptions::new().read(true), path)?;
    ensure!(
        file.metadata()?.len() <= MAX_ICON_SIZE as u64,
        "实例图标不能超过 4 MB"
    );
    let mut bytes = Vec::new();
    file.take((MAX_ICON_SIZE + 1) as u64)
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn image_format(bytes: &[u8]) -> Result<(&'static str, &'static str)> {
    ensure!(bytes.len() <= MAX_ICON_SIZE, "实例图标不能超过 4 MB");
    let format = if bytes.len() >= 33 && bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        ("image/png", "png")
    } else if bytes.starts_with(b"\xff\xd8\xff") && bytes.ends_with(b"\xff\xd9") {
        ("image/jpeg", "jpg")
    } else if bytes.len() >= 20 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        ("image/webp", "webp")
    } else if bytes.len() >= 13 && (bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) {
        ("image/gif", "gif")
    } else if bytes.len() >= 22 && bytes.starts_with(b"\0\0\x01\0") {
        ("image/x-icon", "ico")
    } else if bytes.len() >= 16 && matches!(&bytes[4..12], b"ftypavif" | b"ftypavis") {
        ("image/avif", "avif")
    } else {
        bail!("请选择有效的 PNG、JPEG、WebP、GIF、ICO 或 AVIF 图片");
    };
    Ok(format)
}

pub(crate) fn default_icon(loader: LoaderKind) -> &'static str {
    static ICONS: [OnceLock<String>; 6] = [const { OnceLock::new() }; 6];
    let (index, bytes): (_, &[u8]) = match loader {
        LoaderKind::Vanilla => (
            0,
            include_bytes!("../assets/version-icons/grass_block.webp"),
        ),
        LoaderKind::Fabric => (1, include_bytes!("../assets/instance-icons/fabric.webp")),
        LoaderKind::Quilt => (2, include_bytes!("../assets/instance-icons/quilt.webp")),
        LoaderKind::Forge => (3, include_bytes!("../assets/instance-icons/forge.webp")),
        LoaderKind::NeoForge => (4, include_bytes!("../assets/instance-icons/neoforge.webp")),
        LoaderKind::OptiFine => (5, include_bytes!("../assets/instance-icons/optifine.webp")),
    };
    ICONS[index].get_or_init(|| data_url("image/webp", bytes))
}

fn data_url(mime: &str, bytes: &[u8]) -> String {
    format!("data:{mime};base64,{}", STANDARD.encode(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        time::{SystemTime, UNIX_EPOCH},
    };

    #[test]
    fn saves_and_reuses_an_icon_by_its_contents() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let data =
            std::env::temp_dir().join(format!("lcl-instance-icon-{}-{nonce}", std::process::id()));
        fs::create_dir(&data).unwrap();
        let bytes = include_bytes!("../assets/version-icons/grass_block.webp");
        let name = store_icon(&data, bytes).unwrap();
        assert_eq!(store_icon(&data, bytes).unwrap(), name);
        assert_eq!(fs::read_dir(data.join(DIRECTORY)).unwrap().count(), 1);
        assert_eq!(
            load_icon(&data, &name).unwrap(),
            default_icon(LoaderKind::Vanilla)
        );
        assert!(load_icon(&data, "../grass_block.webp").is_err());
        fs::remove_file(data.join(DIRECTORY).join(name)).unwrap();
        fs::remove_dir(data.join(DIRECTORY)).unwrap();
        fs::remove_dir(data).unwrap();
    }
}
