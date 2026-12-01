use crate::{
    instance_mod::{ModMetadata, read_metadata, read_pack_metadata},
    resources::{DATA_PACK_DIRECTORY, ResourceKind},
    startup::{ensure_data_dir, is_redirected, open_unredirected},
};
use anyhow::Result;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

pub(crate) const MAX_ICON_BYTES: usize = 1024 * 1024;

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct IndexEntry {
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    icon_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<String>,
    #[serde(skip_serializing_if = "is_false")]
    archive_read: bool,
    #[serde(skip_serializing_if = "is_false")]
    version_read: bool,
}

fn is_false(value: &bool) -> bool {
    !value
}

struct PendingEntry {
    name: Option<String>,
    icon: Option<Vec<u8>>,
    version: Option<String>,
}

pub(crate) struct ModIndex {
    root: PathBuf,
    kind: ResourceKind,
    entries: BTreeMap<String, IndexEntry>,
    pending: BTreeMap<String, PendingEntry>,
}

impl ModIndex {
    pub(crate) fn load_for(data: &Path, kind: ResourceKind) -> Option<Self> {
        let root = data.join(index_directory(kind)?);
        let entries = read_index(&root);
        Some(Self {
            root,
            kind,
            entries,
            pending: BTreeMap::new(),
        })
    }

    pub(crate) fn supports(kind: ResourceKind) -> bool {
        index_directory(kind).is_some()
    }

    pub(crate) fn metadata(&mut self, archive: &Path) -> Option<ModMetadata> {
        let read_embedded = if self.kind == ResourceKind::Mod {
            read_metadata
        } else {
            read_pack_metadata
        };
        let Some(key) = archive_hash(archive) else {
            return read_embedded(archive);
        };
        let indexed = self.entries.get(&key);
        let mut name = indexed.and_then(|entry| entry.name.clone());
        let mut version = indexed.and_then(|entry| entry.version.clone());
        let icon_path = indexed.and_then(|entry| entry.icon_path.as_deref());
        let mut icon = icon_path
            .and_then(|path| read_icon(&self.root, path))
            .and_then(|bytes| icon_data_url(&bytes));
        if ((name.is_none() || icon.is_none()) && !indexed.is_some_and(|entry| entry.archive_read))
            || (icon_path.is_some() && icon.is_none())
            || (version.is_none() && !indexed.is_some_and(|entry| entry.version_read))
        {
            let embedded = read_embedded(archive);
            self.pending.insert(
                key,
                PendingEntry {
                    name: embedded.as_ref().and_then(|value| value.name.clone()),
                    icon: embedded.as_ref().and_then(|value| {
                        let (_, payload) = value.icon.as_deref()?.split_once(',')?;
                        STANDARD.decode(payload).ok()
                    }),
                    version: embedded.as_ref().and_then(|value| value.version.clone()),
                },
            );
            if let Some(embedded) = embedded {
                name = name.or(embedded.name);
                icon = icon.or(embedded.icon);
                version = version.or(embedded.version);
            }
        }
        (name.is_some() || icon.is_some() || version.is_some()).then_some(ModMetadata {
            name,
            icon,
            version,
        })
    }

    pub(crate) fn save(&mut self) {
        let _ = self.save_entries(false);
    }

    pub(crate) fn remember_installed(
        data: &Path,
        kind: ResourceKind,
        sha1: &str,
        name: &str,
        icon: Option<&[u8]>,
        version: Option<&str>,
    ) {
        if !is_sha1(sha1) {
            return;
        }
        let Some(mut index) = Self::load_for(data, kind) else {
            return;
        };
        let name = name.trim();
        index.pending.insert(
            sha1.to_ascii_lowercase(),
            PendingEntry {
                name: (!name.is_empty()).then(|| name.to_owned()),
                icon: icon.map(<[u8]>::to_vec),
                version: crate::instance_mod::version_label(version),
            },
        );
        let _ = index.save_entries(true);
    }

    fn save_entries(&mut self, from_project: bool) -> Result<()> {
        if self.pending.is_empty() {
            return Ok(());
        }
        ensure_data_dir(&self.root)?;
        let lock = open_unredirected(
            OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false),
            &self.root.join(".index.lock"),
        )?;
        lock.lock()?;
        let mut entries = read_index(&self.root);
        for (key, pending) in &self.pending {
            let entry = entries.entry(key.clone()).or_default();
            if let Some(name) = &pending.name
                && (from_project || entry.name.is_none())
            {
                entry.name = Some(name.clone());
            }
            if let Some(version) = &pending.version
                && (from_project || entry.version.is_none())
            {
                entry.version = Some(version.clone());
            }
            let has_icon = entry
                .icon_path
                .as_deref()
                .is_some_and(|path| read_icon(&self.root, path).is_some());
            if !has_icon {
                entry.icon_path = None;
            }
            if let Some(icon) = &pending.icon
                && (from_project || !has_icon)
                && let Some(path) = store_icon(&self.root, icon)
            {
                entry.icon_path = Some(path);
            }
            if !from_project {
                entry.archive_read = pending.icon.is_none() || entry.icon_path.is_some();
                entry.version_read = true;
            }
        }
        let bytes = serde_json::to_vec_pretty(&entries)?;
        write_atomic(&self.root.join("index.json"), &bytes)?;
        self.entries = entries;
        self.pending.clear();
        Ok(())
    }
}

fn index_directory(kind: ResourceKind) -> Option<&'static str> {
    match kind {
        ResourceKind::Mod => Some("mods"),
        ResourceKind::DataPack => Some(DATA_PACK_DIRECTORY),
        ResourceKind::ResourcePack => Some("resourcepacks"),
        ResourceKind::Shader => Some("shaderpacks"),
        ResourceKind::Game | ResourceKind::Modpack => None,
    }
}

pub(crate) fn archive_hash(path: &Path) -> Option<String> {
    let mut archive = open_unredirected(OpenOptions::new().read(true), path).ok()?;
    let mut hash = Sha1::new();
    let mut buffer = [0; 64 * 1024];
    loop {
        let count = archive.read(&mut buffer).ok()?;
        if count == 0 {
            return Some(format!("{:x}", hash.finalize()));
        }
        hash.update(&buffer[..count]);
    }
}

fn is_directory(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_dir() && !is_redirected(&metadata))
}

fn is_sha1(hash: &str) -> bool {
    hash.len() == 40 && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn read_index(root: &Path) -> BTreeMap<String, IndexEntry> {
    if !is_directory(root) {
        return BTreeMap::new();
    }
    open_unredirected(OpenOptions::new().read(true), &root.join("index.json"))
        .ok()
        .and_then(|file| serde_json::from_reader(std::io::BufReader::new(file)).ok())
        .unwrap_or_default()
}

fn read_icon(root: &Path, path: &str) -> Option<Vec<u8>> {
    let (hash, extension) = path.strip_prefix("icons/")?.split_once('.')?;
    if !is_sha1(hash)
        || !matches!(extension, "png" | "jpeg" | "webp" | "gif" | "ico")
        || !is_directory(root)
        || !is_directory(&root.join("icons"))
    {
        return None;
    }
    let file = open_unredirected(OpenOptions::new().read(true), &root.join(path)).ok()?;
    let mut bytes = Vec::new();
    file.take(MAX_ICON_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (icon_format(&bytes)?.0 == extension && format!("{:x}", Sha1::digest(&bytes)) == hash)
        .then_some(bytes)
}

fn store_icon(root: &Path, bytes: &[u8]) -> Option<String> {
    let (extension, _) = icon_format(bytes)?;
    let path = format!("icons/{:x}.{extension}", Sha1::digest(bytes));
    if read_icon(root, &path).is_none() {
        ensure_data_dir(&root.join("icons")).ok()?;
        write_atomic(&root.join(&path), bytes).ok()?;
    }
    Some(path)
}

pub(crate) fn icon_data_url(bytes: &[u8]) -> Option<String> {
    let (_, media_type) = icon_format(bytes)?;
    Some(format!(
        "data:{media_type};base64,{}",
        STANDARD.encode(bytes)
    ))
}

fn icon_format(bytes: &[u8]) -> Option<(&'static str, &'static str)> {
    if bytes.len() > MAX_ICON_BYTES {
        return None;
    }
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") && bytes.get(12..16)? == b"IHDR" {
        let width = u32::from_be_bytes(bytes.get(16..20)?.try_into().ok()?);
        let height = u32::from_be_bytes(bytes.get(20..24)?.try_into().ok()?);
        return (width != 0 && height != 0 && width <= 4096 && height <= 4096)
            .then_some(("png", "image/png"));
    }
    if bytes.starts_with(b"\xff\xd8\xff") {
        return Some(("jpeg", "image/jpeg"));
    }
    if bytes.starts_with(b"RIFF") && bytes.get(8..12)? == b"WEBP" {
        return Some(("webp", "image/webp"));
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some(("gif", "image/gif"));
    }
    if bytes.starts_with(b"\0\0\x01\0") {
        return Some(("ico", "image/x-icon"));
    }
    None
}

struct TemporaryFile(PathBuf);

impl Drop for TemporaryFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
    let id = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
    let temporary_path = path.with_extension(format!("{}-{id}.tmp", std::process::id()));
    let mut file = File::create_new(&temporary_path)?;
    let temporary = TemporaryFile(temporary_path);
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&temporary.0, path)?;
    Ok(())
}
