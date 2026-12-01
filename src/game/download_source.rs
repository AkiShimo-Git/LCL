use anyhow::{Context, Result, bail};
use reqwest::Client;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{borrow::Cow, time::Duration};

const BMCL: &str = "https://bmclapi2.bangbang93.com";

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DownloadSource {
    #[default]
    Automatic,
    Official,
    Bmcl,
}

impl DownloadSource {
    pub(super) fn urls(self, official: &str) -> impl Iterator<Item = Cow<'_, str>> + Clone {
        let official_url = Cow::Borrowed(official);
        let urls = match (self, mirror_url(official)) {
            (Self::Automatic, Some(mirror)) => [Some(official_url), Some(Cow::Owned(mirror))],
            (Self::Bmcl, Some(mirror)) => [Some(Cow::Owned(mirror)), None],
            _ => [Some(official_url), None],
        };
        urls.into_iter().flatten()
    }

    pub(super) async fn json<T: DeserializeOwned>(
        self,
        client: &Client,
        official: &str,
    ) -> Result<T> {
        let mut errors = Vec::new();
        for url in self.urls(official) {
            let result = async {
                client
                    .get(url.as_ref())
                    .timeout(Duration::from_secs(25))
                    .send()
                    .await?
                    .error_for_status()?
                    .json::<T>()
                    .await
            }
            .await
            .with_context(|| format!("读取 {url} 失败"));
            match result {
                Ok(data) => return Ok(data),
                Err(error) => errors.push(format!("{error:#}")),
            }
        }
        bail!(errors.join("；"))
    }
}

fn mirror_url(official: &str) -> Option<String> {
    if let Some(path) = official.strip_prefix("https://resources.download.minecraft.net/") {
        return Some(format!("{BMCL}/assets/{path}"));
    }
    if let Some(path) = official.strip_prefix("https://libraries.minecraft.net/") {
        return Some(format!("{BMCL}/maven/{path}"));
    }
    const MOJANG_HOSTS: [&str; 4] = [
        "https://piston-meta.mojang.com/",
        "https://piston-data.mojang.com/",
        "https://launchermeta.mojang.com/",
        "https://launcher.mojang.com/",
    ];
    let path = MOJANG_HOSTS
        .iter()
        .find_map(|host| official.strip_prefix(host))?;
    // BMCLAPI serves a rewritten Java manifest and does not mirror Log4j configuration files.
    if path.ends_with("/manifest.json") || path.ends_with(".xml") {
        return None;
    }
    let mirrored = path == "mc/game/version_manifest_v2.json"
        || path.starts_with("v1/packages/")
        || path.starts_with("v1/objects/")
        || path.starts_with("v1/products/java-runtime/");
    mirrored.then(|| format!("{BMCL}/{path}"))
}
