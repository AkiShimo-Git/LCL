use super::{
    Icon, ResourceIcon,
    controls::{
        BackButton, Button, ButtonVariant, Checkbox, ConfirmDialog, Form, Label, Modal,
        PageHeading, Popconfirm, Select, SelectOption, Switch, TextArea, TextInput,
    },
    flat_world_editor::{FlatWorldDraft, FlatWorldEditor},
};
use crate::{
    app::{App, InstanceShaderPage, PlayState},
    datapacks,
    instance_files::{RESOURCE_TRASH, resolve_directory},
    instance_mod::ModMetadata,
    instance_pack,
    instance_shader::{self, ActiveShader, ShaderSupport},
    instance_world::{self, Difficulty, GameMode, WorldOptions, WorldPreset},
    mod_index::ModIndex,
    resources::{DATA_PACK_DIRECTORY, ResourceKind},
    startup::is_redirected,
};
use anyhow::{Context, Result, ensure};
use dioxus::{core::spawn_forever, desktop::use_window, prelude::*};
use std::{
    cell::RefCell,
    collections::{BTreeSet, HashMap, VecDeque},
    ffi::{OsStr, OsString},
    fs::{self, Metadata},
    io::{self, ErrorKind},
    path::{Component, Path, PathBuf},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, SystemTime},
};
use tokio::sync::Notify;

static NEXT_STAGE: AtomicU64 = AtomicU64::new(0);
static NEXT_RESOURCE_ROW: AtomicU64 = AtomicU64::new(0);
const RESOURCE_CACHE_LIMIT: usize = 24;
const RESOURCE_CHECK_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum InstanceResource {
    Mods,
    DataPacks,
    ResourcePacks,
    Shaders,
    Screenshots,
    Worlds,
}

impl InstanceResource {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Mods => "模组",
            Self::DataPacks => "数据包",
            Self::ResourcePacks => "资源包",
            Self::Shaders => "光影包",
            Self::Screenshots => "截图",
            Self::Worlds => "存档",
        }
    }

    fn directory(self) -> &'static str {
        match self {
            Self::Mods => "mods",
            Self::DataPacks => DATA_PACK_DIRECTORY,
            Self::ResourcePacks => "resourcepacks",
            Self::Shaders => "shaderpacks",
            Self::Screenshots => "screenshots",
            Self::Worlds => "saves",
        }
    }

    fn indexed_kind(self) -> Option<ResourceKind> {
        match self {
            Self::Mods => Some(ResourceKind::Mod),
            Self::DataPacks => Some(ResourceKind::DataPack),
            Self::ResourcePacks => Some(ResourceKind::ResourcePack),
            Self::Shaders => Some(ResourceKind::Shader),
            Self::Screenshots | Self::Worlds => None,
        }
    }

    fn file_extensions(self) -> &'static [&'static str] {
        match self {
            Self::Mods => &["jar", "litemod", "disabled", "old"],
            Self::DataPacks | Self::ResourcePacks | Self::Shaders => &["zip"],
            Self::Screenshots => &["png", "jpg", "jpeg", "webp"],
            Self::Worlds => &[],
        }
    }

    fn accepts_folders(self) -> bool {
        matches!(
            self,
            Self::DataPacks | Self::ResourcePacks | Self::Shaders | Self::Worlds
        )
    }

    fn accepts(self, path: &Path, metadata: &Metadata) -> bool {
        if is_redirected(metadata) {
            return false;
        }
        if metadata.is_dir() {
            let marker = match self {
                Self::DataPacks | Self::ResourcePacks => "pack.mcmeta",
                Self::Shaders => "shaders",
                Self::Worlds => "level.dat",
                _ => return false,
            };
            return fs::symlink_metadata(path.join(marker)).is_ok_and(|entry| {
                !is_redirected(&entry)
                    && if self == Self::Shaders {
                        entry.is_dir()
                    } else {
                        entry.is_file()
                    }
            });
        }
        if !metadata.is_file() {
            return false;
        }
        if self == Self::Mods {
            return is_mod(path)
                || disabled_mod(path)
                    && path.file_stem().is_some_and(|name| {
                        let stem = Path::new(name);
                        is_mod(stem) || stem.extension().is_none()
                    });
        }
        self.file_extensions()
            .iter()
            .any(|extension| has_extension(path, extension))
    }
}

#[derive(Clone, PartialEq)]
struct ResourceEntry {
    id: u64,
    name: OsString,
    directory: bool,
    stamp: Option<ResourceStamp>,
    metadata: Option<Arc<ModMetadata>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct FileStamp {
    len: u64,
    modified: Option<SystemTime>,
    created: Option<SystemTime>,
}

impl From<&Metadata> for FileStamp {
    fn from(file: &Metadata) -> Self {
        Self {
            len: file.len(),
            modified: file.modified().ok(),
            created: file.created().ok(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ResourceStamp {
    file: FileStamp,
    pack_metadata: Option<FileStamp>,
    pack_icon: Option<FileStamp>,
}

impl ResourceStamp {
    fn read(path: &Path, file: &Metadata, indexed: bool) -> Self {
        let pack_file = |name| {
            fs::symlink_metadata(path.join(name))
                .ok()
                .filter(|file| file.is_file() && !is_redirected(file))
                .as_ref()
                .map(FileStamp::from)
        };
        let (pack_metadata, pack_icon) = if file.is_dir() && indexed {
            (pack_file("pack.mcmeta"), pack_file("pack.png"))
        } else {
            (None, None)
        };
        Self {
            file: FileStamp::from(file),
            pack_metadata,
            pack_icon,
        }
    }
}

#[derive(PartialEq)]
struct ResourceListing {
    worlds: Vec<OsString>,
    entries: Vec<ResourceEntry>,
    selected: Option<usize>,
    trash_count: usize,
    resource_packs: Option<Result<Vec<String>, String>>,
    shader: Option<ActiveShader>,
    shader_error: Option<String>,
}

#[derive(Clone, PartialEq, Eq)]
struct ResourceFolder {
    root: PathBuf,
    category: InstanceResource,
    world: Option<OsString>,
}

#[derive(Clone, PartialEq, Eq)]
enum ResourceView {
    Installed,
    Trash,
    WorldDatapacks(OsString),
}

#[derive(Clone, PartialEq, Eq)]
struct ListingKey {
    folder: ResourceFolder,
    trash: bool,
    uses_optifine: bool,
}

impl ListingKey {
    fn new(
        root: PathBuf,
        category: InstanceResource,
        view: ResourceView,
        uses_optifine: bool,
    ) -> Self {
        let (world, trash) = match view {
            ResourceView::WorldDatapacks(world) if category == InstanceResource::DataPacks => {
                (Some(world), false)
            }
            ResourceView::Trash => (None, true),
            ResourceView::Installed | ResourceView::WorldDatapacks(_) => (None, false),
        };
        Self {
            folder: ResourceFolder {
                root,
                category,
                world,
            },
            trash,
            uses_optifine,
        }
    }
}

#[derive(Clone, Default)]
pub(super) struct ResourceListingCache(Rc<RefCell<VecDeque<(ListingKey, Arc<ResourceListing>)>>>);

impl ResourceListingCache {
    fn get(&self, key: &ListingKey) -> Option<Arc<ResourceListing>> {
        self.0
            .borrow()
            .iter()
            .find(|(stored, _)| stored == key)
            .map(|(_, listing)| Arc::clone(listing))
    }

    fn use_snapshot(&self, key: &ListingKey) -> Option<Arc<ResourceListing>> {
        let mut values = self.0.borrow_mut();
        let index = values.iter().position(|(stored, _)| stored == key)?;
        let entry = values.remove(index)?;
        let listing = Arc::clone(&entry.1);
        values.push_front(entry);
        Some(listing)
    }

    fn store(&self, key: ListingKey, listing: Arc<ResourceListing>) {
        let mut values = self.0.borrow_mut();
        values.retain(|(stored, _)| stored != &key);
        values.push_front((key, listing));
        values.truncate(RESOURCE_CACHE_LIMIT);
    }

    fn datapack_source(&self, key: &ListingKey) -> Option<Arc<ResourceListing>> {
        self.0
            .borrow()
            .iter()
            .find(|(stored, _)| {
                stored.folder.category == InstanceResource::DataPacks
                    && stored.folder.root == key.folder.root
            })
            .map(|(_, listing)| Arc::clone(listing))
    }
}

async fn scan_resource_listing(
    app: App,
    cache: ResourceListingCache,
    key: ListingKey,
    wake: Rc<Notify>,
    mut updated: Signal<u64>,
    mut failure: Signal<Option<(ListingKey, String)>>,
) {
    let data = app.paths.peek().data.clone();
    let root = &key.folder.root;
    let write_in_progress = || {
        *app.local_resource_write.peek()
            || app
                .resource_downloads
                .peek()
                .iter()
                .any(|task| task.installs_to(root))
    };
    cache.use_snapshot(&key);
    loop {
        if !write_in_progress() {
            let revision = *app.instance_resource_revision.peek();
            let previous = cache.get(&key);
            let scan_key = key.clone();
            let scan_data = data.clone();
            let scan_previous = previous.clone();
            let result = tokio::task::spawn_blocking(move || {
                scan_key.folder.list(
                    &scan_data,
                    scan_key.trash,
                    scan_key.uses_optifine,
                    scan_previous.as_deref(),
                )
            })
            .await
            .context("读取资源列表失败")
            .and_then(|result| result);
            if !write_in_progress() && revision == *app.instance_resource_revision.peek() {
                match result {
                    Ok(listing) => {
                        if previous.as_deref() != Some(&listing) {
                            cache.store(key.clone(), Arc::new(listing));
                            updated += 1;
                        }
                        if failure.peek().is_some() {
                            failure.set(None);
                        }
                    }
                    Err(error) if previous.is_none() => {
                        let error = (key.clone(), format!("{error:#}"));
                        if failure.peek().as_ref() != Some(&error) {
                            failure.set(Some(error));
                        }
                    }
                    Err(_) => {}
                }
            }
        }
        tokio::select! {
            _ = wake.notified() => {}
            _ = tokio::time::sleep(RESOURCE_CHECK_INTERVAL) => {}
        }
    }
}

impl ResourceFolder {
    fn relative(&self, trash: bool) -> Result<PathBuf> {
        let directory = self.category.directory();
        let mut path = PathBuf::new();
        if trash {
            path.push(RESOURCE_TRASH);
            if self.category == InstanceResource::DataPacks {
                ensure!(self.world.is_none(), "世界数据包没有回收站");
                path.push("public-datapacks");
                return Ok(path);
            }
        }
        if self.category == InstanceResource::DataPacks
            && let Some(world) = self.world.as_deref()
        {
            ensure!(single_name(world), "存档名称无效");
            path.push("saves");
            path.push(world);
            path.push(directory);
        } else {
            path.push(directory);
        }
        Ok(path)
    }

    fn resolve(&self, trash: bool, create: bool) -> Result<Option<PathBuf>> {
        if self.category == InstanceResource::DataPacks
            && let Some(world) = self.world.as_deref()
        {
            ensure!(single_name(world), "存档名称无效");
            let path = Path::new("saves").join(world);
            let game_world = resolve_directory(&self.root, &path, false)?.context("存档已移走")?;
            let metadata = fs::symlink_metadata(&game_world)?;
            ensure!(
                InstanceResource::Worlds.accepts(&game_world, &metadata),
                "找不到有效的游戏存档"
            );
        }
        resolve_directory(&self.root, &self.relative(trash)?, create)
    }

    fn list(
        &self,
        data: &Path,
        show_trash: bool,
        uses_optifine: bool,
        previous: Option<&ResourceListing>,
    ) -> Result<ResourceListing> {
        let mut folder = self.clone();
        let worlds = if self.category == InstanceResource::DataPacks {
            resolve_directory(&self.root, Path::new("saves"), false)?
                .map(|directory| entries(&directory, InstanceResource::Worlds, false))
                .transpose()?
                .unwrap_or_default()
                .into_iter()
                .map(|entry| entry.name)
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        let selected = folder
            .world
            .as_ref()
            .and_then(|name| worlds.iter().position(|world| world == name));
        folder.world = selected.map(|index| worlds[index].clone());
        let listing = |trash, read_stamp| -> Result<Vec<ResourceEntry>> {
            Ok(folder
                .resolve(trash, false)?
                .map(|directory| entries(&directory, self.category, read_stamp))
                .transpose()?
                .unwrap_or_default())
        };
        let deleted = if folder.world.is_none() {
            listing(true, show_trash)?
        } else {
            Vec::new()
        };
        let trash_count = deleted.len();
        let mut items = if show_trash {
            deleted
        } else {
            listing(false, true)?
        };
        let previous_entries = previous
            .filter(|old| old.selected.map(|index| &old.worlds[index]) == folder.world.as_ref())
            .map(|old| {
                old.entries
                    .iter()
                    .map(|item| (item.name.as_os_str(), item))
                    .collect::<HashMap<_, _>>()
            })
            .unwrap_or_default();
        let kind = self.category.indexed_kind();
        let mut index = None;
        let mut directory = None;
        for item in &mut items {
            if let Some(cached) = previous_entries.get(item.name.as_os_str()) {
                item.id = cached.id;
                if cached.stamp == item.stamp && cached.directory == item.directory {
                    item.metadata = cached.metadata.clone();
                    continue;
                }
            } else {
                item.id = NEXT_RESOURCE_ROW.fetch_add(1, Ordering::Relaxed);
            }
            if let Some(kind) = kind {
                if directory.is_none() {
                    directory = folder.resolve(show_trash, false)?;
                }
                if let Some(directory) = &directory {
                    let index = index.get_or_insert_with(|| ModIndex::load_for(data, kind));
                    if let Some(index) = index {
                        item.metadata = index.metadata(&directory.join(&item.name)).map(Arc::new);
                    }
                }
            }
        }
        if let Some(Some(mut index)) = index {
            index.save();
        }
        let (shader, shader_error) = if self.category == InstanceResource::Shaders && !show_trash {
            let support = ShaderSupport::detect(&self.root, uses_optifine);
            match instance_shader::load_active(&self.root, support) {
                Ok(active) => (active, None),
                Err(error) => (None, Some(format!("{error:#}"))),
            }
        } else {
            (None, None)
        };
        let resource_packs = (self.category == InstanceResource::ResourcePacks && !show_trash)
            .then(|| instance_pack::load_enabled(&self.root).map_err(|error| format!("{error:#}")));
        Ok(ResourceListing {
            worlds,
            entries: items,
            selected,
            trash_count,
            resource_packs,
            shader,
            shader_error,
        })
    }

    fn entry_path(&self, name: &OsStr, trash: bool) -> Result<PathBuf> {
        ensure!(single_name(name), "文件名称无效");
        let directory = self.resolve(trash, false)?.context("文件夹已移走")?;
        let path = directory.join(name);
        let metadata = fs::symlink_metadata(&path).context("资源已移走")?;
        ensure!(self.category.accepts(&path, &metadata), "资源类型已变化");
        Ok(path)
    }

    fn move_entry(&self, name: &OsStr, restore: bool, uses_optifine: bool) -> Result<()> {
        let source = self.entry_path(name, restore)?;
        let target = self
            .resolve(!restore, true)?
            .context("无法打开目标目录")?
            .join(name);
        move_new(&source, &target).with_context(|| format!("移动 {}", name.to_string_lossy()))?;
        if !restore && let Err(error) = self.deactivate_pack(name, uses_optifine) {
            move_new(&target, &source)
                .with_context(|| format!("取消移动 {} 失败：{error:#}", name.to_string_lossy()))?;
            return Err(error);
        }
        Ok(())
    }

    fn deactivate_pack(&self, name: &OsStr, uses_optifine: bool) -> Result<()> {
        match self.category {
            InstanceResource::ResourcePacks => {
                instance_pack::set_enabled(&self.root, name, false, None)
            }
            InstanceResource::Shaders => {
                let support = ShaderSupport::detect(&self.root, uses_optifine);
                if instance_shader::load_active(&self.root, support)?
                    .and_then(|active| active.pack)
                    .is_some_and(|pack| OsStr::new(&pack) == name)
                {
                    instance_shader::set_active(&self.root, support, None)?;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn delete_from_trash(&self, name: &OsStr) -> Result<()> {
        let path = self.entry_path(name, true)?;
        let metadata = fs::symlink_metadata(&path).context("资源已移走")?;
        ensure!(
            !is_redirected(&metadata) && (metadata.is_file() || metadata.is_dir()),
            "资源类型已变化"
        );
        if metadata.is_dir() {
            fs::remove_dir_all(&path)
        } else {
            fs::remove_file(&path)
        }
        .with_context(|| format!("永久删除 {}", name.to_string_lossy()))
    }

    fn toggle_mod(&self, name: &OsStr) -> Result<OsString> {
        ensure!(self.category == InstanceResource::Mods, "所选资源不是模组");
        let source = self.entry_path(name, false)?;
        let destination = if disabled_mod(&source) {
            let mut name = PathBuf::from(source.file_stem().context("模组名称不完整")?);
            if name.extension().is_none() {
                name.set_extension("jar");
            }
            name.into_os_string()
        } else {
            let mut name = name.to_owned();
            name.push(".disabled");
            name
        };
        move_new(&source, &source.with_file_name(&destination))
            .with_context(|| format!("切换模组状态 {}", name.to_string_lossy()))?;
        Ok(destination)
    }

    fn import(&self, paths: &[PathBuf]) -> Result<usize> {
        let target = self.resolve(false, true)?.context("无法打开资源目录")?;
        let mut count = 0;
        let mut failures = Vec::new();
        for path in paths {
            match import_one(path, &target, self.category) {
                Ok(()) => count += 1,
                Err(error) => {
                    let label = path.file_name().unwrap_or_default().to_string_lossy();
                    failures.push(format!("{label}：{error:#}"));
                }
            }
        }
        ensure!(
            failures.is_empty(),
            "已导入 {count} 项。{}",
            failures.join("；")
        );
        Ok(count)
    }
}

fn has_extension(path: &Path, extension: &str) -> bool {
    path.extension()
        .is_some_and(|value| value.eq_ignore_ascii_case(extension))
}

fn is_mod(path: &Path) -> bool {
    ["jar", "litemod"]
        .iter()
        .any(|extension| has_extension(path, extension))
}

fn disabled_mod(path: &Path) -> bool {
    ["disabled", "old"]
        .iter()
        .any(|extension| has_extension(path, extension))
}

fn single_name(name: &OsStr) -> bool {
    let mut components = Path::new(name).components();
    matches!(components.next(), Some(Component::Normal(value)) if value == name)
        && components.next().is_none()
}

fn entries(
    directory: &Path,
    category: InstanceResource,
    read_stamp: bool,
) -> Result<Vec<ResourceEntry>> {
    let mut output = Vec::new();
    for entry in fs::read_dir(directory).with_context(|| format!("读取 {}", directory.display()))?
    {
        let entry = entry?;
        let path = entry.path();
        if let Ok(metadata) = fs::symlink_metadata(&path)
            && category.accepts(&path, &metadata)
        {
            output.push(ResourceEntry {
                id: 0,
                name: entry.file_name(),
                directory: metadata.is_dir(),
                stamp: read_stamp.then(|| {
                    ResourceStamp::read(&path, &metadata, category.indexed_kind().is_some())
                }),
                metadata: None,
            });
        }
    }
    output.sort_by_cached_key(|entry| {
        (
            entry.name.to_string_lossy().to_lowercase(),
            entry.name.clone(),
        )
    });
    Ok(output)
}

fn destination_absent(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(_) => Err(io::Error::new(ErrorKind::AlreadyExists, "目标已有同名资源")),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn move_new(source: &Path, target: &Path) -> io::Result<()> {
    destination_absent(target)?;
    #[cfg(windows)]
    {
        crate::game::publish_new_file(source, target)
    }
    #[cfg(not(windows))]
    {
        fs::rename(source, target)
    }
}

fn import_one(source: &Path, directory: &Path, category: InstanceResource) -> Result<()> {
    let metadata = fs::symlink_metadata(source).context("读取源资源")?;
    ensure!(
        category.accepts(source, &metadata),
        "请选择有效的{}",
        category.label()
    );
    let name = source.file_name().context("源资源缺少文件名")?;
    ensure!(single_name(name), "源资源名称无效");
    let target = directory.join(name);
    destination_absent(&target)?;
    if metadata.is_dir() {
        let canonical = fs::canonicalize(source)?;
        ensure!(
            !directory.starts_with(&canonical),
            "不能把资源复制到自身目录"
        );
    }
    let stage = loop {
        let id = NEXT_STAGE.fetch_add(1, Ordering::Relaxed);
        let stage = directory.join(format!(".lcl-resource-import-{}-{id}", std::process::id()));
        match fs::create_dir(&stage) {
            Ok(()) => break stage,
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error).context("创建导入临时目录"),
        }
    };
    let payload = stage.join("payload");
    let imported = copy_resource(source, &payload).and_then(|()| Ok(move_new(&payload, &target)?));
    let _ = fs::remove_dir_all(stage);
    imported
}

fn copy_resource(source: &Path, destination: &Path) -> Result<()> {
    let metadata = fs::symlink_metadata(source)?;
    ensure!(!is_redirected(&metadata), "资源中含有重定向路径");
    if metadata.is_dir() {
        fs::create_dir(destination)?;
        for entry in fs::read_dir(source)? {
            let entry = entry?;
            copy_resource(&entry.path(), &destination.join(entry.file_name()))?;
        }
    } else {
        ensure!(metadata.is_file(), "资源中含有非普通文件");
        fs::copy(source, destination)?;
    }
    Ok(())
}

fn update<T: Send + 'static>(
    mut app: App,
    folder: ResourceFolder,
    operation: impl FnOnce(ResourceFolder) -> Result<T> + Send + 'static,
    on_complete: impl FnOnce(App, Option<T>) + 'static,
) -> bool {
    if *app.local_resource_write.peek()
        || *app.play.peek() != PlayState::Idle
        || app.download.peek().is_some()
        || app
            .resource_downloads
            .peek()
            .iter()
            .any(|download| download.installs_to(&folder.root))
    {
        return false;
    }
    app.local_resource_write.set(true);
    spawn_forever(async move {
        let result = match tokio::task::spawn_blocking(move || operation(folder)).await {
            Ok(Ok(result)) => Some(result),
            Ok(Err(error)) => {
                app.notify("资源操作失败", format!("{error:#}"), true);
                None
            }
            Err(error) => {
                app.notify("资源操作失败", error.to_string(), true);
                None
            }
        };
        app.local_resource_write.set(false);
        app.instance_resource_revision += 1;
        on_complete(app, result);
    });
    true
}

#[component]
pub(super) fn ShaderSettings(app: App, game_dir: PathBuf, pack: OsString, locked: bool) -> Element {
    let data = app.paths.peek().data.clone();
    let settings = use_resource(use_reactive((&game_dir, &pack), move |(game_dir, pack)| {
        let data = data.clone();
        async move {
            tokio::task::spawn_blocking(move || {
                let text = instance_shader::read_settings(&game_dir, &pack)?;
                let metadata =
                    ModIndex::load_for(&data, ResourceKind::Shader).and_then(|mut index| {
                        let metadata = index.metadata(&game_dir.join("shaderpacks").join(&pack));
                        index.save();
                        metadata
                    });
                let profiles = instance_shader::read_profiles(&game_dir, &pack).unwrap_or_default();
                Ok::<_, anyhow::Error>((text, metadata, profiles))
            })
            .await
            .context("读取光影配置失败")?
        }
    }));
    let state = settings.read();
    rsx! {
        BackButton { label: "返回光影包", onclick: move |_| app.return_to_parent() }
        PageHeading { title: "光影设置" }
        match state.as_ref() {
            Some(Ok((text, metadata, profiles))) => rsx! {
                ShaderEditor { app, game_dir, pack, locked, original: text.clone(),
                    metadata: metadata.clone(), profiles: profiles.clone() }
            },
            Some(Err(error)) => rsx! { section { class: "panel empty", p { role: "alert", "{error:#}" } } },
            None => rsx! { section { class: "panel empty", p { role: "status", "正在读取光影配置…" } } },
        }
    }
}

#[component]
fn ShaderEditor(
    app: App,
    game_dir: PathBuf,
    pack: OsString,
    locked: bool,
    original: String,
    metadata: Option<ModMetadata>,
    profiles: Vec<instance_shader::ShaderProfile>,
) -> Element {
    let mut saved = use_signal(|| original.clone());
    let mut draft = use_signal(|| original);
    let mut profile = use_signal(String::new);
    let selected_profile = profile();
    let file_label = pack.to_string_lossy().into_owned();
    let title = metadata
        .as_ref()
        .and_then(|item| item.name.clone())
        .unwrap_or_else(|| file_label.clone());
    let icon = metadata.and_then(|item| item.icon);
    let dirty = *draft.read() != *saved.read();
    rsx! {
        section { class: "panel shader-settings",
            div { class: "row",
                ResourceIcon { url: icon }
                div { class: "row-text",
                    h2 { "{title}" }
                    if title != file_label { p { "{file_label}" } }
                }
            }
            if !profiles.is_empty() {
                div { class: "settings-row",
                    div { class: "setting-copy", Label { r#for: "shader-profile", "光影预设" } }
                    Select { id: "shader-profile", value: selected_profile.clone(), disabled: locked,
                        onchange: {
                            let profiles = profiles.clone();
                            move |event: FormEvent| {
                                let selection = event.value();
                                if let Ok(index) = selection.parse::<usize>()
                                    && let Some(preset) = profiles.get(index) {
                                    let updated = preset.apply(&draft.peek());
                                    match updated {
                                        Ok(text) => { draft.set(text); profile.set(selection); }
                                        Err(error) => app.notify("应用光影预设失败", format!("{error:#}"), true),
                                    }
                                }
                            }
                        },
                        SelectOption { value: "", selected: selected_profile.is_empty(), "选择预设" }
                        for (index, preset) in profiles.iter().enumerate() {
                            SelectOption { key: "{index}", value: "{index}", selected: selected_profile == index.to_string(), "{preset.name}" }
                        }
                    }
                }
                if selected_profile.parse::<usize>().ok().and_then(|index| profiles.get(index))
                    .is_some_and(|preset| preset.has_program_directives) {
                    p { class: "instance-resource-hint", "此预设的着色程序开关需在游戏内应用。" }
                }
            }
            div { class: "shader-settings-editor",
                Label { r#for: "shader-properties", "光影参数" }
                TextArea { id: "shader-properties", value: draft(),
                    disabled: locked, placeholder: "每行填写一项参数，例如 SHADOW_QUALITY=2",
                    oninput: move |event: FormEvent| {
                        draft.set(event.value());
                        profile.set(String::new());
                    }
                }
            }
            div { class: "settings-footer",
                Button { variant: ButtonVariant::Primary, disabled: !dirty || locked,
                    onclick: move |_| {
                        let text = draft.peek().clone();
                        let pack = pack.clone();
                        let folder = ResourceFolder { root: game_dir.clone(), category: InstanceResource::Shaders, world: None };
                        update(app, folder, move |folder| {
                            instance_shader::write_settings(&folder.root, &pack, &text)?;
                            Ok(text)
                        }, move |app, result| {
                            if let Some(text) = result {
                                if let Ok(mut saved) = saved.try_write() { *saved = text; }
                                app.notify("已保存光影设置", "下次进入游戏时生效。", false);
                            }
                        });
                    },
                    "保存配置"
                }
            }
        }
    }
}

#[component]
pub(super) fn InstanceResources(
    app: App,
    game_dir: PathBuf,
    category: InstanceResource,
    locked: bool,
    open_trash: bool,
    uses_optifine: bool,
    client_jar: Option<PathBuf>,
    world_assets: Option<PathBuf>,
) -> Element {
    let window = use_window();
    let mut view = use_signal(|| {
        if open_trash {
            ResourceView::Trash
        } else {
            ResourceView::Installed
        }
    });
    use_effect(use_reactive((&open_trash,), move |(open_trash,)| {
        if open_trash {
            view.set(ResourceView::Trash);
        }
    }));
    let mut delete_request = use_signal(|| None::<(ResourceFolder, OsString)>);
    let mut datapack_request = use_signal(|| None::<ResourceEntry>);
    let mut creating_world = use_signal(|| false);
    let mut busy = use_signal(|| false);
    let cache = use_context::<ResourceListingCache>();
    let wake = use_hook(|| Rc::new(Notify::new()));
    let updated = use_signal(|| 0_u64);
    let failure = use_signal(|| None::<(ListingKey, String)>);
    let key = ListingKey::new(game_dir, category, view(), uses_optifine);
    let scan_cache = cache.clone();
    let scan_wake = wake.clone();
    let _scan = use_resource(use_reactive((&key,), move |(key,)| {
        scan_resource_listing(
            app,
            scan_cache.clone(),
            key,
            scan_wake.clone(),
            updated,
            failure,
        )
    }));
    let revision_wake = wake.clone();
    use_effect(move || {
        let _ = (app.instance_resource_revision)();
        revision_wake.notify_one();
    });
    let on_delete = use_callback(move |request| delete_request.set(Some(request)));
    let on_datapack_scope = use_callback(move |item| datapack_request.set(Some(item)));
    let _ = updated();
    let snapshot = cache.get(&key);
    let result = snapshot.as_deref();
    let folder = key.folder.clone();
    let missing_world = folder
        .world
        .as_ref()
        .filter(|_| result.is_some_and(|listing| listing.selected.is_none()))
        .cloned();
    use_effect(use_reactive((&missing_world,), move |(missing_world,)| {
        if let Some(world) = missing_world
            && *view.peek() == ResourceView::WorldDatapacks(world)
        {
            view.set(ResourceView::Installed);
        }
    }));
    let result = result.filter(|_| missing_world.is_none());
    let failure = failure.read();
    let error = failure
        .as_ref()
        .filter(|(failed, _)| failed == &key)
        .map(|(_, error)| error);
    let selected = result.and_then(|listing| listing.selected);
    let viewing_trash = key.trash;
    let trash_icon = if viewing_trash {
        "chevron-left"
    } else {
        "trash"
    };
    let disabled = busy() || result.is_none();
    let write_disabled = disabled || locked;
    let active_shader = result.and_then(|listing| listing.shader.as_ref());
    let pack_config = result.and_then(|listing| listing.resource_packs.as_ref());
    let active_packs = pack_config.and_then(|packs| packs.as_ref().ok());
    let trash_count = result.map_or(0, |listing| listing.trash_count);
    let previous_datapacks = (category == InstanceResource::DataPacks && result.is_none())
        .then(|| cache.datapack_source(&key))
        .flatten();
    let data_pack_source = result.or(previous_datapacks.as_deref());
    let data_pack_selection = if result.is_none() {
        data_pack_source.and_then(|item| {
            let desired = key.folder.world.as_ref()?;
            item.worlds.iter().position(|name| name == desired)
        })
    } else {
        selected
    };
    let data_pack_value =
        data_pack_selection.map_or_else(|| "public".to_owned(), |index| index.to_string());
    let world_datapacks = folder.world.is_some();
    let open_folder = folder.clone();
    let import_files = folder.clone();
    let import_folder = folder.clone();
    let file_window = window.clone();
    rsx! {
        section { class: "panel instance-resource-panel", "aria-label": category.label(),
            header { class: "instance-resource-toolbar",
                if category == InstanceResource::DataPacks {
                    if let Some(item) = data_pack_source {
                        Label { class: "instance-resource-world",
                            span { "数据包目录" }
                            Select {
                                aria_label: "选择数据包目录", disabled: busy(),
                                value: data_pack_value,
                                onchange: {
                                    let worlds = item.worlds.clone();
                                    move |event: FormEvent| {
                                        let selected = event.value().parse::<usize>().ok()
                                            .and_then(|index| worlds.get(index).cloned());
                                        delete_request.set(None);
                                        datapack_request.set(None);
                                        view.set(selected.map_or(ResourceView::Installed, ResourceView::WorldDatapacks));
                                    }
                                },
                                SelectOption { value: "public", selected: data_pack_selection.is_none(), "公共数据包" }
                                for (index, name) in item.worlds.iter().enumerate() {
                                    SelectOption { key: "{index}", value: "{index}", selected: data_pack_selection == Some(index), "{name.to_string_lossy()}" }
                                }
                            }
                        }
                    }
                }
                div { class: "instance-resource-controls",
                    Button { disabled: busy(),
                        onclick: move |_| wake.notify_one(),
                        Icon { name: "refresh" } "刷新"
                    }
                    if !world_datapacks {
                        Button { disabled: disabled && !viewing_trash,
                            aria_pressed: viewing_trash,
                            onclick: move |_| view.set(if viewing_trash { ResourceView::Installed } else { ResourceView::Trash }),
                            Icon { name: trash_icon }
                            if viewing_trash { "返回资源列表" } else { "资源回收站 ({trash_count})" }
                        }
                    }
                    Button { disabled: disabled,
                        onclick: move |_| {
                            let folder = open_folder.clone();
                            match folder.resolve(viewing_trash, true) {
                                Ok(Some(path)) => app.open_path(path, false),
                                Ok(None) => {}
                                Err(error) => app.notify("打开资源目录失败", format!("{error:#}"), true),
                            }
                        },
                        Icon { name: "folder" } "打开目录"
                    }
                    if !viewing_trash && category == InstanceResource::Worlds {
                        Button { variant: ButtonVariant::Primary, disabled: write_disabled || client_jar.is_none(),
                            "data-tooltip": client_jar.is_none().then(|| "此实例需要已安装的 Minecraft 1.19.3 或更新版本".to_owned()),
                            onclick: move |_| creating_world.set(true),
                            "快速创建"
                        }
                    }
                    if !viewing_trash && !category.file_extensions().is_empty() && category != InstanceResource::Screenshots {
                        Button { disabled: write_disabled,
                            onclick: move |_| {
                                let dialog = rfd::AsyncFileDialog::new().set_title("选择要导入的文件")
                                    .add_filter(category.label(), category.file_extensions())
                                    .set_parent(&file_window.window);
                                let folder = import_files.clone();
                                busy.set(true);
                                async move {
                                    let picked = dialog.pick_files().await;
                                    busy.set(false);
                                    if let Some(picked) = picked {
                                        let files = picked.iter().map(|file| file.path().to_owned()).collect::<Vec<_>>();
                                        update(app, folder, move |folder| folder.import(&files), |_, _| {});
                                    }
                                }
                            },
                            "导入文件"
                        }
                    }
                    if !viewing_trash && category.accepts_folders() {
                        Button { disabled: write_disabled,
                            onclick: move |_| {
                                let dialog = rfd::AsyncFileDialog::new().set_title("选择要导入的文件夹")
                                    .set_parent(&window.window);
                                let folder = import_folder.clone();
                                busy.set(true);
                                async move {
                                    let picked = dialog.pick_folder().await;
                                    busy.set(false);
                                    if let Some(picked) = picked {
                                        let path = picked.path().to_owned();
                                        update(app, folder, move |folder| folder.import(&[path]), |_, _| {});
                                    }
                                }
                            },
                            "导入文件夹"
                        }
                    }
                }
            }
            if let Some(message) = result.and_then(|listing| listing.shader_error.as_deref()) {
                p { class: "instance-resource-hint", "无法读取光影启用状态。{message}" }
            }
            if let Some(Err(error)) = pack_config {
                p { class: "instance-resource-hint", "无法读取资源包启用状态。{error:#}" }
            }
            match (result, error) {
                (None, Some(error)) => rsx! { p { class: "catalog-message", role: "alert", "{error}" } },
                (None, None) => rsx! { p { class: "catalog-message", role: "status", "正在读取资源…" } },
                (Some(listing), _) if listing.entries.is_empty() => rsx! {
                    p { class: "catalog-message",
                        if viewing_trash { "回收站为空。" } else { "此目录暂无{category.label()}。" }
                    }
                },
                (Some(listing), _) => rsx! {
                    for item in &listing.entries {
                        ResourceRow { key: "{item.id}", app, item: item.clone(),
                            folder: folder.clone(), viewing_trash, disabled, write_disabled,
                            on_delete, on_datapack_scope,
                            shader_available: active_shader.is_some(),
                            shader_enabled: active_shader.and_then(|shader| shader.pack.as_deref())
                                .is_some_and(|pack| OsStr::new(pack) == item.name),
                            pack_enabled: active_packs.is_some_and(|packs| packs.iter().any(|pack| OsStr::new(pack) == item.name)),
                            pack_available: active_packs.is_some(),
                            client_jar: client_jar.clone(),
                            uses_optifine,
                        }
                    }
                },
            }
            if viewing_trash && let Some((folder, filename)) = delete_request() {
                DeleteResourceDialog { app, folder, filename, write_disabled,
                    on_close: move |_| delete_request.set(None),
                }
            }
            if !viewing_trash && !world_datapacks && let Some(item) = datapack_request() {
                DataPackWorldsDialog { app, folder: folder.clone(), item,
                    worlds: data_pack_source.map_or_else(Vec::new, |listing| listing.worlds.clone()),
                    write_disabled,
                    on_close: move |_| datapack_request.set(None),
                }
            }
            if creating_world() && let (Some(client_jar), Some(assets)) = (client_jar, world_assets) {
                CreateWorldDialog { app, folder, client_jar, assets, write_disabled,
                    on_close: move |_| creating_world.set(false),
                }
            }
        }
    }
}

#[component]
fn ResourceRow(
    app: App,
    item: ResourceEntry,
    folder: ResourceFolder,
    viewing_trash: bool,
    disabled: bool,
    write_disabled: bool,
    shader_available: bool,
    shader_enabled: bool,
    pack_enabled: bool,
    pack_available: bool,
    client_jar: Option<PathBuf>,
    uses_optifine: bool,
    on_delete: EventHandler<(ResourceFolder, OsString)>,
    on_datapack_scope: EventHandler<ResourceEntry>,
) -> Element {
    let filename = item.name.clone();
    let file_label = filename.to_string_lossy();
    let has_metadata_layout = folder.category.indexed_kind().is_some();
    let is_mod = folder.category == InstanceResource::Mods;
    let world_datapacks = folder.world.clone();
    let inactive = is_mod && disabled_mod(Path::new(&filename));
    let pack_active_now = pack_enabled;
    let title = item
        .metadata
        .as_ref()
        .and_then(|metadata| metadata.name.as_deref())
        .map(Into::into)
        .or_else(|| {
            (has_metadata_layout && !is_mod && !item.directory)
                .then(|| Path::new(&filename).file_stem())
                .flatten()
                .map(OsStr::to_string_lossy)
        })
        .unwrap_or_else(|| file_label.clone());
    let resource_icon = item
        .metadata
        .as_ref()
        .and_then(|metadata| metadata.icon.clone());
    let version = item
        .metadata
        .as_ref()
        .and_then(|metadata| metadata.version.as_deref());
    let icon_name = if item.directory { "folder" } else { "file" };
    let open_folder = folder.clone();
    let open_name = filename.clone();
    let toggle_folder = folder.clone();
    let toggle_name = filename.clone();
    let pack_folder = folder.clone();
    let pack_name = filename.clone();
    let shader_folder = folder.clone();
    let shader_name = filename.clone();
    let configure_name = filename.clone();
    let move_folder = folder.clone();
    let move_name = filename.clone();
    rsx! {
        article {
            class: "row instance-resource-entry",
            "data-disabled": !viewing_trash && inactive,
            "data-pack-active": !viewing_trash && (pack_active_now || shader_enabled),
            if has_metadata_layout {
                div { class: "instance-resource-icon", ResourceIcon { url: resource_icon } }
                div { class: "row-text",
                    div { class: "instance-resource-name",
                        h3 { "data-tooltip": "{title}", "{title}" }
                        if let Some(version) = version {
                            span { class: "resource-tag instance-resource-version", "data-tooltip": "{version}", "{version}" }
                        }
                    }
                    if title != file_label {
                        p { class: "instance-resource-filename", "data-tooltip": "{file_label}", "{file_label}" }
                    }
                }
            } else {
                div { class: "tile-icon", Icon { name: icon_name } }
                div { class: "row-text", h2 { "data-tooltip": "{file_label}", "{file_label}" } }
            }
            if world_datapacks.is_none() && !viewing_trash && (item.directory || folder.category == InstanceResource::Screenshots) {
                Button { disabled,
                    onclick: move |_| match open_folder.entry_path(&open_name, false) {
                        Ok(path) => app.open_path(path, false),
                        Err(error) => app.notify("打开资源失败", format!("{error:#}"), true),
                    },
                    if item.directory { "打开文件夹" } else { "查看" }
                }
            }
            if !viewing_trash && folder.category == InstanceResource::DataPacks && folder.world.is_none() {
                Button { disabled: write_disabled, aria_haspopup: "dialog",
                    onclick: move |_| on_datapack_scope.call(item.clone()),
                    "作用存档"
                }
            }
            if !viewing_trash && is_mod {
                Button { disabled: write_disabled,
                    onclick: move |_| {
                        let filename = toggle_name.clone();
                        update(app, toggle_folder.clone(), move |folder| folder.toggle_mod(&filename), |_, _| {});
                    },
                    if inactive { "启用" } else { "禁用" }
                }
            }
            if !viewing_trash && folder.category == InstanceResource::ResourcePacks {
                Button { disabled: write_disabled || !pack_available,
                    aria_pressed: pack_active_now,
                    onclick: move |_| {
                        let filename = pack_name.clone();
                        let client_jar = client_jar.clone();
                        update(app, pack_folder.clone(), move |folder| {
                            folder.entry_path(&filename, false)?;
                            instance_pack::set_enabled(&folder.root, &filename, !pack_active_now, client_jar.as_deref())
                        }, |_, _| {});
                    },
                    if pack_active_now { "禁用" } else { "启用" }
                }
            }
            if !viewing_trash && folder.category == InstanceResource::Shaders {
                Button { disabled: write_disabled || !shader_available,
                    "data-tooltip": (!shader_available).then_some("此实例需要 Iris、Oculus 或 OptiFine"),
                    aria_pressed: shader_enabled,
                    onclick: move |_| {
                        let name = shader_name.clone();
                        update(app, shader_folder.clone(), move |folder| {
                            folder.entry_path(&name, false)?;
                            let support = ShaderSupport::detect(&folder.root, uses_optifine);
                            instance_shader::set_active(&folder.root, support, (!shader_enabled).then_some(name.as_os_str()))
                        }, |_, _| {});
                    },
                    if shader_enabled { "禁用" } else { "启用" }
                }
                Button { onclick: move |_| app.show_instance_shaders(Some(InstanceShaderPage::Settings(configure_name.clone()))),
                    Icon { name: "settings" } "光影配置"
                }
            }
            if let Some(world) = world_datapacks {
                Button { disabled: write_disabled,
                    onclick: move |_| {
                        let filename = move_name.clone();
                        let world = world.clone();
                        update(app, move_folder.clone(), move |folder| {
                            folder.entry_path(&filename, false)?;
                            datapacks::remove_from_world(&folder.root, &world, &filename)
                        }, |_, _| {});
                    },
                    "移除"
                }
            } else {
                Button { disabled: write_disabled,
                    onclick: move |_| {
                        let filename = move_name.clone();
                        update(app, move_folder.clone(), move |folder| folder.move_entry(&filename, viewing_trash, uses_optifine), |_, _| {});
                    },
                    if viewing_trash { "恢复" } else { "移到回收站" }
                }
                if viewing_trash {
                    Button { disabled: write_disabled,
                        onclick: move |_| on_delete.call((folder.clone(), filename.clone())),
                        "永久删除"
                    }
                }
            }
        }
    }
}

#[component]
fn DataPackWorldsDialog(
    app: App,
    folder: ResourceFolder,
    item: ResourceEntry,
    worlds: Vec<OsString>,
    write_disabled: bool,
    on_close: EventHandler<()>,
) -> Element {
    let root = folder.root.clone();
    let name = item.name.clone();
    let assignments = use_resource(move || {
        let (root, name) = (root.clone(), name.clone());
        async move {
            let worlds =
                tokio::task::spawn_blocking(move || datapacks::assigned_worlds(&root, &name))
                    .await
                    .context("读取作用存档失败")??;
            Ok::<_, anyhow::Error>(worlds.into_iter().collect::<BTreeSet<_>>())
        }
    });
    let mut draft = use_signal(|| None::<BTreeSet<OsString>>);
    let mut saving = use_signal(|| false);
    let read = assignments.read();
    let edits = draft.read();
    let selected = edits.as_ref().or_else(|| read.as_ref()?.as_ref().ok());
    let locked = write_disabled || saving();
    let save_ready = !locked && edits.is_some();
    let label = item
        .metadata
        .as_ref()
        .and_then(|metadata| metadata.name.clone())
        .unwrap_or_else(|| item.name.to_string_lossy().into_owned());
    let available_worlds = worlds.clone();
    rsx! {
        Modal { id: "datapack-worlds-dialog", title_id: "datapack-worlds-title",
            class: "datapack-worlds-dialog",
            on_cancel: move |_| { if !saving() { on_close.call(()); } },
            Form {
                onsubmit: move |event: FormEvent| {
                    event.prevent_default();
                    if save_ready && let Some(selected) = draft() {
                        let name = item.name.clone();
                        let worlds = available_worlds.iter().filter(|world| selected.contains(*world)).cloned().collect::<Vec<_>>();
                        if update(app, folder.clone(), move |folder| {
                            folder.entry_path(&name, false)?;
                            datapacks::set_assigned_worlds(&folder.root, &name, &worlds)
                        }, move |_, result| {
                            if let Ok(mut pending) = saving.try_write() { *pending = false; }
                            if result.is_some() { on_close.call(()); }
                        }) {
                            saving.set(true);
                        }
                    }
                },
                header { div { h2 { id: "datapack-worlds-title", "作用存档" } p { "{label}" } } }
                match (&*read, &selected) {
                    (Some(Err(error)), _) => rsx! { p { class: "resource-install-help", role: "alert", "{error:#}" } },
                    (_, None) => rsx! { p { class: "resource-install-help", role: "status", "正在读取存档…" } },
                    (_, Some(_)) if worlds.is_empty() => rsx! { p { class: "resource-install-help", "此实例暂无存档。" } },
                    (_, Some(selected)) => rsx! {
                        div { class: "datapack-world-list", role: "group", aria_label: "存档列表",
                            for (index, world) in worlds.iter().enumerate() {
                                {
                                    let name = world.clone();
                                    rsx! {
                                        Label { key: "{index}", class: "datapack-world-option",
                                            span { "data-tooltip": "{world.to_string_lossy()}", "{world.to_string_lossy()}" }
                                            Switch {
                                                checked: selected.contains(world), disabled: locked,
                                                on_change: move |checked| {
                                                    let mut next = draft().or_else(|| assignments.peek().as_ref()?.as_ref().ok().cloned()).unwrap_or_default();
                                                    if checked { next.insert(name.clone()); } else { next.remove(&name); }
                                                    draft.set(Some(next));
                                                },
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    },
                }
                footer {
                    Button { r#type: "button", disabled: saving(), onclick: move |_| on_close.call(()), "取消" }
                    Button { r#type: "submit", variant: ButtonVariant::Primary, disabled: !save_ready,
                        if saving() { "保存中…" } else { "保存" }
                    }
                }
            }
        }
    }
}

#[component]
fn DeleteResourceDialog(
    app: App,
    folder: ResourceFolder,
    filename: OsString,
    write_disabled: bool,
    on_close: EventHandler<()>,
) -> Element {
    let file_label = filename.to_string_lossy().into_owned();
    rsx! {
        ConfirmDialog { id: "resource-delete-dialog",
            title_id: "resource-delete-title", description_id: "resource-delete-warning",
            title: "永久删除资源", detail: file_label,
            description: "删除后无法恢复，确定要永久删除此资源吗？",
            confirm_label: "永久删除", disabled: write_disabled,
            on_cancel: on_close,
            on_confirm: move |_| {
                let filename = filename.clone();
                if update(app, folder.clone(), move |folder| folder.delete_from_trash(&filename), |_, _| {}) {
                    on_close.call(());
                }
            },
        }
    }
}

#[component]
fn CreateWorldDialog(
    app: App,
    folder: ResourceFolder,
    client_jar: PathBuf,
    assets: PathBuf,
    write_disabled: bool,
    on_close: EventHandler<()>,
) -> Element {
    let mut options = use_signal(|| WorldOptions {
        name: "新的世界".into(),
        seed: String::new(),
        game_mode: GameMode::Survival,
        difficulty: Difficulty::Normal,
        commands: false,
        preset: WorldPreset::Normal,
        flat: None,
        structures: true,
        bonus_chest: false,
    });
    let mut command_override = use_signal(|| None::<bool>);
    let mut submitting = use_signal(|| false);
    let mut flat_draft = use_signal(FlatWorldDraft::default);
    let mut pending_preset = use_signal(|| None::<FlatWorldDraft>);
    let catalog = use_resource(use_reactive(
        (&client_jar, &assets),
        move |(jar, assets)| async move {
            let catalog = tokio::task::spawn_blocking(move || {
                instance_world::load_flat_catalog(&jar, &assets)
            })
            .await
            .context("读取超平坦预设失败")??;
            Ok::<_, anyhow::Error>((
                catalog.presets,
                Rc::<[instance_world::FlatBlock]>::from(catalog.blocks),
                catalog.max_height,
                Rc::<[instance_world::FlatChoice]>::from(catalog.biomes),
                Rc::<[instance_world::FlatChoice]>::from(catalog.structure_sets),
            ))
        },
    ));
    let cache = app.paths.peek().cache.clone();
    let localized_choices = use_resource(use_reactive(
        (&client_jar, &assets, &cache),
        move |(jar, assets, cache)| {
            let choices = catalog
                .read()
                .as_ref()
                .and_then(|result| result.as_ref().ok())
                .map(|(_, blocks, _, biomes, _)| (Rc::clone(blocks), Rc::clone(biomes)));
            async move {
                let (blocks, biomes) = choices?;
                let (blocks, biomes) = instance_world::localize_flat_choices(
                    blocks.to_vec(),
                    biomes.to_vec(),
                    &jar,
                    &assets,
                    &cache,
                )
                .await
                .ok()?;
                Some((Rc::from(blocks), Rc::from(biomes)))
            }
        },
    ));
    use_effect(move || {
        if options.read().preset == WorldPreset::Flat
            && flat_draft.peek().preset.is_empty()
            && let Some(Ok((presets, ..))) = catalog.read().as_ref()
            && let Some(preset) = presets.first()
        {
            flat_draft.set(FlatWorldDraft::new(preset));
        }
    });
    let dismiss_preset = use_callback(move |()| {
        pending_preset.set(None);
        spawn(async {
            let _ = document::eval("document.getElementById('world-create-flat')?.focus();").await;
        });
    });
    let values = options.read();
    let flat = values.preset == WorldPreset::Flat;
    let draft = flat_draft.read();
    let pending = pending_preset.read();
    let catalog = catalog.read();
    let localized_choices = localized_choices.read();
    let flat_catalog = catalog.as_ref().and_then(|result| result.as_ref().ok());
    let base_flat = flat_catalog
        .and_then(|(presets, ..)| presets.iter().find(|preset| preset.id == draft.preset));
    let show_editor = flat && base_flat.is_some();
    let flat_config = if flat {
        flat_catalog
            .zip(base_flat)
            .and_then(|((_, _, max_height, ..), base)| draft.configuration(base, *max_height))
    } else {
        None
    };
    let hardcore = values.game_mode == GameMode::Hardcore;
    let commands =
        !hardcore && command_override().unwrap_or(values.game_mode == GameMode::Creative);
    let difficulty = if hardcore {
        Difficulty::Hard
    } else {
        values.difficulty
    };
    let busy = submitting();
    let can_submit = !busy
        && !write_disabled
        && pending.is_none()
        && !values.name.trim().is_empty()
        && (!flat || flat_config.is_some());
    let game_modes = [
        (GameMode::Survival, "survival", "生存"),
        (GameMode::Hardcore, "hardcore", "极限"),
        (GameMode::Creative, "creative", "创造"),
    ];
    let difficulties = [
        (Difficulty::Peaceful, "peaceful", "和平"),
        (Difficulty::Easy, "easy", "简单"),
        (Difficulty::Normal, "normal", "普通"),
        (Difficulty::Hard, "hard", "困难"),
    ];
    let presets = [
        (WorldPreset::Normal, "normal", "默认"),
        (WorldPreset::Flat, "flat", "超平坦"),
        (WorldPreset::LargeBiomes, "large-biomes", "巨型生物群系"),
        (WorldPreset::Amplified, "amplified", "放大化"),
    ];
    rsx! {
        Modal { id: "world-create-dialog", title_id: "world-create-title",
            class: if show_editor { "world-create-dialog world-create-with-editor" } else { "world-create-dialog" },
            on_cancel: move |_| {
                if pending_preset.peek().is_some() { dismiss_preset.call(()); }
                else if !*submitting.peek() { on_close.call(()); }
            },
            div { class: "world-create-layout",
            Form { class: "world-create-main",
                onsubmit: move |event: FormEvent| {
                    event.prevent_default();
                    if !can_submit || *submitting.peek() || pending_preset.peek().is_some() { return; }
                    let mut config: WorldOptions = options.read().clone();
                    config.flat = flat_config.clone();
                    config.commands = commands;
                    config.difficulty = difficulty;
                    config.bonus_chest &= !hardcore;
                    let client_jar = client_jar.clone();
                    if update(app, folder.clone(), move |folder| instance_world::create_world(&folder.root, &client_jar, &config),
                        move |app, result| {
                            if let Ok(mut submitting) = submitting.try_write() { *submitting = false; }
                            if let Some(path) = result {
                                on_close.call(());
                                app.notify("世界已创建", path.file_name().unwrap_or_default().to_string_lossy(), false);
                            }
                        },
                    ) { submitting.set(true); }
                },
                header { h2 { id: "world-create-title", "创建新的世界" } }
                div { class: "world-create-fields",
                    div { class: "world-create-field",
                        Label { r#for: "world-create-name", "世界名称" }
                        TextInput { id: "world-create-name", value: values.name.clone(), required: true,
                            disabled: busy,
                            oninput: move |event: FormEvent| options.write().name = event.value(),
                        }
                    }
                    div { class: "world-create-field",
                        Label { r#for: "world-create-seed", "世界种子" }
                        TextInput { id: "world-create-seed", value: values.seed.clone(), placeholder: "留空使用随机种子",
                            disabled: busy,
                            oninput: move |event: FormEvent| options.write().seed = event.value(),
                        }
                    }
                    div { class: "world-create-field",
                        Label { r#for: "world-create-mode", "游戏模式" }
                        Select { id: "world-create-mode", disabled: busy,
                            onchange: move |event: FormEvent| {
                                let chosen = event.value();
                                if let Some((mode, _, _)) = game_modes.into_iter().find(|(_, value, _)| *value == chosen) {
                                    options.write().game_mode = mode;
                                }
                            },
                            for (mode, value, label) in game_modes {
                                SelectOption { value, selected: values.game_mode == mode, "{label}" }
                            }
                        }
                    }
                    div { class: "world-create-field",
                        Label { r#for: "world-create-difficulty", "难度" }
                        Select { id: "world-create-difficulty", disabled: hardcore || busy,
                            onchange: move |event: FormEvent| {
                                let chosen = event.value();
                                if let Some((difficulty, _, _)) = difficulties.into_iter().find(|(_, value, _)| *value == chosen) {
                                    options.write().difficulty = difficulty;
                                }
                            },
                            for (option, value, label) in difficulties {
                                SelectOption { value, selected: difficulty == option, "{label}" }
                            }
                        }
                    }
                    div { class: "world-create-field",
                        Label { r#for: "world-create-preset", "世界类型" }
                        Select { id: "world-create-preset", disabled: busy,
                            onchange: move |event: FormEvent| {
                                let chosen = event.value();
                                if let Some((preset, _, _)) = presets.into_iter().find(|(_, value, _)| *value == chosen) {
                                    options.write().preset = preset;
                                    pending_preset.set(None);
                                }
                            },
                            for (preset, value, label) in presets {
                                SelectOption { value, selected: values.preset == preset, "{label}" }
                            }
                        }
                    }
                    if flat {
                        div { class: "world-create-field",
                            Label { r#for: "world-create-flat", "超平坦预设" }
                            if let (Some((presets, ..)), Some(base)) = (flat_catalog, base_flat) {
                                {
                                let needs_confirmation = draft.edited(base);
                                let current = pending.as_ref().map_or(base.id.as_str(), |preset| preset.preset.as_str());
                                rsx! {
                                div { class: "world-create-flat-controls",
                                    Select { id: "world-create-flat", value: current.to_owned(), disabled: busy || write_disabled,
                                        onchange: {
                                            let presets = presets.clone();
                                            move |event: FormEvent| {
                                                let chosen = event.value();
                                                if flat_draft.peek().preset == chosen {
                                                    pending_preset.set(None);
                                                } else if let Some(preset) = presets.iter().find(|preset| preset.id == chosen) {
                                                    if needs_confirmation { pending_preset.set(Some(FlatWorldDraft::new(preset))); }
                                                    else { flat_draft.set(FlatWorldDraft::new(preset)); }
                                                }
                                            }
                                        },
                                        for preset in presets {
                                            SelectOption { key: "{preset.id}", value: preset.id.clone(), selected: current == preset.id, "{preset.label}" }
                                        }
                                    }
                                    if pending.is_some() {
                                        Popconfirm { class: "world-flat-confirm",
                                            message: "当前已编辑的内容将被替换，是否继续切换？", confirm_label: "继续切换",
                                            on_cancel: move |_| dismiss_preset.call(()),
                                            on_confirm: move |_| {
                                                if let Some(preset) = pending_preset.write().take() { flat_draft.set(preset); }
                                                dismiss_preset.call(());
                                            },
                                        }
                                    }
                                }
                                }
                                }
                            } else {
                                Select { id: "world-create-flat", disabled: true, onchange: |_| {},
                                    SelectOption { value: "", if catalog.as_ref().is_some_and(Result::is_err) { "无法读取客户端预设" } else { "正在读取预设…" } }
                                }
                            }
                        }
                    }
                }
                div { class: "world-create-toggles",
                    WorldToggle { label: "允许命令", checked: commands, disabled: hardcore || busy,
                        on_change: move |checked| command_override.set(Some(checked)),
                    }
                    WorldToggle { label: "生成结构", checked: values.structures, disabled: busy,
                        on_change: move |checked| options.write().structures = checked,
                    }
                    WorldToggle { label: "奖励箱", checked: !hardcore && values.bonus_chest, disabled: hardcore || busy,
                        on_change: move |checked| options.write().bonus_chest = checked,
                    }
                }
                footer {
                    Button { r#type: "button", disabled: busy, onclick: move |_| on_close.call(()), "取消" }
                    Button { r#type: "submit", variant: ButtonVariant::Primary, disabled: !can_submit,
                        if busy { "正在创建…" } else { "创建世界" }
                    }
                }
            }
            if show_editor && let (Some((_, blocks, max_height, biomes, structure_sets)), Some(base)) = (flat_catalog, base_flat) {
                {
                    let (blocks, biomes) = localized_choices.as_ref().and_then(Option::as_ref)
                        .map(|(blocks, biomes)| (blocks, biomes)).unwrap_or((blocks, biomes));
                    rsx! {
                        FlatWorldEditor { draft: flat_draft, blocks: Rc::clone(blocks), max_height: *max_height,
                            icon_paths: app.paths.peek().clone(),
                            biomes: Rc::clone(biomes), structure_sets: Rc::clone(structure_sets),
                            preset_structures: base.structures.clone(),
                            generate_structures: values.structures,
                            disabled: busy || write_disabled || pending.is_some(),
                        }
                    }
                }
            }
            }
        }
    }
}

#[component]
fn WorldToggle(
    label: &'static str,
    checked: bool,
    disabled: bool,
    on_change: EventHandler<bool>,
) -> Element {
    rsx! {
        Label { class: "world-create-toggle",
            Checkbox { checked, disabled, on_change }
            "{label}"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn datapack_world_and_trash_use_separate_directories() -> Result<()> {
        let category = InstanceResource::DataPacks;
        let root = PathBuf::from("instance");
        let world = ListingKey::new(
            root.clone(),
            category,
            ResourceView::WorldDatapacks("my-world".into()),
            false,
        );
        let public = ListingKey::new(root.clone(), category, ResourceView::Installed, false);
        let trash = ListingKey::new(root, category, ResourceView::Trash, false);

        assert!(!world.trash);
        assert_eq!(
            world.folder.relative(world.trash)?,
            Path::new("saves/my-world/datapacks")
        );
        assert!(world.folder.relative(true).is_err());
        assert_eq!(
            public.folder.relative(public.trash)?,
            Path::new("datapacks")
        );
        assert_eq!(
            trash.folder.relative(trash.trash)?,
            Path::new(RESOURCE_TRASH).join("public-datapacks"),
        );
        assert!(world != public && world != trash && public != trash);
        Ok(())
    }
}
