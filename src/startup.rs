use crate::{
    game::{self, Instance, has_managed_instance_files, has_named_instance_files},
    instance_rename,
};
use anyhow::{Context, Result, ensure};
use std::{
    env,
    fs::{self, File, Metadata, OpenOptions},
    io::{self, ErrorKind, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

const LEGACY_ENTRIES: &[&str] = &[
    "settings.json",
    ".startup-seen",
    "launcher_profiles.json",
    "microsoft-session.dat",
    "instances",
    "versions",
    "assets",
    "libraries",
    "runtime",
    "downloads",
    "cache",
];

#[derive(Clone, PartialEq)]
pub struct LauncherPaths {
    pub game: PathBuf,
    pub data: PathBuf,
    pub cache: PathBuf,
    pub settings: PathBuf,
}

impl LauncherPaths {
    pub fn for_current_executable() -> Result<Self> {
        let executable = env::current_exe().context("无法获取启动器程序路径")?;
        let directory = executable.parent().context("启动器程序缺少所在目录")?;
        Ok(Self::new(directory))
    }

    fn new(directory: &Path) -> Self {
        let launcher = directory.join("LCL");
        Self {
            game: directory.join(".minecraft"),
            data: launcher.join("data"),
            cache: launcher.join("Temp"),
            settings: directory.join("LCL.cfg"),
        }
    }

    pub fn prepare_cache_dir(&self) -> Result<()> {
        let launcher = self.cache.parent().context("无法定位启动器目录")?;
        ensure_data_dir(launcher)?;
        ensure_data_dir(&self.cache)
    }
}

pub fn prepare_data_dir(paths: &LauncherPaths) -> Result<()> {
    let parent = paths.game.parent().context("游戏目录缺少上级文件夹")?;
    ensure!(
        inspect(parent)?.is_some_and(|metadata| metadata.is_dir() && !is_redirected(&metadata)),
        "启动器数据目录的上级路径不是普通文件夹：{}",
        parent.display()
    );
    paths.prepare_cache_dir()?;
    ensure_data_dir(&paths.data)?;
    ensure_data_dir(&paths.game)
}

pub fn migrate_data_dir(paths: &LauncherPaths) -> Result<()> {
    let root = &paths.game;
    let parent = root.parent().context("游戏目录缺少上级文件夹")?;
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    let lock = open_unredirected(&mut options, &paths.data.join(".migration.lock"))?;
    lock.lock().context("等待其他启动器完成数据迁移")?;
    if is_empty(root)? {
        migrate_local_app_data(root, parent)?;
    }
    let launcher = migrate_launcher_files(paths);
    let versions = migrate_version_directory(root);
    let layout = migrate_instance_layout(root, true);
    let profiles = ensure_launcher_profiles(root);
    launcher.and(versions).and(layout).and(profiles)
}

fn migrate_launcher_files(paths: &LauncherPaths) -> Result<()> {
    let marker = paths.data.join(".storage-migrated");
    if inspect(&marker)?.is_some() {
        return Ok(());
    }
    let game = &paths.game;
    let cache = game.join("cache");
    for (from, to) in [
        (game.join("settings.json"), paths.settings.clone()),
        (game.join(".startup-seen"), paths.data.join(".startup-seen")),
        (
            game.join("microsoft-session.dat"),
            paths.data.join("microsoft-session.dat"),
        ),
        (game.join("downloads"), paths.data.join("downloads")),
    ] {
        migrate_launcher_entry(&from, &to)?;
    }
    if inspect(&cache)?.is_some_and(|metadata| metadata.is_dir() && !is_redirected(&metadata)) {
        migrate_launcher_entry(&cache.join("modrinth-v1"), &paths.cache.join("modrinth-v1"))?;
    }
    File::create_new(&marker).context("记录启动器目录迁移")?;
    Ok(())
}

pub(crate) fn migrate_launcher_entry(from: &Path, to: &Path) -> Result<()> {
    let Some(metadata) = inspect(from)? else {
        return Ok(());
    };
    if is_redirected(&metadata)
        || !(metadata.is_file() || metadata.is_dir())
        || inspect(to)?.is_some()
    {
        return Ok(());
    }
    let name = to.file_name().context("迁移目标缺少文件名")?;
    let parent = to.parent().context("迁移目标缺少上级文件夹")?;
    let timestamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let stage = parent.join(format!(".lcl-migration-{}-{timestamp}", std::process::id()));
    fs::create_dir(&stage)?;
    let pending = stage.join(name);
    let result = copy_entry(from, &pending, metadata).and_then(|()| {
        move_without_replacing(&pending, to).with_context(|| format!("迁移到 {}", to.display()))
    });
    let cleanup = fs::remove_dir_all(&stage).context("清理未使用的迁移目录");
    result.and(cleanup)
}

fn ensure_launcher_profiles(root: &Path) -> Result<()> {
    let path = root.join("launcher_profiles.json");
    if inspect(&path)?.is_some() {
        return Ok(());
    }
    let unique = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let temporary = root.join(format!(".lcl-profiles-{}-{unique}.tmp", std::process::id()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)?;
    let written = file.write_all(b"{\n  \"profiles\": {},\n  \"version\": 3\n}\n");
    drop(file);
    let result = written.and_then(|()| crate::game::publish_new_file(&temporary, &path));
    let _ = fs::remove_file(&temporary);
    match result {
        Err(_) if inspect(&path)?.is_some() => Ok(()),
        result => result.with_context(|| format!("创建 {}", path.display())),
    }
}

fn migrate_local_app_data(root: &Path, parent: &Path) -> Result<()> {
    let Some(local) = env::var_os("LOCALAPPDATA").filter(|path| !path.is_empty()) else {
        return Ok(());
    };
    let legacy = Path::new(&local).join("LightCraftLauncher");
    let Some(metadata) = inspect(&legacy)? else {
        return Ok(());
    };
    ensure!(
        metadata.is_dir() && !is_redirected(&metadata),
        "旧数据目录不是普通文件夹：{}",
        legacy.display()
    );
    if fs::canonicalize(&legacy)? == fs::canonicalize(root)? {
        return Ok(());
    }
    migrate(&legacy, root, parent).context("复制旧版启动器数据")
}

fn migrate_version_directory(root: &Path) -> Result<()> {
    let canonical_root = fs::canonicalize(root).context("定位启动器数据目录")?;
    let old = canonical_root.join("instances");
    let Some(metadata) = inspect(&old)? else {
        return Ok(());
    };
    ensure!(
        metadata.is_dir() && !is_redirected(&metadata),
        "旧版本目录不是普通文件夹：{}",
        root.join("instances").display()
    );

    let new = canonical_root.join("versions");
    let Some(metadata) = inspect(&new)? else {
        return move_version_entry(&old, &new).context("把旧版本目录 instances 迁移到 versions");
    };
    ensure!(
        metadata.is_dir() && !is_redirected(&metadata),
        "新版本目录不是普通文件夹：{}",
        root.join("versions").display()
    );

    let entries = fs::read_dir(&old)
        .and_then(Iterator::collect::<io::Result<Vec<_>>>)
        .context("读取旧版本目录 instances")?;
    let mut failed_count = 0;
    let mut first_failure = None;
    for entry in entries {
        if let Err(error) = move_version_entry(&entry.path(), &new.join(entry.file_name())) {
            failed_count += 1;
            first_failure.get_or_insert(error);
        }
    }
    if let Some(error) = first_failure {
        return Err(error).with_context(|| {
            format!(
                "有 {failed_count} 个项目保留在旧版本目录 {}",
                root.join("instances").display()
            )
        });
    }
    fs::remove_dir(&old).context("清理已迁空的旧版本目录 instances")
}

pub(crate) fn migrate_library_instances(root: &Path) -> Result<()> {
    if !root.is_dir() {
        return Ok(());
    }
    migrate_instance_layout(root, false)
}

fn migrate_instance_layout(root: &Path, flatten_game: bool) -> Result<()> {
    let root = fs::canonicalize(root)?;
    let mut first_failure = None;
    for folder in [root.join("versions"), root.join("instances")] {
        let Some(metadata) = inspect(&folder)? else {
            continue;
        };
        if !metadata.is_dir() || is_redirected(&metadata) {
            continue;
        }
        for entry in fs::read_dir(&folder)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            let Some(generated) = Instance::from_directory_name(name) else {
                continue;
            };
            if !flatten_game && generated.loader_version.is_none() {
                continue;
            }
            let path = entry.path();
            let Some(metadata) = inspect(&path)? else {
                continue;
            };
            if !metadata.is_dir() || is_redirected(&metadata) || !has_managed_instance_files(&path)
            {
                continue;
            }
            let mut path = path;
            if generated.loader_version.is_some()
                && (name != generated.id || !has_named_instance_files(&path))
            {
                let result = match game::read_instance(&path) {
                    Some(instance)
                        if instance.name.is_none() && instance.matches_install(&generated) =>
                    {
                        instance_rename::migrate_generated(&root, instance, &generated.id)
                            .map(|renamed| renamed.directory)
                    }
                    None if flatten_game
                        && name != generated.id
                        && !path.join(game::INSTALL_MARKER).exists() =>
                    {
                        let target = folder.join(&generated.id);
                        move_version_entry(&path, &target).map(|()| target)
                    }
                    _ => Ok(path.clone()),
                };
                match result {
                    Ok(target) => path = target,
                    Err(error) => {
                        first_failure.get_or_insert_with(|| {
                            error.context(format!("实例仍保留在 {}", path.display()))
                        });
                    }
                }
            }
            if flatten_game && let Err(error) = flatten_instance_game(&path) {
                first_failure.get_or_insert(error);
            }
        }
    }
    first_failure.map_or(Ok(()), Err)
}

fn flatten_instance_game(instance: &Path) -> Result<()> {
    let game = instance.join("game");
    let Some(metadata) = inspect(&game)? else {
        return Ok(());
    };
    ensure!(
        metadata.is_dir() && !is_redirected(&metadata),
        "保留旧游戏目录 {}",
        game.display()
    );

    let mut first_failure = None;
    for entry in fs::read_dir(&game)? {
        let entry = entry?;
        let path = entry.path();
        let destination = instance.join(entry.file_name());
        let move_entry = || {
            if let Some(metadata) = inspect(&path)? {
                ensure!(!is_redirected(&metadata), "旧游戏目录中的重定向项目");
                move_version_entry(&path, &destination)?;
            }
            Ok::<_, anyhow::Error>(())
        };
        if let Err(error) = move_entry() {
            first_failure.get_or_insert_with(|| {
                error.context(format!("旧游戏数据保留在 {}", path.display()))
            });
        }
    }
    if let Some(error) = first_failure {
        return Err(error);
    }
    fs::remove_dir(&game).with_context(|| format!("清理已迁空的 {}", game.display()))
}

fn move_version_entry(from: &Path, to: &Path) -> Result<()> {
    ensure!(
        inspect(to)?.is_none(),
        "新版本目录已有同名项目 {}",
        to.file_name().unwrap_or_default().to_string_lossy()
    );
    move_without_replacing(from, to).with_context(|| {
        format!(
            "迁移 {}",
            from.file_name().unwrap_or_default().to_string_lossy()
        )
    })
}

fn move_without_replacing(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::MoveFileW;

        let from: Vec<_> = from.as_os_str().encode_wide().chain([0]).collect();
        let to: Vec<_> = to.as_os_str().encode_wide().chain([0]).collect();
        // Both paths are owned, NUL-terminated buffers that outlive the call.
        if unsafe { MoveFileW(from.as_ptr(), to.as_ptr()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        fs::rename(from, to)
    }
}

pub(crate) fn ensure_data_dir(root: &Path) -> Result<()> {
    match fs::create_dir(root) {
        Ok(()) => return Ok(()),
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error).with_context(|| format!("创建 {}", root.display())),
    }
    let metadata = fs::symlink_metadata(root)?;
    ensure!(
        metadata.is_dir() && !is_redirected(&metadata),
        "启动器数据目录不是普通文件夹：{}",
        root.display()
    );
    Ok(())
}

fn migrate(legacy: &Path, root: &Path, parent: &Path) -> Result<()> {
    // Copy outside the live data directory so an interrupted copy cannot block a retry.
    let timestamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let stage = parent.join(format!(".lcl-migration-{}-{timestamp}", std::process::id()));
    fs::create_dir(&stage)?;
    let result = (|| {
        for name in LEGACY_ENTRIES {
            let from = legacy.join(name);
            if let Some(metadata) = inspect(&from)? {
                copy_entry(&from, &stage.join(name), metadata)?;
            }
        }
        if is_empty(&stage)? || !is_empty(root)? {
            return Ok(());
        }
        // Windows cannot rename a directory onto an existing directory.
        // remove_dir fails if files appeared meanwhile, leaving them in place.
        fs::remove_dir(root).context("确认新数据目录仍为空")?;
        if let Err(error) = fs::rename(&stage, root) {
            ensure_data_dir(root).context("恢复空的启动器数据目录")?;
            return Err(error).context("启用已复制的数据目录");
        }
        Ok(())
    })();
    if stage.exists() {
        let cleanup = fs::remove_dir_all(&stage).context("清理未使用的迁移目录");
        result.and(cleanup)
    } else {
        result
    }
}

fn inspect(path: &Path) -> Result<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("检查 {}", path.display())),
    }
}

fn is_empty(path: &Path) -> Result<bool> {
    Ok(fs::read_dir(path)?.next().transpose()?.is_none())
}

pub(crate) fn is_redirected(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

pub(crate) fn open_unredirected(options: &mut OpenOptions, path: &Path) -> Result<File> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    #[cfg(not(windows))]
    if let Some(metadata) = inspect(path)? {
        ensure!(
            !is_redirected(&metadata),
            "跳过重定向路径：{}",
            path.display()
        );
    }
    let file = options
        .open(path)
        .with_context(|| format!("打开 {}", path.display()))?;
    let metadata = file.metadata()?;
    ensure!(
        metadata.is_file() && !is_redirected(&metadata),
        "跳过非普通文件：{}",
        path.display()
    );
    Ok(file)
}

fn copy_entry(from: &Path, to: &Path, metadata: Metadata) -> Result<()> {
    if is_redirected(&metadata) {
        return Ok(());
    }
    if metadata.is_dir() {
        fs::create_dir(to).with_context(|| format!("创建 {}", to.display()))?;
        for entry in fs::read_dir(from).with_context(|| format!("读取 {}", from.display()))? {
            let entry = entry?;
            let path = entry.path();
            copy_entry(
                &path,
                &to.join(entry.file_name()),
                fs::symlink_metadata(&path)?,
            )?;
        }
    } else if metadata.is_file() {
        let mut source = open_unredirected(OpenOptions::new().read(true), from)?;
        let mut destination = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(to)
            .with_context(|| format!("创建 {}", to.display()))?;
        io::copy(&mut source, &mut destination)
            .with_context(|| format!("复制 {}", from.display()))?;
        if let Ok(modified) = metadata.modified() {
            let _ = destination.set_modified(modified);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{Preferences, StartupAnimation};

    struct TestLauncher {
        root: PathBuf,
        paths: LauncherPaths,
    }

    impl TestLauncher {
        fn new() -> Self {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let root = env::temp_dir().join(format!("lcl-storage-{}-{now}", std::process::id()));
            fs::create_dir(&root).unwrap();
            let paths = LauncherPaths::new(&root);
            prepare_data_dir(&paths).unwrap();
            Self { root, paths }
        }
    }

    impl Drop for TestLauncher {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn creates_settings_beside_the_launcher() {
        let fixture = TestLauncher::new();
        let paths = &fixture.paths;
        let (preferences, animation) = Preferences::load_at_startup(paths, &mut None).unwrap();

        assert_eq!(paths.data, fixture.root.join("LCL").join("data"));
        assert_eq!(paths.cache, fixture.root.join("LCL").join("Temp"));
        assert_eq!(paths.settings, fixture.root.join("LCL.cfg"));
        let settings: toml::Value =
            toml::from_str(&fs::read_to_string(&paths.settings).unwrap()).unwrap();
        assert_eq!(settings["startup_animation"].as_str(), Some("simple"));
        assert_eq!(settings["theme"].as_str(), Some("classic"));
        assert!(matches!(animation, StartupAnimation::Full));
        assert!(matches!(
            preferences.startup_animation,
            StartupAnimation::Simple
        ));

        let (_, animation) = Preferences::load_at_startup(paths, &mut None).unwrap();
        assert!(matches!(animation, StartupAnimation::Simple));
    }

    #[test]
    fn imports_portable_data_once_without_replacing_existing_files() {
        let fixture = TestLauncher::new();
        let paths = &fixture.paths;
        let settings = br#"{"memory_mb":3072,"startup_animation":"off"}"#;
        let account = paths.data.join("microsoft-session.dat");
        let old_account = paths.game.join("microsoft-session.dat");
        let old_cache = paths.game.join("cache").join("modrinth-v1");
        let downloads = paths.game.join("downloads").join("模组");
        let version = paths.game.join("versions").join("1.21.1");
        for folder in [&old_cache, &downloads, &version] {
            fs::create_dir_all(folder).unwrap();
        }
        fs::write(&paths.settings, settings).unwrap();
        fs::write(paths.game.join("settings.json"), br#"{"memory_mb":2048}"#).unwrap();
        fs::write(&old_account, b"old session").unwrap();
        fs::write(old_cache.join("test.cache"), b"cache").unwrap();
        fs::write(downloads.join("mod.jar"), b"mod").unwrap();
        fs::write(version.join(".lcl-installed"), b"1.21.1").unwrap();
        migrate_data_dir(paths).unwrap();

        let (preferences, animation) = Preferences::load_at_startup(paths, &mut None).unwrap();
        assert_eq!(preferences.memory_mb, 3072);
        assert!(matches!(animation, StartupAnimation::Off));
        assert_eq!(fs::read(&account).unwrap(), b"old session");
        assert_eq!(
            fs::read(paths.cache.join("modrinth-v1/test.cache")).unwrap(),
            b"cache"
        );
        assert_eq!(
            fs::read(paths.data.join("downloads/模组/mod.jar")).unwrap(),
            b"mod"
        );
        assert!(version.join(".lcl-installed").is_file());
        assert!(paths.game.join("launcher_profiles.json").is_file());

        fs::remove_file(&account).unwrap();
        migrate_data_dir(paths).unwrap();
        assert!(!account.exists());
        assert!(old_account.is_file());
    }

    #[test]
    fn converts_legacy_settings_and_preserves_instance_preferences() {
        let fixture = TestLauncher::new();
        let paths = &fixture.paths;
        let library = fixture.root.join("自定义实例目录");
        let source = serde_json::json!({"folder": library});
        let legacy_id = "26.3~fabric~0.20.1";
        let directory_name = "26.3-fabric-0.20.1";
        let instance = library.join("versions").join(directory_name);
        fs::create_dir_all(&instance).unwrap();
        fs::write(instance.join(".lcl-installed"), b"26.3").unwrap();

        let settings = serde_json::to_vec(&serde_json::json!({
            "selected_version": legacy_id,
            "selected_source": source,
            "last_launched_version": legacy_id,
            "library_sources": ["portable", source],
            "library_source": source,
            "library_source_names": [{"source": source, "name": "我的游戏"}],
            "instance_preferences": [[{"source": source, "id": legacy_id}, {"memory": {"manual": 3072}}]],
            "offline_accounts": ["Player_1"],
            "selected_account": {"offline": "Player_1"},
            "startup_animation": false,
        })).unwrap();
        fs::write(paths.game.join("settings.json"), &settings).unwrap();
        migrate_data_dir(paths).unwrap();

        let (migrated, animation) = Preferences::load_at_startup(paths, &mut None).unwrap();
        let stored = fs::read_to_string(&paths.settings).unwrap();
        let config: toml::Value = toml::from_str(&stored).unwrap();
        assert_eq!(config["selected_version"].as_str(), Some(directory_name));
        assert_eq!(
            config["last_launched_version"].as_str(),
            Some(directory_name)
        );
        assert_eq!(
            config["instance_preferences"][0][0]["id"].as_str(),
            Some(directory_name)
        );
        assert_eq!(
            config["instance_preferences"][0][1]["memory"]["manual"].as_integer(),
            Some(3072)
        );
        assert_eq!(
            config["selected_account"]["offline"].as_str(),
            Some("Player_1")
        );
        assert!(matches!(animation, StartupAnimation::Off));
        assert_eq!(
            fs::read(paths.data.join("settings-legacy.json")).unwrap(),
            settings
        );

        let (reloaded, _) = Preferences::load_at_startup(paths, &mut None).unwrap();
        assert!(migrated == reloaded);
        assert_eq!(fs::read_to_string(&paths.settings).unwrap(), stored);
    }

    #[test]
    fn migrates_named_and_generic_legacy_instances_and_rewrites_toml_settings() {
        let fixture = TestLauncher::new();
        let paths = &fixture.paths;
        let library = fixture.root.join("自定义实例目录");
        let source = serde_json::json!({"folder": library});
        let old_id = "26.3~fabric~0.20.1";
        let id = "26.3-fabric-0.20.1";
        let named = paths.game.join("versions").join(old_id);
        let generic = library.join("versions").join(id);
        let generated = Instance::from_legacy_id(old_id).unwrap();
        assert_eq!(generated.id, id);
        fs::create_dir_all(named.join("saves")).unwrap();
        fs::create_dir_all(&generic).unwrap();
        game::write_instance_marker(&named, &generated).unwrap();
        fs::write(named.join(format!("{old_id}.json")), b"named metadata").unwrap();
        fs::write(named.join(format!("{old_id}.jar")), b"named jar").unwrap();
        fs::write(named.join("saves").join("world.dat"), b"world").unwrap();
        fs::write(generic.join(game::INSTALL_MARKER), b"26.3").unwrap();
        fs::write(generic.join("version.json"), b"generic metadata").unwrap();

        let preferences = serde_json::from_value::<Preferences>(serde_json::json!({
            "selected_version": old_id,
            "last_launched_version": old_id,
            "last_launched_source": source,
            "library_sources": ["portable", source],
            "instance_preferences": [
                [{"source": source, "id": old_id}, {"memory": {"manual": 3072}}],
                [{"source": source, "id": id}, {"java": "my-java"}],
            ],
        }))
        .unwrap();
        fs::write(&paths.settings, toml::to_string(&preferences).unwrap()).unwrap();

        migrate_data_dir(paths).unwrap();
        let mut warning = None;
        let (migrated, _) = Preferences::load_at_startup(paths, &mut warning).unwrap();
        assert!(warning.is_none(), "{warning:?}");
        assert!(!named.exists());
        assert!(!generic.join("version.json").exists());

        let named = paths.game.join("versions").join(id);
        assert_eq!(
            fs::read(named.join("saves").join("world.dat")).unwrap(),
            b"world"
        );
        let generic = library.join("versions").join(id);
        for (root, directory, metadata, jar) in [
            (
                &paths.game,
                named,
                b"named metadata".as_slice(),
                Some(b"named jar".as_slice()),
            ),
            (&library, generic, b"generic metadata".as_slice(), None),
        ] {
            assert_eq!(game::installed_versions(root), [id]);
            assert_eq!(
                game::installed_instance_dir(root, old_id),
                Some(directory.clone())
            );
            let (metadata_file, jar_file) = game::instance_files(&directory).unwrap();
            assert_eq!(metadata_file, directory.join(format!("{id}.json")));
            assert_eq!(jar_file, directory.join(format!("{id}.jar")));
            assert_eq!(fs::read(metadata_file).unwrap(), metadata);
            assert_eq!(fs::read(jar_file).ok().as_deref(), jar);
        }

        let stored = fs::read_to_string(&paths.settings).unwrap();
        let config: toml::Value = toml::from_str(&stored).unwrap();
        assert_eq!(config["selected_version"].as_str(), Some(id));
        assert_eq!(config["last_launched_version"].as_str(), Some(id));
        let preferences = config["instance_preferences"].as_array().unwrap();
        assert_eq!(preferences.len(), 1);
        assert_eq!(preferences[0][0]["id"].as_str(), Some(id));
        assert_eq!(preferences[0][1]["java"].as_str(), Some("my-java"));
        assert_eq!(
            preferences[0][1]["memory"]["manual"].as_integer(),
            Some(3072)
        );

        let (reloaded, _) = Preferences::load_at_startup(paths, &mut warning).unwrap();
        assert!(migrated == reloaded);
        assert_eq!(fs::read_to_string(&paths.settings).unwrap(), stored);
    }

    #[test]
    fn preserves_custom_names_and_both_instances_when_the_migration_target_exists() {
        let fixture = TestLauncher::new();
        let paths = &fixture.paths;
        let versions = game::versions_dir(&paths.game);
        let old_id = "26.3~fabric~0.20.1";
        let id = "26.3-fabric-0.20.1";
        let custom_id = "26.3~fabric~0.20.2";
        for name in [old_id, id, custom_id] {
            fs::create_dir_all(versions.join(name)).unwrap();
        }
        let mut custom = Instance::from_legacy_id(custom_id).unwrap();
        custom.id = custom_id.to_owned();
        custom.name = Some(custom_id.to_owned());
        game::write_instance_marker(&versions.join(custom_id), &custom).unwrap();
        fs::write(versions.join(old_id).join(game::INSTALL_MARKER), b"26.3").unwrap();
        fs::write(versions.join(id).join(game::INSTALL_MARKER), b"26.3").unwrap();
        assert!(migrate_data_dir(paths).is_err());
        for name in [old_id, id, custom_id] {
            assert_eq!(
                game::installed_instance_dir(&paths.game, name),
                Some(versions.join(name))
            );
        }
        assert_eq!(
            game::describe_instance(&paths.game, custom_id),
            Some(custom)
        );
        assert!(!versions.join("26.3-fabric-0.20.2").exists());
    }

    #[test]
    fn keeps_empty_library_selection_after_conversion() {
        let fixture = TestLauncher::new();
        let paths = &fixture.paths;
        fs::write(
            &paths.settings,
            br#"{"library_sources":[],"library_source":null}"#,
        )
        .unwrap();

        let (migrated, _) = Preferences::load_at_startup(paths, &mut None).unwrap();
        let (reloaded, _) = Preferences::load_at_startup(paths, &mut None).unwrap();
        assert!(migrated.library_source.is_none());
        assert!(reloaded.library_source.is_none());
    }
}
