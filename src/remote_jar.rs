use std::{
    collections::HashMap,
    io::{self, Read, Seek, SeekFrom},
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use reqwest::{
    StatusCode, Url,
    header::{ACCEPT_ENCODING, CONTENT_RANGE, RANGE},
};
use tokio::runtime::Handle;
use zip::{ZipArchive, result::ZipError};

use crate::resources::{self, ResourceFile};

const BLOCK_SIZE: u64 = 128 * 1024;
const ZIP_TAIL_SIZE: u64 = 256 * 1024;
const MAX_BYTES_PER_JAR: u64 = 8 * 1024 * 1024;
const RANGE_TIMEOUT: Duration = Duration::from_secs(10);

pub(crate) struct RemoteJar(Arc<Mutex<ZipArchive<RangeReader>>>);

impl RemoteJar {
    pub(crate) async fn open(file: &ResourceFile) -> Result<Self> {
        ensure!(file.size > 1, "候选 JAR 文件为空或过小");
        // ZIP indexes are usually near the end. Read the index in one request
        // when it fits, then fetch the blocks needed for individual entries.
        let tail_start = file.size - ZIP_TAIL_SIZE.min((file.size / 4).max(1));
        let mut reader = RangeReader {
            runtime: Handle::current(),
            url: file.validated_url()?,
            size: file.size,
            position: 0,
            transferred: 0,
            tail_start,
            tail: Vec::new(),
            blocks: HashMap::new(),
        };
        reader.tail = reader.fetch(tail_start, file.size - 1).await?;
        reader.transferred = reader.tail.len() as u64;
        let archive = tokio::task::spawn_blocking(move || ZipArchive::new(reader))
            .await?
            .context("无法读取候选模组的 JAR 目录")?;
        Ok(Self(Arc::new(Mutex::new(archive))))
    }

    pub(crate) async fn entry(&self, path: &str, limit: u64) -> Result<Option<Vec<u8>>> {
        let archive = Arc::clone(&self.0);
        let path = path.to_owned();
        tokio::task::spawn_blocking(move || {
            let mut archive = archive
                .lock()
                .map_err(|_| anyhow::anyhow!("无法读取候选模组元数据"))?;
            let entry = match archive.by_name(&path) {
                Ok(entry) => entry,
                Err(ZipError::FileNotFound) => return Ok(None),
                Err(error) => return Err(error.into()),
            };
            ensure!(
                entry.is_file() && entry.size() <= limit,
                "候选模组元数据过大"
            );
            let mut bytes = Vec::new();
            entry
                .take(limit.saturating_add(1))
                .read_to_end(&mut bytes)?;
            ensure!(bytes.len() as u64 <= limit, "候选模组元数据过大");
            Ok(Some(bytes))
        })
        .await?
    }
}

struct RangeReader {
    runtime: Handle,
    url: Url,
    size: u64,
    position: u64,
    transferred: u64,
    tail_start: u64,
    tail: Vec<u8>,
    blocks: HashMap<u64, Vec<u8>>,
}

impl RangeReader {
    async fn fetch(&self, start: u64, end: u64) -> Result<Vec<u8>> {
        let expected = (end - start + 1) as usize;
        let mut response = resources::client()?
            .get(self.url.clone())
            .timeout(RANGE_TIMEOUT)
            .header(RANGE, format!("bytes={start}-{end}"))
            .header(ACCEPT_ENCODING, "identity")
            .send()
            .await?;
        let range = format!("bytes {start}-{end}/{}", self.size);
        ensure!(
            response.status() == StatusCode::PARTIAL_CONTENT
                && response
                    .headers()
                    .get(CONTENT_RANGE)
                    .and_then(|value| value.to_str().ok())
                    == Some(range.as_str()),
            "下载源未提供可校验的 JAR 分段响应"
        );
        let mut bytes = Vec::with_capacity(expected);
        while let Some(chunk) = response.chunk().await? {
            ensure!(
                chunk.len() <= expected - bytes.len(),
                "候选模组分段大小不符"
            );
            bytes.extend_from_slice(&chunk);
        }
        ensure!(bytes.len() == expected, "候选模组分段大小不符");
        Ok(bytes)
    }
}

impl Read for RangeReader {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        if output.is_empty() || self.position >= self.size {
            return Ok(0);
        }
        let (start, block) = if self.position >= self.tail_start {
            (self.tail_start, &self.tail)
        } else {
            let start = self.position - self.position % BLOCK_SIZE;
            if !self.blocks.contains_key(&start) {
                let length = BLOCK_SIZE.min(self.tail_start - start);
                if self.transferred + length > MAX_BYTES_PER_JAR {
                    return Err(io::Error::other("候选模组依赖元数据超出读取上限"));
                }
                let bytes = self
                    .runtime
                    .block_on(self.fetch(start, start + length - 1))
                    .map_err(|error| io::Error::other(format!("{error:#}")))?;
                self.transferred += length;
                self.blocks.insert(start, bytes);
            }
            (start, &self.blocks[&start])
        };
        let offset = (self.position - start) as usize;
        let count = output.len().min(block.len() - offset);
        output[..count].copy_from_slice(&block[offset..offset + count]);
        self.position += count as u64;
        Ok(count)
    }
}

impl Seek for RangeReader {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        self.position = match position {
            SeekFrom::Start(offset) => Some(offset),
            SeekFrom::Current(offset) => self.position.checked_add_signed(offset),
            SeekFrom::End(offset) => self.size.checked_add_signed(offset),
        }
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "无效的 JAR 偏移量"))?;
        Ok(self.position)
    }
}
