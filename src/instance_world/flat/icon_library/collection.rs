use std::{
    collections::{HashMap, HashSet},
    io::{Cursor, Read},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use reqwest::{Client, redirect};
use serde::{Deserialize, Serialize};
use tokio::{
    runtime::Handle,
    sync::{Mutex, mpsc},
    task::spawn_blocking,
};
use zip::ZipArchive;

use super::{CACHE_DIR, ICON_LIMIT, cache_file, ensure_data_dir, normalize_icon, read_cache};

const ARCHIVE_NAME: &str = "icons-26.3-webp.zip";
const ARCHIVE_URL: &str = "https://files.akishimo.com/mc-icons/icons-26.3-webp.zip";
const INDEX_NAME: &str = "icon-collection-26.3.json";
const COMPLETE_NAME: &str = ".icons-26.3-webp.complete";
const ITEM_DIR: &str = "item-icons-26.3";
const ARCHIVE_LIMIT: usize = 24 * 1024 * 1024;
const INDEX_LIMIT: usize = 2 * 1024 * 1024;
const ENTRY_LIMIT: usize = 4096;
const RETRY_DELAY: Duration = Duration::from_secs(30);

static IMPORT: Mutex<Option<(PathBuf, Instant)>> = Mutex::const_new(None);

#[derive(Clone, Copy, Default, Deserialize, Serialize)]
pub(crate) struct IconImportSummary {
    pub(crate) blocks: usize,
    pub(crate) items: usize,
    pub(crate) skipped: usize,
}

#[derive(Deserialize)]
struct IndexedIcon {
    file: String,
}

struct IconCollection {
    index: Vec<u8>,
    icons: HashMap<String, Vec<u8>>,
    summary: IconImportSummary,
}

pub(crate) async fn ensure_icon_collection(
    cache: &Path,
    data: &Path,
    requested_file: Option<String>,
) -> Result<()> {
    let cache = cache.to_owned();
    let data = data.to_owned();
    // Dropping an editor's resource future leaves the shared download running.
    Handle::current()
        .spawn(async move { sync(&cache, &data, |_, _| {}, requested_file).await })
        .await??;
    Ok(())
}

async fn sync(
    cache: &Path,
    data: &Path,
    mut progress: impl FnMut(usize, usize),
    requested_file: Option<String>,
) -> Result<IconImportSummary> {
    let mut last_failure = IMPORT.lock().await;
    let data = data.to_owned();
    let cache = cache.join(ARCHIVE_NAME);
    if let Some(summary) = spawn_blocking({
        let data = data.clone();
        move || installed_summary(&data, requested_file.as_deref())
    })
    .await?
    {
        let total = summary.blocks + summary.items;
        progress(total, total);
        return Ok(summary);
    }
    ensure!(
        !last_failure
            .as_ref()
            .is_some_and(|(path, since)| { path == &data && since.elapsed() < RETRY_DELAY }),
        "图标压缩包暂时不可用"
    );

    let result = import(&cache, &data, progress).await;
    *last_failure = result.as_ref().err().map(|_| (data, Instant::now()));
    result
}

async fn import(
    cache: &Path,
    data: &Path,
    mut progress: impl FnMut(usize, usize),
) -> Result<IconImportSummary> {
    let cached = spawn_blocking({
        let cache = cache.to_owned();
        move || {
            let bytes = read_cache(&cache, ARCHIVE_LIMIT)?;
            IconCollection::read(&bytes).ok()
        }
    })
    .await?;
    let collection = match cached {
        Some(collection) => collection,
        None => {
            progress(0, 0);
            let bytes = download().await?;
            let cache = cache.to_owned();
            spawn_blocking(move || {
                let collection = IconCollection::read(&bytes)?;
                cache_file(&cache, &bytes)?;
                Ok::<_, anyhow::Error>(collection)
            })
            .await??
        }
    };
    let data = data.to_owned();
    let (updates, mut events) = mpsc::unbounded_channel();
    let worker = spawn_blocking(move || {
        collection.publish(&data, |done, total| {
            let _ = updates.send((done, total));
        })
    });
    while let Some((done, total)) = events.recv().await {
        progress(done, total);
    }
    worker.await?
}

async fn download() -> Result<Vec<u8>> {
    let mut response = Client::builder()
        .https_only(true)
        .redirect(redirect::Policy::none())
        .timeout(Duration::from_secs(45))
        .connect_timeout(Duration::from_secs(8))
        .user_agent(concat!("LightCraftLauncher/", env!("CARGO_PKG_VERSION")))
        .build()?
        .get(ARCHIVE_URL)
        .send()
        .await
        .context("下载图标压缩包")?
        .error_for_status()
        .context("图标站返回错误")?;
    ensure!(
        response
            .content_length()
            .is_none_or(|size| size <= ARCHIVE_LIMIT as u64),
        "图标压缩包超出大小限制"
    );
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.context("读取图标压缩包")? {
        ensure!(
            bytes.len() + chunk.len() <= ARCHIVE_LIMIT,
            "图标压缩包超出大小限制"
        );
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

impl IconCollection {
    fn read(bytes: &[u8]) -> Result<Self> {
        let mut archive = ZipArchive::new(Cursor::new(bytes)).context("读取图标压缩包")?;
        ensure!(archive.len() <= ENTRY_LIMIT, "图标压缩包条目过多");
        let mut index = None;
        let mut icons = HashMap::new();
        let mut summary = IconImportSummary::default();
        let mut total_size = 0;
        for position in 0..archive.len() {
            let entry = archive.by_index(position)?;
            let name = entry.name().to_owned();
            if entry.is_dir() && matches!(name.as_str(), "block-icons-26.3/" | "item-icons-26.3/") {
                continue;
            }
            ensure!(entry.is_file(), "图标压缩包含有无效条目");
            if name == INDEX_NAME {
                ensure!(index.is_none(), "图标压缩包含有重复索引");
                index = Some(read_entry(entry, INDEX_LIMIT)?);
                continue;
            }
            let directory = icon_directory(&name).context("图标压缩包含有无效路径")?;
            let icon = read_entry(entry, ICON_LIMIT)?;
            total_size += icon.len();
            ensure!(total_size <= ARCHIVE_LIMIT, "图标文件解压后超出大小限制");
            let (icon, resized) = normalize_icon(icon).with_context(|| format!("校验 {name}"))?;
            ensure!(!resized, "图标必须为 64 × 64 的静态 WebP：{name}");
            ensure!(icons.insert(name, icon).is_none(), "图标压缩包含有重复文件");
            if directory == CACHE_DIR {
                summary.blocks += 1;
            } else {
                summary.items += 1;
            }
        }
        let index = index.context("图标压缩包缺少索引")?;
        let paths = indexed_paths(&index)?;
        ensure!(
            summary.blocks > 0
                && summary.items > 0
                && paths.len() == icons.len()
                && paths.iter().all(|file| icons.contains_key(file)),
            "图标压缩包的文件与索引不匹配"
        );
        Ok(Self {
            index,
            icons,
            summary,
        })
    }

    fn publish(
        self,
        data: &Path,
        mut progress: impl FnMut(usize, usize),
    ) -> Result<IconImportSummary> {
        ensure_data_dir(data)?;
        ensure_data_dir(&data.join(CACHE_DIR))?;
        ensure_data_dir(&data.join(ITEM_DIR))?;
        let total = self.icons.len();
        progress(0, total);
        for (index, (file, bytes)) in self.icons.into_iter().enumerate() {
            let path = data.join(file);
            if !is_installed_icon(&path) {
                cache_file(&path, &bytes)?;
            }
            let done = index + 1;
            if done % 64 == 0 || done == total {
                progress(done, total);
            }
        }
        cache_file(&data.join(INDEX_NAME), &self.index)?;
        cache_file(
            &data.join(COMPLETE_NAME),
            &serde_json::to_vec(&self.summary)?,
        )?;
        Ok(self.summary)
    }
}

fn installed_summary(data: &Path, requested_file: Option<&str>) -> Option<IconImportSummary> {
    let summary: IconImportSummary =
        serde_json::from_slice(&read_cache(&data.join(COMPLETE_NAME), 256)?).ok()?;
    if summary.blocks == 0 || summary.items == 0 {
        return None;
    }
    if let Some(file) = requested_file {
        if !is_installed_icon(&data.join(file)) {
            let paths = indexed_paths(&read_cache(&data.join(INDEX_NAME), INDEX_LIMIT)?).ok()?;
            if paths.contains(file) {
                return None;
            }
        }
    }
    Some(summary)
}

fn is_installed_icon(path: &Path) -> bool {
    read_cache(path, ICON_LIMIT)
        .is_some_and(|bytes| matches!(normalize_icon(bytes), Ok((_, false))))
}

fn indexed_paths(index: &[u8]) -> Result<HashSet<String>> {
    let indexed: HashMap<String, IndexedIcon> =
        serde_json::from_slice(index).context("读取压缩包的图标索引")?;
    let mut paths = HashSet::new();
    for icon in indexed.into_values() {
        ensure!(
            icon_directory(&icon.file).is_some() && paths.insert(icon.file),
            "图标索引包含无效或重复文件"
        );
    }
    Ok(paths)
}

fn read_entry(entry: impl Read, limit: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    entry.take((limit + 1) as u64).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= limit, "解压的图标数据超出大小限制");
    Ok(bytes)
}

fn icon_directory(path: &str) -> Option<&'static str> {
    let (directory, filename) = path.split_once('/')?;
    let stem = filename.strip_suffix(".webp")?;
    let reserved = matches!(stem, "con" | "prn" | "aux" | "nul")
        || stem
            .strip_prefix("com")
            .or_else(|| stem.strip_prefix("lpt"))
            .is_some_and(|suffix| matches!(suffix.as_bytes(), [b'0'..=b'9']));
    if reserved
        || stem.is_empty()
        || stem.len() > 180
        || !stem.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b'-')
        })
    {
        return None;
    }
    match directory {
        CACHE_DIR => Some(CACHE_DIR),
        ITEM_DIR => Some(ITEM_DIR),
        _ => None,
    }
}
