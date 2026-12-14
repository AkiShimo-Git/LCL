use super::{
    Instance, LoaderKind, TemporaryFile, http_client, java_command, transfer, verify_file_digest,
};
use anyhow::{Context, Result, ensure};
use regex::Regex;
use reqwest::{Client, Url};
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::{
    ffi::OsString,
    io::Read,
    path::{Path, PathBuf},
    sync::LazyLock,
    time::Duration,
};
use tokio::{fs, sync::Mutex, time::timeout};

const GAME_VERSION: &str = "26.3";
const JAVA_MAJOR: u32 = 25;
const CLIENT_SHA256: &str = "4508d006323f24fa02876310c192d739af56516eb259000ac50f0909a68c9a2d";
const MODS_URL: &str = "https://files.akishimo.com/MCJRE/mods/";
const MANIFEST_URL: &str = "https://files.akishimo.com/MCJRE/mods/manifest.json";
const LIST_LIMIT: usize = 64 * 1024;
const AGENT_LIMIT: u64 = 16 * 1024 * 1024;
const AGENT_TEMPLATE: &str = "-javaagent:{absoluteAgentPath}";
const PACKAGE_RECORD: &str = ".package.json";
const LEGACY_VERSION: &str = "1.2.1";
const LEGACY_NAME: &str = "mcjre-optimizations-1.2.1+mc26.3-vanilla-agent.jar";
const LEGACY_SIZE: u64 = 35_136;
const LEGACY_SHA256: &str = "2d7829d0a0b6742136d062fcc47bd93d6fd6afde9f121d24899f12249b49033e";
static INSTALL: Mutex<()> = Mutex::const_new(());
static VERSION_LINK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)\bhref\s*=\s*["']([0-9][a-z0-9.+-]{0,63})/["']"#).unwrap());

#[derive(Deserialize)]
struct Manifest {
    schema: u32,
    project: String,
    channel: String,
    version: String,
    artifacts: Vec<Artifact>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Artifact {
    file: String,
    bytes: u64,
    sha256: String,
    minecraft: String,
    java: u32,
    loader: Vec<String>,
    #[serde(default)]
    jvm_arguments: Vec<String>,
}

impl Artifact {
    fn compatible(&self) -> bool {
        self.minecraft == GAME_VERSION && self.java == JAVA_MAJOR && self.loader == ["vanilla"]
    }

    fn valid(&self) -> bool {
        self.compatible()
            && self.file.len() <= 128
            && self.file.starts_with("mcjre-optimizations-")
            && self.file.ends_with("-vanilla-agent.jar")
            && self
                .file
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b".-_+".contains(&byte))
            && (1..=AGENT_LIMIT).contains(&self.bytes)
            && self.sha256.len() == 64
            && self.sha256.bytes().all(|byte| byte.is_ascii_hexdigit())
            && self.jvm_arguments == [AGENT_TEMPLATE]
    }
}

fn stable_version(raw: &str) -> Option<Version> {
    Version::parse(raw)
        .ok()
        .filter(|version| version.pre.is_empty() && version.build.is_empty())
}

fn parse_manifest(bytes: &[u8], expected: Option<&Version>) -> Result<Option<(Version, Artifact)>> {
    let manifest: Manifest = serde_json::from_slice(bytes)?;
    let version = stable_version(&manifest.version).context("无效的 MCJRE 优化包版本")?;
    ensure!(
        manifest.schema == 1
            && manifest.project == "MCJRE Optimizations"
            && manifest.channel == "stable"
            && expected.is_none_or(|expected| *expected == version),
        "不支持的 MCJRE 优化包清单"
    );
    let mut matching = manifest.artifacts.into_iter().filter(Artifact::compatible);
    let Some(artifact) = matching.next() else {
        return Ok(None);
    };
    ensure!(
        artifact.valid() && matching.next().is_none(),
        "MCJRE 原版优化包信息无效"
    );
    Ok(Some((version, artifact)))
}

fn release_url(version: &Version, file: &str) -> Result<Url> {
    let mut url = Url::parse(MODS_URL)?;
    url.path_segments_mut()
        .expect("MCJRE URL has path segments")
        .pop_if_empty()
        .push(&version.to_string())
        .push(file);
    Ok(url)
}

fn listed_versions(html: &str) -> Vec<Version> {
    let mut versions: Vec<_> = VERSION_LINK
        .captures_iter(html)
        .filter_map(|capture| stable_version(&capture[1]))
        .collect();
    versions.sort_unstable_by(|a, b| b.cmp(a));
    versions.dedup();
    versions
}

async fn read_catalog(client: &Client, url: &str) -> Result<Option<Vec<u8>>> {
    let mut response = client
        .get(url)
        .timeout(Duration::from_secs(5))
        .send()
        .await?;
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    response = response.error_for_status()?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(
            bytes.len() + chunk.len() <= LIST_LIMIT,
            "MCJRE 优化包清单过大"
        );
        bytes.extend_from_slice(&chunk);
    }
    Ok(Some(bytes))
}

async fn versioned_release(
    client: &Client,
    version: &Version,
) -> Result<Option<(Version, Artifact)>> {
    let url = release_url(version, "manifest.json")?;
    match read_catalog(client, url.as_str()).await? {
        Some(bytes) => parse_manifest(&bytes, Some(version)),
        None => Ok(None),
    }
}

async fn latest_release(client: &Client) -> Result<Option<(Version, Artifact)>> {
    timeout(Duration::from_secs(12), async {
        if let Ok(Some(bytes)) = read_catalog(client, MANIFEST_URL).await
            && let Ok(Some(release)) = parse_manifest(&bytes, None)
        {
            return Ok(Some(release));
        }
        let listing = read_catalog(client, MODS_URL)
            .await?
            .context("找不到 MCJRE 优化包目录")?;
        let mut last_error = None;
        for version in listed_versions(std::str::from_utf8(&listing)?)
            .into_iter()
            .take(8)
        {
            match versioned_release(client, &version).await {
                Ok(Some(release)) => return Ok(Some(release)),
                Ok(None) => (),
                Err(error) => last_error = Some(error),
            }
        }
        last_error.map_or(Ok(None), Err)
    })
    .await
    .context("读取 MCJRE 优化包目录超时")?
}

fn install_root(data: &Path) -> Result<PathBuf> {
    Ok(std::path::absolute(data)?.join("runtime/mcjre/vanilla"))
}

fn recorded_releases(root: &Path) -> Vec<(Version, Artifact, PathBuf)> {
    let mut installed: Vec<_> = std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let entry = entry.ok()?;
            if !entry.file_type().ok()?.is_dir() {
                return None;
            }
            let version = stable_version(entry.file_name().to_str()?)?;
            let file = std::fs::File::open(entry.path().join(PACKAGE_RECORD)).ok()?;
            let mut bytes = Vec::new();
            file.take(LIST_LIMIT as u64 + 1)
                .read_to_end(&mut bytes)
                .ok()?;
            if bytes.len() > LIST_LIMIT {
                return None;
            }
            let artifact: Artifact = serde_json::from_slice(&bytes).ok()?;
            if !artifact.valid() {
                return None;
            }
            let path = entry.path().join(&artifact.file);
            let metadata = path.symlink_metadata().ok()?;
            (metadata.is_file() && metadata.len() == artifact.bytes)
                .then_some((version, artifact, path))
        })
        .collect();
    installed.sort_unstable_by(|a, b| b.0.cmp(&a.0));
    installed
}

pub(super) fn installed_version(data: &Path) -> Option<String> {
    let root = install_root(data).ok()?;
    if let Some((version, _, _)) = recorded_releases(&root).first() {
        return Some(version.to_string());
    }
    let metadata = root.join(LEGACY_NAME).symlink_metadata().ok()?;
    (metadata.is_file() && metadata.len() == LEGACY_SIZE).then(|| LEGACY_VERSION.to_owned())
}

pub(super) async fn available_version() -> Result<Option<String>> {
    Ok(latest_release(&http_client()?)
        .await?
        .map(|(version, _)| version.to_string()))
}

pub(super) async fn install_version(data: &Path, version: &str) -> Result<()> {
    let version = stable_version(version).context("无效的 MCJRE 优化包版本")?;
    let client = http_client()?;
    let release = match versioned_release(&client, &version).await? {
        Some(release) => Some(release),
        None => match read_catalog(&client, MANIFEST_URL).await? {
            Some(bytes) => parse_manifest(&bytes, Some(&version))?,
            None => None,
        },
    };
    let (_, artifact) = release.context("该版本没有兼容的 MCJRE 原版优化包")?;
    let _install = INSTALL.lock().await;
    install(&install_root(data)?, &client, &version, &artifact).await?;
    Ok(())
}

async fn install(
    root: &Path,
    client: &Client,
    version: &Version,
    artifact: &Artifact,
) -> Result<PathBuf> {
    let directory = root.join(version.to_string());
    let agent = directory.join(&artifact.file);
    ensure!(
        !agent.as_os_str().as_encoded_bytes().contains(&b'='),
        "优化包路径不能包含等号"
    );
    fs::create_dir_all(&directory).await?;
    if !verify_file_digest::<Sha256>(&agent, &artifact.sha256, Some(artifact.bytes))
        .await
        .context("无法校验已下载的优化包")?
    {
        let url = release_url(version, &artifact.file)?;
        timeout(
            Duration::from_secs(15),
            transfer::<Sha256>(
                client,
                url.as_str(),
                &artifact.sha256,
                Some(artifact.bytes),
                &agent,
                |_| {},
            ),
        )
        .await
        .context("下载原版优化包超时")?
        .context("下载或校验原版优化包失败")?;
    }
    let record = directory.join(PACKAGE_RECORD);
    let temporary = TemporaryFile::beside(&record);
    fs::write(&temporary.0, serde_json::to_vec(artifact)?).await?;
    fs::rename(&temporary.0, record).await?;
    Ok(agent)
}

pub(super) fn supports(instance: &Instance, java_major: u32) -> bool {
    instance.game_version == GAME_VERSION
        && java_major == JAVA_MAJOR
        && instance.loader == LoaderKind::Vanilla
        && !instance.uses_optifine
        && instance.modpack_id.is_none()
}

pub(super) async fn prepare(data: &Path, client_jar: &Path, java: &Path) -> Result<PathBuf> {
    ensure!(
        verify_file_digest::<Sha256>(client_jar, CLIENT_SHA256, None)
            .await
            .context("无法校验客户端文件")?,
        "客户端文件与优化包支持的原版不一致"
    );
    let java = if java
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("javaw.exe"))
    {
        java.with_file_name("java.exe")
    } else {
        java.to_path_buf()
    };
    let modules = timeout(
        Duration::from_secs(8),
        java_command(&java)
            .kill_on_drop(true)
            .arg("--list-modules")
            .output(),
    )
    .await
    .context("检查 Java 模块超时")?
    .context("无法检查 Java 模块")?;
    ensure!(
        modules.status.success()
            && String::from_utf8_lossy(&modules.stdout)
                .lines()
                .any(|module| module.split('@').next() == Some("java.instrument")),
        "当前 Java 缺少 java.instrument 模块"
    );

    let root = install_root(data)?;
    ensure!(
        !root.as_os_str().as_encoded_bytes().contains(&b'='),
        "优化包路径不能包含等号"
    );
    let _install = INSTALL.lock().await;
    for (_, artifact, agent) in recorded_releases(&root) {
        if verify_file_digest::<Sha256>(&agent, &artifact.sha256, Some(artifact.bytes))
            .await
            .unwrap_or(false)
        {
            return Ok(agent);
        }
    }
    let legacy = root.join(LEGACY_NAME);
    if verify_file_digest::<Sha256>(&legacy, LEGACY_SHA256, Some(LEGACY_SIZE))
        .await
        .unwrap_or(false)
    {
        return Ok(legacy);
    }
    let client = http_client()?;
    let (version, artifact) = latest_release(&client)
        .await?
        .context("找不到兼容的 MCJRE 原版优化包")?;
    install(&root, &client, &version, &artifact).await
}

pub(super) fn argument(path: &Path) -> OsString {
    let mut argument = OsString::from("-javaagent:");
    argument.push(path);
    argument
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn lists_only_stable_release_directories_in_version_order() {
        let versions = listed_versions(
            r#"<a href="../">Back</a><a href="1.3.3/">1.3.3</a>
               <a href="1.3.10/">1.3.10</a><a href="1.4.0-beta.1/">Beta</a>
               <a href="2.0.0+dev/">Build</a><a href="1.3.10/">Duplicate</a>
               <a href="https://other.test/4.0.0/">External</a>"#,
        );
        assert_eq!(versions, [Version::new(1, 3, 10), Version::new(1, 3, 3)]);
    }

    #[test]
    fn reads_only_the_compatible_vanilla_agent_and_validates_the_artifact() {
        let mut manifest = json!({
            "schema": 1,
            "project": "MCJRE Optimizations",
            "channel": "stable",
            "version": "1.3.3",
            "artifacts": [
                {
                    "file": "mcjre-optimizations-1.3.3+mc26.3-fabric-quilt.jar",
                    "bytes": 145909,
                    "minecraft": GAME_VERSION,
                    "java": JAVA_MAJOR,
                    "sha256": "f3e8a49491b68114fdddcae26827496d0019d097e2ab1a78e252e5bcc2f76ccc",
                    "loader": ["fabric", "quilt"],
                },
                {
                    "file": "mcjre-optimizations-1.3.3+mc26.3-vanilla-agent.jar",
                    "bytes": 151420,
                    "minecraft": GAME_VERSION,
                    "java": JAVA_MAJOR,
                    "sha256": "86ad87a8d3725dfb466fea3fa2ee6399f7e2efcf22e835fd4419d0fb11b44dbe",
                    "loader": ["vanilla"],
                    "jvmArguments": [AGENT_TEMPLATE],
                }
            ]
        });
        let version = Version::new(1, 3, 3);
        let (_, artifact) = parse_manifest(manifest.to_string().as_bytes(), Some(&version))
            .unwrap()
            .unwrap();
        assert_eq!(artifact.bytes, 151420);
        assert!(
            parse_manifest(
                manifest.to_string().as_bytes(),
                Some(&Version::new(1, 3, 4))
            )
            .is_err()
        );

        manifest["artifacts"][1]["file"] = json!("mcjre-optimizations-../x-vanilla-agent.jar");
        assert!(parse_manifest(manifest.to_string().as_bytes(), Some(&version)).is_err());

        manifest["artifacts"][1]["minecraft"] = json!("26.4");
        assert!(
            parse_manifest(manifest.to_string().as_bytes(), Some(&version))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    #[ignore = "downloads the published MCJRE Vanilla Agent"]
    fn installs_and_reuses_the_published_vanilla_agent() -> Result<()> {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(async {
                let staging = super::super::InstanceStaging::create(&std::env::temp_dir()).await?;
                let version = available_version().await?.context("No agent release")?;
                assert_eq!(installed_version(&staging.0), None);
                install_version(&staging.0, &version).await?;
                assert_eq!(installed_version(&staging.0), Some(version.clone()));
                let root = install_root(&staging.0)?;
                let releases = recorded_releases(&root);
                assert_eq!(releases.len(), 1);
                let (version, artifact, agent) = &releases[0];
                assert!(
                    verify_file_digest::<Sha256>(agent, &artifact.sha256, Some(artifact.bytes))
                        .await?
                );
                let client = http_client()?;
                assert_eq!(install(&root, &client, version, artifact).await?, *agent);
                assert!(recorded_releases(&root).len() == 1);
                Ok(())
            })
    }

    #[test]
    fn targets_only_vanilla_26_3_on_java_25() {
        let mut instance = Instance {
            id: "renamed-instance".into(),
            name: None,
            game_version: GAME_VERSION.into(),
            loader: LoaderKind::Vanilla,
            loader_version: None,
            uses_optifine: false,
            modpack_id: None,
        };
        assert!(supports(&instance, 25));
        assert!(!supports(&instance, 21));
        instance.loader = LoaderKind::Fabric;
        assert!(!supports(&instance, 25));
        instance.loader = LoaderKind::Vanilla;
        instance.uses_optifine = true;
        assert!(!supports(&instance, 25));
        instance.uses_optifine = false;
        instance.modpack_id = Some("pack".into());
        assert!(!supports(&instance, 25));
        instance.modpack_id = None;
        instance.game_version = "26.2".into();
        assert!(!supports(&instance, 25));
    }

    #[test]
    fn agent_path_with_spaces_is_a_single_argument() {
        let path = std::path::absolute("Launcher Data/optimization.jar").unwrap();
        let argument = argument(&path);
        let mut command = std::process::Command::new("java");
        command.arg(&argument);
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            [argument.as_os_str()]
        );
        assert_eq!(
            argument,
            OsString::from(format!("-javaagent:{}", path.display()))
        );
    }
}
