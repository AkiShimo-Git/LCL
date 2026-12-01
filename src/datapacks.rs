mod nbt;

use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::{OsStr, OsString},
    fs::{self, File, Metadata, OpenOptions},
    io::{ErrorKind, Read, Write},
    path::{Component, Path, PathBuf},
    sync::Mutex,
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};

use crate::{game::TemporaryFile, resources::DATA_PACK_DIRECTORY};
use nbt::{Level, Selection};

const INDEX: &str = ".lcl-public-datapacks.json";
const LEVEL: &str = "level.dat";
static CHANGES: Mutex<()> = Mutex::new(());

type Index = BTreeMap<String, BTreeMap<String, Assignment>>;

#[derive(Default, Serialize, Deserialize)]
struct Assignment {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    installed: Option<Installed>,
}

#[derive(Serialize, Deserialize)]
struct Installed {
    digest: String,
    previous: Selection,
}

pub(crate) fn assigned_worlds(game_dir: &Path, pack: &OsStr) -> Result<Vec<OsString>> {
    let pack = name(pack)?;
    let _guard = CHANGES
        .lock()
        .map_err(|_| anyhow::anyhow!("数据包同步锁不可用"))?;
    let mut index = load(game_dir)?;
    let pack = indexed_pack(game_dir, &index, pack)?;
    Ok(index
        .remove(&pack)
        .into_iter()
        .flat_map(BTreeMap::into_keys)
        .map(OsString::from)
        .collect())
}

pub(crate) fn set_assigned_worlds(
    game_dir: &Path,
    pack: &OsStr,
    worlds: &[OsString],
) -> Result<()> {
    let pack = name(pack)?;
    let _guard = CHANGES
        .lock()
        .map_err(|_| anyhow::anyhow!("数据包同步锁不可用"))?;
    let game_dir = game_dir.canonicalize().context("实例目录不可用")?;
    let mut index = load(&game_dir)?;
    let pack = indexed_pack(&game_dir, &index, pack)?;
    let saves = game_dir.join("saves");
    let selected = worlds
        .iter()
        .map(|world| canonical_name(&saves, name(world)?))
        .collect::<Result<BTreeSet<_>>>()?;
    let source = public_pack(&game_dir, &pack)?;
    ensure!(selected.is_empty() || source.is_some(), "公共数据包已移走");
    let assignments = index.entry(pack.clone()).or_default();
    let mut failures = Vec::new();
    for world in &selected {
        let mut assignment = assignments.remove(world).unwrap_or_default();
        let result = reconcile(&game_dir, world, &pack, source.as_ref(), &mut assignment);
        if result.is_ok() || assignment.installed.is_some() {
            assignments.insert(world.clone(), assignment);
        }
        if let Err(error) = result {
            failures.push(format!("{world}：{error:#}"));
        }
    }
    let mut removed = Vec::new();
    for (world, assignment) in assignments.iter_mut() {
        if selected.contains(world) {
            continue;
        }
        match reconcile(&game_dir, world, &pack, None, assignment) {
            Ok(()) => removed.push(world.clone()),
            Err(error) => failures.push(format!("{world}：{error:#}")),
        }
    }
    for world in removed {
        assignments.remove(&world);
    }
    if assignments.is_empty() {
        index.remove(&pack);
    }
    save(&game_dir, &index)?;
    ensure!(failures.is_empty(), "{}", failures.join("；"));
    Ok(())
}

pub(crate) fn remove_from_world(game_dir: &Path, world: &OsStr, pack: &OsStr) -> Result<()> {
    let _guard = CHANGES
        .lock()
        .map_err(|_| anyhow::anyhow!("数据包同步锁不可用"))?;
    let game_dir = game_dir.canonicalize().context("实例目录不可用")?;
    let saves = game_dir.join("saves");
    ensure!(plain_directory(&saves, false)?, "存档目录已移走");
    let world = canonical_name(&saves, name(world)?)?;
    let world_dir = saves.join(&world);
    ensure!(plain_directory(&world_dir, false)?, "存档已移走");
    let level_path = world_dir.join(LEVEL);
    ensure!(
        metadata(&level_path)?.is_some_and(|metadata| metadata.is_file()),
        "找不到有效的游戏存档"
    );
    let _lock = lock_world(&world_dir)?;
    let directory = world_dir.join(DATA_PACK_DIRECTORY);
    ensure!(plain_directory(&directory, false)?, "数据包目录已移走");
    let pack = canonical_name(&directory, name(pack)?)?;
    let target = directory.join(&pack);
    ensure!(
        metadata(&target)?.is_some_and(|metadata| metadata.is_file() || metadata.is_dir()),
        "数据包已移走或格式无效"
    );

    let mut index = load(&game_dir)?;
    let indexed = indexed_pack(&game_dir, &index, &pack)?;
    let was_assigned = index
        .get_mut(&indexed)
        .and_then(|worlds| worlds.remove(&world))
        .is_some();
    if was_assigned && index[&indexed].is_empty() {
        index.remove(&indexed);
    }
    let id = format!("file/{}", if was_assigned { &indexed } else { &pack });
    let level = Level::read(&level_path).context("读取存档数据包配置失败")?;
    let previous = level.selection(&id)?;

    // Keep the payload available until the world's settings and assignment agree.
    let stage = TemporaryFile::beside(&level_path);
    fs::create_dir(&stage.0).context("创建数据包移除暂存目录失败")?;
    let staged = stage.0.join(&pack);
    if let Err(error) = fs::rename(&target, &staged) {
        let _ = fs::remove_dir(&stage.0);
        return Err(error).context("暂存待移除的数据包失败");
    }
    let result = write_selection(level, &level_path, &id, Selection::default()).and_then(|()| {
        if was_assigned && let Err(error) = save(&game_dir, &index) {
            write_selection(Level::read(&level_path)?, &level_path, &id, previous)
                .with_context(|| format!("恢复存档数据包配置失败：{error:#}"))?;
            return Err(error);
        }
        Ok(())
    });
    if let Err(error) = result {
        fs::rename(&staged, &target).with_context(|| format!("恢复数据包失败：{error:#}"))?;
        let _ = fs::remove_dir(&stage.0);
        return Err(error);
    }
    remove_pack(&stage.0).context("清理已移除的数据包失败")
}

pub(crate) fn sync(game_dir: &Path) -> Result<()> {
    let _guard = CHANGES
        .lock()
        .map_err(|_| anyhow::anyhow!("数据包同步锁不可用"))?;
    let game_dir = game_dir.canonicalize().context("实例目录不可用")?;
    let mut index = load(&game_dir)?;
    if index.is_empty() {
        return Ok(());
    }
    let mut failures = Vec::new();
    for (pack, assignments) in &mut index {
        let source = match public_pack(&game_dir, pack) {
            Ok(source) => source,
            Err(error) => {
                failures.push(format!("{pack}：{error:#}"));
                continue;
            }
        };
        for (world, assignment) in assignments {
            if let Err(error) = reconcile(&game_dir, world, pack, source.as_ref(), assignment) {
                failures.push(format!("{world}/{pack}：{error:#}"));
            }
        }
    }
    save(&game_dir, &index)?;
    ensure!(failures.is_empty(), "{}", failures.join("；"));
    Ok(())
}

fn indexed_pack(game_dir: &Path, index: &Index, pack: &str) -> Result<String> {
    let directory = game_dir.join(DATA_PACK_DIRECTORY);
    let actual = canonical_name(&directory, pack)?;
    if !index.contains_key(&actual) {
        for name in index.keys() {
            if canonical_name(&directory, name)? == actual {
                return Ok(name.clone());
            }
        }
    }
    Ok(actual)
}

#[cfg(windows)]
fn canonical_name(directory: &Path, entry: &str) -> Result<String> {
    let path = directory.join(entry);
    if plain_directory(directory, false)? && metadata(&path)?.is_some() {
        let resolved = path.canonicalize()?;
        return Ok(name(resolved.file_name().context("找不到文件名称")?)?.to_owned());
    }
    Ok(entry.to_owned())
}

#[cfg(not(windows))]
fn canonical_name(_directory: &Path, entry: &str) -> Result<String> {
    Ok(entry.to_owned())
}

struct Pack {
    path: PathBuf,
    digest: String,
    directory: bool,
}

fn public_pack(game_dir: &Path, pack: &str) -> Result<Option<Pack>> {
    let directory = game_dir.join(DATA_PACK_DIRECTORY);
    if !plain_directory(&directory, false)? {
        return Ok(None);
    }
    let path = directory.join(pack);
    if metadata(&path)?.is_none() {
        return Ok(None);
    }
    let (digest, directory) = pack_digest(&path)?;
    Ok(Some(Pack {
        path,
        digest,
        directory,
    }))
}

fn reconcile(
    game_dir: &Path,
    world: &str,
    pack: &str,
    source: Option<&Pack>,
    assignment: &mut Assignment,
) -> Result<()> {
    let saves = game_dir.join("saves");
    if !plain_directory(&saves, false)? {
        ensure!(source.is_none(), "存档目录已移走");
        assignment.installed = None;
        return Ok(());
    }
    let world = saves.join(world);
    let level_path = world.join(LEVEL);
    if !plain_directory(&world, false)?
        || !metadata(&level_path)?.is_some_and(|metadata| metadata.is_file())
    {
        ensure!(source.is_none(), "存档已移走");
        assignment.installed = None;
        return Ok(());
    }
    if source.is_none() && assignment.installed.is_none() {
        return Ok(());
    }
    let lock = lock_world(&world)?;
    let directory = world.join(DATA_PACK_DIRECTORY);
    let exists = plain_directory(&directory, source.is_some())?;
    let target = directory.join(pack);
    let target_exists = exists && metadata(&target)?.is_some();
    let level = Level::read(&level_path).context("读取存档数据包配置失败")?;
    let id = format!("file/{pack}");
    if let Some(installed) = &assignment.installed {
        if target_exists && pack_digest(&target)?.0 != installed.digest {
            assignment.installed = None;
            ensure!(source.is_none(), "存档中已有用户修改过的同名数据包");
            return Ok(());
        }
        if let Some(source) = source {
            if !target_exists || source.digest != installed.digest {
                publish_copy(source, &target, target_exists)?;
                assignment
                    .installed
                    .as_mut()
                    .expect("checked assignment")
                    .digest = source.digest.clone();
            }
            write_selection(
                level,
                &level_path,
                &id,
                Selection {
                    enabled: true,
                    disabled: false,
                },
            )?;
        } else {
            write_selection(level, &level_path, &id, installed.previous)?;
            if target_exists {
                remove_pack(&target)?;
            }
            assignment.installed = None;
        }
    } else if let Some(source) = source {
        ensure!(!target_exists, "存档中已有同名数据包");
        let previous = level.selection(&id)?;
        write_selection(
            level,
            &level_path,
            &id,
            Selection {
                enabled: true,
                disabled: false,
            },
        )?;
        if let Err(error) = publish_copy(source, &target, false) {
            write_selection(Level::read(&level_path)?, &level_path, &id, previous)
                .context("恢复存档数据包配置失败")?;
            return Err(error);
        }
        assignment.installed = Some(Installed {
            digest: source.digest.clone(),
            previous,
        });
    }
    drop(lock);
    Ok(())
}

fn write_selection(level: Level, path: &Path, id: &str, selection: Selection) -> Result<()> {
    if let Some(bytes) = level.update(id, selection)? {
        write_atomic(path, &bytes).context("保存存档数据包配置失败")?;
    }
    Ok(())
}

fn lock_world(world: &Path) -> Result<File> {
    let path = world.join("session.lock");
    ensure!(
        metadata(&path)?.is_none_or(|metadata| metadata.is_file()),
        "存档锁格式无效"
    );
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;
    lock.try_lock().context("存档正在使用中")?;
    Ok(lock)
}

fn publish_copy(source: &Pack, target: &Path, replace: bool) -> Result<()> {
    let stage = TemporaryFile::beside(target);
    let cleanup = StagedPack(&stage.0);
    if source.directory {
        copy_tree(&source.path, &stage.0)?;
    } else {
        fs::copy(&source.path, &stage.0)?;
    }
    ensure!(
        pack_digest(&stage.0)?.0 == source.digest,
        "公共数据包在复制时发生变化"
    );
    if replace && !source.directory && metadata(target)?.is_some_and(|metadata| metadata.is_file())
    {
        fs::rename(&stage.0, target)?;
    } else if replace {
        let backup = TemporaryFile::beside(target);
        fs::rename(target, &backup.0)?;
        if let Err(error) = fs::rename(&stage.0, target) {
            fs::rename(&backup.0, target).context("恢复原有的数据包副本失败")?;
            return Err(error.into());
        }
        let _ = remove_pack(&backup.0);
    } else if source.directory {
        fs::create_dir(target)?;
        if let Err(error) = copy_tree_contents(&stage.0, target) {
            remove_pack(target).context("清理未完成的数据包副本失败")?;
            return Err(error);
        }
    } else {
        match fs::hard_link(&stage.0, target) {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::AlreadyExists => return Err(error.into()),
            Err(_) => {
                let mut file = File::create_new(target)?;
                if let Err(error) = std::io::copy(&mut File::open(&stage.0)?, &mut file) {
                    drop(file);
                    let _ = fs::remove_file(target);
                    return Err(error.into());
                }
            }
        }
    }
    drop(cleanup);
    Ok(())
}

struct StagedPack<'a>(&'a Path);

impl Drop for StagedPack<'_> {
    fn drop(&mut self) {
        let _ = remove_pack(self.0);
    }
}

fn copy_tree(source: &Path, target: &Path) -> Result<()> {
    fs::create_dir(target)?;
    copy_tree_contents(source, target)
}

fn copy_tree_contents(source: &Path, target: &Path) -> Result<()> {
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let metadata = metadata(&entry.path())?.context("公共数据包内容已移走")?;
        let path = target.join(entry.file_name());
        if metadata.is_dir() {
            copy_tree(&entry.path(), &path)?;
        } else {
            ensure!(metadata.is_file(), "无效的数据包内容");
            fs::copy(entry.path(), path)?;
        }
    }
    Ok(())
}

fn remove_pack(path: &Path) -> Result<()> {
    if let Some(metadata) = metadata(path)? {
        if metadata.is_dir() {
            fs::remove_dir_all(path)?;
        } else {
            fs::remove_file(path)?;
        }
    }
    Ok(())
}

fn pack_digest(path: &Path) -> Result<(String, bool)> {
    let metadata = metadata(path)?.context("数据包已移走")?;
    let mut hash = Sha1::new();
    let directory = metadata.is_dir();
    if directory {
        ensure!(
            self::metadata(&path.join("pack.mcmeta"))?.is_some_and(|metadata| metadata.is_file()),
            "数据包缺少 pack.mcmeta"
        );
        digest_tree(path, &mut hash)?;
    } else {
        ensure!(metadata.is_file(), "数据包格式无效");
        hash.update(b"file");
        digest_file(path, &mut hash)?;
    }
    Ok((format!("{:x}", hash.finalize()), directory))
}

fn digest_tree(path: &Path, hash: &mut Sha1) -> Result<()> {
    let mut children = fs::read_dir(path)?.collect::<std::io::Result<Vec<_>>>()?;
    children.sort_by_key(|entry| entry.file_name());
    hash.update(b"directory");
    hash.update((children.len() as u64).to_be_bytes());
    for child in children {
        let filename = child.file_name();
        let bytes = filename.as_encoded_bytes();
        hash.update((bytes.len() as u64).to_be_bytes());
        hash.update(bytes);
        let path = child.path();
        let metadata = metadata(&path)?.context("数据包内容已移走")?;
        if metadata.is_dir() {
            digest_tree(&path, hash)?;
        } else {
            ensure!(metadata.is_file(), "无效的数据包内容");
            hash.update(b"file");
            hash.update(metadata.len().to_be_bytes());
            digest_file(&path, hash)?;
        }
    }
    Ok(())
}

fn digest_file(path: &Path, hash: &mut Sha1) -> Result<()> {
    let mut file = File::open(path)?;
    let mut bytes = [0; 64 * 1024];
    loop {
        let length = file.read(&mut bytes)?;
        if length == 0 {
            return Ok(());
        }
        hash.update(&bytes[..length]);
    }
}

fn name(value: &OsStr) -> Result<&str> {
    let text = value
        .to_str()
        .context("数据包或存档名称无法转换为 Unicode")?;
    let mut components = Path::new(value).components();
    ensure!(
        matches!(components.next(), Some(Component::Normal(value_)) if value_ == value)
            && components.next().is_none()
            && !text.ends_with([' ', '.'])
            && !text
                .chars()
                .any(|character| character.is_control() || "<>:\"/\\|?*".contains(character)),
        "数据包或存档名称无效"
    );
    Ok(text)
}

fn metadata(path: &Path) -> Result<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            #[cfg(windows)]
            use std::os::windows::fs::MetadataExt;
            #[cfg(windows)]
            let redirected = metadata.file_attributes() & 0x400 != 0;
            #[cfg(not(windows))]
            let redirected = metadata.file_type().is_symlink();
            ensure!(!redirected, "无法同步链接路径 {}", path.display());
            Ok(Some(metadata))
        }
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("无法访问 {}", path.display())),
    }
}

fn plain_directory(path: &Path, create: bool) -> Result<bool> {
    if let Some(metadata) = metadata(path)? {
        ensure!(metadata.is_dir(), "{} 不是目录", path.display());
        return Ok(true);
    }
    if create {
        fs::create_dir(path)?;
    }
    Ok(create)
}

fn load(game_dir: &Path) -> Result<Index> {
    let path = game_dir.join(INDEX);
    let Some(metadata) = metadata(&path)? else {
        return Ok(Index::new());
    };
    ensure!(
        metadata.is_file() && metadata.len() <= 4 * 1024 * 1024,
        "公共数据包索引格式无效"
    );
    let mut index: Index =
        serde_json::from_reader(File::open(path)?).context("读取公共数据包索引失败")?;
    let saves = game_dir.join("saves");
    for (pack, worlds) in &mut index {
        name(OsStr::new(pack))?;
        for (world, assignment) in std::mem::take(worlds) {
            let actual = canonical_name(&saves, name(OsStr::new(&world))?)?;
            ensure!(worlds.insert(actual, assignment).is_none(), "存档分配重复");
        }
    }
    Ok(index)
}

fn save(game_dir: &Path, index: &Index) -> Result<()> {
    let path = game_dir.join(INDEX);
    let bytes = serde_json::to_vec_pretty(index)?;
    if fs::read(&path).ok().as_deref() != Some(&bytes) {
        if index.is_empty() {
            if metadata(&path)?.is_some() {
                fs::remove_file(&path).context("移除公共数据包索引失败")?;
            }
        } else {
            write_atomic(&path, &bytes).context("写入公共数据包索引失败")?;
        }
    }
    Ok(())
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let stage = TemporaryFile::beside(path);
    let mut file = File::create_new(&stage.0)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&stage.0, path)?;
    Ok(())
}

#[cfg(test)]
mod tests;
