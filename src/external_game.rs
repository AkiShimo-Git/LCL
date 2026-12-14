use super::*;

const PROFILES: [&str; 2] = [
    "launcher_profiles_microsoft_store.json",
    "launcher_profiles.json",
];

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExternalVersion {
    id: String,
    inherits_from: Option<String>,
    jar: Option<String>,
    #[serde(flatten)]
    metadata: serde_json::Map<String, serde_json::Value>,
}

#[derive(Deserialize)]
struct LauncherProfiles {
    profiles: HashMap<String, LauncherProfile>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LauncherProfile {
    last_version_id: Option<String>,
    game_dir: Option<PathBuf>,
    last_used: Option<String>,
}

pub fn external_instances(root: &Path) -> Vec<Instance> {
    let mut instances: Vec<_> = std::fs::read_dir(root.join("versions"))
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let id = entry.file_name().into_string().ok()?;
            describe_external_instance(root, &id)
        })
        .collect();
    sort_instances(&mut instances);
    instances
}

pub fn describe_external_instance(root: &Path, id: &str) -> Option<Instance> {
    let directory = version_file(root, id, "json").ok()?;
    if directory.parent()?.join(INSTALL_MARKER).is_file() {
        return None;
    }
    let (chain, jar) = resolve_version(root, id).ok()?;
    if !jar.is_file() {
        return None;
    }
    let instance = describe_version(id, &chain);
    merge_metadata(id, chain).ok()?;
    Some(instance)
}

pub fn external_game_dir(root: &Path, id: &str) -> PathBuf {
    let mut latest = None;
    for file in PROFILES {
        let Ok(contents) = std::fs::read(root.join(file)) else {
            continue;
        };
        let Ok(profiles) = serde_json::from_slice::<LauncherProfiles>(&contents) else {
            continue;
        };
        for (key, profile) in profiles.profiles {
            if profile.last_version_id.as_deref() != Some(id) {
                continue;
            }
            let order = (profile.last_used.unwrap_or_default(), key);
            if latest
                .as_ref()
                .is_none_or(|(previous, _)| order > *previous)
            {
                latest = Some((order, profile.game_dir));
            }
        }
    }
    if let Some((_, path)) = latest {
        return match path.filter(|path| !path.as_os_str().is_empty()) {
            Some(path) if path.is_absolute() => path,
            Some(path) => root.join(path),
            None => root.to_path_buf(),
        };
    }
    if let Ok(file) = version_file(root, id, "json") {
        let directory = file.parent().expect("version file has a directory");
        if std::fs::read_to_string(directory.join("PCL").join("Setup.ini")).is_ok_and(|settings| {
            settings.lines().any(|line| {
                line.split_once(':').is_some_and(|(key, value)| {
                    key.trim() == "VersionArgumentIndieV2"
                        && value.trim().eq_ignore_ascii_case("true")
                })
            })
        }) {
            return directory.to_path_buf();
        }
    }
    root.to_path_buf()
}

pub(super) fn uses_optifine(root: &Path, id: &str) -> bool {
    let Ok((chain, _)) = resolve_version(root, id) else {
        return false;
    };
    version_chain_uses_optifine(&chain)
}

fn version_chain_uses_optifine(chain: &[ExternalVersion]) -> bool {
    chain.iter().any(|version| {
        version
            .metadata
            .get("libraries")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|library| library.get("name")?.as_str())
            .any(|name| name.to_ascii_lowercase().starts_with("optifine:optifine:"))
    })
}

pub async fn launch_external(
    data_root: &Path,
    game_root: &Path,
    id: &str,
    options: &LaunchOptions,
    credentials: &Credentials,
    mut report: impl FnMut(Progress),
) -> Result<RunningGame> {
    report(Progress { stage: "读取实例配置", done: 1, total: 5 });
    validate_launch(options, credentials)?;
    let root = std::path::absolute(game_root).context("Minecraft 游戏目录无效")?;
    let (chain, jar) = resolve_version(&root, id)?;
    let description = describe_version(id, &chain);
    let metadata = merge_metadata(id, chain)?;
    let libraries = root.join("libraries");
    let assets = root.join("assets");
    let asset_index = safe_join(
        &assets.join("indexes"),
        &format!("{}.json", metadata.asset_index.id),
    )?;
    ensure!(
        asset_index.is_file(),
        "Minecraft {id} 缺少资源索引，请在原启动器中修复"
    );
    let mut classpath = Vec::new();
    let mut native_archives = Vec::new();
    for library in active_libraries(&metadata) {
        if let Some(path) = loader_library_path(&libraries, library)? {
            ensure!(
                path.is_file(),
                "Minecraft {id} 缺少游戏库 {}，请在原启动器中修复",
                library.name
            );
            classpath.push(path);
        }
        if let Some(classifier) = library.natives.get("windows") {
            let classifier = classifier.replace("${arch}", "64");
            let native = library
                .downloads
                .classifiers
                .get(&classifier)
                .with_context(|| format!("缺少原生库 {classifier}"))?;
            let path = safe_join(&libraries, &native.path)?;
            ensure!(
                path.is_file(),
                "Minecraft {id} 缺少原生库 {classifier}，请在原启动器中修复"
            );
            native_archives.push((path, library.extract.exclude.clone()));
        }
    }
    ensure!(
        jar.is_file(),
        "Minecraft {id} 缺少客户端文件，请在原启动器中修复"
    );
    classpath.push(jar.clone());

    let cache_key = format!("{:x}", Sha1::digest(root.as_os_str().as_encoded_bytes()));
    let cache = data_root.join("external").join(cache_key);
    let natives = cache.join(id).join("natives");
    if !native_archives.is_empty() {
        let natives = natives.clone();
        tokio::task::spawn_blocking(move || extract_natives(&natives, native_archives))
            .await
            .context("原生库解压任务中断")??;
    }
    report(Progress { stage: "准备 Java", done: 2, total: 5 });
    let java = ensure_java(
        data_root,
        Some(&root),
        &http_client()?,
        &metadata.java_version,
        options,
        &mut report,
    )
    .await?;
    spawn_game(
        &metadata,
        &description,
        id,
        &java,
        &LaunchPaths {
            game: external_game_dir(&root, id),
            assets,
            libraries,
            natives,
            logs: cache.join("logs"),
            client_jar: jar,
            classpath,
        },
        options,
        credentials,
        &mut report,
    )
    .await
}

pub(crate) fn client_jar(root: &Path, id: &str) -> Option<PathBuf> {
    resolve_version(root, id)
        .ok()
        .map(|(_, jar)| jar)
        .filter(|jar| jar.is_file())
}

fn resolve_version(root: &Path, id: &str) -> Result<(Vec<ExternalVersion>, PathBuf)> {
    let mut chain = Vec::new();
    let mut current = id.to_string();
    let mut visited = HashSet::new();
    let mut jar_id = None;
    loop {
        ensure!(
            visited.insert(current.clone()) && visited.len() <= 32,
            "Minecraft 版本继承链无效"
        );
        let file = version_file(root, &current, "json")?;
        let contents = std::fs::read(file)
            .with_context(|| format!("无法读取 Minecraft {current} 的版本配置"))?;
        let version: ExternalVersion = serde_json::from_slice(&contents)
            .with_context(|| format!("Minecraft {current} 的版本配置格式无效"))?;
        ensure!(version.id == current, "Minecraft 版本配置与目录名称不一致");
        if jar_id.is_none() {
            jar_id = version.jar.clone().or_else(|| {
                (version.inherits_from.is_none()
                    || version
                        .metadata
                        .get("downloads")
                        .and_then(|downloads| downloads.get("client"))
                        .is_some())
                .then(|| current.clone())
            });
        }
        let parent = version.inherits_from.clone();
        chain.push(version);
        let Some(parent) = parent else { break };
        current = parent;
    }
    let jar = version_file(
        root,
        &jar_id.context("Minecraft 版本缺少客户端配置")?,
        "jar",
    )?;
    Ok((chain, jar))
}

fn version_file(root: &Path, id: &str, extension: &str) -> Result<PathBuf> {
    validate_version_directory_name(id).context("Minecraft 版本名称无效")?;
    Ok(root
        .join("versions")
        .join(id)
        .join(format!("{id}.{extension}")))
}

fn describe_version(id: &str, chain: &[ExternalVersion]) -> Instance {
    let base = chain.last().map_or(id, |version| version.id.as_str());
    let renamed_game_version = chain.first()
        .and_then(|version| version.metadata.get("lclGameVersion"))
        .and_then(serde_json::Value::as_str)
        .filter(|version| !version.is_empty());
    let game_version = if let Some(version) = renamed_game_version {
        version
    } else if chain.len() == 1 && supported_kind(base).is_none() {
        let candidate = base.split(['-', ' ']).next().unwrap_or(base);
        if supported_kind(candidate).is_some() {
            candidate
        } else {
            base
        }
    } else {
        base
    };
    let (loader, loader_version) = chain
        .iter()
        .find_map(|version| {
            if let Some(build) = version
                .id
                .strip_prefix("neoforge-")
                .filter(|build| valid_maven_segment(build))
            {
                return Some((LoaderKind::NeoForge, Some(build.to_string())));
            }
            version
                .metadata
                .get("libraries")?
                .as_array()?
                .iter()
                .find_map(|library| {
                    let coordinate = MavenCoordinate::parse(library.get("name")?.as_str()?).ok()?;
                    let loader = match (coordinate.group, coordinate.artifact) {
                        ("net.fabricmc", "fabric-loader") => LoaderKind::Fabric,
                        ("org.quiltmc", "quilt-loader") => LoaderKind::Quilt,
                        ("net.minecraftforge", "forge") => LoaderKind::Forge,
                        ("net.neoforged", "neoforge") => LoaderKind::NeoForge,
                        _ => return None,
                    };
                    let version = coordinate.version;
                    let build = version
                        .strip_prefix(game_version)
                        .and_then(|rest| rest.strip_prefix('-'))
                        .unwrap_or(version);
                    Some((loader, Some(build.to_owned())))
                })
        })
        .unwrap_or_default();
    Instance {
        id: id.to_owned(),
        name: None,
        game_version: game_version.to_owned(),
        loader,
        loader_version,
        uses_optifine: version_chain_uses_optifine(chain),
        modpack_id: None,
    }
}

fn merge_metadata(id: &str, chain: Vec<ExternalVersion>) -> Result<VersionMetadata> {
    use serde_json::Value;
    let mut merged = serde_json::Map::new();
    let mut arguments = serde_json::Map::new();
    let mut libraries = Vec::new();
    for version in chain.into_iter().rev() {
        let mut fields = version.metadata;
        if let Some(version_arguments) = fields.remove("arguments") {
            let Value::Object(version_arguments) = version_arguments else {
                bail!("Minecraft {id} 的启动参数格式无效")
            };
            for (kind, values) in version_arguments {
                let Value::Array(mut values) = values else {
                    bail!("Minecraft {id} 的启动参数格式无效")
                };
                let target = arguments
                    .entry(kind)
                    .or_insert_with(|| Value::Array(Vec::new()));
                target
                    .as_array_mut()
                    .context("Minecraft 的启动参数格式无效")?
                    .append(&mut values);
            }
        }
        if let Some(version_libraries) = fields.remove("libraries") {
            let Value::Array(mut child_libraries) = version_libraries else {
                bail!("Minecraft {id} 的游戏库格式无效")
            };
            child_libraries.append(&mut libraries);
            libraries = child_libraries;
        }
        if fields
            .get("logging")
            .is_some_and(|logging| logging.get("client").is_none())
        {
            fields.remove("logging");
        }
        merged.extend(fields);
    }
    ensure!(
        merged
            .get("minecraftArguments")
            .and_then(Value::as_str)
            .is_some_and(|args| !args.trim().is_empty())
            || (arguments.get("jvm").and_then(Value::as_array).is_some()
                && arguments.get("game").and_then(Value::as_array).is_some()),
        "Minecraft {id} 缺少启动参数"
    );
    merged.insert("id".into(), Value::String(id.into()));
    merged.insert("arguments".into(), Value::Object(arguments));
    merged.insert("libraries".into(), Value::Array(libraries));
    merged.entry("javaVersion").or_insert_with(|| {
        serde_json::json!({
            "component": "jre-legacy",
            "majorVersion": 8
        })
    });
    let mut metadata: VersionMetadata = serde_json::from_value(Value::Object(merged))
        .with_context(|| format!("Minecraft {id} 的版本配置不受支持"))?;
    let mut seen = HashSet::new();
    let mut libraries = Vec::new();
    for library in std::mem::take(&mut metadata.libraries) {
        if !library_active(&library) {
            continue;
        }
        let (group, artifact, classifier, extension) = maven_identity(&library.name)?;
        let key = (
            group.to_string(),
            artifact.to_string(),
            classifier.map(str::to_owned),
            extension.to_string(),
        );
        if seen.insert(key) {
            libraries.push(library);
        }
    }
    metadata.libraries = libraries;
    Ok(metadata)
}

pub(super) async fn external_java(root: &Path, runtime: &JavaVersion) -> Result<Option<PathBuf>> {
    let mut dirs = vec![root.join("runtime")];
    if let Some(appdata) = env::var_os("LOCALAPPDATA") {
        dirs.push(
            PathBuf::from(appdata)
                .join("Packages/Microsoft.4297127D64EC6_8wekyb3d8bbwe/LocalCache/Local/runtime"),
        );
    }
    for variable in ["ProgramFiles", "ProgramFiles(x86)"] {
        if let Some(programs) = env::var_os(variable) {
            dirs.push(PathBuf::from(programs).join("Minecraft Launcher/runtime"));
        }
    }
    for dir in dirs {
        let component = safe_join(&dir, &runtime.component)?;
        let nested = component.join(WINDOWS_X64).join(&runtime.component);
        for directory in [nested, component] {
            let candidate = directory.join("bin").join("java.exe");
            if candidate.is_file() && matches_java(&candidate, runtime.major_version).await {
                return Ok(Some(candidate));
            }
        }
    }
    Ok(None)
}
