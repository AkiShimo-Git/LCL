use std::{
    collections::HashSet,
    fs::{self, OpenOptions},
    io::{Cursor, Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use image_webp::{ColorType, WebPDecoder, WebPEncoder};

use super::vanilla_name;
use crate::startup::{ensure_data_dir, is_redirected, open_unredirected};

mod collection;

const CACHE_DIR: &str = "block-icons-26.3";
const ICON_LIMIT: usize = 256 * 1024;
const SOURCE_EDGE_LIMIT: u32 = 1024;
const ICON_EDGE: usize = 64;

static TEMP_ID: AtomicU64 = AtomicU64::new(0);

pub(crate) async fn cached_block_icons(cache: PathBuf, data: PathBuf) -> HashSet<String> {
    let _ = collection::ensure_icon_collection(&cache, &data, None).await;
    tokio::task::spawn_blocking(move || {
        let directory = data.join(CACHE_DIR);
        if !fs::symlink_metadata(&directory)
            .is_ok_and(|entry| entry.is_dir() && !is_redirected(&entry))
        {
            return HashSet::new();
        }
        fs::read_dir(directory)
            .into_iter()
            .flatten()
            .filter_map(|entry| {
                let name = entry.ok()?.file_name().into_string().ok()?;
                Some(name.strip_suffix(".webp")?.to_owned())
            })
            .collect()
    })
    .await
    .unwrap_or_default()
}

/// Reads a cached icon for any displayed row, with optional fetching for active blocks.
pub(crate) async fn load_block_icon(
    cache: &Path,
    data: &Path,
    block_id: &str,
    fetch_delay: Option<Duration>,
) -> Option<String> {
    let name = vanilla_name(block_id)?;
    let directory = data.join(CACHE_DIR);
    let path = directory.join(format!("{name}.webp"));
    if let Some(bytes) = read_icon(path.clone()).await {
        return Some(data_uri(&bytes));
    }
    let delay = fetch_delay?;
    if !delay.is_zero() {
        tokio::time::sleep(delay).await;
    }

    let _ =
        collection::ensure_icon_collection(cache, data, Some(format!("{CACHE_DIR}/{name}.webp")))
            .await;
    read_icon(path).await.map(|bytes| data_uri(&bytes))
}

fn normalize_icon(bytes: Vec<u8>) -> Result<(Vec<u8>, bool)> {
    let mut decoder = WebPDecoder::new(Cursor::new(bytes.as_slice()))?;
    decoder.set_memory_limit(16 * 1024 * 1024);
    let (width, height) = decoder.dimensions();
    ensure!(
        (1..=SOURCE_EDGE_LIMIT).contains(&width) && (1..=SOURCE_EDGE_LIMIT).contains(&height),
        "方块图标尺寸无效"
    );
    let (width, height) = (width as usize, height as usize);
    let channels = if decoder.has_alpha() { 4 } else { 3 };
    let mut source = vec![0; width * height * channels];
    decoder.read_image(&mut source)?;
    if width == ICON_EDGE && height == ICON_EDGE && !decoder.is_animated() {
        return Ok((bytes, false));
    }
    let encoded = encode_icon(width, height, |x, y| {
        let start = (y * width + x) * channels;
        let mut rgba = [0, 0, 0, 255];
        rgba[..channels].copy_from_slice(&source[start..start + channels]);
        rgba
    })?;
    Ok((encoded, true))
}

fn encode_icon(
    width: usize,
    height: usize,
    pixel: impl Fn(usize, usize) -> [u8; 4],
) -> Result<Vec<u8>> {
    let span = width.max(height);
    let scaled_width = ((width * ICON_EDGE + span / 2) / span).max(1);
    let scaled_height = ((height * ICON_EDGE + span / 2) / span).max(1);
    let inset_x = (ICON_EDGE - scaled_width) / 2;
    let inset_y = (ICON_EDGE - scaled_height) / 2;
    let mut pixels = [0; ICON_EDGE * ICON_EDGE * 4];
    for y in 0..scaled_height {
        let from_y = (2 * y + 1) * height / (2 * scaled_height);
        for x in 0..scaled_width {
            let from_x = (2 * x + 1) * width / (2 * scaled_width);
            let to = ((inset_y + y) * ICON_EDGE + inset_x + x) * 4;
            pixels[to..to + 4].copy_from_slice(&pixel(from_x, from_y));
        }
    }
    let mut encoded = Vec::new();
    WebPEncoder::new(&mut encoded).encode(
        &pixels,
        ICON_EDGE as u32,
        ICON_EDGE as u32,
        ColorType::Rgba8,
    )?;
    Ok(encoded)
}

fn data_uri(bytes: &[u8]) -> String {
    format!("data:image/webp;base64,{}", STANDARD.encode(bytes))
}

async fn read_icon(path: PathBuf) -> Option<Vec<u8>> {
    let (bytes, changed) = tokio::task::spawn_blocking({
        let path = path.clone();
        move || normalize_icon(read_cache(&path, ICON_LIMIT)?).ok()
    })
    .await
    .ok()??;
    if changed {
        let replacement = bytes.clone();
        let _ = tokio::task::spawn_blocking(move || cache_file(&path, &replacement)).await;
    }
    Some(bytes)
}

fn read_cache(path: &Path, limit: usize) -> Option<Vec<u8>> {
    let directory = fs::symlink_metadata(path.parent()?).ok()?;
    if !directory.is_dir() || is_redirected(&directory) {
        return None;
    }
    let file = open_unredirected(OpenOptions::new().read(true), path).ok()?;
    let mut bytes = Vec::new();
    file.take((limit + 1) as u64).read_to_end(&mut bytes).ok()?;
    (bytes.len() <= limit).then_some(bytes)
}

fn cache_file(path: &Path, bytes: &[u8]) -> Result<()> {
    let directory = path.parent().context("找不到图标缓存目录")?;
    ensure_data_dir(directory)?;
    let nonce = TEMP_ID.fetch_add(1, Ordering::Relaxed);
    let part = path.with_extension(format!("{}.{}.part", std::process::id(), nonce));
    let mut file = open_unredirected(OpenOptions::new().write(true).create_new(true), &part)?;
    let result = file.write_all(bytes);
    drop(file);
    let result = result.and_then(|()| fs::rename(&part, path));
    if result.is_err() {
        let _ = fs::remove_file(&part);
    }
    result.with_context(|| format!("保存图标文件 {}", path.display()))
}
