fn main() {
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
    let product_version = env::var("CARGO_PKG_VERSION").expect("Cargo package version");
    fs::write(
        output_dir.join("launcher-version.h"),
        format!(
            "#define LCL_VERSION_NUM {major},{minor},{patch},0\n\
             #define LCL_FILE_VERSION \"{major}.{minor}.{patch}.0\"\n\
             #define LCL_PRODUCT_VERSION \"{product_version}\"\n"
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
