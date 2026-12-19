use std::{
    collections::{HashSet, VecDeque},
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
};

use anyhow::{Context, Result, ensure};
use dioxus::core::{Task, spawn_forever};
use dioxus::prelude::*;
use futures_util::{
    FutureExt,
    future::{LocalBoxFuture, Shared, join_all},
};
use serde::{Deserialize, Serialize};

use crate::{
    auth,
    game::{self, DownloadSource},
    game_session::{SessionActivity, SessionControl, SessionTracker},
    instance_rename,
    java_discovery::{self, JavaInstallation},
    launch_diagnostics::{self, Diagnosis, Recovery},
    loaders::{self, LoaderKind},
    mod_repair,
    personalization::{self, Background, BackgroundKind, BackgroundSlot, Backgrounds, ffmpeg},
    resources::{self, Project, Release, ResourceFile, ResourceKind},
    startup::{self, LauncherPaths},
};

#[path = "app_mcjre.rs"]
mod mcjre_updates;
use mcjre_updates::McjreState;
#[path = "app_launcher_update.rs"]
mod launcher_updates;
pub(crate) use launcher_updates::LauncherUpdate;

#[derive(Clone, Copy, PartialEq)]
pub enum Page {
    Home,
    Library,
    Download,
    Settings,
    More,
    Accounts,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum MorePage {
    #[default]
    Tools,
    About,
}

impl Page {
    pub const ALL: [Self; 5] = [
        Self::Home,
        Self::Library,
        Self::Download,
        Self::Settings,
        Self::More,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Home => "首页",
            Self::Library => "游戏实例",
            Self::Download => "下载中心",
            Self::Settings => "设置",
            Self::More => "更多",
            Self::Accounts => "账号中心",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Self::Home => "home",
            Self::Library => "layers",
            Self::Download => "download",
            Self::Settings => "settings",
            Self::More => "grid",
            Self::Accounts => "user",
        }
    }
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    selected_version: String,
    selected_source: LibrarySource,
    last_launched_version: Option<String>,
    last_launched_source: LibrarySource,
    pub library_sources: Vec<LibrarySource>,
    pub library_source: Option<LibrarySource>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    library_source_names: Vec<LibrarySourceName>,
    pub java_path: String,
    pub memory_mb: u32,
    pub automatic_memory: bool,
    pub vanilla_optimized_launch: bool,
    pub mcjre_beta: bool,
    pub launcher_auto_update: bool,
    pub launcher_snapshots: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    seen_mcjre_releases: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    instance_preferences: Vec<(InstanceKey, InstancePreferences)>,
    pub download_source: DownloadSource,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_download_directory: Option<PathBuf>,
    #[serde(deserialize_with = "StartupAnimation::deserialize_preference")]
    pub startup_animation: StartupAnimation,
    pub theme: personalization::LauncherTheme,
    pub material_palette: personalization::MaterialPalette,
    pub material_mode: personalization::MaterialMode,
    pub winui_mode: personalization::WinUiMode,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub theme_color: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background_image: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub winui_background_image: Option<String>,
    offline_accounts: Vec<String>,
    selected_account: Option<AccountId>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StartupAnimation {
    Full,
    #[default]
    Simple,
    Off,
}

impl StartupAnimation {
    pub const ALL: [Self; 3] = [Self::Full, Self::Simple, Self::Off];

    pub fn value(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Simple => "simple",
            Self::Off => "off",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Full => "完整",
            Self::Simple => "简约",
            Self::Off => "关闭",
        }
    }

    fn deserialize_preference<'de, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum SavedAnimation {
            Mode(StartupAnimation),
            Legacy(bool),
        }

        Ok(match SavedAnimation::deserialize(deserializer)? {
            SavedAnimation::Mode(mode) => mode,
            SavedAnimation::Legacy(true) => Self::Full,
            SavedAnimation::Legacy(false) => Self::Off,
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LibrarySource {
    #[default]
    Portable,
    Official,
    Folder(PathBuf),
}

impl LibrarySource {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Portable => "启动器目录",
            Self::Official => "官方目录",
            Self::Folder(_) => "自定义目录",
        }
    }

    fn path(&self, root: &Path) -> Option<PathBuf> {
        match self {
            Self::Portable => Some(root.to_owned()),
            Self::Official => game::official_dir(),
            Self::Folder(folder) => Some(folder.clone()),
        }
    }
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct LibrarySourceName {
    source: LibrarySource,
    name: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct InstanceKey {
    pub source: LibrarySource,
    pub id: String,
}

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct InstancePreferences {
    // None inherits the launcher setting, while an empty path selects automatically.
    pub java: Option<String>,
    pub memory: InstanceMemory,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_icon: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub custom_icon: Option<String>,
    #[serde(skip_serializing_if = "is_false")]
    pub favorite: bool,
}

fn is_false(value: &bool) -> bool {
    !value
}

#[derive(Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstanceMemory {
    #[default]
    Inherit,
    Automatic,
    Manual(u32),
}

impl InstanceKey {
    fn new(source: LibrarySource, id: String) -> Self {
        Self { source, id }
    }
}

#[derive(Clone, PartialEq)]
pub struct ResourceInstallTarget {
    pub key: InstanceKey,
    pub instance: game::Instance,
    pub game_dir: PathBuf,
    shader_loaders: Vec<&'static str>,
}

impl ResourceInstallTarget {
    pub fn matches(&self, kind: ResourceKind, release: &Release) -> bool {
        if !release.game_versions.contains(&self.instance.game_version) {
            return false;
        }

        let supports = |loader: &str| release.loaders.iter().any(|item| item == loader);
        match kind {
            ResourceKind::Mod => {
                self.instance.loader.supports_mods() && supports(self.instance.loader.slug())
            }
            ResourceKind::DataPack => supports("datapack"),
            ResourceKind::ResourcePack => {
                supports("minecraft")
                    || supports("optifine") && self.shader_loaders.contains(&"optifine")
            }
            ResourceKind::Shader => self.shader_loaders.iter().any(|loader| supports(loader)),
            ResourceKind::Game | ResourceKind::Modpack => false,
        }
    }
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountId {
    Microsoft,
    Offline(String),
}

impl AccountId {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Microsoft => "Microsoft 账号",
            Self::Offline(_) => "离线账号",
        }
    }

    async fn credentials(self, root: &Path) -> Result<game::Credentials> {
        match self {
            Self::Microsoft => {
                let session = auth::launch_session(root)
                    .await?
                    .context("请先登录 Microsoft 账号")?;
                Ok(game::Credentials {
                    username: session.name,
                    uuid: session.uuid,
                    access_token: session.access_token,
                    xuid: session.xuid,
                    client_id: session.client_id,
                    offline: false,
                })
            }
            Self::Offline(username) => {
                let mut uuid = md5::compute(format!("OfflinePlayer:{username}"));
                uuid[6] = (uuid[6] & 0x0f) | 0x30;
                uuid[8] = (uuid[8] & 0x3f) | 0x80;
                Ok(game::Credentials {
                    username,
                    uuid: format!("{uuid:x}"),
                    access_token: "0".into(),
                    xuid: String::new(),
                    client_id: String::new(),
                    offline: true,
                })
            }
        }
    }
}

pub struct AccountEntry {
    pub id: AccountId,
    pub name: String,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            selected_version: String::new(),
            selected_source: LibrarySource::Portable,
            last_launched_version: None,
            last_launched_source: LibrarySource::Portable,
            library_sources: vec![LibrarySource::Portable, LibrarySource::Official],
            library_source: Some(LibrarySource::Portable),
            library_source_names: Vec::new(),
            java_path: String::new(),
            memory_mb: 4096,
            automatic_memory: false,
            vanilla_optimized_launch: false,
            mcjre_beta: false,
            launcher_auto_update: true,
            launcher_snapshots: false,
            seen_mcjre_releases: Vec::new(),
            instance_preferences: Vec::new(),
            download_source: DownloadSource::default(),
            file_download_directory: None,
            startup_animation: StartupAnimation::default(),
            theme: personalization::LauncherTheme::default(),
            material_palette: personalization::MaterialPalette::default(),
            material_mode: personalization::MaterialMode::default(),
            winui_mode: personalization::WinUiMode::default(),
            theme_color: None,
            background_image: None,
            winui_background_image: None,
            offline_accounts: Vec::new(),
            selected_account: None,
        }
    }
}

impl Preferences {
    pub(crate) fn background_name(&self, slot: BackgroundSlot) -> Option<&str> {
        match slot {
            BackgroundSlot::Classic => self.background_image.as_deref(),
            BackgroundSlot::WinUi => self.winui_background_image.as_deref(),
        }
    }

    // Both slots may reference the same content-addressed file in appearance/.
    pub(crate) fn replace_background(
        &mut self,
        slot: BackgroundSlot,
        name: Option<String>,
    ) -> Option<String> {
        let target = match slot {
            BackgroundSlot::Classic => &mut self.background_image,
            BackgroundSlot::WinUi => &mut self.winui_background_image,
        };
        std::mem::replace(target, name).filter(|previous| {
            self.background_image.as_ref() != Some(previous)
                && self.winui_background_image.as_ref() != Some(previous)
        })
    }

    pub fn library_source_name(&self, source: &LibrarySource) -> &str {
        self.custom_library_source_name(source)
            .unwrap_or_else(|| source.label())
    }

    pub fn instance_preferences(&self, key: &InstanceKey) -> InstancePreferences {
        self.instance_preferences
            .iter()
            .find(|(entry, _)| entry == key)
            .map(|(_, options)| options.clone())
            .unwrap_or_default()
    }

    pub(crate) fn is_favorite(&self, key: &InstanceKey) -> bool {
        self.instance_preferences
            .iter()
            .any(|(entry, options)| entry == key && options.favorite)
    }

    pub fn custom_library_source_name(&self, source: &LibrarySource) -> Option<&str> {
        self.library_source_names
            .iter()
            .find(|entry| &entry.source == source)
            .map(|entry| entry.name.as_str())
    }

    fn selected_instance(&self) -> Option<InstanceKey> {
        (!self.selected_version.is_empty())
            .then(|| InstanceKey::new(self.selected_source.clone(), self.selected_version.clone()))
    }

    pub(crate) fn load_at_startup(
        paths: &LauncherPaths,
        migration_warning: &mut Option<String>,
    ) -> Result<(Self, StartupAnimation)> {
        let _lock = Self::lock_settings(paths)?;
        Self::load_settings(paths, migration_warning)
    }

    fn load_settings(
        paths: &LauncherPaths,
        migration_warning: &mut Option<String>,
    ) -> Result<(Self, StartupAnimation)> {
        match fs::read_to_string(&paths.settings) {
            Ok(contents) => {
                let contents = contents.trim_start_matches('\u{feff}');
                let legacy = contents.trim_start().starts_with('{');
                let mut preferences: Self = if legacy {
                    serde_json::from_str(contents).context("读取旧版启动器设置")?
                } else {
                    toml::from_str(contents).context("读取 LCL.cfg 中的 TOML 设置")?
                };
                if preferences.library_sources.is_empty() {
                    preferences.library_source = None;
                }
                preferences.theme_color = preferences
                    .theme_color
                    .as_deref()
                    .and_then(personalization::theme_color);
                for root in preferences
                    .library_sources
                    .iter()
                    .filter(|source| **source != LibrarySource::Portable)
                    .filter_map(|source| source.path(&paths.game))
                {
                    if let Err(error) = startup::migrate_library_instances(&root) {
                        migration_warning.get_or_insert_with(|| format!("{error:#}"));
                    }
                }
                let migrated = preferences.migrate_instance_ids(paths);
                if legacy {
                    startup::migrate_launcher_entry(
                        &paths.settings,
                        &paths.data.join("settings-legacy.json"),
                    )
                    .context("备份旧版启动器设置")?;
                }
                if legacy || migrated {
                    preferences.replace_settings(paths)?;
                }
                let animation = preferences.startup_animation;
                Ok((preferences, animation))
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let preferences = Self::default();
                let animation = match fs::File::create_new(paths.data.join(".startup-seen")) {
                    Ok(_) => StartupAnimation::Full,
                    Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                        preferences.startup_animation
                    }
                    Err(error) => return Err(error).context("记录首次启动"),
                };
                let temporary = preferences.write_temporary_settings(paths)?;
                let saved = game::publish_new_file(&temporary, &paths.settings);
                let _ = fs::remove_file(&temporary);
                if let Err(error) = saved {
                    if paths.settings.is_file() {
                        return Self::load_settings(paths, migration_warning);
                    }
                    return Err(error).context("创建启动器设置");
                }
                Ok((preferences, animation))
            }
            Err(error) => Err(error).context("打开启动器设置"),
        }
    }

    fn lock_settings(paths: &LauncherPaths) -> Result<fs::File> {
        let file = startup::open_unredirected(
            fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false),
            &paths.data.join(".settings.lock"),
        )?;
        file.lock().context("等待其他启动器保存设置")?;
        Ok(file)
    }

    fn save(&self, paths: &LauncherPaths) -> Result<()> {
        let _lock = Self::lock_settings(paths)?;
        self.replace_settings(paths)
    }

    fn replace_settings(&self, paths: &LauncherPaths) -> Result<()> {
        let temporary = self.write_temporary_settings(paths)?;
        let saved = fs::rename(&temporary, &paths.settings);
        if saved.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        saved.context("保存启动器设置")
    }

    fn write_temporary_settings(&self, paths: &LauncherPaths) -> Result<PathBuf> {
        let contents = toml::to_string_pretty(self).context("生成 TOML 启动器设置")?;
        let temporary = paths
            .settings
            .with_extension(format!("cfg.{}.tmp", std::process::id()));
        fs::write(&temporary, contents).context("写入启动器设置")?;
        Ok(temporary)
    }

    fn migrate_instance_ids(&mut self, paths: &LauncherPaths) -> bool {
        self.map_instance_ids(|source, id| Self::migrated_instance_id(paths, source, id))
    }

    fn map_instance_ids(&mut self, map: impl Fn(&LibrarySource, &str) -> Option<String>) -> bool {
        let mut migrated = false;
        if let Some(id) = map(&self.selected_source, &self.selected_version) {
            self.selected_version = id;
            migrated = true;
        }
        if let Some(id) = self.last_launched_version.as_mut()
            && let Some(mapped) = map(&self.last_launched_source, id)
        {
            *id = mapped;
            migrated = true;
        }
        let mut updated = Vec::new();
        self.instance_preferences.retain(|(key, options)| {
            if let Some(id) = map(&key.source, &key.id) {
                updated.push((InstanceKey::new(key.source.clone(), id), options.clone()));
                return false;
            }
            true
        });
        migrated |= !updated.is_empty();
        for (key, options) in updated {
            if let Some((_, current)) = self
                .instance_preferences
                .iter_mut()
                .find(|(id, _)| *id == key)
            {
                if current.java.is_none() {
                    current.java = options.java;
                }
                if current.memory == InstanceMemory::Inherit {
                    current.memory = options.memory;
                }
                if current.default_icon.is_none() {
                    current.default_icon = options.default_icon;
                }
                if current.custom_icon.is_none() {
                    current.custom_icon = options.custom_icon;
                }
                current.favorite |= options.favorite;
            } else {
                self.instance_preferences.push((key, options));
            }
        }
        migrated
    }

    fn migrated_instance_id(
        paths: &LauncherPaths,
        source: &LibrarySource,
        id: &str,
    ) -> Option<String> {
        let legacy = game::Instance::from_legacy_id(id)?;
        let root = source.path(&paths.game)?;
        let exists = |id: &str| {
            [game::versions_dir(&root), root.join("instances")]
                .iter()
                .any(|parent| parent.join(id).symlink_metadata().is_ok())
        };
        if exists(id) {
            return None;
        }
        match game::describe_instance(&root, id) {
            Some(instance) if instance.id == legacy.id => Some(instance.id),
            None if *source == LibrarySource::Portable && !exists(&legacy.id) => Some(legacy.id),
            _ => None,
        }
    }

    fn launch_options(&self, paths: &LauncherPaths) -> game::LaunchOptions {
        game::LaunchOptions {
            java_path: self.java_path.trim().trim_matches('"').to_owned(),
            data_dir: paths.data.clone(),
            memory_mb: self.memory_mb,
            download_source: self.download_source,
            vanilla_optimized_launch: self.vanilla_optimized_launch,
            mcjre_beta: self.mcjre_beta,
        }
    }
}

pub enum Catalog {
    Idle,
    Loading,
    Ready(game::GameCatalog),
    Failed(String),
}

type ResourcePreload = Shared<LocalBoxFuture<'static, Result<resources::Projects, String>>>;

#[derive(Clone, PartialEq)]
pub struct Download {
    pub source: LibrarySource,
    pub version: String,
    pub instance_id: String,
    pub loader: LoaderKind,
    pub loader_version: Option<String>,
    pub fabric_api: game::FabricApiChoice,
}

#[derive(Clone, PartialEq)]
pub struct InstallResult {
    pub source: LibrarySource,
    pub version: String,
    pub instance_id: String,
    pub loader: LoaderKind,
    pub loader_version: Option<String>,
    pub fabric_api: game::FabricApiChoice,
    pub error: Option<String>,
}

#[derive(Clone, PartialEq)]
pub struct ResourceDownload {
    pub id: u64,
    pub kind: ResourceKind,
    pub project: Project,
    pub instance: Option<InstanceKey>,
    pub destination: PathBuf,
    pub filename: String,
    pub progress: Signal<TransferProgress>,
}

impl ResourceDownload {
    pub fn installs_to(&self, game_dir: &Path) -> bool {
        let directory = if self.kind == ResourceKind::Modpack {
            Some(self.destination.as_path())
        } else {
            self.destination.parent().and_then(Path::parent)
        };
        directory.is_some_and(|path| paths_match(path, game_dir))
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct TransferProgress {
    pub stage: Option<&'static str>,
    pub done: u64,
    pub total: u64,
}

static NEXT_RESOURCE_DOWNLOAD_ID: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, PartialEq)]
pub(crate) struct FileDownload {
    pub id: u64,
    pub filename: String,
    pub java_major: Option<u32>,
    pub progress: Signal<TransferProgress>,
}

const INITIAL_DOWNLOAD_PROGRESS: game::Progress = game::Progress {
    stage: "准备版本",
    done: 0,
    total: 0,
};

#[derive(Clone, PartialEq)]
pub(crate) struct InstanceSession {
    pub key: InstanceKey,
    pub name: String,
    pub username: String,
    pub memory_mb: u32,
    pub state: InstanceSessionState,
    pub control: SessionControl,
    game_dir: PathBuf,
    version_dir: PathBuf,
    java: Option<PathBuf>,
}

#[derive(Clone, PartialEq)]
pub(crate) enum InstanceSessionState {
    Starting(game::Progress),
    Running { activity: SessionActivity, frozen: bool },
}

#[derive(Clone, PartialEq)]
pub(crate) struct LaunchFailure {
    id: u64,
    pub instance: InstanceKey,
    pub diagnosis: Diagnosis,
    pub log: Option<PathBuf>,
    pub repair: Option<LaunchModRepair>,
    checked_plan: Option<mod_repair::RepairPlan>,
}

#[derive(Clone, PartialEq)]
pub(crate) enum LaunchModRepair {
    Checking(String),
    Ready(mod_repair::RepairPlan),
    Applying(String),
    Succeeded { changes: Vec<String> },
    Failed(String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum LaunchSettingsSection {
    Basics,
    Mods,
    ModTrash,
}

impl InstanceSessionState {
    pub(crate) fn button(&self) -> &'static str {
        match self {
            Self::Starting(_) => "正在启动",
            Self::Running { frozen: false, .. } => "游戏运行中",
            Self::Running { frozen: true, .. } => "游戏已冻结",
        }
    }
}

#[derive(Clone, PartialEq)]
pub struct Notice {
    pub id: u64,
    pub title: String,
    pub detail: String,
    pub error: bool,
}

impl Notice {
    fn new(title: impl Into<String>, detail: impl Into<String>, error: bool) -> Self {
        static NEXT_ID: AtomicU64 = AtomicU64::new(0);
        Self {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            title: title.into(),
            detail: detail.into(),
            error,
        }
    }
}

#[derive(Clone, PartialEq)]
pub(crate) enum InstanceShaderPage {
    List,
    Settings(OsString),
}

#[derive(Clone, PartialEq)]
struct NavigationEntry {
    page: Page,
    more_page: MorePage,
    instance_detail: Option<InstanceKey>,
    shader_page: Option<InstanceShaderPage>,
    download_detail: Option<game::Version>,
    download_search: String,
    download_kind: String,
    download_page: usize,
    resource_kind: ResourceKind,
    resource_detail: Option<Project>,
    resource_parent: Option<Rc<NavigationEntry>>,
    resource_query: String,
    resource_page: usize,
}

impl NavigationEntry {
    fn remove_instance(&mut self, instance: &InstanceKey) {
        if self.instance_detail.as_ref() == Some(instance) {
            self.instance_detail = None;
            self.shader_page = None;
        }
        if let Some(parent) = &mut self.resource_parent {
            Rc::make_mut(parent).remove_instance(instance);
        }
    }

    fn rename_instance(&mut self, previous: &InstanceKey, current: &InstanceKey) {
        if self.instance_detail.as_ref() == Some(previous) {
            self.instance_detail = Some(current.clone());
        }
        if let Some(parent) = &mut self.resource_parent {
            Rc::make_mut(parent).rename_instance(previous, current);
        }
    }

    fn open_resources(&mut self, kind: ResourceKind, detail: Option<Project>) {
        if self.resource_kind != kind {
            self.resource_query.clear();
            self.resource_page = 0;
        }
        self.page = Page::Download;
        self.download_detail = None;
        self.resource_kind = kind;
        self.resource_detail = detail;
        self.resource_parent = None;
    }
}

#[derive(Default)]
struct NavigationHistory {
    back: Vec<NavigationEntry>,
    forward: Vec<NavigationEntry>,
}

#[derive(Default)]
pub struct JavaScan {
    pub pending: bool,
    pub installations: Option<Vec<JavaInstallation>>,
}

#[derive(Clone, Copy, PartialEq)]
pub struct App {
    pub paths: Signal<LauncherPaths>,
    pub page: Signal<Page>,
    pub(crate) more_page: Signal<MorePage>,
    pub instance_detail: Signal<Option<InstanceKey>>,
    pub(crate) instance_settings_focus: Signal<Option<(InstanceKey, LaunchSettingsSection)>>,
    pub(crate) shader_page: Signal<Option<InstanceShaderPage>>,
    navigation_history: Signal<NavigationHistory>,
    pub preferences: Signal<Preferences>,
    pub backgrounds: Signal<Backgrounds>,
    pub background_status: Signal<Option<&'static str>>,
    pub converter_request: Signal<Option<PathBuf>>,
    pub java_scan: Signal<JavaScan>,
    pub(crate) mcjre: Signal<McjreState>,
    pub(crate) launcher_update: Signal<LauncherUpdate>,
    imported_java: Signal<Vec<PathBuf>>,
    local_resource_writes: Signal<Vec<PathBuf>>,
    installed: Signal<Vec<String>>,
    pub catalog: Signal<Catalog>,
    catalog_request: Signal<u64>,
    pub download_detail: Signal<Option<game::Version>>,
    pub download_search: Signal<String>,
    pub download_kind: Signal<String>,
    pub download_page: Signal<usize>,
    pub resource_kind: Signal<ResourceKind>,
    pub resource_detail: Signal<Option<Project>>,
    resource_parent: Signal<Option<Rc<NavigationEntry>>>,
    pub resource_query: Signal<String>,
    pub resource_page: Signal<usize>,
    resource_preloads: Signal<Vec<(ResourceKind, ResourcePreload)>>,
    pub resource_downloads: Signal<Vec<ResourceDownload>>,
    pub(crate) file_downloads: Signal<Vec<FileDownload>>,
    pub instance_resource_revision: Signal<u64>,
    instance_library_revision: Signal<u64>,
    pub download: Signal<Option<Download>>,
    pub download_progress: Signal<game::Progress>,
    pub download_result: Signal<Option<InstallResult>>,
    active_download_version: Signal<Option<game::Version>>,
    pub(crate) sessions: Signal<Vec<InstanceSession>>,
    pub(crate) launch_failure: Signal<Option<LaunchFailure>>,
    home_override: Signal<Option<InstanceKey>>,
    last_played: Signal<Option<InstanceKey>>,
    pub microsoft_account: Signal<Option<auth::Account>>,
    pub microsoft_avatar: Resource<Option<(String, String)>>,
    pub account_open: Signal<bool>,
    pub device: Signal<Option<auth::DeviceLogin>>,
    pub signing_in: Signal<bool>,
    login_task: Signal<Option<Task>>,
    pub notice: Signal<Option<Notice>>,
    queued_download_notices: Signal<VecDeque<Notice>>,
    pub last_log: Signal<Option<PathBuf>>,
}

impl App {
    pub fn use_state(
        paths: LauncherPaths,
        preferences_result: Result<Preferences, String>,
        backgrounds: Backgrounds,
        startup_warning: Option<String>,
        startup_ready: EventHandler<()>,
    ) -> Self {
        let paths = use_signal(move || paths);
        let account_result = use_hook(|| {
            auth::load_account(&paths.peek().data).map_err(|error| format!("{error:#}"))
        });
        let installed = use_signal(|| game::installed_versions(&paths.peek().game));
        let recent_log = use_hook(|| last_launch_log(&paths.peek().game, &installed.peek()));
        let microsoft_account = use_signal(|| account_result.clone().unwrap_or_default());
        let microsoft_avatar = use_resource(move || {
            let account = microsoft_account();
            async move {
                let uuid = account?.uuid;
                crate::skins::minecraft_avatar(&uuid)
                    .await
                    .ok()
                    .flatten()
                    .map(|avatar| (uuid, avatar))
            }
        });
        let resource_downloads: Signal<Vec<ResourceDownload>> = use_signal(Vec::new);
        let download: Signal<Option<Download>> = use_signal(|| None);
        let app = Self {
            paths,
            page: use_signal(|| Page::Home),
            more_page: use_signal(MorePage::default),
            instance_detail: use_signal(|| None),
            instance_settings_focus: use_signal(|| None),
            shader_page: use_signal(|| None),
            navigation_history: use_signal(NavigationHistory::default),
            preferences: use_signal(|| preferences_result.clone().unwrap_or_default()),
            backgrounds: use_signal(move || backgrounds),
            background_status: use_signal(|| None),
            converter_request: use_signal(|| None),
            java_scan: use_signal(JavaScan::default),
            mcjre: use_signal(McjreState::default),
            launcher_update: use_signal(LauncherUpdate::default),
            imported_java: use_signal(Vec::new),
            local_resource_writes: use_signal(Vec::new),
            installed,
            catalog: use_signal(|| Catalog::Idle),
            catalog_request: use_signal(|| 0),
            download_detail: use_signal(|| None),
            download_search: use_signal(String::new),
            download_kind: use_signal(|| "release".to_owned()),
            download_page: use_signal(|| 0),
            resource_kind: use_signal(|| ResourceKind::Game),
            resource_detail: use_signal(|| None),
            resource_parent: use_signal(|| None),
            resource_query: use_signal(String::new),
            resource_page: use_signal(|| 0),
            resource_preloads: use_signal(Vec::new),
            resource_downloads,
            file_downloads: use_signal(Vec::new),
            instance_resource_revision: use_signal(|| 0),
            instance_library_revision: use_signal(|| 0),
            download,
            download_progress: use_signal(|| INITIAL_DOWNLOAD_PROGRESS),
            download_result: use_signal(|| None),
            active_download_version: use_signal(|| None),
            sessions: use_signal(Vec::new),
            launch_failure: use_signal(|| None),
            home_override: use_signal(|| None),
            last_played: use_signal(|| {
                let saved = preferences_result.as_ref().ok().and_then(|preferences| {
                    preferences
                        .last_launched_version
                        .clone()
                        .map(|id| InstanceKey::new(preferences.last_launched_source.clone(), id))
                });
                saved.or_else(|| {
                    recent_log
                        .as_ref()
                        .map(|(id, _)| InstanceKey::new(LibrarySource::Portable, id.clone()))
                })
            }),
            microsoft_account,
            microsoft_avatar,
            account_open: use_signal(|| false),
            device: use_signal(|| None),
            signing_in: use_signal(|| false),
            login_task: use_signal(|| None),
            notice: use_signal(|| {
                preferences_result
                    .err()
                    .or_else(|| account_result.err())
                    .or(startup_warning)
                    .map(|detail| Notice::new("加载本地数据失败", detail, true))
            }),
            queued_download_notices: use_signal(VecDeque::new),
            last_log: use_signal(|| recent_log.map(|(_, path)| path)),
        };
        use_effect(move || {
            app.preload_catalogs();
            app.check_mcjre_updates(false);
            if app.preferences.peek().launcher_auto_update {
                app.check_launcher_updates();
            }
            startup_ready.call(());
        });
        app
    }

    fn preload_catalogs(mut self) {
        let catalog = self.begin_catalog_refresh();
        let cache = self.paths.peek().cache.clone();
        let requests: Vec<_> = ResourceKind::ALL
            .into_iter()
            .filter(|kind| *kind != ResourceKind::Game)
            .map(|kind| {
                let cache = cache.clone();
                let request = async move {
                    resources::search(&cache, kind, "", 0, false)
                        .await
                        .map_err(|err| format!("{err:#}"))
                }
                .boxed_local()
                .shared();
                (kind, request)
            })
            .collect();
        self.resource_preloads.set(requests.clone());
        let resources = join_all(requests.into_iter().map(move |(kind, request)| {
            async move {
                let _ = request.await;
                // Further visits use the normal disk cache and its expiration policy.
                self.resource_preloads
                    .write()
                    .retain(|(pending, _)| *pending != kind);
            }
        }));
        spawn_forever(async move {
            tokio::join!(
                async {
                    if let Some(catalog) = catalog {
                        catalog.await;
                    }
                },
                loaders::preload_indexes(),
                resources,
            );
        });
    }

    pub async fn search_resources(
        self,
        cache: &Path,
        kind: ResourceKind,
        query: &str,
        page: usize,
        refresh: bool,
    ) -> Result<resources::Projects, String> {
        if query.is_empty() && page == 0 && !refresh {
            let pending = self
                .resource_preloads
                .peek()
                .iter()
                .find(|(category, _)| *category == kind)
                .map(|(_, request)| request.clone());
            if let Some(request) = pending {
                return request.await;
            }
        }
        resources::search(cache, kind, query, page, refresh)
            .await
            .map_err(|err| format!("{err:#}"))
    }

    pub fn navigate(self, page: Page) {
        self.navigate_to(|next| {
            next.page = page;
            next.more_page = MorePage::Tools;
            next.instance_detail = None;
            next.download_detail = None;
            next.resource_detail = None;
            next.resource_parent = None;
        });
    }

    pub(crate) fn show_more(self, page: MorePage) {
        self.navigate_to(|next| {
            next.page = Page::More;
            next.more_page = page;
        });
    }

    pub fn show_instance(self, key: InstanceKey) {
        self.navigate_to(|next| {
            next.page = Page::Library;
            next.instance_detail = Some(key);
            next.shader_page = None;
        });
    }

    pub(crate) fn show_instance_shaders(self, page: Option<InstanceShaderPage>) {
        self.navigate_to(|next| next.shader_page = page);
    }

    pub fn show_download(self, version: game::Version) {
        self.navigate_to(|next| {
            next.page = Page::Download;
            next.download_detail = Some(version);
            next.resource_kind = ResourceKind::Game;
            next.resource_detail = None;
            next.resource_parent = None;
        });
    }

    pub fn switch_resource(self, kind: ResourceKind) {
        self.navigate_to(|next| next.open_resources(kind, None));
    }

    pub fn show_resource(self, kind: ResourceKind, project: Project) {
        self.navigate_to(|next| next.open_resources(kind, Some(project)));
    }

    pub fn show_resource_dependency(self, kind: ResourceKind, project: Project) {
        self.navigate_to(|next| {
            let parent = next.resource_detail.as_ref().map(|_| Rc::new(next.clone()));
            next.open_resources(kind, Some(project));
            next.resource_parent = parent;
        });
    }

    pub fn resource_parent(self) -> Option<Project> {
        self.resource_parent
            .read()
            .as_ref()
            .and_then(|parent| parent.resource_detail.clone())
    }

    pub fn return_to_parent(self) {
        self.navigate_to(|next| match next.page {
            Page::Home => {}
            Page::More if next.more_page != MorePage::Tools => {
                next.more_page = MorePage::Tools;
            }
            Page::Library if matches!(next.shader_page, Some(InstanceShaderPage::Settings(_))) => {
                next.shader_page = Some(InstanceShaderPage::List);
            }
            Page::Library if next.instance_detail.is_some() => {
                next.instance_detail = None;
            }
            Page::Download if next.download_detail.is_some() => {
                next.download_detail = None;
            }
            Page::Download if next.resource_detail.is_some() => {
                if let Some(parent) = next.resource_parent.take() {
                    *next = parent.as_ref().clone();
                } else {
                    next.resource_detail = None;
                }
            }
            _ => next.page = Page::Home,
        });
    }

    pub fn can_go_back(self) -> bool {
        !self.navigation_history.read().back.is_empty()
    }

    pub fn can_go_forward(self) -> bool {
        !self.navigation_history.read().forward.is_empty()
    }

    pub fn go_back(mut self) -> bool {
        let current = self.navigation_entry();
        let previous = {
            let mut history = self.navigation_history.write();
            let Some(previous) = history.back.pop() else {
                return false;
            };
            history.forward.push(current);
            previous
        };
        self.apply_navigation(previous);
        true
    }

    pub fn go_forward(mut self) -> bool {
        let current = self.navigation_entry();
        let next = {
            let mut history = self.navigation_history.write();
            let Some(next) = history.forward.pop() else {
                return false;
            };
            history.back.push(current);
            next
        };
        self.apply_navigation(next);
        true
    }

    fn navigation_entry(self) -> NavigationEntry {
        NavigationEntry {
            page: *self.page.peek(),
            more_page: *self.more_page.peek(),
            instance_detail: self.instance_detail.peek().clone(),
            shader_page: self.shader_page.peek().clone(),
            download_detail: self.download_detail.peek().clone(),
            download_search: self.download_search.peek().clone(),
            download_kind: self.download_kind.peek().clone(),
            download_page: *self.download_page.peek(),
            resource_kind: *self.resource_kind.peek(),
            resource_detail: self.resource_detail.peek().clone(),
            resource_parent: self.resource_parent.peek().clone(),
            resource_query: self.resource_query.peek().clone(),
            resource_page: *self.resource_page.peek(),
        }
    }

    fn navigate_to(mut self, update: impl FnOnce(&mut NavigationEntry)) {
        let previous = self.navigation_entry();
        let mut next = previous.clone();
        update(&mut next);
        if next.page != Page::Library {
            next.instance_detail = None;
        }
        if next.instance_detail.is_none() {
            next.shader_page = None;
        }
        if next.page != Page::Download {
            next.download_detail = None;
            next.resource_detail = None;
            next.resource_parent = None;
        }
        if next.page != Page::More {
            next.more_page = MorePage::Tools;
        }
        if next == previous {
            self.account_open.set(false);
            return;
        }
        {
            let mut history = self.navigation_history.write();
            history.back.push(previous);
            history.forward.clear();
        }
        self.apply_navigation(next);
    }

    fn apply_navigation(mut self, entry: NavigationEntry) {
        if *self.instance_detail.peek() != entry.instance_detail {
            self.instance_settings_focus.set(None);
        }
        self.page.set(entry.page);
        self.more_page.set(entry.more_page);
        self.instance_detail.set(entry.instance_detail);
        self.shader_page.set(entry.shader_page);
        self.download_detail.set(entry.download_detail);
        self.download_search.set(entry.download_search);
        self.download_kind.set(entry.download_kind);
        self.download_page.set(entry.download_page);
        self.resource_kind.set(entry.resource_kind);
        self.resource_detail.set(entry.resource_detail);
        self.resource_parent.set(entry.resource_parent);
        self.resource_query.set(entry.resource_query);
        self.resource_page.set(entry.resource_page);
        self.account_open.set(false);
        if entry.page == Page::Download && matches!(&*self.catalog.peek(), Catalog::Idle) {
            self.refresh_catalog();
        }
    }

    pub fn install_modpack(
        mut self,
        project: Project,
        release: Release,
        file: ResourceFile,
        custom_name: String,
    ) {
        let paths = self.paths.peek().clone();
        let preferences = self.preferences.peek();
        let source = preferences.library_source.clone();
        let options = preferences.launch_options(&paths);
        drop(preferences);

        let target = (|| -> Result<(LibrarySource, PathBuf, String)> {
            ensure!(
                release.project_id.as_deref() == Some(project.id.as_str())
                    && release.files.contains(&file),
                "所选文件不属于此项目版本"
            );
            ensure!(file.is_modpack_archive(), "请选择 .mrpack 整合包文件");
            file.validated_url()?;
            if !custom_name.trim().is_empty() {
                game::validate_instance_name(custom_name.trim())?;
            }
            let root = source
                .as_ref()
                .context("请先在游戏实例中选择一个游戏目录")?
                .path(&paths.game)
                .context("找不到所选的游戏目录")?;
            let id = game::modpack_instance_id(&project.id, &release.id)?;
            Ok((source.context("请先选择游戏目录")?, root, id))
        })();
        let (source, root, origin) = match target {
            Ok(target) => target,
            Err(error) => {
                self.notify("整合包安装失败", format!("{error:#}"), true);
                return;
            }
        };
        let destination = game::versions_dir(&root).join(&origin);
        if self.resource_downloads.peek().iter().any(|task| {
            task.kind == ResourceKind::Modpack
                && same_resource_destination(&task.destination, &destination)
        }) {
            self.notify("整合包正在安装", &project.title, false);
            return;
        }
        if let Some(instance) = game::installed_modpack(&root, &origin) {
            self.notify(
                "此版本已安装",
                instance.name.unwrap_or(project.title),
                false,
            );
            return;
        }

        let kind = ResourceKind::Modpack;
        let id = NEXT_RESOURCE_DOWNLOAD_ID.fetch_add(1, Ordering::Relaxed);
        let mut progress = Signal::new_in_scope(
            TransferProgress {
                total: file.size,
                ..TransferProgress::default()
            },
            self.resource_downloads.origin_scope(),
        );
        let title = project
            .localized_title()
            .map(str::to_owned)
            .unwrap_or_else(|| project.title.clone());
        let icon_url = project.icon_url.clone();
        self.resource_downloads.write().push(ResourceDownload {
            id,
            kind,
            project,
            instance: None,
            destination,
            filename: file.filename.clone(),
            progress,
        });
        spawn_forever(async move {
            let install = async {
                let archive =
                    resources::download_modpack_archive(&paths.cache, &file, |done, total| {
                        progress.set(TransferProgress {
                            stage: None,
                            done,
                            total,
                        });
                    })
                    .await
                    .context("下载整合包文件失败")?;
                progress.set(TransferProgress {
                    stage: Some("准备安装整合包"),
                    ..TransferProgress::default()
                });
                game::install_modpack(
                    &root,
                    &paths.cache,
                    &archive,
                    &origin,
                    &title,
                    &custom_name,
                    &options,
                    |step| {
                        progress.set(TransferProgress {
                            stage: Some(step.stage),
                            done: step.done as u64,
                            total: step.total as u64,
                        });
                    },
                )
                .await
            };
            let icon = async {
                let bytes = resources::fetch_project_icon(icon_url).await?;
                let data = paths.data.clone();
                tokio::task::spawn_blocking(move || {
                    crate::instance_presentation::store_icon(&data, &bytes)
                })
                .await
                .ok()?
                .ok()
            };
            let (result, icon) = tokio::join!(install, icon);
            self.refresh_installed_mcjre();
            self.resource_downloads.write().retain(|task| task.id != id);
            progress.manually_drop();
            self.notify_download(match result {
                Ok(instance) => {
                    if let Some(icon) = icon {
                        self.set_instance_icon(
                            InstanceKey {
                                source,
                                id: instance.id.clone(),
                            },
                            Some(icon),
                        );
                    }
                    if paths_match(&root, &paths.game) {
                        self.installed.set(game::installed_versions(&root));
                    }
                    self.instance_library_revision += 1;
                    Notice::new("整合包安装完成", instance.name.unwrap_or(title), false)
                }
                Err(error) => Notice::new("整合包安装失败", format!("{title}\n{error:#}"), true),
            });
        });
    }

    pub fn resource_install_targets(self, kind: ResourceKind) -> Vec<ResourceInstallTarget> {
        if matches!(kind, ResourceKind::Game | ResourceKind::Modpack) {
            return Vec::new();
        }

        let Some(source) = self.preferences.read().library_source.clone() else {
            return Vec::new();
        };
        let Some(root) = self.library_path(&source) else {
            return Vec::new();
        };
        self.library_instances(&source)
            .into_iter()
            .filter_map(|instance| Self::resource_target(kind, &source, &root, instance))
            .collect()
    }

    pub fn install_resource(
        self,
        kind: ResourceKind,
        project: Project,
        release: Release,
        file: ResourceFile,
        instance: InstanceKey,
    ) {
        let destination = (|| -> Result<PathBuf> {
            ensure!(
                release.project_id.as_deref() == Some(project.id.as_str())
                    && release.files.contains(&file),
                "所选文件不属于此项目版本"
            );
            ensure!(
                self.preferences.peek().library_source.as_ref() == Some(&instance.source),
                "所选实例不在当前游戏目录"
            );
            let root = self
                .library_path(&instance.source)
                .context("找不到所选实例目录")?;
            let description = self.describe(&instance).context("找不到所选实例")?;
            let target = Self::resource_target(kind, &instance.source, &root, description)
                .context("找不到所选实例目录")?;
            ensure!(target.matches(kind, &release), "所选版本与此实例不兼容");

            let game_dir = &target.game_dir;
            ensure!(!self.local_resource_busy(game_dir), "正在更新此实例的资源");
            ensure!(
                !self.download.peek().as_ref().is_some_and(|task| {
                    self.game_install_directory(&task.source, &task.instance_id)
                        .is_some_and(|directory| paths_match(&directory, game_dir))
                }),
                "此实例正在安装或修复",
            );
            Ok(match kind {
                ResourceKind::Mod => game_dir.join("mods"),
                ResourceKind::ResourcePack => game_dir.join("resourcepacks"),
                ResourceKind::Shader => game_dir.join("shaderpacks"),
                ResourceKind::DataPack => game_dir.join(resources::DATA_PACK_DIRECTORY),
                ResourceKind::Game | ResourceKind::Modpack => {
                    anyhow::bail!("此资源类型无法安装到现有实例");
                }
            })
        })();
        match destination {
            Ok(directory) => self.start_resource_download(
                kind,
                project,
                file,
                instance,
                directory,
                release.version_number,
            ),
            Err(error) => self.notify("资源安装失败", format!("{error:#}"), true),
        }
    }

    fn resource_target(
        kind: ResourceKind,
        source: &LibrarySource,
        root: &Path,
        instance: game::Instance,
    ) -> Option<ResourceInstallTarget> {
        if kind == ResourceKind::Mod && !instance.loader.supports_mods() {
            return None;
        }
        let managed = Self::managed_instance_dir(source, root, &instance.id);
        let external = managed.is_none();
        let game_dir = managed.or_else(|| {
            (*source != LibrarySource::Portable)
                .then(|| game::external_game_dir(root, &instance.id))
        })?;
        let shader_loaders = if matches!(kind, ResourceKind::Shader | ResourceKind::ResourcePack) {
            game::shader_loaders(&game_dir, root, &instance.id, external)
        } else {
            Vec::new()
        };
        Some(ResourceInstallTarget {
            key: InstanceKey::new(source.clone(), instance.id.clone()),
            instance,
            game_dir,
            shader_loaders,
        })
    }

    fn start_resource_download(
        mut self,
        kind: ResourceKind,
        project: Project,
        file: ResourceFile,
        instance: InstanceKey,
        directory: PathBuf,
        version: String,
    ) {
        let data = self.paths.peek().data.clone();
        if let Err(error) = file.validated_url() {
            self.notify("资源下载失败", format!("{error:#}"), true);
            return;
        }
        let destination = directory.join(&file.filename);
        if self
            .resource_downloads
            .peek()
            .iter()
            .any(|task| same_resource_destination(&task.destination, &destination))
        {
            self.notify("此文件已在下载", &file.filename, false);
            return;
        }

        let id = NEXT_RESOURCE_DOWNLOAD_ID.fetch_add(1, Ordering::Relaxed);
        let indexed_project = crate::mod_index::ModIndex::supports(kind).then(|| {
            (
                file.sha1().to_owned(),
                project.title.clone(),
                project.cdn_icon_url(),
            )
        });
        let mut progress = Signal::new_in_scope(
            TransferProgress {
                total: file.size,
                ..TransferProgress::default()
            },
            self.resource_downloads.origin_scope(),
        );
        self.resource_downloads.write().push(ResourceDownload {
            id,
            kind,
            project,
            instance: Some(instance),
            destination,
            filename: file.filename.clone(),
            progress,
        });
        spawn_forever(async move {
            let report = move |done, total| {
                progress.set(TransferProgress {
                    stage: None,
                    done,
                    total,
                })
            };
            let transfer = resources::install(&directory, kind, &file, report);
            let result = if let Some((hash, name, icon_url)) = indexed_project {
                let icon = async { Ok(resources::fetch_project_icon(icon_url).await) };
                match tokio::try_join!(transfer, icon) {
                    Ok((path, icon)) => {
                        let _ = tokio::task::spawn_blocking(move || {
                            crate::mod_index::ModIndex::remember_installed(
                                &data,
                                kind,
                                &hash,
                                &name,
                                icon.as_deref(),
                                Some(&version),
                            );
                        })
                        .await;
                        Ok(path)
                    }
                    Err(error) => Err(error),
                }
            } else {
                transfer.await
            };
            self.resource_downloads.write().retain(|task| task.id != id);
            progress.manually_drop();
            if result.is_ok() {
                self.instance_resource_revision += 1;
            }
            let installation = kind != ResourceKind::DataPack;
            let (title, detail, error) = match result {
                Ok(path) => (
                    if installation {
                        "资源安装完成"
                    } else {
                        "资源下载完成"
                    },
                    path.display().to_string(),
                    false,
                ),
                Err(error) => (
                    if installation {
                        "资源安装失败"
                    } else {
                        "资源下载失败"
                    },
                    format!("{}\n{error:#}", file.filename),
                    true,
                ),
            };
            self.notify_download(Notice::new(title, detail, error));
        });
    }

    pub fn show_active_download(self) {
        let version = self.active_download_version.peek().clone();
        if let Some(version) = version {
            self.show_download(version);
        }
    }

    pub fn refresh_catalog(self) {
        if let Some(request) = self.begin_catalog_refresh() {
            spawn_forever(request);
        }
    }

    fn begin_catalog_refresh(mut self) -> Option<impl Future<Output = ()>> {
        if matches!(&*self.catalog.peek(), Catalog::Loading) {
            return None;
        }
        let source = self.preferences.peek().download_source;
        let request = self.catalog_request.peek().wrapping_add(1);
        self.catalog_request.set(request);
        self.catalog.set(Catalog::Loading);
        Some(async move {
            let result = game::fetch_versions(source).await;
            if *self.catalog_request.peek() != request {
                return;
            }
            let catalog = match result {
                Ok(catalog) => catalog,
                Err(error) => {
                    self.catalog.set(Catalog::Failed(format!("{error:#}")));
                    return;
                }
            };
            let featured: Vec<_> = ["release", "snapshot"]
                .into_iter()
                .filter_map(|kind| {
                    catalog
                        .downloadable
                        .iter()
                        .find(|version| version.matches_category(kind))
                })
                .map(|version| version.id.clone())
                .collect();
            self.catalog.set(Catalog::Ready(catalog));
            join_all(featured.iter().map(|id| loaders::preload_game(id))).await;
        })
    }

    pub fn library_path(self, source: &LibrarySource) -> Option<PathBuf> {
        source.path(&self.paths.read().game)
    }

    fn managed_instance_dir(source: &LibrarySource, root: &Path, id: &str) -> Option<PathBuf> {
        let directory = game::installed_instance_dir(root, id)?;
        (*source == LibrarySource::Portable || game::describe_external_instance(root, id).is_none())
            .then_some(directory)
    }

    pub fn instance_game_dir(self, key: &InstanceKey) -> Option<PathBuf> {
        let root = self.library_path(&key.source)?;
        Self::managed_instance_dir(&key.source, &root, &key.id).or_else(|| {
            (key.source != LibrarySource::Portable).then(|| game::external_game_dir(&root, &key.id))
        })
    }

    pub(crate) fn world_creation_client(self, key: &InstanceKey, version: &str) -> Option<PathBuf> {
        if let Some(version) = version.strip_prefix("1.") {
            let mut parts = version.split(['.', '-']);
            let minor = parts.next()?.parse::<u32>().ok()?;
            let patch = parts
                .next()
                .and_then(|part| part.parse::<u32>().ok())
                .unwrap_or(0);
            if (minor, patch) < (19, 3) {
                return None;
            }
        }
        self.instance_client_jar(key)
    }

    pub(crate) fn instance_client_jar(self, key: &InstanceKey) -> Option<PathBuf> {
        let root = self.library_path(&key.source)?;
        match Self::managed_instance_dir(&key.source, &root, &key.id) {
            Some(directory) => {
                let (_, jar) = game::instance_files(&directory)?;
                jar.is_file().then_some(jar)
            }
            None => game::external_client_jar(&root, &key.id),
        }
    }

    fn game_install_directory(self, source: &LibrarySource, id: &str) -> Option<PathBuf> {
        let root = self.library_path(source)?;
        Some(
            game::installed_instance_dir(&root, id)
                .unwrap_or_else(|| game::versions_dir(&root).join(id)),
        )
    }

    pub(crate) fn instance_session_state(self, key: &InstanceKey) -> Option<InstanceSessionState> {
        self.sessions.read().iter().find(|session| &session.key == key)
            .map(|session| session.state.clone())
    }

    pub(crate) fn instance_session_active(self, key: &InstanceKey) -> bool {
        let sessions = self.sessions.read();
        if sessions.is_empty() {
            return false;
        }
        let version_dir = self.game_install_directory(&key.source, &key.id);
        let game_dir = self.instance_game_dir(key);
        sessions.iter().any(|session| {
            &session.key == key
                || version_dir.as_ref().is_some_and(|path| paths_match(path, &session.version_dir))
                || game_dir.as_ref().is_some_and(|path| paths_match(path, &session.game_dir))
        })
    }

    pub(crate) fn game_install_session_active(self, source: &LibrarySource, id: &str) -> bool {
        let sessions = self.sessions.read();
        if sessions.is_empty() {
            return false;
        }
        self.game_install_directory(source, id).is_some_and(|path| {
            sessions.iter().any(|session| {
                paths_match(&path, &session.version_dir) || paths_match(&path, &session.game_dir)
            })
        })
    }

    pub(crate) fn launch_blocked(self, key: &InstanceKey) -> bool {
        self.instance_mutation_busy(key)
    }

    pub(crate) fn instance_mutation_busy(self, key: &InstanceKey) -> bool {
        self.instance_session_active(key)
            || self.game_install_directory(&key.source, &key.id)
                .is_some_and(|directory| self.instance_files_busy(&directory))
            || self.instance_game_dir(key)
                .is_some_and(|directory| self.instance_files_busy(&directory))
    }

    pub(crate) fn instance_files_busy(self, directory: &Path) -> bool {
        self.local_resource_busy(directory)
            || self.download.read().as_ref().is_some_and(|task| {
                self.game_install_directory(&task.source, &task.instance_id)
                    .is_some_and(|path| paths_match(&path, directory))
            })
            || self.resource_downloads.read().iter().any(|task| task.installs_to(directory))
    }

    pub(crate) fn local_resource_busy(self, directory: &Path) -> bool {
        self.local_resource_writes.read().iter().any(|path| paths_match(path, directory))
            || self.sessions.read().iter().any(|session| session.java.is_none() && paths_match(&session.game_dir, directory))
    }

    pub(crate) fn begin_resource_write(mut self, directory: PathBuf) -> bool {
        if self.local_resource_busy(&directory) {
            return false;
        }
        self.local_resource_writes.write().push(directory);
        true
    }

    pub(crate) fn end_resource_write(mut self, directory: &Path) {
        self.local_resource_writes.write().retain(|path| path != directory);
    }

    pub fn has_managed_instance(self, source: &LibrarySource, id: &str) -> bool {
        self.library_path(source)
            .is_some_and(|root| Self::managed_instance_dir(source, &root, id).is_some())
    }

    pub fn has_matching_managed_install(
        self,
        source: &LibrarySource,
        id: &str,
        requested: &game::Instance,
    ) -> bool {
        let _revision = self.instance_library_revision.read();
        self.has_managed_instance(source, id)
            && self
                .describe(&InstanceKey {
                    source: source.clone(),
                    id: id.to_owned(),
                })
                .is_some_and(|installed| installed.matches_install(requested))
    }

    pub fn library_instances(self, source: &LibrarySource) -> Vec<game::Instance> {
        if *source == LibrarySource::Portable {
            let paths = self.paths.read();
            return self
                .installed
                .read()
                .iter()
                .filter_map(|id| game::describe_instance(&paths.game, id))
                .collect();
        }
        let Some(root) = self.library_path(source) else {
            return Vec::new();
        };
        let _result = self.download_result.read();
        let _revision = self.instance_library_revision.read();
        let mut instances = game::external_instances(&root);
        let external_ids: HashSet<_> = instances
            .iter()
            .map(|instance| instance.id.to_ascii_lowercase())
            .collect();
        instances.extend(
            game::installed_versions(&root)
                .into_iter()
                .filter(|id| !external_ids.contains(&id.to_ascii_lowercase()))
                .filter_map(|id| game::describe_instance(&root, &id)),
        );
        game::sort_instances(&mut instances);
        instances
    }

    pub fn selected_instance(self) -> Option<InstanceKey> {
        self.preferences.read().selected_instance()
    }

    pub fn use_library_source(self, source: LibrarySource) -> bool {
        let mut preferences = self.preferences.peek().clone();
        if preferences.library_source.as_ref() == Some(&source) {
            return true;
        }
        if !preferences.library_sources.contains(&source) {
            return false;
        }
        preferences.library_source = Some(source);
        self.save(preferences, false)
    }

    pub fn update_library_path(self, original: Option<&LibrarySource>, path: PathBuf) -> bool {
        self.save_library_entry(original, Some(path), None)
    }

    pub fn rename_library_source(self, source: &LibrarySource, name: &str) -> bool {
        self.save_library_entry(Some(source), None, Some(name))
    }

    fn library_source_for_path(
        self,
        preferences: &Preferences,
        path: PathBuf,
    ) -> Option<LibrarySource> {
        if !path.is_absolute() || !path.is_dir() {
            self.notify(
                "无法使用该路径",
                "请选择一个存在的文件夹或输入完整路径。",
                true,
            );
            return None;
        }
        let paths = self.paths.peek();
        let same_path = |source: &LibrarySource| {
            source
                .path(&paths.game)
                .is_some_and(|value| paths_match(&value, &path))
        };
        Some(if same_path(&LibrarySource::Portable) {
            LibrarySource::Portable
        } else if same_path(&LibrarySource::Official) {
            LibrarySource::Official
        } else if let Some(existing) = preferences
            .library_sources
            .iter()
            .find(|entry| same_path(entry))
        {
            existing.clone()
        } else {
            LibrarySource::Folder(path)
        })
    }

    fn save_library_entry(
        self,
        original: Option<&LibrarySource>,
        changed_path: Option<PathBuf>,
        name: Option<&str>,
    ) -> bool {
        let mut preferences = self.preferences.peek().clone();
        let update_path = changed_path.is_some();
        let source = match changed_path {
            Some(path) => self.library_source_for_path(&preferences, path),
            None => original.cloned(),
        };
        let Some(source) = source else { return false };
        if let Some(original) = original {
            let Some(index) = preferences
                .library_sources
                .iter()
                .position(|entry| entry == original)
            else {
                return false;
            };
            if original != &source {
                if preferences.library_sources.contains(&source) {
                    self.notify("路径已存在", "请从下拉列表中选择该目录。", true);
                    return false;
                }
                preferences.library_sources[index] = source.clone();
                if let Some(entry) = preferences
                    .library_source_names
                    .iter_mut()
                    .find(|entry| &entry.source == original)
                {
                    entry.source = source.clone();
                }
            }
            if preferences.library_source.as_ref() == Some(original) {
                preferences.library_source = Some(source.clone());
            }
        } else {
            if !preferences.library_sources.contains(&source) {
                preferences.library_sources.push(source.clone());
            }
            preferences.library_source = Some(source.clone());
        }
        if update_path && source != LibrarySource::Portable
            && let Some(root) = source.path(&self.paths.peek().game)
        {
            if let Err(error) = startup::migrate_library_instances(&root) {
                self.notify("迁移旧实例名称失败", format!("{error:#}"), true);
            }
            preferences.migrate_instance_ids(&self.paths.peek());
        }
        if let Some(name) = name.map(str::trim) {
            preferences
                .library_source_names
                .retain(|entry| entry.source != source);
            if !name.is_empty() {
                preferences.library_source_names.push(LibrarySourceName {
                    source,
                    name: name.to_owned(),
                });
            }
        }
        self.save(preferences, false)
    }

    pub fn remove_library_source(self, source: &LibrarySource) -> bool {
        let mut preferences = self.preferences.peek().clone();
        preferences.library_sources.retain(|entry| entry != source);
        preferences
            .library_source_names
            .retain(|entry| &entry.source != source);
        if preferences.library_source.as_ref() == Some(source) {
            preferences.library_source = preferences.library_sources.first().cloned();
        }
        self.save(preferences, false)
    }

    pub fn describe(self, key: &InstanceKey) -> Option<game::Instance> {
        let path = self.library_path(&key.source)?;
        if key.source != LibrarySource::Portable
            && let Some(instance) = game::describe_external_instance(&path, &key.id)
        {
            return Some(instance);
        }
        game::describe_instance(&path, &key.id)
    }

    pub fn quick_play(self) -> Option<(InstanceKey, game::Instance)> {
        let preferences = self.preferences.read();
        let home_override = self.home_override.read();
        let last_played = self.last_played.read();
        [
            home_override.clone(),
            last_played.clone(),
            preferences.selected_instance(),
        ]
        .into_iter()
        .flatten()
        .filter(|key| preferences.library_sources.contains(&key.source))
        .find_map(|key| self.describe(&key).map(|instance| (key, instance)))
        .or_else(|| {
            let source = preferences.library_source.as_ref()?;
            let instance = self.library_instances(source).into_iter().next()?;
            Some((
                InstanceKey::new(source.clone(), instance.id.clone()),
                instance,
            ))
        })
    }

    pub fn select(mut self, instance: InstanceKey) {
        let mut preferences = self.preferences.peek().clone();
        preferences.selected_version = instance.id.clone();
        preferences.selected_source = instance.source.clone();
        if self.save(preferences, false) {
            self.home_override.set(Some(instance));
        }
    }

    pub fn save_instance_preferences(
        self,
        key: InstanceKey,
        java: Option<String>,
        memory: InstanceMemory,
    ) {
        self.update_instance_preferences(key, true, |options| {
            options.java = java;
            options.memory = memory;
        });
    }

    pub(crate) fn set_instance_icon(self, key: InstanceKey, default_icon: Option<String>) -> bool {
        self.update_instance_preferences(key, false, |options| {
            options.default_icon = default_icon;
        })
    }

    pub(crate) fn toggle_instance_favorite(self, key: InstanceKey) {
        self.update_instance_preferences(key, false, |options| {
            options.favorite = !options.favorite;
        });
    }

    pub(crate) fn set_instance_custom_icon(self, key: InstanceKey, source: Option<PathBuf>) {
        let Some(source) = source else {
            self.update_instance_preferences(key, true, |options| options.custom_icon = None);
            return;
        };
        let data = self.paths.peek().data.clone();
        spawn_forever(async move {
            let icon = tokio::task::spawn_blocking(move || {
                crate::instance_presentation::import_icon(&data, &source)
            })
            .await
            .context("读取实例图标的任务中断")
            .and_then(|result| result);
            match icon {
                Ok(icon) if self.describe(&key).is_some() => {
                    self.update_instance_preferences(key, true, |options| {
                        options.custom_icon = Some(icon);
                    });
                }
                Ok(_) => {}
                Err(error) => self.notify("无法设置实例图标", format!("{error:#}"), true),
            }
        });
    }

    fn update_instance_preferences(
        self,
        key: InstanceKey,
        show_notice: bool,
        update: impl FnOnce(&mut InstancePreferences),
    ) -> bool {
        let mut preferences = self.preferences.peek().clone();
        let current = preferences.instance_preferences(&key);
        let mut options = current.clone();
        update(&mut options);
        if options == current {
            return true;
        }
        preferences
            .instance_preferences
            .retain(|(entry, _)| entry != &key);
        if options != InstancePreferences::default() {
            preferences.instance_preferences.push((key, options));
        }
        self.save(preferences, show_notice)
    }

    pub(crate) fn rename_instance(self, key: InstanceKey, name: String) -> bool {
        let name = name.trim().to_owned();
        if let Err(error) = game::validate_instance_name(&name) {
            self.notify("实例名称无效", format!("{error:#}"), true);
            return false;
        }
        if key.id == name {
            return true;
        }
        let Some(root) = key.source.path(&self.paths.peek().game) else {
            self.notify("无法重命名实例", "找不到游戏目录。", true);
            return false;
        };
        let managed = Self::managed_instance_dir(&key.source, &root, &key.id);
        let instance = if managed.is_some() {
            game::describe_instance(&root, &key.id)
        } else {
            game::describe_external_instance(&root, &key.id)
        };
        let Some(instance) = instance else {
            self.notify("无法重命名实例", "找不到游戏实例。", true);
            return false;
        };
        let is_managed = managed.is_some();
        let directory = managed.unwrap_or_else(|| game::external_game_dir(&root, &key.id));
        let next = InstanceKey::new(key.source.clone(), name.clone());
        let next_directory = game::versions_dir(&root).join(&name);
        if self.instance_mutation_busy(&key) || self.instance_files_busy(&next_directory)
            || !self.begin_resource_write(directory.clone())
        {
            self.notify(
                "暂时无法重命名实例",
                "请等待游戏或实例资源操作结束后重试。",
                false,
            );
            return false;
        }

        let reserve_destination = !paths_match(&directory, &next_directory);
        if reserve_destination && !self.begin_resource_write(next_directory.clone()) {
            self.end_resource_write(&directory);
            return false;
        }
        spawn_forever(async move {
            let result = tokio::task::spawn_blocking(move || {
                instance_rename::rename(&root, instance, &name, is_managed)
            })
            .await
            .context("实例重命名任务中断")
            .and_then(|result| result);
            match result {
                Ok(renamed) => self.finish_instance_rename(&key, &next, &renamed),
                Err(error) => self.notify("无法重命名实例", format!("{error:#}"), true),
            }
            self.end_resource_write(&directory);
            if reserve_destination {
                self.end_resource_write(&next_directory);
            }
        });
        true
    }

    fn finish_instance_rename(
        mut self,
        previous: &InstanceKey,
        current: &InstanceKey,
        renamed: &instance_rename::RenamedInstance,
    ) {
        let mut preferences = self.preferences.peek().clone();
        let was_old = |key: &InstanceKey| {
            key.source == previous.source
                && (key == previous
                    || renamed
                        .previous_directory
                        .file_name()
                        .is_some_and(|name| name == key.id.as_str()))
        };
        if let Some((_, options)) = preferences
            .instance_preferences
            .iter()
            .find(|(key, _)| was_old(key))
        {
            let options = options.clone();
            preferences
                .instance_preferences
                .retain(|(key, _)| key != current && !was_old(key));
            preferences
                .instance_preferences
                .push((current.clone(), options));
        }
        preferences.map_instance_ids(|source, id| {
            was_old(&InstanceKey::new(source.clone(), id.to_owned())).then(|| current.id.clone())
        });
        let updated = preferences != *self.preferences.peek();
        if updated && !self.save(preferences.clone(), false) {
            self.preferences.set(preferences);
            self.notify("实例已重命名，但设置保存失败", current.id.clone(), true);
        } else {
            self.notify("实例已重命名", current.id.clone(), false);
        }

        for mut signal in [self.home_override, self.last_played, self.instance_detail] {
            let replace = signal.peek().as_ref().is_some_and(was_old);
            if replace {
                signal.set(Some(current.clone()));
            }
        }
        let focus = self.instance_settings_focus.peek().clone();
        if let Some((key, section)) = focus
            && was_old(&key)
        {
            self.instance_settings_focus
                .set(Some((current.clone(), section)));
        }
        {
            let mut navigation = self.navigation_history.write();
            let NavigationHistory { back, forward } = &mut *navigation;
            for entry in back.iter_mut().chain(forward) {
                entry.rename_instance(previous, current);
            }
        }
        if let Some(parent) = self.resource_parent.write().as_mut() {
            Rc::make_mut(parent).rename_instance(previous, current);
        }
        let update_log = |path: &Path| {
            path.strip_prefix(&renamed.previous_directory)
                .ok()
                .map(|suffix| renamed.directory.join(suffix))
        };
        if let Some(failure) = self.launch_failure.write().as_mut()
            && was_old(&failure.instance)
        {
            failure.instance = current.clone();
            if let Some(path) = failure.log.as_deref().and_then(update_log) {
                failure.log = Some(path);
            }
            failure.checked_plan = None;
            failure.repair = None;
        }
        let last_log = self.last_log.peek().as_deref().and_then(update_log);
        if let Some(path) = last_log {
            self.last_log.set(Some(path));
        }
        if current.source == LibrarySource::Portable {
            self.installed
                .set(game::installed_versions(&self.paths.peek().game));
        }
        self.instance_library_revision += 1;
        self.instance_resource_revision += 1;
    }

    pub(crate) fn remove_instance(self, key: InstanceKey) -> bool {
        let result = (|| {
            let root = self.library_path(&key.source).context("找不到游戏目录")?;
            let directory = Self::managed_instance_dir(&key.source, &root, &key.id)
                .or_else(|| {
                    game::describe_external_instance(&root, &key.id)
                        .map(|_| game::versions_dir(&root).join(&key.id))
                })
                .context("找不到游戏实例目录")?;
            ensure!(
                !self.instance_mutation_busy(&key),
                "请等待游戏、安装或实例资源操作结束后重试。"
            );
            Ok::<_, anyhow::Error>(directory)
        })();
        let directory = match result {
            Ok(directory) => directory,
            Err(error) => {
                self.notify("无法移除实例", format!("{error:#}"), true);
                return false;
            }
        };
        if !self.begin_resource_write(directory.clone()) {
            return false;
        }
        spawn_forever(async move {
            let target = directory.clone();
            let result = tokio::task::spawn_blocking(move || {
                let parent = target.parent().context("实例目录位置无效")?;
                for path in [parent, target.as_path()] {
                    let metadata = fs::symlink_metadata(path).context("无法读取实例目录")?;
                    ensure!(
                        metadata.is_dir() && !startup::is_redirected(&metadata),
                        "无法将重定向的实例目录放入回收站"
                    );
                }
                crate::recycle_bin::recycle_directory(&target)
            })
            .await
            .context("实例移除任务中断")
            .and_then(|result| result);
            match result {
                Ok(()) => self.finish_instance_removal(&key),
                Err(error) => self.notify("无法移除实例", format!("{error:#}"), true),
            }
            self.end_resource_write(&directory);
        });
        true
    }

    fn finish_instance_removal(mut self, key: &InstanceKey) {
        let mut preferences = self.preferences.peek().clone();
        preferences.instance_preferences.retain_mut(|(entry, options)| {
            if entry != key || !options.favorite {
                return true;
            }
            options.favorite = false;
            *options != InstancePreferences::default()
        });
        if preferences.selected_instance().as_ref() == Some(key) {
            preferences.selected_version.clear();
        }
        if preferences.last_launched_source == key.source
            && preferences.last_launched_version.as_deref() == Some(key.id.as_str())
        {
            preferences.last_launched_version = None;
        }
        let changed = preferences != *self.preferences.peek();
        if changed && !self.save(preferences.clone(), false) {
            self.preferences.set(preferences);
            self.notify("实例已放入系统回收站，但设置保存失败", key.id.clone(), true);
        } else {
            self.notify("实例已放入系统回收站", key.id.clone(), false);
        }

        for mut signal in [self.home_override, self.last_played] {
            if signal.peek().as_ref() == Some(key) {
                signal.set(None);
            }
        }
        if self.instance_detail.peek().as_ref() == Some(key) {
            self.instance_detail.set(None);
            self.instance_settings_focus.set(None);
            self.shader_page.set(None);
        }
        {
            let mut navigation = self.navigation_history.write();
            let NavigationHistory { back, forward } = &mut *navigation;
            for entry in back.iter_mut().chain(forward) {
                entry.remove_instance(key);
            }
        }
        if let Some(parent) = self.resource_parent.write().as_mut() {
            Rc::make_mut(parent).remove_instance(key);
        }
        if self
            .launch_failure
            .peek()
            .as_ref()
            .is_some_and(|failure| &failure.instance == key)
        {
            self.launch_failure.set(None);
        }
        if key.source == LibrarySource::Portable {
            self.installed
                .set(game::installed_versions(&self.paths.peek().game));
        }
        self.instance_library_revision += 1;
        self.instance_resource_revision += 1;
    }

    pub fn find_java(mut self, configured: String) {
        if self.java_scan.peek().pending {
            return;
        }
        self.java_scan.write().pending = true;
        let paths = self.paths.peek().clone();
        let root = paths.game;
        let mut roots = vec![root.clone(), paths.data];
        roots.extend(game::official_dir());
        roots.extend(
            self.preferences
                .peek()
                .library_sources
                .iter()
                .filter_map(|source| source.path(&root)),
        );
        let imported = self.imported_java.peek().clone();
        spawn_forever(async move {
            let installations = java_discovery::find_java(roots, configured, imported).await;
            self.java_scan.set(JavaScan {
                pending: false,
                installations: Some(installations),
            });
        });
    }

    pub async fn import_java(mut self, start_path: String) -> Option<String> {
        if self.java_scan.peek().pending {
            return None;
        }
        let window = dioxus::desktop::window().window.clone();
        let mut dialog = rfd::AsyncFileDialog::new()
            .set_parent(&*window)
            .set_title("选择 Java 可执行文件")
            .add_filter("Java 可执行文件", &["exe"]);
        let start = Path::new(start_path.trim().trim_matches('"'));
        let directory = if start.is_dir() {
            Some(start)
        } else {
            start.parent()
        };
        if let Some(directory) = directory.filter(|path| path.is_absolute() && path.is_dir()) {
            dialog = dialog.set_directory(directory);
        }

        self.java_scan.write().pending = true;
        let (send, receive) = tokio::sync::oneshot::channel();
        spawn_forever(async move {
            let picked = dialog.pick_file().await;
            window.set_focus();
            let installation = match picked {
                Some(file) => match java_discovery::inspect_import(file.path()).await {
                    Some(installation) => Some(installation),
                    None => {
                        self.notify(
                            "无法导入 Java",
                            "请选择可运行的 64 位 java.exe 或 javaw.exe。",
                            true,
                        );
                        None
                    }
                },
                None => None,
            };
            let selected = installation
                .as_ref()
                .map(|java| java.executable.to_string_lossy().into_owned());
            let mut scan = self.java_scan.write();
            if let Some(installation) = installation {
                let executable = installation.executable.as_os_str();
                let mut paths = self.imported_java.write();
                if !paths
                    .iter()
                    .any(|path| path.as_os_str().eq_ignore_ascii_case(executable))
                {
                    paths.push(installation.executable.clone());
                }
                let installations = scan.installations.get_or_insert_with(Vec::new);
                if let Some(entry) = installations.iter_mut().find(|entry| {
                    entry
                        .executable
                        .as_os_str()
                        .eq_ignore_ascii_case(executable)
                }) {
                    *entry = installation;
                } else {
                    installations.push(installation);
                }
                java_discovery::sort_installations(installations);
            }
            scan.pending = false;
            drop(scan);
            let _ = send.send(selected);
        });
        receive.await.ok().flatten()
    }

    pub fn save(mut self, preferences: Preferences, show_notice: bool) -> bool {
        match preferences.save(&self.paths.peek()) {
            Ok(()) => {
                let source_changed =
                    self.preferences.peek().download_source != preferences.download_source;
                self.preferences.set(preferences);
                if source_changed {
                    self.catalog.set(Catalog::Idle);
                    self.refresh_catalog();
                }
                if show_notice {
                    self.notify("设置已保存", "", false);
                }
                true
            }
            Err(error) => {
                self.notify("保存设置失败", format!("{error:#}"), true);
                false
            }
        }
    }

    pub fn set_theme_color(self, color: Option<String>) {
        let mut preferences = self.preferences.peek().clone();
        let selected = match color {
            Some(color) => match personalization::theme_color(&color) {
                Some(color) => (color != personalization::DEFAULT_THEME).then_some(color),
                None => {
                    self.notify("主题色无效", "请选择有效的颜色。", true);
                    return;
                }
            },
            None => None,
        };
        if selected != preferences.theme_color {
            preferences.theme_color = selected;
            self.save(preferences, false);
        }
    }

    pub fn install_converter(mut self, source: PathBuf) {
        self.converter_request.set(None);
        let data = self.paths.peek().data.clone();
        self.background_status.set(Some("正在下载并校验转码组件…"));
        spawn_forever(async move {
            let result = ffmpeg::download(&data).await;
            self.background_status.set(None);
            match result {
                Ok(()) => self.set_custom_background(
                    BackgroundSlot::Classic,
                    Some((BackgroundKind::Video, source)),
                ),
                Err(error) => self.notify("下载转码组件失败", format!("{error:#}"), true),
            }
        });
    }

    pub fn set_custom_background(
        mut self,
        slot: BackgroundSlot,
        source: Option<(BackgroundKind, PathBuf)>,
    ) {
        if self.background_status.peek().is_some() || self.converter_request.peek().is_some() {
            return;
        }
        let data = self.paths.peek().data.clone();
        self.background_status.set(Some(match source.as_ref().map(|s| s.0) {
            Some(BackgroundKind::Image) => "正在读取图片…",
            Some(BackgroundKind::Video) => "正在处理视频…",
            Some(BackgroundKind::Web) => "正在读取网页…",
            None => "正在移除背景…",
        }));
        spawn_forever(async move {
            let prepare = match source.clone() {
                Some((kind, source)) => {
                    let data = data.clone();
                    tokio::task::spawn_blocking(move || {
                        personalization::import_background(&data, slot, kind, &source)
                    })
                    .await
                    .context("导入背景的任务中断")
                    .and_then(|result| result.map(Some))
                }
                None => Ok(None),
            };
            match prepare {
                Ok(background) => self.apply_background(slot, background).await,
                Err(error) if error.is::<ffmpeg::DownloadRequired>() => {
                    if let Some((BackgroundKind::Video, source)) = source {
                        self.converter_request.set(Some(source));
                    }
                }
                Err(error) => self.notify("更改背景失败", format!("{error:#}"), true),
            }
            self.background_status.set(None);
        });
    }

    async fn apply_background(
        mut self,
        slot: BackgroundSlot,
        background: Option<(String, Background)>,
    ) {
        let (name, media) = background.unzip();
        // Check the first decoded frame before retiring a user's working background.
        let playable = if let Some(video) = media.as_ref().filter(|b| b.kind == BackgroundKind::Video)
        {
            let check = document::eval(include_str!("../assets/check-video.js"));
            check.send(&video.url.as_ref()).is_ok() && check.join::<bool>().await.unwrap_or(false)
        } else {
            true
        };
        let mut preferences = self.preferences.peek().clone();
        let previous = preferences.replace_background(slot, name.clone());
        let unused = if playable && self.save(preferences, false) {
            self.backgrounds.write().set(slot, media);
            previous
        } else {
            if !playable {
                self.notify("无法播放视频", "未能解码视频，已保留原背景。", true);
            }
            let current = self.preferences.peek();
            name.filter(|n| {
                current.background_image.as_ref() != Some(n)
                    && current.winui_background_image.as_ref() != Some(n)
            })
        };
        if let Some(unused) = unused {
            let data = self.paths.peek().data.clone();
            let _ = tokio::task::spawn_blocking(move || personalization::remove_background(&data, &unused)).await;
        }
    }

    pub fn install(
        self,
        version: game::Version,
        loader: LoaderKind,
        loader_version: Option<String>,
        fabric_api: game::FabricApiChoice,
        instance_id: String,
    ) {
        if self.download.peek().is_some() {
            return;
        }
        let Some(source) = self.preferences.peek().library_source.clone() else {
            self.notify("无法安装游戏", "请先在游戏实例中选择一个游戏目录。", true);
            return;
        };
        if let Err(error) = game::validate_instance_name(&instance_id) {
            self.notify("无法安装游戏", error.to_string(), true);
            return;
        }
        self.start_game_install(
            Download {
                source,
                version: version.id.clone(),
                instance_id,
                loader,
                loader_version,
                fabric_api,
            },
            Some(version),
        );
    }

    fn start_game_install(mut self, download: Download, version: Option<game::Version>) {
        let Download {
            source,
            version: id,
            instance_id,
            loader,
            loader_version,
            fabric_api,
        } = download.clone();
        if self.game_install_session_active(&source, &instance_id) {
            self.notify("实例正在运行", "退出此实例后可重新安装或修复。", false);
            return;
        }
        let paths = self.paths.peek().clone();
        let Some(root) = source.path(&paths.game) else {
            self.notify("无法安装游戏", "找不到所选的游戏目录。", true);
            return;
        };
        if self
            .game_install_directory(&source, &instance_id)
            .is_some_and(|path| self.instance_files_busy(&path))
        {
            self.notify("实例正在下载资源", "资源下载完成后可修复此实例。", false);
            return;
        }
        let options = self.preferences.peek().launch_options(&self.paths.peek());
        self.active_download_version.set(version.clone());
        self.download_result.set(None);
        self.download_progress.set(INITIAL_DOWNLOAD_PROGRESS);
        self.download.set(Some(download));
        spawn_forever(async move {
            let mut progress_signal = self.download_progress;
            let result = async {
                let version = match version {
                    Some(version) => version,
                    None => {
                        let version = game::fetch_versions(options.download_source)
                            .await?
                            .downloadable
                            .into_iter()
                            .find(|version| version.id == id)
                            .with_context(|| format!("版本清单中找不到 Minecraft {id}"))?;
                        self.active_download_version.set(Some(version.clone()));
                        version
                    }
                };
                game::install_instance(
                    &root,
                    &paths.cache,
                    &version,
                    loader,
                    loader_version.as_deref(),
                    &instance_id,
                    &fabric_api,
                    &options,
                    move |progress| progress_signal.set(progress),
                )
                .await
            }
            .await;

            self.download.set(None);
            self.refresh_installed_mcjre();
            if source == LibrarySource::Portable {
                self.installed.set(game::installed_versions(&root));
            }
            let error = result.err().map(|error| format!("{error:#}"));
            self.download_result.set(Some(InstallResult {
                source: source.clone(),
                version: id.clone(),
                instance_id,
                loader,
                loader_version,
                fabric_api,
                error: error.clone(),
            }));
            let is_detail = self
                .download_detail
                .peek()
                .as_ref()
                .is_some_and(|item| item.id == id)
                && self.preferences.peek().library_source.as_ref() == Some(&source);
            if !is_detail {
                self.notify_download(match error {
                    Some(detail) => Notice::new("安装或修复失败", detail, true),
                    None => Notice::new(
                        "游戏文件已就绪",
                        format!("Minecraft {id} · {}", loader.label()),
                        false,
                    ),
                });
            }
        });
    }

    fn repair_failed_instance(self, key: InstanceKey) {
        if self.download.peek().is_some() || self.instance_session_active(&key) {
            self.notify(
                "暂时无法修复实例",
                "请等待当前的游戏或安装任务结束。",
                false,
            );
            return;
        }
        if !self.has_managed_instance(&key.source, &key.id) {
            self.notify("找不到要修复的实例", "请在实例库中检查实例所在目录。", true);
            return;
        }
        let Some(instance) = self.describe(&key) else {
            self.notify("无法识别实例版本", "请在下载中心选择对应的游戏版本。", true);
            return;
        };
        let version = match &*self.catalog.peek() {
            Catalog::Ready(catalog) => catalog
                .downloadable
                .iter()
                .find(|version| version.id == instance.game_version)
                .cloned(),
            _ => None,
        };
        self.start_game_install(
            Download {
                source: key.source,
                instance_id: key.id,
                version: instance.game_version,
                loader: instance.loader,
                loader_version: instance.loader_version,
                fabric_api: game::FabricApiChoice::Skip,
            },
            version,
        );
    }

    pub fn launch(mut self, instance: InstanceKey) {
        if self.launch_blocked(&instance) {
            return;
        }
        let Some(account) = self.active_account() else {
            self.show_launch_failure(
                instance,
                "请先登录 Minecraft 正版账号或选择离线账号",
                "",
                None,
            );
            return;
        };
        let paths = self.paths.peek().clone();
        let Some(game_root) = instance
            .source
            .path(&paths.game)
            .filter(|path| path.is_dir())
        else {
            self.show_launch_failure(instance, "无法找到游戏目录", "", None);
            return;
        };
        let preferences = self.preferences.peek().clone();
        let overrides = preferences.instance_preferences(&instance);
        let automatic_memory = match overrides.memory {
            InstanceMemory::Inherit => preferences.automatic_memory,
            InstanceMemory::Automatic => true,
            InstanceMemory::Manual(_) => false,
        };
        let description = self.describe(&instance);
        let modded = description.as_ref().is_some_and(|game| game.loader != LoaderKind::Vanilla);
        let game_version = description.as_ref().map(|game| game.game_version.clone())
            .unwrap_or_else(|| instance.id.clone());
        let managed_dir = Self::managed_instance_dir(&instance.source, &game_root, &instance.id);
        let managed = instance.source == LibrarySource::Portable || managed_dir.is_some();
        let game_dir = managed_dir.unwrap_or_else(|| game::external_game_dir(&game_root, &instance.id));
        let version_dir = self.game_install_directory(&instance.source, &instance.id)
            .unwrap_or_else(|| game::versions_dir(&game_root).join(&instance.id));
        let mut options = preferences.launch_options(&paths);
        if let Some(java) = overrides.java {
            options.java_path = java;
        }
        if let InstanceMemory::Manual(memory_mb) = overrides.memory {
            options.memory_mb = memory_mb.clamp(1024, 32768);
        } else if automatic_memory {
            options.memory_mb = crate::memory::automatic_memory_mb(modded);
        }
        let name = description.and_then(|item| item.name)
            .unwrap_or_else(|| instance.id.clone());
        if self.launch_failure.peek().as_ref().is_some_and(|failure| failure.instance == instance) {
            self.launch_failure.set(None);
        }
        let (control, mut commands) = SessionControl::channel();
        self.sessions.write().push(InstanceSession {
            control,
            key: instance.clone(),
            name,
            username: account.name,
            memory_mb: options.memory_mb,
            game_dir,
            version_dir,
            java: None,
            state: InstanceSessionState::Starting(game::Progress {
                stage: "准备登录凭据",
                done: 0,
                total: 5,
            }),
        });
        spawn_forever(async move {
            let app = self;
            let report = |progress| app.set_instance_session_state(
                &instance, InstanceSessionState::Starting(progress),
            );
            let Some(result) = commands.prepare(async {
                let credentials = account
                    .id
                    .credentials(&paths.data)
                    .await
                    .context("获取游戏登录凭据失败")?;
                if let Some(session) = self.sessions.write().iter_mut().find(|session| session.key == instance) {
                    session.username.clone_from(&credentials.username);
                }
                if managed {
                    game::launch(&game_root, &instance.id, &options, &credentials, report).await
                } else {
                    game::launch_external(
                        &paths.game,
                        &game_root,
                        &instance.id,
                        &options,
                        &credentials,
                        report,
                    )
                    .await
                }
            }).await else {
                self.sessions.write().retain(|session| session.key != instance);
                self.refresh_installed_mcjre();
                return;
            };
            let failure = match result {
                Ok(mut game) => {
                    self.refresh_installed_mcjre();
                    if let Some(session) = self.sessions.write().iter_mut().find(|session| session.key == instance) {
                        session.game_dir.clone_from(&game.game_dir);
                        session.java = Some(game.java);
                    }
                    let log_path = game.log_path;
                    self.last_log.set(Some(log_path.clone()));
                    report(game::Progress { stage: "等待游戏初始化", done: 4, total: 5 });
                    if let Some(warning) = game.warning.take() {
                        self.notify("游戏启动提示", warning, true);
                    }
                    if self.home_override.peek().as_ref() == Some(&instance) {
                        self.home_override.set(None);
                    }
                    self.last_played.set(Some(instance.clone()));
                    let mut preferences = self.preferences.peek().clone();
                    preferences.last_launched_version = Some(instance.id.clone());
                    preferences.last_launched_source = instance.source.clone();
                    self.save(preferences, false);
                    let mut tracker = SessionTracker::new(log_path.clone(), game.game_dir.clone());
                    if let Some(pid) = game.child.id() {
                        tracker = tracker.with_process(pid, game_version);
                    }
                    let exit = commands.monitor(
                        game.child,
                        tracker,
                        |activity, frozen| app.set_instance_session_state(
                            &instance, InstanceSessionState::Running { activity, frozen },
                        ),
                        |title, error| app.notify(title, format!("{}：{error}", instance.id), true),
                    ).await;
                    self.sessions.write().retain(|session| session.key != instance);
                    let error = match exit {
                        Ok(None) => return,
                        Ok(Some(status)) if status.success() => return,
                        Ok(Some(status)) => status.to_string(),
                        Err(error) => error.to_string(),
                    };
                    let (game_dir, started_at, read_path) =
                        (game.game_dir, game.started_at, log_path.clone());
                    let output = tokio::task::spawn_blocking(move || {
                        crate::launch_logs::read(&read_path, &game_dir, started_at)
                    })
                    .await
                    .unwrap_or_default();
                    (error, output, Some(log_path))
                }
                Err(error) => {
                    self.sessions.write().retain(|session| session.key != instance);
                    (format!("{error:#}"), String::new(), None)
                }
            };
            let (error, output, log) = failure;
            self.show_launch_failure(instance, &error, &output, log);
        });
    }

    fn set_instance_session_state(mut self, key: &InstanceKey, state: InstanceSessionState) {
        let changed = self.sessions.peek().iter().any(|session| &session.key == key && session.state != state);
        if changed && let Some(session) = self.sessions.write().iter_mut().find(|session| &session.key == key) {
            session.state = state;
        }
    }

    fn show_launch_failure(
        mut self,
        instance: InstanceKey,
        error: &str,
        output: &str,
        log: Option<PathBuf>,
    ) {
        let mut diagnosis = launch_diagnostics::diagnose(error, output);
        match diagnosis.recovery {
            Recovery::Repair
                if self
                    .describe(&instance)
                    .is_some_and(|instance| instance.modpack_id.is_some()) =>
            {
                diagnosis.recovery = Recovery::Directory;
                diagnosis.steps = &["检查整合包实例目录内的游戏文件和日志。"];
            }
            Recovery::Repair if !self.has_managed_instance(&instance.source, &instance.id) => {
                diagnosis.recovery = Recovery::Directory;
                diagnosis.steps = if self.describe(&instance).is_some() {
                    &["在创建该实例的启动器里修复游戏文件，然后重新启动。"]
                } else {
                    &["检查实例是否仍在原目录。若实例已被移除，请在下载中心重新安装。"]
                };
            }
            Recovery::Log if log.is_none() => {
                diagnosis.recovery = Recovery::Retry;
                diagnosis.steps = &["重试启动。若问题持续，请检查此实例的 Java 和游戏文件。"];
            }
            _ => {}
        }
        static NEXT_FAILURE: AtomicU64 = AtomicU64::new(0);
        self.launch_failure.set(Some(LaunchFailure {
            id: NEXT_FAILURE.fetch_add(1, Ordering::Relaxed),
            instance,
            diagnosis,
            log,
            repair: None,
            checked_plan: None,
        }));
    }

    pub(crate) fn launch_failure_directory(self, instance: &InstanceKey) -> Option<PathBuf> {
        self.instance_game_dir(instance)
            .filter(|path| path.is_dir())
    }

    pub(crate) fn can_reinstall_launch_mods(self, failure: &LaunchFailure) -> bool {
        !failure.diagnosis.mod_repairs.is_empty()
            && self
                .describe(&failure.instance)
                .is_some_and(|instance| instance.loader == LoaderKind::Fabric)
    }

    pub(crate) fn check_launch_mod_dependencies(self) {
        let Some(failure) = self.launch_failure.peek().clone() else {
            return;
        };
        if matches!(
            failure.repair,
            Some(
                LaunchModRepair::Checking(_)
                    | LaunchModRepair::Applying(_)
                    | LaunchModRepair::Succeeded { .. }
            )
        ) || !self.can_reinstall_launch_mods(&failure)
        {
            return;
        }
        let Some((instance, directory)) = self.describe(&failure.instance).and_then(|instance| {
            self.launch_failure_directory(&failure.instance)
                .map(|directory| (instance, directory))
        }) else {
            self.set_launch_mod_repair(failure.id, LaunchModRepair::Failed("找不到此实例的游戏目录。".into()));
            return;
        };
        if self.instance_mutation_busy(&failure.instance) || !self.begin_resource_write(directory.clone()) {
            self.set_launch_mod_repair(failure.id, LaunchModRepair::Failed(
                "请等待游戏或实例资源操作结束后重试。".into(),
            ));
            return;
        }

        let cache = self.paths.peek().cache.clone();
        self.set_launch_mod_repair(failure.id, LaunchModRepair::Checking("正在读取模组依赖…".into()));
        spawn_forever(async move {
            let result = if let Some(plan) = failure.checked_plan
                && plan.still_current(&directory, &instance).await
            {
                Ok(plan)
            } else {
                mod_repair::plan(
                    &cache,
                    &directory,
                    &instance,
                    &failure.diagnosis.mod_repairs,
                    &failure.diagnosis.mod_repair_alternative,
                    |message| {
                        self.set_launch_mod_repair(failure.id, LaunchModRepair::Checking(message.to_owned()));
                    },
                )
                .await
            };
            self.end_resource_write(&directory);
            self.set_launch_mod_repair(failure.id, match result {
                Ok(plan) => LaunchModRepair::Ready(plan),
                Err(error) => LaunchModRepair::Failed(format!("{error:#}")),
            });
        });
    }

    pub(crate) fn apply_launch_mod_repair(mut self) {
        let Some(failure) = self.launch_failure.peek().clone() else {
            return;
        };
        let Some(LaunchModRepair::Ready(plan)) = failure.repair else {
            return;
        };
        let Some((instance, directory)) = self.describe(&failure.instance).and_then(|instance| {
            self.launch_failure_directory(&failure.instance)
                .map(|directory| (instance, directory))
        }) else {
            self.set_launch_mod_repair(failure.id, LaunchModRepair::Failed("找不到此实例的游戏目录。".into()));
            return;
        };
        if self.instance_mutation_busy(&failure.instance) || !self.begin_resource_write(directory.clone()) {
            self.notify(
                "暂时无法替换模组",
                "请等待游戏或实例资源操作结束后重试。",
                false,
            );
            return;
        }
        self.set_launch_mod_repair(failure.id, LaunchModRepair::Applying("正在下载兼容模组…".into()));
        spawn_forever(async move {
            let result = mod_repair::apply(plan, &directory, &instance, |message| {
                self.set_launch_mod_repair(failure.id, LaunchModRepair::Applying(message.to_owned()));
            })
            .await;
            self.end_resource_write(&directory);
            let status = match result {
                Ok(mods) => {
                    self.instance_resource_revision += 1;
                    LaunchModRepair::Succeeded {
                        changes: mods
                            .into_iter()
                            .map(|entry| {
                                format!(
                                    "{}  {} → {}",
                                    entry.id, entry.old_version, entry.new_version
                                )
                            })
                            .collect(),
                    }
                }
                Err(error) => LaunchModRepair::Failed(format!("{error:#}")),
            };
            self.set_launch_mod_repair(failure.id, status);
        });
    }

    pub(crate) fn close_launch_mod_repair(mut self) {
        if let Some(failure) = self.launch_failure.write().as_mut()
            && !matches!(
                failure.repair,
                Some(LaunchModRepair::Checking(_) | LaunchModRepair::Applying(_))
            )
        {
            failure.repair = None;
        }
    }

    pub(crate) fn open_launch_mod_trash(mut self, instance: InstanceKey) {
        self.launch_failure.set(None);
        self.show_instance(instance.clone());
        self.instance_settings_focus
            .set(Some((instance, LaunchSettingsSection::ModTrash)));
    }

    fn set_launch_mod_repair(mut self, id: u64, repair: LaunchModRepair) {
        if let Some(failure) = self.launch_failure.write().as_mut().filter(|failure| failure.id == id) {
            match &repair {
                LaunchModRepair::Ready(plan) => failure.checked_plan = Some(plan.clone()),
                LaunchModRepair::Failed(_) | LaunchModRepair::Succeeded { .. } => {
                    failure.checked_plan = None;
                }
                _ => {}
            }
            failure.repair = Some(repair);
        }
    }

    pub(crate) fn recover_launch_failure(mut self, recovery: Recovery, instance: InstanceKey) {
        self.launch_failure.set(None);
        match recovery {
            Recovery::Retry => self.launch(instance),
            Recovery::Java | Recovery::Memory | Recovery::Mods => {
                self.show_instance(instance.clone());
                let section = if recovery == Recovery::Mods {
                    LaunchSettingsSection::Mods
                } else {
                    LaunchSettingsSection::Basics
                };
                self.instance_settings_focus.set(Some((instance, section)));
            }
            Recovery::Repair => self.repair_failed_instance(instance),
            Recovery::Account => self.navigate(Page::Accounts),
            Recovery::Directory => match self.launch_failure_directory(&instance) {
                Some(path) => self.open_path(path, false),
                None => self.navigate(Page::Library),
            },
            Recovery::Log => self.show_more(MorePage::Tools),
        }
    }

    pub fn accounts(self) -> Vec<AccountEntry> {
        let microsoft = self.microsoft_account.read();
        let preferences = self.preferences.read();
        let mut accounts = Vec::with_capacity(preferences.offline_accounts.len() + 1);
        if let Some(account) = microsoft.as_ref() {
            accounts.push(AccountEntry {
                id: AccountId::Microsoft,
                name: account.name.clone(),
            });
        }
        accounts.extend(
            preferences
                .offline_accounts
                .iter()
                .map(|name| AccountEntry {
                    id: AccountId::Offline(name.clone()),
                    name: name.clone(),
                }),
        );
        accounts
    }

    pub fn active_account(self) -> Option<AccountEntry> {
        let mut accounts = self.accounts().into_iter();
        let preferences = self.preferences.read();
        let first = accounts.next()?;
        if Some(&first.id) == preferences.selected_account.as_ref() {
            return Some(first);
        }
        accounts
            .find(|account| Some(&account.id) == preferences.selected_account.as_ref())
            .or(Some(first))
    }

    pub fn select_account(mut self, id: AccountId) {
        let mut preferences = self.preferences.peek().clone();
        if preferences.selected_account.as_ref() == Some(&id) {
            self.account_open.set(false);
            return;
        }
        preferences.selected_account = Some(id);
        if self.save(preferences, false) {
            self.account_open.set(false);
        }
    }

    pub fn add_offline(self, name: &str) -> std::result::Result<(), &'static str> {
        let name = name.trim();
        if !(3..=16).contains(&name.len())
            || !name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        {
            return Err("请输入 3–16 位英文字母、数字或下划线。");
        }
        let mut preferences = self.preferences.peek().clone();
        if preferences
            .offline_accounts
            .iter()
            .any(|account| account.eq_ignore_ascii_case(name))
        {
            return Err("同名离线账号已存在。");
        }
        preferences.offline_accounts.push(name.into());
        preferences.selected_account = Some(AccountId::Offline(name.into()));
        if self.save(preferences, false) {
            Ok(())
        } else {
            Err("离线账号保存失败。")
        }
    }

    pub fn remove_offline(self, name: &str) {
        let mut preferences = self.preferences.peek().clone();
        preferences
            .offline_accounts
            .retain(|account| account != name);
        if matches!(&preferences.selected_account, Some(AccountId::Offline(selected)) if selected == name)
        {
            preferences.selected_account = None;
        }
        self.save(preferences, false);
    }

    pub fn sign_in(mut self) {
        if *self.signing_in.peek() || self.microsoft_account.peek().is_some() {
            return;
        }
        self.signing_in.set(true);
        self.device.set(None);
        let data = self.paths.peek().data.clone();
        let task = spawn_forever(async move {
            let mut device_signal = self.device;
            let result = auth::login(&data, move |request| {
                let verification_url = request.verification_url.clone();
                device_signal.set(Some(request));
                self.open_url(verification_url);
            })
            .await;
            self.login_task.set(None);
            self.device.set(None);
            self.signing_in.set(false);
            match result {
                Ok(account) => {
                    self.notify("登录成功", &account.name, false);
                    self.microsoft_account.set(Some(account));
                    let mut preferences = self.preferences.peek().clone();
                    preferences.selected_account = Some(AccountId::Microsoft);
                    self.save(preferences, false);
                }
                Err(error) => self.notify("Microsoft 登录失败", format!("{error:#}"), true),
            }
        });
        self.login_task.set(Some(task));
    }

    pub fn cancel_sign_in(mut self) {
        if let Some(task) = self.login_task.write().take() {
            task.cancel();
        }
        self.signing_in.set(false);
        self.device.set(None);
    }

    pub fn sign_out(mut self) {
        match auth::logout(&self.paths.peek().data) {
            Ok(()) => {
                self.microsoft_account.set(None);
                let mut preferences = self.preferences.peek().clone();
                if preferences.selected_account == Some(AccountId::Microsoft) {
                    preferences.selected_account = None;
                    self.save(preferences, false);
                }
            }
            Err(error) => self.notify("退出登录失败", format!("{error:#}"), true),
        }
    }

    fn queue_file_download(
        &mut self,
        filename: String,
        java_major: Option<u32>,
        initial: TransferProgress,
    ) -> (u64, Signal<TransferProgress>) {
        let id = NEXT_RESOURCE_DOWNLOAD_ID.fetch_add(1, Ordering::Relaxed);
        let progress = Signal::new_in_scope(initial, self.file_downloads.origin_scope());
        self.file_downloads.write().push(FileDownload {
            id,
            filename,
            java_major,
            progress,
        });
        (id, progress)
    }

    pub(crate) fn download_file(mut self, input: &str) -> Result<()> {
        let url = resources::file_download_url(input)?;
        let directory = self
            .preferences
            .peek()
            .file_download_directory
            .clone()
            .unwrap_or_else(|| self.paths.peek().cache.join("Downloads"));
        let (id, mut progress) = self.queue_file_download(
            url.host_str().unwrap_or_default().to_owned(),
            None,
            TransferProgress::default(),
        );
        spawn_forever(async move {
            let mut downloads = self.file_downloads;
            let result = resources::download_link(
                url,
                &directory,
                move |filename| {
                    if let Some(job) = downloads.write().iter_mut().find(|job| job.id == id) {
                        job.filename = filename;
                    }
                },
                move |done, total| {
                    progress.set(TransferProgress {
                        stage: None,
                        done,
                        total,
                    })
                },
            )
            .await;
            self.file_downloads.write().retain(|job| job.id != id);
            progress.manually_drop();
            match result {
                Ok(path) => self.notify_download(Notice::new(
                    "文件下载完成",
                    path.display().to_string(),
                    false,
                )),
                Err(error) => {
                    self.notify_download(Notice::new("文件下载失败", format!("{error:#}"), true))
                }
            }
        });
        Ok(())
    }

    pub fn open_path(self, path: PathBuf, create: bool) {
        let result = if create {
            fs::create_dir_all(&path).and_then(|()| open::that_detached(&path))
        } else {
            open::that_detached(&path)
        };
        if let Err(error) = result {
            self.notify("打开文件失败", error.to_string(), true);
        }
    }

    pub fn open_url(self, url: String) {
        if let Err(error) = open::that_detached(url) {
            self.notify("打开浏览器失败", error.to_string(), true);
        }
    }

    pub fn notify(mut self, title: impl Into<String>, detail: impl Into<String>, error: bool) {
        self.notice.set(Some(Notice::new(title, detail, error)));
    }

    fn notify_download(mut self, notice: Notice) {
        if self.notice.peek().is_some() {
            self.queued_download_notices.write().push_back(notice);
        } else {
            self.notice.set(Some(notice));
        }
    }

    pub fn dismiss_notice(mut self, id: u64) {
        let is_current = self
            .notice
            .peek()
            .as_ref()
            .is_some_and(|notice| notice.id == id);
        if is_current {
            let next = self.queued_download_notices.write().pop_front();
            self.notice.set(next);
        }
    }
}

pub(crate) fn paths_match(first: &Path, second: &Path) -> bool {
    first == second
        || fs::canonicalize(first)
            .is_ok_and(|path| fs::canonicalize(second).is_ok_and(|other| path == other))
}

fn same_resource_destination(first: &Path, second: &Path) -> bool {
    let same_name = |first: &Path, second: &Path| {
        first
            .file_name()
            .zip(second.file_name())
            .is_some_and(|(first, second)| {
                first.to_string_lossy().to_lowercase() == second.to_string_lossy().to_lowercase()
            })
    };
    same_name(first, second)
        && first
            .parent()
            .zip(second.parent())
            .is_some_and(|(first, second)| {
                paths_match(first, second)
                    || same_name(first, second)
                        && first
                            .parent()
                            .zip(second.parent())
                            .is_some_and(|(first, second)| paths_match(first, second))
            })
}

fn last_launch_log(root: &Path, installed: &[String]) -> Option<(String, PathBuf)> {
    installed
        .iter()
        .filter_map(|id| {
            let instance = game::installed_instance_dir(root, id)?;
            Some((id, fs::read_dir(instance.join("logs")).ok()?))
        })
        .flat_map(|(id, entries)| entries.filter_map(Result::ok).map(move |entry| (id, entry)))
        .filter_map(|(id, entry)| {
            let file = entry.file_name();
            let name = file.to_str()?;
            let (timestamp, _) = name
                .strip_prefix("lcl-")?
                .strip_suffix(".log")?
                .split_once('-')?;
            let metadata = entry.metadata().ok()?;
            if !metadata.is_file() || metadata.len() == 0 {
                return None;
            }
            Some((timestamp.parse::<u128>().ok()?, id, entry.path()))
        })
        .max_by_key(|(timestamp, _, _)| *timestamp)
        .map(|(_, id, path)| (id.clone(), path))
}
