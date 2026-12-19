// Keep the id in sync with LCL/latest_version.json; local builds use the fallback time.
const VERSION_ID: &str = "26w51c";
const DEFAULT_VERSION_TIME: &str = "2026-12-20T01:53 +08:00";

fn main() {
    println!("cargo:rerun-if-env-changed=LCL_VERSION_TIME");
    let version_time = std::env::var("LCL_VERSION_TIME")
        .ok()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| DEFAULT_VERSION_TIME.to_owned());
    assert!(
        !version_time.contains(['\r', '\n']),
        "LCL_VERSION_TIME 不能包含换行符"
    );
    println!("cargo:rustc-env=LCL_VERSION_ID={VERSION_ID}");
    println!("cargo:rustc-env=LCL_VERSION_TIME={version_time}");
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        embed_windows_resources();
    }
}

#[cfg(windows)]
fn embed_windows_resources() {
    use std::{env, fs, path::PathBuf, process::Command};

    let script = "assets/launcher-icons.rc";
    println!("cargo:rerun-if-changed={script}");
    println!("cargo:rerun-if-changed=assets/lcl-logo-main.ico");
    println!("cargo:rerun-if-changed=assets/lcl-logo.ico");

    let architecture = env::var("CARGO_CFG_TARGET_ARCH").expect("Cargo target architecture");
    let compiler = find_msvc_tools::find_windows_sdk(&architecture)
        .and_then(|sdk| {
            sdk.path()
                .map(|path| path.join("rc.exe"))
                .find(|path| path.is_file())
        })
        .unwrap_or_else(|| PathBuf::from("rc.exe"));
    let output_dir = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo build output directory"));
    let [major, minor, patch] = [
        "CARGO_PKG_VERSION_MAJOR",
        "CARGO_PKG_VERSION_MINOR",
        "CARGO_PKG_VERSION_PATCH",
    ]
    .map(|name| {
        env::var(name)
            .expect("Cargo package version component")
            .parse::<u16>()
            .expect("Windows version components must fit in 16 bits")
    });
    fs::write(
        output_dir.join("launcher-version.h"),
        format!(
            "#define LCL_VERSION_NUM {major},{minor},{patch},0\n\
             #define LCL_FILE_VERSION \"{major}.{minor}.{patch}.0\"\n\
             #define LCL_PRODUCT_VERSION \"{VERSION_ID}\"\n"
        ),
    )
    .expect("Write Windows resource version header");

    let output = output_dir.join("launcher.res");
    let status = Command::new(compiler)
        .args(["/nologo", "/I"])
        .arg(&output_dir)
        .arg("/fo")
        .arg(&output)
        .arg(script)
        .status()
        .expect("Run rc.exe from the Windows SDK");
    assert!(
        status.success(),
        "Compile Windows launcher resources: {status}"
    );
    println!(
        "cargo:rustc-link-arg-bin=LightCraftLauncher={}",
        output.display()
    );
}
