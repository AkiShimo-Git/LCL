use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};

use anyhow::{Result, anyhow};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex as AsyncMutex;

const VERSION_CACHE_TTL: Duration = Duration::from_secs(30 * 60);
const VERSION_CACHE_LIMIT: usize = 32;
type VersionEntry = Arc<AsyncMutex<Option<(Instant, Vec<LoaderVersion>)>>>;
static VERSION_CACHE: Mutex<VecDeque<(LoaderKind, String, VersionEntry)>> =
    Mutex::new(VecDeque::new());

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum LoaderKind {
    #[default]
    Vanilla,
    Fabric,
    Quilt,
    Forge,
    NeoForge,
    OptiFine,
}

impl LoaderKind {
    pub const ALL: [Self; 6] = [
        Self::Vanilla,
        Self::Fabric,
        Self::Quilt,
        Self::Forge,
        Self::NeoForge,
        Self::OptiFine,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Vanilla => "原版",
            Self::Fabric => "Fabric",
            Self::Quilt => "Quilt",
            Self::Forge => "Forge",
            Self::NeoForge => "NeoForge",
            Self::OptiFine => "OptiFine",
        }
    }

    pub fn slug(self) -> &'static str {
        match self {
            Self::Vanilla => "vanilla",
            Self::Fabric => "fabric",
            Self::Quilt => "quilt",
            Self::Forge => "forge",
            Self::NeoForge => "neoforge",
            Self::OptiFine => "optifine",
        }
    }

    pub fn supports_mods(self) -> bool {
        matches!(
            self,
            Self::Fabric | Self::Quilt | Self::Forge | Self::NeoForge
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoaderVersion {
    pub id: String,
    pub stable: bool,
}

fn client() -> Result<&'static Client> {
    static CLIENT: OnceLock<Result<Client, reqwest::Error>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            Client::builder()
                .https_only(true)
                .timeout(Duration::from_secs(25))
                .user_agent(concat!("LightCraftLauncher/", env!("CARGO_PKG_VERSION")))
                .build()
        })
        .as_ref()
        .map_err(|error| anyhow!("初始化加载器请求失败：{error}"))
}

fn version_entry(kind: LoaderKind, game: &str) -> Result<VersionEntry> {
    let mut cache = VERSION_CACHE
        .lock()
        .map_err(|_| anyhow!("加载器缓存不可用"))?;
    if let Some(index) = cache
        .iter()
        .position(|(provider, version, _)| *provider == kind && version == game)
    {
        let entry = cache.remove(index).expect("cache index exists");
        let value = entry.2.clone();
        cache.push_front(entry);
        return Ok(value);
    }
    while cache.len() >= VERSION_CACHE_LIMIT {
        let Some(index) = cache
            .iter()
            .rposition(|(_, _, entry)| Arc::strong_count(entry) == 1)
        else {
            break;
        };
        cache.remove(index);
    }
    let entry = Arc::new(AsyncMutex::new(None));
    cache.push_front((kind, game.to_owned(), entry.clone()));
    Ok(entry)
}

pub async fn versions(kind: LoaderKind, game: &str) -> Result<Vec<LoaderVersion>> {
    match kind {
        LoaderKind::Vanilla => Ok(Vec::new()),
        LoaderKind::Fabric | LoaderKind::Quilt => {
            let entry = version_entry(kind, game)?;
            let mut cached = entry.lock().await;
            if let Some((_, versions)) = cached
                .as_ref()
                .filter(|(time, _)| time.elapsed() < VERSION_CACHE_TTL)
            {
                return Ok(versions.clone());
            }
            let versions = crate::light_loaders::versions(client()?, kind, game).await?;
            *cached = Some((Instant::now(), versions.clone()));
            Ok(versions)
        }
        LoaderKind::Forge | LoaderKind::NeoForge => {
            crate::forge_loaders::versions(client()?, kind, game).await
        }
        LoaderKind::OptiFine => crate::optifine::versions(client()?, game).await,
    }
}

pub async fn preload_indexes() {
    let Ok(client) = client() else {
        return;
    };
    let _ = tokio::join!(
        crate::forge_loaders::preload(client, LoaderKind::Forge),
        crate::forge_loaders::preload(client, LoaderKind::NeoForge),
        crate::optifine::preload(client),
    );
}

pub async fn preload_game(game: &str) {
    let _ = tokio::join!(
        versions(LoaderKind::Fabric, game),
        versions(LoaderKind::Quilt, game)
    );
}

pub async fn profile(
    client: &Client,
    kind: LoaderKind,
    game: &str,
    version: &str,
) -> Result<serde_json::Value> {
    crate::light_loaders::profile(client, kind, game, version).await
}
