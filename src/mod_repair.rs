use std::{
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet},
    fs::{self, OpenOptions},
    io::{self, BufReader, Cursor, Read, Seek},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering::Relaxed},
    time::SystemTime,
};

use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use zip::{ZipArchive, result::ZipError};

use crate::{
    game::{self, Instance},
    loaders::LoaderKind,
    mod_index,
    startup::{is_redirected, open_unredirected},
};

mod planner;
pub(crate) use planner::{RepairPlan, apply, plan};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ModRepair {
    pub(crate) id: String,
    pub(crate) requirements: Vec<VersionRequirement>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct VersionRequirement {
    pub(crate) range: String,
    pub(crate) excluded: bool,
}

pub(crate) struct ReinstalledMod {
    pub(crate) id: String,
    pub(crate) old_version: String,
    pub(crate) new_version: String,
}

type Dependencies = BTreeMap<String, Dependency>;

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
enum Dependency {
    Single(String),
    AnyOf(Vec<String>),
}

impl Dependency {
    fn matches(&self, version: &str) -> Option<bool> {
        let ranges = match self {
            Self::Single(range) => std::slice::from_ref(range),
            Self::AnyOf(ranges) => ranges,
        };
        matches_any(ranges.iter().map(String::as_str), version)
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
struct FabricMod {
    id: String,
    version: String,
    #[serde(default)]
    environment: String,
    #[serde(default)]
    provides: Vec<String>,
    #[serde(default)]
    depends: Dependencies,
    #[serde(default)]
    breaks: Dependencies,
    #[serde(default)]
    jars: Vec<NestedJar>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
struct NestedJar {
    file: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ArchiveStamp {
    path: PathBuf,
    size: u64,
    modified: Option<SystemTime>,
}

struct InstalledMod {
    archive: ArchiveStamp,
    sha1: String,
    descriptors: Vec<FabricMod>,
}

struct Replacement {
    original: PathBuf,
    staged: PathBuf,
    backup: PathBuf,
}

fn valid_id(id: &str) -> bool {
    let mut bytes = id.bytes();
    (2..=64).contains(&id.len())
        && bytes.next().is_some_and(|byte| byte.is_ascii_lowercase())
        && bytes.all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'-' | b'_')
        })
}

fn builtin(id: &str) -> bool {
    matches!(
        id,
        "minecraft" | "java" | "fabricloader" | "quilt_loader" | "forge" | "neoforge"
    )
}

fn jar_path(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext == "jar")
        && path
            .file_name()
            .is_some_and(|name| !name.to_string_lossy().starts_with('.'))
}

fn scan_stamps(mods: &Path) -> Result<Vec<ArchiveStamp>> {
    let metadata = fs::symlink_metadata(mods).context("找不到实例的 mods 目录")?;
    ensure!(
        metadata.is_dir() && !is_redirected(&metadata),
        "模组目录不是普通目录"
    );
    let mut archives = Vec::new();
    for entry in fs::read_dir(mods)? {
        let path = entry?.path();
        if !jar_path(&path) {
            continue;
        }
        let metadata = fs::symlink_metadata(&path)?;
        if metadata.is_dir() || hidden(&metadata) {
            continue;
        }
        ensure!(
            metadata.is_file() && !is_redirected(&metadata),
            "无法验证模组文件 {}",
            path.display()
        );
        archives.push(ArchiveStamp {
            path,
            size: metadata.len(),
            modified: metadata.modified().ok(),
        });
    }
    archives.sort_unstable_by(|left, right| left.path.cmp(&right.path));
    Ok(archives)
}

fn hidden(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
        metadata.file_attributes() & FILE_ATTRIBUTE_HIDDEN != 0
    }
    #[cfg(not(windows))]
    {
        let _ = metadata;
        false
    }
}

fn scan_installed(mods: &Path) -> Result<Vec<InstalledMod>> {
    scan_stamps(mods)?
        .into_iter()
        .map(|archive| {
            let sha1 = mod_index::archive_hash(&archive.path)
                .with_context(|| format!("无法校验模组 {}", archive.path.display()))?;
            let descriptors = read_descriptors(&archive.path)
                .with_context(|| format!("无法读取模组 {}", archive.path.display()))?
                .unwrap_or_default();
            Ok(InstalledMod {
                archive,
                sha1,
                descriptors,
            })
        })
        .collect()
}

const METADATA_LIMIT: u64 = 1024 * 1024;
const NESTED_LIMIT: u64 = 128 * 1024 * 1024;

fn read_descriptors(path: &Path) -> Result<Option<Vec<FabricMod>>> {
    let archive = open_unredirected(OpenOptions::new().read(true), path)?;
    let mut budget = NESTED_LIMIT;
    let mut descriptors = Vec::new();
    collect_descriptors(BufReader::new(archive), &mut descriptors, &mut budget, 0)?;
    Ok((!descriptors.is_empty()).then_some(descriptors))
}

fn collect_descriptors(
    reader: impl Read + Seek,
    descriptors: &mut Vec<FabricMod>,
    budget: &mut u64,
    depth: usize,
) -> Result<()> {
    ensure!(depth <= 8, "模组嵌套层数过多");
    let mut zip = ZipArchive::new(reader)?;
    let metadata = match zip.by_name("fabric.mod.json") {
        Ok(entry) => read_zip_entry(entry, METADATA_LIMIT)?,
        Err(ZipError::FileNotFound) => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    let descriptor = parse_descriptor(&metadata)?;
    if descriptor.environment == "server" {
        return Ok(());
    }
    let nested = descriptor.jars.clone();
    descriptors.push(descriptor);
    for jar in nested {
        let entry = zip.by_name(&jar.file).context("缺少声明的内置模组文件")?;
        let bytes = read_zip_entry(entry, *budget)?;
        *budget -= bytes.len() as u64;
        collect_descriptors(Cursor::new(bytes), descriptors, budget, depth + 1)?;
    }
    Ok(())
}

fn parse_descriptor(metadata: &[u8]) -> Result<FabricMod> {
    let metadata = metadata
        .strip_prefix(&[0xEF, 0xBB, 0xBF])
        .unwrap_or(metadata);
    let descriptor: FabricMod = serde_json::from_slice(metadata)?;
    ensure!(
        valid_id(&descriptor.id) && !descriptor.version.is_empty(),
        "模组信息无效"
    );
    Ok(descriptor)
}

fn read_zip_entry(mut entry: zip::read::ZipFile<'_, impl Read>, limit: u64) -> Result<Vec<u8>> {
    ensure!(
        entry.is_file() && entry.size() <= limit,
        "模组元数据或内置文件过大"
    );
    let mut bytes = Vec::new();
    Read::by_ref(&mut entry)
        .take(limit + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= limit, "模组元数据或内置文件过大");
    Ok(bytes)
}

fn mod_ids(descriptors: &[FabricMod]) -> impl Iterator<Item = &str> {
    descriptors.iter().flat_map(|entry| {
        std::iter::once(entry.id.as_str()).chain(entry.provides.iter().map(String::as_str))
    })
}

fn matches_any_versions(range: &Dependency, versions: &[&str]) -> Option<bool> {
    let mut all_known = true;
    for version in versions {
        match range.matches(version) {
            Some(true) => return Some(true),
            Some(false) => (),
            None => all_known = false,
        }
    }
    all_known.then_some(false)
}

struct Workspace {
    root: PathBuf,
    staged: PathBuf,
    backups: PathBuf,
}

impl Workspace {
    fn new(game: &Path) -> Result<Self> {
        static NEXT_ID: AtomicU64 = AtomicU64::new(0);
        let root = loop {
            let millis = SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)?
                .as_millis();
            let id = NEXT_ID.fetch_add(1, Relaxed);
            let path = game.join(format!(
                ".lcl-mod-repair-{millis}-{}-{id}",
                std::process::id()
            ));
            match fs::create_dir(&path) {
                Ok(()) => break path,
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error).context("无法创建模组修复目录"),
            }
        };
        Ok(Self {
            staged: root.join("download"),
            backups: root.join("backup"),
            root,
        })
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.staged);
        let _ = fs::remove_dir(&self.backups);
        let _ = fs::remove_dir(&self.root);
    }
}

fn path_exists(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

fn same_filename(left: &Path, right: &Path) -> bool {
    if cfg!(windows) {
        left.file_name()
            .zip(right.file_name())
            .is_some_and(|(left, right)| {
                left.to_string_lossy()
                    .eq_ignore_ascii_case(&right.to_string_lossy())
            })
    } else {
        left == right
    }
}

fn move_new_file(source: &Path, destination: &Path) -> io::Result<()> {
    game::publish_new_file(source, destination)?;
    #[cfg(not(windows))]
    if let Err(error) = fs::remove_file(source) {
        let _ = fs::remove_file(destination);
        return Err(error);
    }
    Ok(())
}

fn commit(mods: &Path, replacements: &[Replacement]) -> Result<()> {
    let mut backed_up = Vec::new();
    let mut created = Vec::new();
    let result = (|| {
        for replacement in replacements {
            move_new_file(&replacement.original, &replacement.backup)
                .with_context(|| format!("无法备份 {}", replacement.original.display()))?;
            backed_up.push(replacement);
        }
        for replacement in replacements {
            let name = replacement
                .staged
                .file_name()
                .context("候选模组文件名无效")?;
            let destination = mods.join(name);
            move_new_file(&replacement.staged, &destination)
                .with_context(|| format!("无法安装 {}", destination.display()))?;
            created.push(destination);
        }
        Ok(())
    })();
    if let Err(error) = result {
        let mut rollback_errors = Vec::new();
        for path in created.iter().rev() {
            if let Err(error) = fs::remove_file(path) {
                rollback_errors.push(format!("{}（{error}）", path.display()));
            }
        }
        for replacement in backed_up.iter().rev() {
            if let Err(error) = move_new_file(&replacement.backup, &replacement.original) {
                rollback_errors.push(format!("{}（{error}）", replacement.backup.display()));
            }
        }
        if !rollback_errors.is_empty() {
            return Err(error).context(format!("回滚时需手动检查 {}", rollback_errors.join("、")));
        }
        return Err(error);
    }
    Ok(())
}

#[derive(PartialEq, Eq)]
struct Version<'a> {
    core: Vec<i32>,
    pre: Option<&'a str>,
}

impl<'a> Version<'a> {
    fn parse(version: &'a str) -> Option<Self> {
        let version = version
            .split_once('+')
            .map_or(version, |(version, _)| version);
        let (core, pre) = version
            .split_once('-')
            .map_or((version, None), |(core, pre)| (core, Some(pre)));
        if pre.is_some_and(|pre| {
            !pre.is_empty()
                && !pre.split('.').all(|part| {
                    !part.is_empty()
                        && part
                            .bytes()
                            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
                })
        }) {
            return None;
        }
        let mut core = parse_core(core)?;
        while core.last() == Some(&0) {
            core.pop();
        }
        Some(Self { core, pre })
    }

    fn compare(&self, other: &Self) -> Ordering {
        self.core
            .cmp(&other.core)
            .then_with(|| match (self.pre, other.pre) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(left), Some(right)) => {
                    let mut right = right.split_terminator('.');
                    for left in left.split_terminator('.') {
                        let Some(right) = right.next() else {
                            return Ordering::Greater;
                        };
                        let order = compare_identifier(left, right);
                        if order != Ordering::Equal {
                            return order;
                        }
                    }
                    if right.next().is_some() {
                        Ordering::Less
                    } else {
                        Ordering::Equal
                    }
                }
            })
    }
}

fn parse_core(core: &str) -> Option<Vec<i32>> {
    core.split('.')
        .map(|part| {
            (!part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
                .then(|| part.parse().ok())
                .flatten()
        })
        .collect()
}

fn compare_identifier(left: &str, right: &str) -> Ordering {
    let numeric = |part: &str| {
        (part == "0" || !part.starts_with('0'))
            && !part.is_empty()
            && part.bytes().all(|byte| byte.is_ascii_digit())
    };
    match (numeric(left), numeric(right)) {
        (true, true) => left.len().cmp(&right.len()).then_with(|| left.cmp(right)),
        (true, false) => Ordering::Less,
        (false, true) => Ordering::Greater,
        (false, false) => left.cmp(right),
    }
}

fn matches_any<'a>(ranges: impl Iterator<Item = &'a str>, version: &str) -> Option<bool> {
    let mut all_known = true;
    for range in ranges {
        match range_matches(range, version) {
            Some(true) => return Some(true),
            Some(false) => (),
            None => all_known = false,
        }
    }
    all_known.then_some(false)
}

fn range_matches(range: &str, version: &str) -> Option<bool> {
    if range.trim().is_empty() {
        return Some(true);
    }
    let mut any = false;
    for interval in range.split("||") {
        let mut terms = interval.split_whitespace().peekable();
        terms.peek()?;
        let mut matches = true;
        for term in terms {
            matches &= term_matches(term, version)?;
        }
        any |= matches;
    }
    Some(any)
}

fn term_matches(term: &str, version: &str) -> Option<bool> {
    if term == "*" {
        return Some(true);
    }
    let (operator, reference) = [">=", "<=", ">", "<", "=", "~", "^"]
        .iter()
        .find_map(|&operator| {
            term.strip_prefix(operator)
                .map(|reference| (operator, reference))
        })
        .unwrap_or(("=", term));
    if reference.is_empty() {
        return None;
    }
    let wildcard = |part: &str| matches!(part, "x" | "X" | "*");
    let core = reference
        .split_once('+')
        .map_or(reference, |(core, _)| core);
    if core.split('.').any(wildcard) {
        if operator != "=" {
            return None;
        }
        let (count, prefix) = core
            .rsplit('.')
            .try_fold((0, core), |(count, prefix), part| {
                if wildcard(part) {
                    let prefix = prefix.strip_suffix(part)?.strip_suffix('.')?;
                    Some((count + 1, prefix))
                } else {
                    Some((count, prefix))
                }
            })?;
        if count == 0 {
            return None;
        }
        let prefix = parse_core(prefix)?;
        let Some(version) = Version::parse(version) else {
            return Some(false);
        };
        return Some(
            prefix
                .iter()
                .enumerate()
                .all(|(index, part)| version.core.get(index).unwrap_or(&0) == part),
        );
    }
    let parsed_reference = Version::parse(reference);
    let Some((version, reference)) = Version::parse(version).zip(parsed_reference.as_ref()) else {
        return match operator {
            ">" | "<" => parsed_reference.map(|_| false),
            _ => Some(version == reference),
        };
    };
    let ordering = version.compare(&reference);
    match operator {
        ">=" => Some(ordering != Ordering::Less),
        "<=" => Some(ordering != Ordering::Greater),
        ">" => Some(ordering == Ordering::Greater),
        "<" => Some(ordering == Ordering::Less),
        "=" => Some(ordering == Ordering::Equal),
        "~" | "^" => {
            let prefix = if operator == "~" { 2 } else { 1 };
            Some(
                ordering != Ordering::Less
                    && (0..prefix).all(|index| {
                        version.core.get(index).unwrap_or(&0)
                            == reference.core.get(index).unwrap_or(&0)
                    }),
            )
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fabric_version_ranges_respect_conflict_boundaries() {
        for (range, version, expected) in [
            ("<=1.12.0", "1.11.7+mc26.3", true),
            ("<=1.12.0", "1.12.0+mc26.3", true),
            ("<=1.12.0", "1.12.0-rc.1", true),
            ("<=1.12.0", "1.12.1-beta.1", false),
            ("0.9.x", "0.9.3-beta.3+mc26.3", true),
            ("0.9.x.x", "0.9", true),
            ("0.9.x", "0.10.0", false),
            ("=0.9.3-beta.2", "0.9.3-beta.10", false),
            (">0.9.3-beta.2", "0.9.3-beta.10", true),
            (">=1.0.0.1 <1.1 || =2.0", "1.0.0.2", true),
            (">=1.0.0.1 <1.1 || =2.0", "1.0.0", false),
            ("~0.9.3-", "0.9.3-beta.3", true),
            ("^0.9.3", "0.10.0", true),
            ("=custom-build", "custom-build", true),
        ] {
            assert_eq!(
                range_matches(range, version),
                Some(expected),
                "{range} against {version}"
            );
        }
        assert_eq!(range_matches(">custom-build", "1.0.0"), None);
        assert_eq!(range_matches(">1.x", "1.0.0"), None);
    }

    #[test]
    fn failed_publication_restores_all_original_jars() -> Result<()> {
        let fixture = Workspace::new(&std::env::temp_dir())?;
        let fixture_root = fixture.staged.join("instance");
        let workspace = Workspace::new({
            fs::create_dir_all(&fixture_root)?;
            &fixture_root
        })?;
        let mods = fixture_root.join("mods");
        fs::create_dir(&mods)?;
        fs::create_dir(&workspace.staged)?;
        fs::create_dir(&workspace.backups)?;
        let replacement = |old: &str, new: &str| -> Result<Replacement> {
            let original = mods.join(old);
            let staged = workspace.staged.join(new);
            fs::write(&original, old)?;
            fs::write(&staged, new)?;
            Ok(Replacement {
                original,
                staged,
                backup: workspace.backups.join(old),
            })
        };
        let replacements = [
            replacement("one.jar", "new-one.jar")?,
            replacement("two.jar", "new-two.jar")?,
        ];
        fs::write(mods.join("new-two.jar"), "existing")?;
        assert!(commit(&mods, &replacements).is_err());
        assert_eq!(fs::read_to_string(mods.join("one.jar"))?, "one.jar");
        assert_eq!(fs::read_to_string(mods.join("two.jar"))?, "two.jar");
        assert_eq!(fs::read_to_string(mods.join("new-two.jar"))?, "existing");
        assert!(!mods.join("new-one.jar").exists());
        assert_eq!(fs::read_dir(&workspace.backups)?.count(), 0);
        Ok(())
    }
}
