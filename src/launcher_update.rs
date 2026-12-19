use anyhow::{Context, Result, ensure};
use chrono::{DateTime, FixedOffset};
use reqwest::{Client, Url, redirect::Policy};
use serde::Deserialize;
use std::time::Duration;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::{cleanup_stale_previous, download, finish_restart, restart_token};

pub(crate) const CURRENT_ID: &str = crate::LAUNCHER_VERSION;
const CURRENT_TIME: &str = env!("LCL_VERSION_TIME");
const MANIFEST_URL: &str = "https://files.akishimo.com/LCL/latest_version.json";
const MANIFEST_LIMIT: usize = 32 * 1024;

#[derive(Deserialize)]
struct Manifest {
    release: Option<Entry>,
    snapshot: Option<Entry>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Entry {
    id: String,
    time: String,
    url: std::collections::HashMap<String, String>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Release {
    pub id: String,
    pub snapshot: bool,
    pub time: DateTime<FixedOffset>,
    url: Url,
}

fn published_at(value: &str) -> Result<DateTime<FixedOffset>> {
    DateTime::parse_from_str(value, "%Y-%m-%dT%H:%M %:z")
        .or_else(|_| DateTime::parse_from_rfc3339(value))
        .context("启动器版本发布时间无效")
}

fn package_url(raw: &str, id: &str, snapshot: bool) -> Result<Url> {
    let mut url = Url::parse(raw)?;
    let channel = if snapshot { "snapshot" } else { "release" };
    ensure!(
        url.scheme() == "https"
            && matches!(
                url.host_str(),
                Some("files.akishimo.com" | "file.akishimo.com")
            )
            && url.port().is_none()
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
            && url.path().starts_with(&format!("/LCL/{channel}/{id}/"))
            && url.path().ends_with(".exe"),
        "启动器更新包地址无效"
    );
    // Some manifests use the singular host, which does not serve these downloads.
    url.set_host(Some("files.akishimo.com"))?;
    Ok(url)
}

fn select_release(data: &[u8], snapshots: bool, arch: &str) -> Result<Option<Release>> {
    let manifest: Manifest = serde_json::from_slice(data)?;
    let current = published_at(CURRENT_TIME)?;
    let mut best = None;
    for (snapshot, entry) in [(false, manifest.release), (true, manifest.snapshot)] {
        let Some(entry) = entry else { continue };
        if snapshot && !snapshots
            || (entry.id.is_empty() && entry.time.is_empty() && entry.url.is_empty())
        {
            continue;
        }
        ensure!(
            !entry.id.is_empty()
                && entry.id.len() <= 64
                && entry
                    .id
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b".-_+".contains(&c)),
            "启动器版本号无效"
        );
        let time = published_at(&entry.time)?;
        if entry.id == CURRENT_ID
            || time <= current
            || best.as_ref().is_some_and(|r: &Release| time <= r.time)
        {
            continue;
        }
        let raw = entry
            .url
            .get(arch)
            .context("该版本缺少当前架构的启动器下载地址")?;
        best = Some(Release {
            url: package_url(raw, &entry.id, snapshot)?,
            id: entry.id,
            snapshot,
            time,
        });
    }
    Ok(best)
}

fn client() -> Result<Client> {
    Ok(Client::builder()
        .https_only(true)
        .redirect(Policy::none())
        .connect_timeout(Duration::from_secs(8))
        .timeout(Duration::from_secs(120))
        .user_agent(crate::LAUNCHER_USER_AGENT)
        .build()?)
}

pub(crate) async fn check(snapshots: bool) -> Result<Option<Release>> {
    let mut response = client()?
        .get(MANIFEST_URL)
        .timeout(Duration::from_secs(10))
        .send()
        .await?
        .error_for_status()?;
    ensure!(
        response.status() == reqwest::StatusCode::OK,
        "启动器更新清单响应异常"
    );
    let mut data = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(
            data.len() + chunk.len() <= MANIFEST_LIMIT,
            "启动器更新清单过大"
        );
        data.extend_from_slice(&chunk);
    }
    select_release(
        &data,
        snapshots,
        if cfg!(target_pointer_width = "64") {
            "64bit"
        } else {
            "32bit"
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn entry(channel: &str, id: &str, time: &str) -> serde_json::Value {
        json!({
            "id": id,
            "time": time,
            "url": {
                "64bit": format!("https://file.akishimo.com/LCL/{channel}/{id}/Light Craft Launcher.exe"),
                "32bit": format!("https://files.akishimo.com/LCL/{channel}/{id}/Light Craft Launcher x86.exe"),
            }
        })
    }

    #[test]
    fn handles_empty_channels_and_does_not_offer_current_or_older_builds() -> Result<()> {
        for snapshot in [
            json!({}),
            entry("snapshot", CURRENT_ID, CURRENT_TIME),
            entry("snapshot", "25w10a", "2025-03-04T12:30 +08:00"),
        ] {
            let data = serde_json::to_vec(&json!({"release":{}, "snapshot":snapshot}))?;
            assert!(select_release(&data, true, "64bit")?.is_none());
        }
        Ok(())
    }

    #[test]
    fn chooses_newest_eligible_channel_by_instant_and_process_architecture() -> Result<()> {
        let release = entry("release", "1.1.0", "2099-01-01T12:00 +08:00");
        let snapshot = entry("snapshot", "99w01b", "2099-01-01T05:00:00Z");
        let data = serde_json::to_vec(&json!({"release":release, "snapshot":snapshot}))?;
        let stable = select_release(&data, false, "64bit")?.unwrap();
        assert!(!stable.snapshot);
        assert_eq!(
            stable.url.as_str(),
            "https://files.akishimo.com/LCL/release/1.1.0/Light%20Craft%20Launcher.exe"
        );
        let beta = select_release(&data, true, "32bit")?.unwrap();
        assert!(beta.snapshot);
        assert!(beta.url.path().ends_with("Launcher%20x86.exe"));
        let data = serde_json::to_vec(&json!({"release":{}, "snapshot":snapshot}))?;
        assert!(select_release(&data, false, "64bit")?.is_none());
        assert!(select_release(&data, true, "64bit")?.unwrap().snapshot);
        Ok(())
    }

    #[test]
    fn rejects_other_origins_and_mismatched_downloads() {
        for raw in [
            "http://files.akishimo.com/LCL/release/1/lcl.exe",
            "https://files.akishimo.com.invalid/LCL/release/1/lcl.exe",
            "https://files.akishimo.com/LCL/snapshot/1/lcl.exe",
            "https://files.akishimo.com/LCL/release/2/lcl.exe",
            "https://files.akishimo.com/LCL/release/1/lcl.zip",
        ] {
            assert!(package_url(raw, "1", false).is_err(), "{raw}");
        }
    }

    #[test]
    #[ignore = "reads the published LCL manifest without downloading or installing anything"]
    fn queries_live_launcher_manifest() -> Result<()> {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(async {
                check(false).await?;
                check(true).await?;
                Ok(())
            })
    }
}
