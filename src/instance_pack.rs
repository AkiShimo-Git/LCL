use std::{
    ffi::OsStr,
    fs::{self, File, OpenOptions},
    io::{self, BufReader, Read, Write},
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use anyhow::{Context, Result, ensure};

use crate::{
    game,
    startup::{is_redirected, open_unredirected},
};

const MAX_OPTIONS_BYTES: usize = 4 * 1024 * 1024;
const ENABLED_KEY: &str = "resourcePacks:";
const INCOMPATIBLE_KEY: &str = "incompatibleResourcePacks:";
const FILE_PREFIX: &str = "file/";

pub(crate) fn load_enabled(game_dir: &Path) -> Result<Vec<String>> {
    let path = game_dir.join("options.txt");
    let Some(bytes) = read_options(&path)? else {
        return Ok(Vec::new());
    };
    let text = std::str::from_utf8(&bytes).context("游戏选项的编码无效")?;
    Ok(read_list(text, ENABLED_KEY)?
        .into_iter()
        .filter_map(|id| {
            let name = id.strip_prefix(FILE_PREFIX).unwrap_or(&id);
            valid_pack_name(OsStr::new(name)).then(|| name.to_owned())
        })
        .collect())
}

pub(crate) fn set_enabled(
    game_dir: &Path,
    name: &OsStr,
    enabled: bool,
    client_jar: Option<&Path>,
) -> Result<()> {
    let game_dir = fs::canonicalize(game_dir).context("找不到实例的游戏目录")?;
    let name = config_name(name)?;
    let _lock = lock_options(&game_dir)?;
    if enabled {
        validate_pack(&game_dir, name)?;
    }
    update_options(&game_dir.join("options.txt"), name, enabled, client_jar)
}

pub(crate) fn publish_disabled(source: &Path, destination: &Path) -> Result<()> {
    let game_dir = destination
        .parent()
        .and_then(Path::parent)
        .context("找不到实例的游戏目录")?;
    let game_dir = fs::canonicalize(game_dir).context("找不到实例的游戏目录")?;
    let name = config_name(destination.file_name().context("无效的资源包文件名")?)?;
    let _lock = lock_options(&game_dir)?;
    match fs::symlink_metadata(destination) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
        Ok(_) => return Err(io::Error::from(io::ErrorKind::AlreadyExists).into()),
    }
    update_options(&game_dir.join("options.txt"), name, false, None)?;
    Ok(game::publish_new_file(source, destination)?)
}

fn valid_pack_name(name: &OsStr) -> bool {
    let mut parts = Path::new(name).components();
    matches!(parts.next(), Some(Component::Normal(part)) if part == name) && parts.next().is_none()
}

fn config_name(name: &OsStr) -> Result<&str> {
    ensure!(valid_pack_name(name), "无效的资源包文件名");
    name.to_str().context("资源包文件名包含无效字符")
}

fn validate_pack(game_dir: &Path, name: &str) -> Result<()> {
    let directory = game_dir.join("resourcepacks");
    let metadata = fs::symlink_metadata(&directory).context("找不到资源包目录")?;
    ensure!(
        metadata.is_dir() && !is_redirected(&metadata),
        "资源包目录无效"
    );
    let path = directory.join(name);
    let metadata = fs::symlink_metadata(&path).context("找不到资源包")?;
    ensure!(!is_redirected(&metadata), "资源包路径已重定向");
    let valid = if metadata.is_dir() {
        fs::symlink_metadata(path.join("pack.mcmeta"))
            .is_ok_and(|marker| marker.is_file() && !is_redirected(&marker))
    } else {
        metadata.is_file()
            && path
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("zip"))
    };
    ensure!(valid, "无效的资源包");
    Ok(())
}

fn update_options(path: &Path, name: &str, enabled: bool, client_jar: Option<&Path>) -> Result<()> {
    let original = read_options(path)?;
    let text = std::str::from_utf8(original.as_deref().unwrap_or_default())
        .context("游戏选项的编码无效")?;
    let mut selected = read_list(text, ENABLED_KEY)?;
    let pack_id = format!("{FILE_PREFIX}{name}");
    let matches_pack = |item: &String| item == &pack_id || item == name;
    let mut updated = text.to_owned();
    if enabled {
        if !selected.iter().any(matches_pack) {
            selected.push(pack_id);
            if original.is_none()
                && let Some(version) = client_jar.and_then(client_data_version)
            {
                updated = format!("version:{version}\n");
            }
            updated = write_list(&updated, ENABLED_KEY, &selected)?;
        }
    } else {
        let previous = selected.len();
        selected.retain(|item| !matches_pack(item));
        if selected.len() != previous {
            updated = write_list(&updated, ENABLED_KEY, &selected)?;
        }
        let mut incompatible = read_list(text, INCOMPATIBLE_KEY)?;
        let previous = incompatible.len();
        incompatible.retain(|item| !matches_pack(item));
        if incompatible.len() != previous {
            updated = write_list(&updated, INCOMPATIBLE_KEY, &incompatible)?;
        }
    }
    if updated != text {
        save_options(path, original.as_deref(), updated.as_bytes())?;
    }
    Ok(())
}

fn client_data_version(path: &Path) -> Option<u32> {
    #[derive(serde::Deserialize)]
    struct ClientVersion {
        world_version: u32,
    }

    const VERSION_LIMIT: u64 = 128 * 1024;
    let file = open_unredirected(OpenOptions::new().read(true), path).ok()?;
    let mut archive = zip::ZipArchive::new(BufReader::new(file)).ok()?;
    let version = archive.by_name("version.json").ok()?;
    if !version.is_file() || version.size() > VERSION_LIMIT {
        return None;
    }
    let version: ClientVersion = serde_json::from_reader(version.take(VERSION_LIMIT + 1)).ok()?;
    Some(version.world_version)
}

fn read_list(text: &str, key: &str) -> Result<Vec<String>> {
    text.strip_prefix('\u{feff}')
        .unwrap_or(text)
        .lines()
        .rev()
        .find_map(|line| line.strip_prefix(key))
        .map(|value| {
            serde_json::from_str(value).with_context(|| format!("游戏选项格式无效：{key}"))
        })
        .transpose()
        .map(Option::unwrap_or_default)
}

fn write_list(text: &str, key: &str, values: &[String]) -> Result<String> {
    let mut result = String::with_capacity(text.len() + key.len());
    let body = if let Some(body) = text.strip_prefix('\u{feff}') {
        result.push('\u{feff}');
        body
    } else {
        text
    };
    let line = format!("{key}{}", serde_json::to_string(values)?);
    let mut replaced = false;
    for original in body.split_inclusive('\n') {
        if original.starts_with(key) {
            result.push_str(&line);
            if original.ends_with("\r\n") {
                result.push_str("\r\n");
            } else if original.ends_with('\n') {
                result.push('\n');
            }
            replaced = true;
        } else {
            result.push_str(original);
        }
    }
    if !replaced {
        let newline = if body.contains("\r\n") { "\r\n" } else { "\n" };
        if !body.is_empty() && !body.ends_with('\n') {
            result.push_str(newline);
        }
        result.push_str(&line);
        result.push_str(newline);
    }
    Ok(result)
}

fn read_options(path: &Path) -> Result<Option<Vec<u8>>> {
    let file = match open_unredirected(OpenOptions::new().read(true), path) {
        Ok(file) => file,
        Err(error)
            if error
                .downcast_ref::<io::Error>()
                .is_some_and(|e| e.kind() == io::ErrorKind::NotFound) =>
        {
            return Ok(None);
        }
        Err(error) => return Err(error),
    };
    let mut bytes = Vec::new();
    file.take(MAX_OPTIONS_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= MAX_OPTIONS_BYTES, "游戏选项文件过大");
    Ok(Some(bytes))
}

fn lock_options(game_dir: &Path) -> Result<File> {
    let lock = open_unredirected(
        OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false),
        &game_dir.join(".lcl-options.lock"),
    )?;
    lock.lock().context("无法锁定游戏选项")?;
    Ok(lock)
}

fn save_options(path: &Path, original: Option<&[u8]>, updated: &[u8]) -> Result<()> {
    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
    ensure!(updated.len() <= MAX_OPTIONS_BYTES, "游戏选项文件过大");
    let id = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
    let path_temp = path.with_file_name(format!(".lcl-options-{}-{id}.tmp", std::process::id()));
    let mut file = File::create_new(&path_temp)?;
    let temporary = TemporaryFile(path_temp);
    file.write_all(updated)?;
    file.sync_all()?;
    drop(file);
    ensure!(
        read_options(path)?.as_deref() == original,
        "游戏选项已被其他程序修改，请重试"
    );
    if original.is_some() {
        fs::rename(&temporary.0, path)?;
    } else {
        game::publish_new_file(&temporary.0, path)?;
    }
    Ok(())
}

struct TemporaryFile(PathBuf);

impl Drop for TemporaryFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}
