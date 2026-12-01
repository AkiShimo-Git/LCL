use crate::{game::java_command, startup::is_redirected};
use futures_util::{StreamExt, stream};
use std::{
    cmp::Reverse,
    collections::HashSet,
    env, fs,
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JavaInstallation {
    pub executable: PathBuf,
    version: String,
    major: u32,
}

impl JavaInstallation {
    pub fn label(&self) -> String {
        let version = if self.major < 9 {
            self.version.strip_prefix("1.").unwrap_or(&self.version)
        } else {
            &self.version
        };
        let core = version.split(['-', '+']).next().unwrap_or_default();
        let mut numbers = core.split(['.', '_']);
        let mut parts: [u32; 4] = std::array::from_fn(|_| {
            numbers
                .next()
                .and_then(|part| part.parse::<u32>().ok())
                .unwrap_or_default()
        });
        parts[0] = self.major;
        let [major, minor, patch, update] = parts;
        let path = display_path(&self.executable.to_string_lossy());
        format!("Java {major} ({major}.{minor}.{patch}.{update}): {path}")
    }

    async fn probe(executable: PathBuf) -> Option<Self> {
        let (major, version) = probe_java(&executable).await?;
        Some(Self {
            executable,
            version,
            major,
        })
    }
}

pub fn display_path(path: &str) -> String {
    if let Some(server) = path.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{server}");
    }
    path.strip_prefix(r"\\?\").unwrap_or(path).to_owned()
}

pub async fn inspect_import(path: &Path) -> Option<JavaInstallation> {
    let name = path.file_name()?;
    let executable = if name.eq_ignore_ascii_case("javaw.exe") {
        path.with_file_name("java.exe")
    } else if name.eq_ignore_ascii_case("java.exe") {
        path.to_path_buf()
    } else {
        return None;
    };
    let executable = tokio::fs::canonicalize(executable).await.ok()?;
    JavaInstallation::probe(executable).await
}

pub async fn find_java(
    roots: Vec<PathBuf>,
    configured: String,
    imported: Vec<PathBuf>,
) -> Vec<JavaInstallation> {
    let candidates = tokio::task::spawn_blocking(move || candidates(roots, &configured, imported))
        .await
        .unwrap_or_default();
    let mut found: Vec<_> = stream::iter(candidates.into_iter().map(JavaInstallation::probe))
        .buffer_unordered(4)
        .filter_map(std::future::ready)
        .collect()
        .await;
    sort_installations(&mut found);
    found
}

pub fn sort_installations(installations: &mut [JavaInstallation]) {
    installations.sort_by_cached_key(|java| {
        let numbers: Vec<_> = java
            .version
            .split(|c: char| !c.is_ascii_digit())
            .filter_map(|part| part.parse::<u32>().ok())
            .collect();
        (
            Reverse(java.major),
            Reverse(numbers),
            java.executable.clone(),
        )
    });
}

fn candidates(
    roots: Vec<PathBuf>,
    configured: &str,
    mut executables: Vec<PathBuf>,
) -> Vec<PathBuf> {
    let configured = configured.trim().trim_matches('"');
    if !configured.is_empty() {
        let path = PathBuf::from(configured);
        let executable = if path.is_dir() {
            path.join("bin").join("java.exe")
        } else {
            path
        };
        executables.push(executable);
    }
    if let Some(path) = env::var_os("PATH") {
        executables.extend(
            env::split_paths(&path)
                .filter(|dir| dir.is_absolute())
                .map(|dir| dir.join("java.exe")),
        );
    }

    let mut folders = Vec::new();
    for root in roots {
        folders.extend([root.join("runtime"), root.join("java")]);
    }
    for var in ["JAVA_HOME", "JDK_HOME"] {
        if let Some(path) = env::var_os(var).filter(|path| !path.is_empty()) {
            executables.push(PathBuf::from(path).join("bin").join("java.exe"));
        }
    }
    for (var, relative_paths) in [
        (
            "APPDATA",
            &[
                r".minecraft\runtime",
                r".hmcl\java",
                r"ATLauncher\runtimes\minecraft",
                r"ModrinthApp\meta\java_versions",
                r"PrismLauncher\java",
            ][..],
        ),
        (
            "LOCALAPPDATA",
            &[
                r".ftba\bin\runtime",
                r"Packages\Microsoft.4297127D64EC6_8wekyb3d8bbwe\LocalCache\Local\runtime",
                r"Programs\Eclipse Adoptium",
            ],
        ),
        (
            "USERPROFILE",
            &[
                r".jdks",
                r".sdkman\candidates\java",
                r"curseforge\minecraft\Install\runtime",
                r"Documents\Curse\Minecraft\Install\runtime",
            ],
        ),
        (
            "ProgramFiles",
            &[
                "Java",
                "Eclipse Adoptium",
                "Amazon Corretto",
                "Zulu",
                "BellSoft",
                "Semeru",
            ],
        ),
        (
            "ProgramFiles(x86)",
            &[r"Minecraft Launcher\runtime", r"Minecraft\runtime"],
        ),
    ] {
        if let Some(base) = env::var_os(var).filter(|path| !path.is_empty()) {
            let base = PathBuf::from(base);
            folders.extend(relative_paths.iter().map(|relative| base.join(relative)));
        }
    }
    if let Some(base) = env::var_os("ProgramFiles").filter(|path| !path.is_empty()) {
        let vendor = PathBuf::from(base).join("Microsoft");
        folders.extend(
            fs::read_dir(vendor)
                .into_iter()
                .flatten()
                .filter_map(Result::ok)
                .filter_map(|entry| {
                    entry
                        .file_name()
                        .to_str()?
                        .starts_with("jdk-")
                        .then(|| entry.path())
                }),
        );
    }

    let mut visited = HashSet::new();
    for folder in folders {
        scan_folder(&folder, 6, &mut visited, &mut executables);
    }
    let mut unique = HashSet::new();
    executables
        .into_iter()
        .filter_map(|path| fs::canonicalize(path).ok())
        .filter(|path| path.is_file() && unique.insert(path.to_string_lossy().to_ascii_lowercase()))
        .collect()
}

fn scan_folder(
    path: &Path,
    depth: u8,
    visited: &mut HashSet<PathBuf>,
    executables: &mut Vec<PathBuf>,
) {
    if !fs::symlink_metadata(path)
        .is_ok_and(|metadata| metadata.is_dir() && !is_redirected(&metadata))
        || !visited.insert(path.to_path_buf())
    {
        return;
    }
    let direct = path.join("java.exe");
    let bin = path.join("bin").join("java.exe");
    if bin.is_file() {
        executables.push(bin);
    } else if direct.is_file() {
        executables.push(direct);
    } else if depth > 0 {
        for entry in fs::read_dir(path)
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
        {
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                scan_folder(&entry.path(), depth - 1, visited, executables);
            }
        }
    }
}

pub(crate) async fn probe_java(path: &Path) -> Option<(u32, String)> {
    let probe = if path
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("javaw.exe"))
    {
        path.with_file_name("java.exe")
    } else {
        path.to_path_buf()
    };
    let run = java_command(&probe)
        .kill_on_drop(true)
        .args(["-XshowSettings:properties", "-version"])
        .output();
    let output = tokio::time::timeout(Duration::from_secs(8), run)
        .await
        .ok()?
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let settings = String::from_utf8_lossy(&output.stderr);
    let property = |name: &str| {
        settings.lines().find_map(|line| {
            let (key, value) = line.trim().split_once(" = ")?;
            (key == name).then_some(value.trim())
        })
    };
    if !matches!(property("os.arch"), Some("amd64" | "x86_64")) {
        return None;
    }
    let specification = property("java.specification.version")?;
    let major = specification.trim_start_matches("1.").parse().ok()?;
    Some((
        major,
        property("java.version").unwrap_or(specification).to_owned(),
    ))
}
