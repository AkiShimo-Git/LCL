use std::{
    fs::{self, OpenOptions},
    io::{ErrorKind, Read},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;

use crate::{
    game::{self, INSTALL_MARKER, Instance},
    instance_files::resolve_directory,
    startup::{is_redirected, open_unredirected},
};

const PROFILE_FILES: [&str; 2] = [
    "launcher_profiles_microsoft_store.json",
    "launcher_profiles.json",
];

pub(crate) struct RenamedInstance {
    pub(crate) previous_directory: PathBuf,
    pub(crate) directory: PathBuf,
}

pub(crate) fn rename(
    root: &Path,
    instance: Instance,
    name: &str,
    managed: bool,
) -> Result<RenamedInstance> {
    rename_instance(root, instance, name, managed, false)
}

pub(crate) fn migrate_generated(
    root: &Path,
    instance: Instance,
    name: &str,
) -> Result<RenamedInstance> {
    rename_instance(root, instance, name, true, true)
}

fn rename_instance(
    root: &Path,
    mut instance: Instance,
    name: &str,
    managed: bool,
    migrating: bool,
) -> Result<RenamedInstance> {
    game::validate_instance_name(name)?;
    let library_root = root;
    let root = fs::canonicalize(root).context("无法读取游戏目录")?;
    let directory = if managed {
        game::installed_instance_dir(&root, &instance.id).context("找不到游戏实例目录")?
    } else {
        resolve_directory(&root, &Path::new("versions").join(&instance.id), false)?
            .context("找不到游戏实例目录")?
    };
    let versions =
        resolve_directory(&root, Path::new("versions"), true)?.context("找不到游戏版本目录")?;
    let destination = versions.join(name);
    check_destination(&destination, Some(&directory))?;
    let legacy = root.join("instances");
    if fs::symlink_metadata(&legacy)
        .is_ok_and(|metadata| metadata.is_dir() && !is_redirected(&metadata))
    {
        check_destination(&legacy.join(name), Some(&directory))?;
    }
    if directory != destination && directory.parent() == Some(versions.as_path()) {
        let id = directory
            .file_name()
            .and_then(|name| name.to_str())
            .context("无效的实例目录名")?;
        check_dependents(&versions, id)?;
    }

    let mut transaction = Transaction::new(&versions)?;
    let result = (|| {
        let staged = transaction.staging.join("instance");
        let new_json = staged.join(format!("{name}.json"));
        let new_jar = staged.join(format!("{name}.jar"));
        if managed {
            let (json, jar) = game::instance_files(&directory).context("找不到实例版本文件")?;
            let has_json = rename_required_file(&json, migrating)?;
            let has_jar = rename_required_file(&jar, migrating)?;
            instance.id = name.to_owned();
            instance.name = (!migrating).then(|| name.to_owned());
            game::write_instance_marker(&transaction.staging, &instance)?;
            transaction.move_entry(&directory, &staged)?;
            if has_json {
                transaction.move_to_name(&staged, &json, &new_json)?;
            }
            if has_jar {
                transaction.move_to_name(&staged, &jar, &new_jar)?;
            }
            transaction.replace_ready_file(
                INSTALL_MARKER,
                &staged.join(INSTALL_MARKER),
                "old-marker",
            )?;
        } else {
            let id = &instance.id;
            let json = directory.join(format!("{id}.json"));
            let jar = game::external_client_jar(&root, id).context("找不到客户端 JAR")?;
            rename_required_file(&json, false)?;
            rename_required_file(&jar, false)?;
            let mut metadata = read_json(&json)?;
            let fields = metadata.as_object_mut().context("版本 JSON 格式无效")?;
            fields.insert("id".into(), Value::String(name.to_owned()));
            fields.insert("jar".into(), Value::String(name.to_owned()));
            fields.insert(
                "lclGameVersion".into(),
                Value::String(instance.game_version),
            );
            write_json(&transaction.staging.join("new-version"), &metadata)?;

            let local_jar = jar.parent() == Some(directory.as_path());
            if !local_jar {
                let jar_directory = jar.parent().context("无效的客户端 JAR 路径")?;
                let relative = jar_directory.strip_prefix(&root)?;
                resolve_directory(&root, relative, false)?.context("找不到客户端 JAR 目录")?;
                fs::copy(&jar, transaction.staging.join("client-copy"))
                    .context("复制继承版本的客户端 JAR")?;
            }
            update_profiles(&mut transaction, library_root, &root, id, name, &directory)?;
            transaction.move_entry(&directory, &staged)?;
            transaction.move_entry(
                &staged.join(format!("{id}.json")),
                &transaction.staging.join("old-version"),
            )?;
            transaction.move_entry(&transaction.staging.join("new-version"), &new_json)?;
            if local_jar {
                transaction.move_to_name(&staged, &jar, &new_jar)?;
            } else {
                transaction.move_entry(&transaction.staging.join("client-copy"), &new_jar)?;
            }
        }
        transaction.move_entry(&staged, &destination)?;
        Ok(())
    })();
    transaction.finish(result)?;
    Ok(RenamedInstance {
        previous_directory: library_root.join(directory.strip_prefix(&root)?),
        directory: library_root.join("versions").join(name),
    })
}

fn rename_required_file(path: &Path, allow_missing: bool) -> Result<bool> {
    let metadata = match fs::symlink_metadata(path) {
        Err(error) if allow_missing && error.kind() == ErrorKind::NotFound => return Ok(false),
        result => result.with_context(|| format!("读取 {}", path.display()))?,
    };
    ensure!(
        metadata.is_file() && !is_redirected(&metadata),
        "无法使用 {}",
        path.display()
    );
    Ok(true)
}

fn check_destination(path: &Path, current: Option<&Path>) -> Result<()> {
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Ok(metadata)
            if !is_redirected(&metadata)
                && current.is_some_and(|current| same_entry(path, current)) =>
        {
            Ok(())
        }
        Ok(_) => bail!("已存在同名文件或目录：{}", path.display()),
        Err(error) => Err(error).with_context(|| format!("检查 {}", path.display())),
    }
}

fn same_entry(first: &Path, second: &Path) -> bool {
    fs::canonicalize(first)
        .ok()
        .zip(fs::canonicalize(second).ok())
        .is_some_and(|(first, second)| first == second)
}

fn read_json(path: &Path) -> Result<Value> {
    let mut bytes = Vec::new();
    open_unredirected(OpenOptions::new().read(true), path)?.read_to_end(&mut bytes)?;
    serde_json::from_slice(&bytes).with_context(|| format!("读取 {}", path.display()))
}

fn write_json(path: &Path, value: &Value) -> Result<()> {
    let file = OpenOptions::new().create_new(true).write(true).open(path)?;
    serde_json::to_writer_pretty(&file, value)?;
    file.sync_all()?;
    Ok(())
}

fn check_dependents(versions: &Path, current: &str) -> Result<()> {
    for entry in fs::read_dir(versions)? {
        let entry = entry?;
        let metadata = fs::symlink_metadata(entry.path())?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if name == current || !metadata.is_dir() || is_redirected(&metadata) {
            continue;
        }
        let Ok(value) = read_json(&entry.path().join(format!("{name}.json"))) else {
            continue;
        };
        ensure!(
            !["inheritsFrom", "jar"].into_iter().any(|field| {
                value[field]
                    .as_str()
                    .is_some_and(|id| id.eq_ignore_ascii_case(current))
            }),
            "实例 {name} 引用了此版本的配置或客户端 JAR，无法重命名共享版本"
        );
    }
    Ok(())
}

fn update_profiles(
    transaction: &mut Transaction,
    library_root: &Path,
    root: &Path,
    old: &str,
    new: &str,
    directory: &Path,
) -> Result<()> {
    for file in PROFILE_FILES {
        let path = root.join(file);
        match fs::symlink_metadata(&path) {
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => return Err(error).with_context(|| format!("检查 {}", path.display())),
            Ok(metadata) if !metadata.is_file() || is_redirected(&metadata) => continue,
            Ok(_) => {}
        }
        let mut value = read_json(&path)?;
        let Some(profiles) = value.get_mut("profiles").and_then(Value::as_object_mut) else {
            continue;
        };
        let mut changed = false;
        for profile in profiles.values_mut().filter_map(Value::as_object_mut) {
            if profile.get("lastVersionId").and_then(Value::as_str) == Some(old) {
                profile.insert("lastVersionId".into(), Value::String(new.to_owned()));
                changed = true;
            }
            if let Some(game_dir) = profile.get("gameDir").and_then(Value::as_str) {
                let game_dir = Path::new(game_dir);
                let relative = !game_dir.is_absolute();
                let absolute = root.join(game_dir);
                let ordinary_directory = library_root.join("versions").join(old);
                let canonical = fs::canonicalize(&absolute).ok();
                let suffix = absolute
                    .strip_prefix(directory)
                    .ok()
                    .or_else(|| absolute.strip_prefix(&ordinary_directory).ok())
                    .or_else(|| canonical.as_ref()?.strip_prefix(directory).ok());
                if let Some(suffix) = suffix {
                    let updated = if relative {
                        Path::new("versions").join(new).join(suffix)
                    } else {
                        let mut original = game_dir.to_owned();
                        for _ in suffix.components() {
                            original.pop();
                        }
                        original.set_file_name(new);
                        original.join(suffix)
                    };
                    profile.insert(
                        "gameDir".into(),
                        Value::String(updated.to_string_lossy().into_owned()),
                    );
                    changed = true;
                }
            }
        }
        if changed {
            let pending = format!("new-{file}");
            write_json(&transaction.staging.join(&pending), &value)?;
            transaction.replace_ready_file(&pending, &path, &format!("old-{file}"))?;
        }
    }
    Ok(())
}

struct Transaction {
    staging: PathBuf,
    moved: Vec<(PathBuf, PathBuf)>,
}

impl Transaction {
    fn new(parent: &Path) -> Result<Self> {
        static NEXT_ID: AtomicU64 = AtomicU64::new(0);
        loop {
            let nonce = NEXT_ID.fetch_add(1, Ordering::Relaxed);
            let staging = parent.join(format!(".lcl-rename-{}-{nonce}", std::process::id()));
            match fs::create_dir(&staging) {
                Ok(()) => {
                    return Ok(Self {
                        staging,
                        moved: Vec::new(),
                    });
                }
                Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error).context("无法准备实例重命名"),
            }
        }
    }

    fn move_entry(&mut self, from: &Path, to: &Path) -> Result<()> {
        check_destination(to, None)?;
        fs::rename(from, to)
            .with_context(|| format!("移动 {} 到 {}", from.display(), to.display()))?;
        self.moved.push((from.to_owned(), to.to_owned()));
        Ok(())
    }

    fn move_to_name(&mut self, staging: &Path, file: &Path, target: &Path) -> Result<()> {
        let current = staging.join(file.file_name().context("无效的版本文件名")?);
        if current != target {
            if same_entry(&current, target) {
                let temporary = self.staging.join("case-rename");
                self.move_entry(&current, &temporary)?;
                self.move_entry(&temporary, target)?;
            } else {
                self.move_entry(&current, target)?;
            }
        }
        Ok(())
    }

    fn replace_ready_file(&mut self, ready: &str, target: &Path, backup: &str) -> Result<()> {
        self.move_entry(target, &self.staging.join(backup))?;
        self.move_entry(&self.staging.join(ready), target)
    }

    fn finish(mut self, result: Result<()>) -> Result<()> {
        if let Err(error) = &result {
            while let Some((from, to)) = self.moved.pop() {
                if let Err(rollback) =
                    check_destination(&from, None).and_then(|()| Ok(fs::rename(&to, &from)?))
                {
                    bail!(
                        "{error:#}。恢复 {} 失败：{rollback:#}。请保留 {}",
                        from.display(),
                        self.staging.display()
                    );
                }
            }
        }
        if let Ok(entries) = fs::read_dir(&self.staging) {
            for entry in entries.flatten() {
                let _ = fs::remove_file(entry.path());
            }
        }
        let _ = fs::remove_dir(&self.staging);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::loaders::LoaderKind;

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path =
                std::env::temp_dir().join(format!("lcl-rename-test-{}-{now}", std::process::id()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }

        fn legacy(&self) -> (PathBuf, Instance) {
            let directory = self.0.join("instances/1.21-fabric-0.17.0");
            fs::create_dir_all(directory.join("saves/World")).unwrap();
            fs::write(directory.join(INSTALL_MARKER), "1.21").unwrap();
            fs::write(directory.join("version.json"), r#"{"id":"1.21"}"#).unwrap();
            fs::write(directory.join("client.jar"), b"client bytes").unwrap();
            fs::write(directory.join("saves/World/level.dat"), b"world data").unwrap();
            let instance = game::describe_instance(&self.0, "1.21-fabric-0.17.0").unwrap();
            (directory, instance)
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn converts_legacy_instances_to_named_files_and_keeps_saves() {
        let root = Fixture::new();
        let (old, instance) = root.legacy();
        let name = "建造世界";
        let renamed = rename(&root.0, instance, name, true).unwrap();

        assert!(!old.exists());
        assert_eq!(renamed.directory, root.0.join("versions").join(name));
        let (json, jar) = game::instance_files(&renamed.directory).unwrap();
        assert_eq!(json.file_name().unwrap(), "建造世界.json");
        assert_eq!(jar.file_name().unwrap(), "建造世界.jar");
        assert_eq!(read_json(&json).unwrap()["id"], "1.21");
        assert_eq!(fs::read(jar).unwrap(), b"client bytes");
        assert_eq!(
            fs::read(renamed.directory.join("saves/World/level.dat")).unwrap(),
            b"world data"
        );
        let instance = game::describe_instance(&root.0, name).unwrap();
        assert_eq!(instance.loader, LoaderKind::Fabric);
        assert_eq!(instance.game_version, "1.21");
        assert_eq!(instance.id, name);
    }

    #[test]
    fn rolls_back_file_renames_if_the_new_jar_name_exists() {
        let root = Fixture::new();
        let (old, instance) = root.legacy();
        fs::write(old.join("Custom.jar"), b"existing file").unwrap();

        assert!(rename(&root.0, instance, "Custom", true).is_err());
        assert!(old.join("version.json").is_file());
        assert!(!old.join("Custom.json").exists());
        assert_eq!(fs::read(old.join("Custom.jar")).unwrap(), b"existing file");
        assert_eq!(fs::read(old.join(INSTALL_MARKER)).unwrap(), b"1.21");
        assert_eq!(fs::read(old.join("client.jar")).unwrap(), b"client bytes");
        assert_eq!(fs::read_dir(root.0.join("versions")).unwrap().count(), 0);
    }

    #[test]
    fn preserves_modpack_identity_across_renames() {
        let root = Fixture::new();
        let old = root.0.join("versions/Modpack");
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join("Modpack.json"), "{}").unwrap();
        fs::write(old.join("Modpack.jar"), b"client bytes").unwrap();
        let origin = game::modpack_instance_id("Project123", "Release1").unwrap();
        let mut instance = Instance::new("1.21", LoaderKind::Vanilla, None).unwrap();
        instance.id = "Modpack".into();
        instance.modpack_id = Some(origin.clone());
        game::write_instance_marker(&old, &instance).unwrap();

        rename(&root.0, instance, "modpack", true).unwrap();
        let stored = game::installed_modpack(&root.0, &origin).unwrap();
        assert_eq!(stored.id, "modpack");
        assert_eq!(stored.modpack_id, Some(origin));
        assert!(root.0.join("versions/modpack/modpack.jar").is_file());
    }

    #[test]
    fn gives_an_external_leaf_its_own_jar_and_updates_profiles() {
        let root = Fixture::new();
        let versions = root.0.join("versions");
        let base = versions.join("1.21");
        let leaf = versions.join("Fabric");
        fs::create_dir_all(&base).unwrap();
        fs::create_dir(&leaf).unwrap();
        fs::write(base.join("1.21.jar"), b"shared client").unwrap();
        write_json(
            &base.join("1.21.json"),
            &serde_json::json!({
                "id": "1.21",
                "type": "release",
                "mainClass": "net.minecraft.client.main.Main",
                "minecraftArguments": "--gameDir ${game_directory}",
                "assetIndex": {"id": "1.21", "sha1": "hash", "size": 1, "url": "https://example.com/assets"},
                "downloads": {"client": {"sha1": "hash", "size": 1, "url": "https://example.com/client"}}
            }),
        )
        .unwrap();
        write_json(
            &leaf.join("Fabric.json"),
            &serde_json::json!({
                "id": "Fabric", "inheritsFrom": "1.21",
                "libraries": [{"name": "net.fabricmc:fabric-loader:0.17.0"}]
            }),
        )
        .unwrap();
        let profile = root.0.join("launcher_profiles.json");
        write_json(
            &profile,
            &serde_json::json!({
                "profiles": {"test": {"lastVersionId": "Fabric", "gameDir": "versions/Fabric"}}
            }),
        )
        .unwrap();

        let shared = game::describe_external_instance(&root.0, "1.21").unwrap();
        assert!(rename(&root.0, shared, "Shared", false).is_err());
        let instance = game::describe_external_instance(&root.0, "Fabric").unwrap();
        let renamed = rename(&root.0, instance, "自定义", false).unwrap();

        assert!(base.join("1.21.jar").is_file());
        assert!(!leaf.exists());
        assert_eq!(
            fs::read(renamed.directory.join("自定义.jar")).unwrap(),
            b"shared client"
        );
        let version = read_json(&renamed.directory.join("自定义.json")).unwrap();
        assert_eq!(version["id"], "自定义");
        assert_eq!(version["inheritsFrom"], "1.21");
        assert_eq!(version["jar"], "自定义");
        assert_eq!(
            read_json(&profile).unwrap()["profiles"]["test"]["lastVersionId"],
            "自定义"
        );
        assert_eq!(
            game::external_game_dir(&root.0, "自定义"),
            renamed.directory
        );
        let instance = game::describe_external_instance(&root.0, "自定义").unwrap();
        assert_eq!(instance.loader, LoaderKind::Fabric);
        assert_eq!(instance.game_version, "1.21");
    }
}
