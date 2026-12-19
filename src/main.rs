#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod auth;
#[cfg(windows)]
mod authenticode;
mod datapacks;
mod forge_loaders;
mod game;
mod game_session;
mod instance_files;
mod instance_mod;
mod instance_pack;
mod instance_rename;
mod instance_presentation;
mod instance_servers;
mod instance_shader;
mod instance_world;
mod java_discovery;
mod launch_diagnostics;
mod launch_logs;
mod launcher_update;
mod light_loaders;
mod loaders;
mod memory;
mod mod_index;
mod mod_repair;
mod optifine;
mod personalization;
mod recycle_bin;
mod remote_jar;
mod resources;
#[cfg(windows)]
mod single_instance;
mod skins;
mod splash;
mod startup;
mod ui;
#[cfg(windows)]
mod webview_runtime;

pub(crate) const LAUNCHER_VERSION: &str = env!("LCL_VERSION_ID");
pub(crate) const LAUNCHER_USER_AGENT: &str = concat!("LightCraftLauncher/", env!("LCL_VERSION_ID"));

use base64::{Engine, engine::general_purpose::STANDARD};
use dioxus::{
    desktop::{Config, LogicalSize, WindowBuilder},
    prelude::*,
};

#[cfg(windows)]
use dioxus::desktop::tao::{
    dpi::{PhysicalPosition, PhysicalSize},
    platform::windows::{IconExtWindows, MonitorHandleExtWindows, WindowBuilderExtWindows},
    window::{Icon, Window},
};
#[cfg(windows)]
use windows_sys::Win32::{
    Graphics::Gdi::{GetMonitorInfoW, MONITORINFO},
    UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSMICON, SM_CYSMICON},
};

#[cfg(windows)]
const WINDOW_ICON_RESOURCE: u16 = 2;

fn main() {
    #[cfg(windows)]
    let restart = launcher_update::restart_token();
    #[cfg(windows)]
    let _instance = match single_instance::LauncherInstance::claim(restart.is_some()) {
        Ok(Some(instance)) => instance,
        Ok(None) => return,
        Err(error) => {
            startup_error(&format!("无法检查启动器是否已在运行。\n\n{error}"));
            return;
        }
    };
    let paths = match prepare_webview() {
        Ok(paths) => paths,
        Err(error) => {
            startup_error(&format!("{error:#}"));
            return;
        }
    };
    #[cfg(windows)]
    {
        if let Some(token) = restart {
            launcher_update::finish_restart(&paths.cache, token);
        }
        launcher_update::cleanup_stale_previous(&paths.cache);
    }
    let wallpaper = STANDARD.encode(include_bytes!("../assets/lighthouse.webp"));
    let app_icon = STANDARD.encode(include_bytes!("../assets/lcl-logo-main.ico"));
    let css = include_str!("../assets/launcher.css");
    let instance_resources_css = include_str!("../assets/instance-resources.css");
    let linear_css = include_str!("../assets/linear.css");
    let winui_css = include_str!("../assets/winui.css");
    let material_css = include_str!("../assets/material.css");
    let material_download_css = include_str!("../assets/material-download.css");
    let download_css = concat!(
        include_str!("../assets/linear-download.css"),
        include_str!("../assets/winui-download.css"),
    );
    let select_opening = include_str!("../assets/select-opening.js");
    let mut version_icons = String::new();
    for (category, bytes) in [
        (
            "release",
            include_bytes!("../assets/version-icons/grass_block.webp").as_slice(),
        ),
        (
            "snapshot",
            include_bytes!("../assets/version-icons/dirt_path.webp").as_slice(),
        ),
        (
            "april_fools",
            include_bytes!("../assets/version-icons/gold_block.webp").as_slice(),
        ),
        (
            "old",
            include_bytes!("../assets/version-icons/cobblestone.webp").as_slice(),
        ),
    ] {
        use std::fmt::Write;
        let _ = write!(
            version_icons,
            "--version-icon-{category}:url('data:image/webp;base64,{}');",
            STANDARD.encode(bytes)
        );
    }
    let head = format!(
        r#"<meta name="color-scheme" content="dark"><style>:root{{--app-icon:url('data:image/x-icon;base64,{app_icon}');{version_icons}}}:where(.launcher[data-theme="classic"]){{--wallpaper:url('data:image/webp;base64,{wallpaper}')}}{css}{instance_resources_css}{linear_css}{winui_css}{download_css}{material_css}{material_download_css}</style><script>{select_opening}</script>"#
    );
    let window = WindowBuilder::new()
        .with_title("Light Craft Launcher")
        .with_decorations(false)
        .with_inner_size(LogicalSize::new(1160.0, 717.0))
        .with_min_inner_size(LogicalSize::new(840.0, 480.0))
        .with_resizable(true);
    #[cfg(windows)]
    // An explicit point inside the primary monitor makes Tao use its DPI at creation.
    let window = window
        .with_position(PhysicalPosition::new(1, 1))
        .with_window_classname(single_instance::WINDOW_CLASS)
        .with_window_icon(Icon::from_resource(WINDOW_ICON_RESOURCE, Some(small_icon_size())).ok())
        .with_taskbar_icon(Icon::from_resource(WINDOW_ICON_RESOURCE, None).ok());

    let config = Config::new()
        .with_window(window)
        .with_menu(None)
        .with_data_directory(paths.cache.join("WebView2"))
        .with_background_color((10, 10, 11, 255))
        .with_custom_head(head);
    let config = personalization::media::configure(config, paths.data);
    #[cfg(windows)]
    let config = config
        // This replaces Wry's defaults, so keep the argument list minimal.
        // Autoplay is needed only for local muted background videos.
        .with_windows_browser_args(concat!(
            "--disable-features=msWebOOUI,msPdfOOUI ",
            "--autoplay-policy=no-user-gesture-required ",
            "--enable-features=OverlayScrollbar",
        ))
        .with_on_window(|window, _| center_startup_window(&window));

    LaunchBuilder::desktop()
        .with_cfg(config)
        .launch(ui::Launcher);
}

#[cfg(windows)]
fn small_icon_size() -> PhysicalSize<u32> {
    // The launcher's initial window is positioned on the primary monitor.
    unsafe {
        PhysicalSize::new(
            GetSystemMetrics(SM_CXSMICON).max(0) as u32,
            GetSystemMetrics(SM_CYSMICON).max(0) as u32,
        )
    }
}

fn prepare_webview() -> anyhow::Result<startup::LauncherPaths> {
    let paths = startup::LauncherPaths::for_current_executable()?;
    paths.prepare_cache_dir()?;
    #[cfg(windows)]
    webview_runtime::ensure_installed(&paths.cache)?;
    Ok(paths)
}

fn startup_error(error: &str) {
    eprintln!("{error}");
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
        let message =
            format!("无法启动 Light Craft Launcher。\n\n{error}\n\n请解决上述问题后重新启动。")
                .encode_utf16()
                .chain([0])
                .collect::<Vec<_>>();
        // The null owner is valid before the main window exists.
        unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                message.as_ptr(),
                windows_sys::core::w!("Light Craft Launcher"),
                MB_OK | MB_ICONERROR,
            );
        }
    }
}

#[cfg(windows)]
fn center_startup_window(window: &Window) {
    let Some(monitor) = window.primary_monitor() else {
        return;
    };
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..MONITORINFO::default()
    };
    // The native monitor handle belongs to Tao and the output buffer is sized above.
    let has_work_area = unsafe { GetMonitorInfoW(monitor.hmonitor() as _, &mut info) != 0 };
    let (left, top, width, height) = if has_work_area {
        let area = info.rcWork;
        (
            area.left,
            area.top,
            area.right - area.left,
            area.bottom - area.top,
        )
    } else {
        let position = monitor.position();
        let size = monitor.size();
        (
            position.x,
            position.y,
            size.width as i32,
            size.height as i32,
        )
    };
    let size = window.outer_size();
    window.set_outer_position(PhysicalPosition::new(
        left + (width - size.width as i32) / 2,
        top + (height - size.height as i32) / 2,
    ));
}
