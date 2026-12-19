use std::{path::PathBuf, time::Duration};

use dioxus::{
    desktop::{
        tao::event::{Event, WindowEvent},
        use_window, use_wry_event_handler,
    },
    prelude::*,
};
use tokio::time::sleep;

use crate::{
    app::{
        AccountEntry, AccountId, App, Catalog, InstanceKey, LibrarySource, Notice, Page,
        Preferences, ResourceDownload, StartupAnimation, TransferProgress,
    },
    game::{self, DownloadSource, FabricApiChoice},
    instance_presentation,
    loaders::{self, LoaderKind, LoaderVersion},
    personalization::{BackgroundKind, BackgroundSlot, Backgrounds, DEFAULT_THEME, LauncherTheme},
    resources::{self, Project, ResourceKind},
    splash,
    startup::{self, LauncherPaths},
};

mod command_bar;
mod controls;
mod flat_world_editor;
mod instance_resources;
mod instance_settings;
mod java_picker;
mod launch_failure;
mod launcher_update;
mod linear;
mod linear_download;
mod material;
mod material_download;
mod mcjre_update;
mod more;
mod resource_detail;
mod running_instances;
mod winui;
mod winui_download;
use command_bar::CommandBar;
use controls::{
    BackButton, Button, ButtonVariant, ConfirmDialog, DismissLayer, Form, IconButton, Label, NumberField,
    PageHeading, PageTab, PageTabs, Pagination, PickerItem, PickerMenu, PickerTrigger, Progress,
    SearchInput, SegmentOption, SegmentedControl, Select, SelectOption, Switch, TextInput,
};
use instance_settings::InstanceSettings;
use java_picker::{JavaDownloadSetting, JavaPicker};
use launch_failure::LaunchFailureModal;
use launcher_update::{LauncherSettings, LauncherUpdateModal};
use mcjre_update::McjreUpdateModal;
use more::More;
use resource_detail::ResourceDetail;
use running_instances::{QuickLaunchAction, RunningInstances};

#[component]
pub fn Launcher() -> Element {
    let mut splash_visible = use_signal(|| true);
    let mut startup_ready = use_signal(|| false);
    let window = use_window();
    #[cfg(windows)]
    use_hook({
        let window = window.clone();
        move || {
            if let Err(error) = crate::webview_runtime::disable_autofill(&window.webview) {
                eprintln!("无法关闭 WebView2 自动填充：{error}");
            }
        }
    });
    let bootstrap = use_resource(|| async {
        tokio::task::spawn_blocking(|| {
            let paths =
                LauncherPaths::for_current_executable().map_err(|error| format!("{error:#}"))?;
            startup::prepare_data_dir(&paths).map_err(|error| format!("{error:#}"))?;
            let mut warning = startup::migrate_data_dir(&paths)
                .err()
                .map(|error| format!("{error:#}"));
            let (preferences, animation) = match Preferences::load_at_startup(&paths, &mut warning) {
                Ok((preferences, animation)) => (Ok(preferences), animation),
                Err(error) => (Err(format!("{error:#}")), StartupAnimation::Full),
            };
            let mut backgrounds = Backgrounds::default();
            if let Ok(settings) = &preferences {
                for slot in [BackgroundSlot::Classic, BackgroundSlot::WinUi] {
                    let Some(name) = settings.background_name(slot) else {
                        continue;
                    };
                    match crate::personalization::load_background(&paths.data, slot, name) {
                        Ok(url) => backgrounds.set(slot, Some(url)),
                        Err(error) => {
                            warning.get_or_insert_with(|| format!("读取背景失败：{error:#}"));
                        }
                    }
                }
            }
            Ok::<_, String>((paths, preferences, warning, animation, backgrounds))
        })
        .await
        .map_err(|error| error.to_string())?
    });
    let bootstrap = bootstrap.read().clone();
    let ready = startup_ready() || matches!(&bootstrap, Some(Err(_)));
    let animation = bootstrap.as_ref().map(|result| {
        result
            .as_ref()
            .map_or(StartupAnimation::Full, |entry| entry.3)
    });
    rsx! {
        match bootstrap {
            Some(Ok((paths, preferences, warning, _, backgrounds))) => rsx! {
                LauncherApp { paths, preferences, backgrounds, warning, loading: splash_visible(), on_ready: move |_| startup_ready.set(true) }
            },
            Some(Err(error)) => rsx! {
                main { class: "launcher startup-status", "data-theme": LauncherTheme::default().value(), inert: splash_visible().then_some(""),
                    section { class: "panel empty",
                        h2 { "无法打开启动器数据目录" }
                        p { "{error}" }
                        Button { onclick: move |_| window.close(), "关闭" }
                    }
                }
            },
            None => rsx! {
                main { class: "launcher startup-status", "data-theme": LauncherTheme::default().value(), inert: splash_visible().then_some(""),
                    p { role: "status", "正在准备启动器数据…" }
                }
            },
        }
        if splash_visible() && let Some(animation) = animation {
            splash::Splash { ready, animation, on_done: move |_| splash_visible.set(false) }
        }
    }
}

#[component]
fn LauncherApp(
    paths: LauncherPaths,
    preferences: Result<Preferences, String>,
    backgrounds: Backgrounds,
    warning: Option<String>,
    loading: bool,
    on_ready: EventHandler<()>,
) -> Element {
    use_context_provider(instance_resources::ResourceListingCache::default);
    let mut app = App::use_state(paths, preferences, backgrounds, warning, on_ready);
    let theme = use_memo(move || app.preferences.read().theme);
    let material_palette = use_memo(move || app.preferences.read().material_palette);
    let material_mode = use_memo(move || app.preferences.read().material_mode);
    let winui_mode = use_memo(move || app.preferences.read().winui_mode);
    let mut pane = use_signal(winui::Pane::default);
    let launcher_prompt = use_memo(move || {
        let update = app.launcher_update.read();
        let mcjre = app.mcjre.read();
        update.show_prompt() && (update.busy() || (!mcjre.checking && !mcjre.show_prompt))
    });
    let page = (app.page)();
    let instance_detail = (app.instance_detail)();
    let detail = (app.download_detail)();
    let resource_detail = (app.resource_detail)();
    let surface = instance_detail
        .as_ref()
        .map(|key| format!("instance-{}", key.id))
        .or_else(|| {
            detail
                .as_ref()
                .map(|version| format!("download-{}", version.id))
        })
        .or_else(|| {
            resource_detail
                .as_ref()
                .map(|project| format!("resource-{}", project.id))
        });

    rsx! {
        main {
            class: "launcher launcher-layout desktop",
            "data-theme": theme().value(),
            "data-md3-palette": (theme() == LauncherTheme::MaterialDesign).then(|| material_palette().value()),
            "data-md3-mode": (theme() == LauncherTheme::MaterialDesign).then(|| material_mode().value()),
            "data-winui-mode": (theme() == LauncherTheme::WinUi).then(|| winui_mode().value()),
            inert: loading.then_some(""),
            onmounted: move |_| async move {
                let _ = document::eval(include_str!("../assets/tooltips.js")).await;
                let _ = document::eval(include_str!("../assets/overflow-text.js")).await;
                let mut shortcuts = document::eval(include_str!("../assets/navigation-shortcuts.js"));
                while let Ok(action) = shortcuts.recv::<String>().await {
                    match action.as_str() {
                        "compact" => pane.set(winui::Pane::Compact),
                        "wide" => pane.set(winui::Pane::Expanded),
                        "escape" if *pane.peek() == winui::Pane::Overlay => {
                            pane.set(winui::Pane::Compact);
                            document::eval("document.getElementById('winui-pane-toggle')?.focus()");
                        }
                        "back" => { app.go_back(); }
                        "forward" => { app.go_forward(); }
                        "escape" => {
                            app.notice.set(None);
                            if *app.account_open.peek() { app.account_open.set(false); }
                            else { app.return_to_parent(); }
                        }
                        _ => {}
                    }
                }
            },
            if theme() == LauncherTheme::Classic {
                AppearanceStyle { app }
                BackgroundStyle { app }
                div { class: "page-shade" }
            }
            if theme() == LauncherTheme::WinUi {
                winui::Shell { app, page, pane }
            } else if theme() == LauncherTheme::LinearStyle {
                linear::Shell { app, page }
            } else if theme() == LauncherTheme::MaterialDesign {
                material::Shell { app, page }
            } else {
                Header { app, page }
            }
            if page == Page::Home {
                Home { app, theme: theme() }
            } else {
                div { class: "page-scroll", key: "{surface.as_deref().unwrap_or(page.icon())}",
                    div { class: "page-body", class: if page == Page::Download { "download-center" }, "data-page": page.icon(),
                        match page {
                            Page::Library => match instance_detail {
                                Some(instance_key) => rsx! { InstanceSettings { app, instance_key } },
                                None => rsx! { Library { app } },
                            },
                            Page::Download => match (detail, resource_detail) {
                                (Some(version), _) => rsx! { DownloadDetail { app, version } },
                                (_, Some(project)) => rsx! { ResourceDetail { key: "{project.id}", app, project, kind: (app.resource_kind)() } },
                                _ => rsx! { Downloads { app } },
                            },
                            Page::Settings => rsx! { Settings { app } },
                            Page::More => rsx! { More { app } },
                            Page::Accounts => rsx! { AccountCenter { app } },
                            Page::Home => unreachable!(),
                        }
                    }
                }
            }
            AccountOverlay { app }
            if !loading {
                NoticeLayer { app }
                if app.launch_failure.read().is_some() {
                    LaunchFailureModal { app }
                } else if let Some(source) = (app.converter_request)() {
                    ConfirmDialog {
                        id: "converter-dialog", title_id: "converter-title", description_id: "converter-details",
                        title: "下载视频转码组件？",
                        description: "此视频需要转换为兼容的 MP4。将从 GitHub 下载并校验 FFmpeg（约 114 MiB），以后可以离线使用。原视频不会被修改。",
                        confirm_label: "下载并转换",
                        on_cancel: move |_| app.converter_request.set(None),
                        on_confirm: move |_| app.install_converter(source.clone()),
                    }
                } else if launcher_prompt() {
                    LauncherUpdateModal { app }
                } else {
                    McjreUpdateModal { app }
                }
            }
        }
    }
}

fn color_luminance(color: [u8; 3]) -> f64 {
    let [red, green, blue] = color.map(|component| {
        let component = f64::from(component) / 255.0;
        if component <= 0.04045 {
            component / 12.92
        } else {
            ((component + 0.055) / 1.055).powf(2.4)
        }
    });
    0.2126 * red + 0.7152 * green + 0.0722 * blue
}

#[component]
fn AppearanceStyle(app: App) -> Element {
    let theme_color = use_memo(move || app.preferences.read().theme_color.clone());
    let theme_color = theme_color();
    let color = theme_color
        .as_deref()
        .and_then(|value| value.strip_prefix('#'))
        .filter(|value| value.len() == 6 && value.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .and_then(|value| u32::from_str_radix(value, 16).ok());
    let Some(rgb) = color else {
        return rsx! {};
    };
    let [_, red, green, blue] = rgb.to_be_bytes();
    let mut accent = [red, green, blue];
    let (foreground, hover_tint) = if color_luminance(accent) >= 0.179 {
        ("#000", "#fff")
    } else {
        ("#fff", "#000")
    };
    // Lift dark hues for legible text while retaining the selected button fill.
    while color_luminance(accent) < 0.36 {
        accent = accent.map(|channel| channel + (255 - channel).div_ceil(12));
    }
    let [red, green, blue] = accent;
    let stylesheet = format!(
        ".launcher-layout {{--theme-color:#{rgb:06x};--theme-foreground:{foreground};\
         --theme-hover:color-mix(in srgb,var(--theme-color) 88%,{hover_tint});\
         --theme-outline:color-mix(in srgb,var(--accent) 38%,transparent);\
         --accent:#{red:02x}{green:02x}{blue:02x};--active:var(--accent);}}"
    );
    rsx! { style { {stylesheet} } }
}

#[component]
fn BackgroundStyle(mut app: App) -> Element {
    let backgrounds = app.backgrounds.read();
    let Some(background) = backgrounds.get(BackgroundSlot::Classic) else {
        return rsx! {};
    };
    let url = &background.url;
    let name = app
        .preferences
        .read()
        .background_image
        .clone()
        .unwrap_or_default();
    rsx! {
        match background.kind {
            BackgroundKind::Image => rsx! {
                style { ".launcher-layout[data-theme=classic] {{ --wallpaper:url('{url}'); }}" }
            },
            BackgroundKind::Video => rsx! {
                video { class: "dynamic-background", key: "{name}", aria_hidden: true, tabindex: "-1", inert: "",
                    muted: true, r#loop: true, playsinline: true, "disablepictureinpicture": "",
                    src: "{url}",
                    onmounted: move |_| {
                        document::eval("const v = document.querySelector('video.dynamic-background');
                            if (v) { v.muted = true; if (!document.hidden) v.play().catch(() => {}); }");
                    },
                    onerror: move |_| {
                        if app.preferences.peek().background_image.as_ref() == Some(&name) {
                            app.backgrounds.write().set(BackgroundSlot::Classic, None);
                            app.notify("无法播放背景视频", "已恢复默认背景。", true);
                        }
                    }
                }
            },
            BackgroundKind::Web => rsx! {
                iframe { class: "dynamic-background", key: "{name}", aria_hidden: true, tabindex: "-1", inert: "",
                    "sandbox": "allow-scripts", "referrerpolicy": "no-referrer",
                    allow: "autoplay 'none'; camera 'none'; microphone 'none'; geolocation 'none'; fullscreen 'none'",
                    src: "{url}"
                }
            },
        }
    }
}

#[component]
fn NoticeLayer(app: App) -> Element {
    rsx! {
        for notice in (app.notice)().into_iter() {
            NoticeToast { key: "{notice.id}", app, notice }
        }
    }
}

#[component]
fn NoticeToast(app: App, notice: Notice) -> Element {
    let notice_id = notice.id;
    let icon = if notice.error { "info" } else { "check" };
    let duration = if app.preferences.read().theme == LauncherTheme::MaterialDesign {
        Duration::from_secs(4)
    } else {
        Duration::from_secs(5)
    };
    rsx! {
        aside {
            class: if notice.error { "toast error" } else { "toast" },
            role: if notice.error { "alert" } else { "status" },
            Icon { name: icon }
            div {
                strong { "{notice.title}" }
                if !notice.detail.is_empty() { p { "{notice.detail}" } }
            }
            IconButton { icon: "close", label: "关闭消息", tooltip: false,
                onclick: move |_| app.dismiss_notice(notice_id) }
            NoticeCountdown { duration, on_expire: move |_| app.dismiss_notice(notice_id) }
        }
    }
}

#[component]
fn NoticeCountdown(duration: Duration, on_expire: EventHandler<()>) -> Element {
    use_future(move || async move {
        sleep(duration).await;
        on_expire.call(());
    });

    let duration_ms = duration.as_millis();
    rsx! {
        div { class: "toast-countdown", style: "--toast-duration: {duration_ms}ms", aria_hidden: true }
    }
}

#[component]
fn Header(app: App, page: Page) -> Element {
    let drag = use_window();
    rsx! {
        header { class: "topbar",
            onmousedown: move |e| {
                if e.client_coordinates().y < 55.0
                    && e.trigger_button() == Some(dioxus::html::input_data::MouseButton::Primary)
                {
                    drag.drag();
                }
            },
            div { class: "main-pill",
                div { class: "brand", "Light Craft Launcher" }
                MainNavigation { app, page }
            }
            div { class: "header-actions",
                DownloadFloat { app }
                AccountTrigger { app }
                WindowControls {}
            }
        }
    }
}

#[component]
fn MainNavigation(app: App, page: Page) -> Element {
    let mut hovered_nav = use_signal(|| None::<Page>);
    let highlighted = hovered_nav().unwrap_or(page);
    let nav_index = Page::ALL.iter().position(|item| *item == highlighted);
    let page_index = Page::ALL.iter().position(|item| *item == page);
    let nav_index_value = nav_index.unwrap_or_default();
    let page_index_value = page_index.unwrap_or_default();
    rsx! {
        nav { "aria-label": "主导航", style: "--nav-index: {nav_index_value}; --page-index: {page_index_value}",
            "data-unselected": nav_index.is_none(),
            "data-page-unselected": page_index.is_none(),
            onpointerleave: move |_| hovered_nav.set(None),
            for item in Page::ALL {
                NavButton { app, item, active: item == page, on_hover: move |_| hovered_nav.set(Some(item)) }
            }
        }
    }
}

#[component]
fn AccountTrigger(mut app: App) -> Element {
    let account = app.active_account();
    rsx! {
        PickerTrigger {
            variant: ButtonVariant::Plain,
            class: if account.is_some() { "account-pill" } else { "account-pill no-account" },
            label: "选择账号", expanded: (app.account_open)(), popup_id: "account-menu",
            onmousedown: |e: MouseEvent| e.stop_propagation(),
            onclick: move |_| app.account_open.toggle(),
            if let Some(ref account) = account {
                Avatar { app, microsoft: account.id == AccountId::Microsoft }
                span { class: "account-name", "{account.name}" }
            } else {
                span { class: "avatar account-placeholder", "aria-hidden": true,
                    Icon { name: "user" }
                }
                span { "无可用账号" }
            }
        }
    }
}

#[component]
fn AccountOverlay(mut app: App) -> Element {
    rsx! {
        if (app.account_open)() {
            DismissLayer { class: "dismiss-layer", on_dismiss: move |_| app.account_open.set(false) }
            AccountMenu { app }
        }
    }
}

#[component]
fn WindowControls() -> Element {
    let window = use_window();
    let mut maximized = use_signal(|| window.window.is_maximized());
    let event_window = window.clone();
    use_wry_event_handler(move |event, _| {
        if let Event::WindowEvent {
            window_id,
            event: WindowEvent::Resized(_),
            ..
        } = event
            && *window_id == event_window.id()
        {
            let now_maximized = event_window.window.is_maximized();
            if now_maximized != *maximized.peek() {
                maximized.set(now_maximized);
            }
        }
    });
    let minimize = window.clone();
    let maximize = window.clone();
    let (label, icon) = if maximized() {
        ("还原", "restore-window")
    } else {
        ("最大化", "maximize-window")
    };
    rsx! {
        div { class: "window-controls", role: "group", "aria-label": "窗口控制",
            IconButton { icon: "minus", label: "最小化",
                onmousedown: |e: MouseEvent| e.stop_propagation(),
                onclick: move |_| minimize.window.set_minimized(true) }
            IconButton { icon, label,
                onmousedown: |e: MouseEvent| e.stop_propagation(),
                onclick: move |_| maximize.toggle_maximized() }
            IconButton { icon: "close", label: "关闭", class: "window-close",
                onmousedown: |e: MouseEvent| e.stop_propagation(),
                onclick: move |_| window.close() }
        }
    }
}

#[component]
fn NavButton(app: App, item: Page, active: bool, on_hover: EventHandler<()>) -> Element {
    let mut released = use_signal(|| false);
    rsx! {
        Button {
            variant: ButtonVariant::Plain,
            class: if active { "nav-button active" } else { "nav-button" },
            "aria-label": item.label(),
            "data-tooltip": item.label(),
            "aria-current": if active { "page" } else { "false" },
            "data-released": released(),
            onmousedown: |e: MouseEvent| e.stop_propagation(),
            onpointerenter: move |_| on_hover.call(()),
            onpointerdown: move |_| released.set(false),
            onclick: move |_| {
                released.set(true);
                app.navigate(item);
            },
            onanimationend: move |_| released.set(false),
            Icon { name: item.icon() }
        }
    }
}

#[component]
fn Home(app: App, theme: LauncherTheme) -> Element {
    let latest_session = use_memo(move || {
        use crate::app::InstanceSessionState;

        let sessions = app.sessions.read();
        sessions
            .iter()
            .rfind(|session| matches!(session.state, InstanceSessionState::Running { .. }))
            .or_else(|| sessions.last())
            .map(|session| (session.key.clone(), session.name.clone()))
    });
    let latest_session = latest_session();
    let selected = app.quick_play();
    let source = app.preferences.read().library_source.clone();
    let picker_source = source.clone();
    let versions = source
        .as_ref()
        .map(|source| app.library_instances(source))
        .unwrap_or_default();
    let current_version = selected
        .as_ref()
        .filter(|(key, _)| source.as_ref() == Some(&key.source))
        .filter(|(key, _)| versions.iter().any(|instance| instance.id == key.id))
        .map(|(key, _)| key.id.as_str());
    let latest_session = latest_session.filter(|_| theme != LauncherTheme::LinearStyle);
    let display_key = latest_session
        .as_ref()
        .map(|(key, _)| key)
        .or_else(|| selected.as_ref().map(|(key, _)| key));
    let display_loader = display_key.and_then(|key| match &selected {
        Some((selected_key, instance)) if key == selected_key => Some(instance.loader),
        _ => app.describe(key).map(|instance| instance.loader),
    });
    let edition = if let Some((_, name)) = &latest_session {
        format!("Java Edition · {name}")
    } else if let Some((_, instance)) = &selected {
        format!("Java Edition · {}", instance_title(instance))
    } else {
        "Java Edition".into()
    };
    rsx! {
        div { class: "home-launch-area",
            if theme == LauncherTheme::WinUi {
                PageHeading { title: "快速启动" }
            } else if theme == LauncherTheme::LinearStyle {
                h1 { class: "linear-home-title", "快速启动" }
            } else if theme == LauncherTheme::MaterialDesign {
                h1 { class: "material-home-title", "快速启动" }
            }
            RunningInstances { app }
            section { class: "launch-dock", aria_label: "快速启动",
                div { class: "launch-info",
                    if theme == LauncherTheme::WinUi {
                        winui::LaunchBackground { app }
                    }
                    if theme == LauncherTheme::LinearStyle {
                        Icon { name: "cube" }
                    } else {
                        InstanceIcon { app, class: "launch-icon", instance_key: display_key.cloned(), loader: display_loader }
                    }
                    div { class: "launch-copy",
                        if theme != LauncherTheme::Classic { h2 { "Minecraft" } }
                        else { h1 { "Minecraft" } }
                        p { "data-tooltip": "{edition}", "{edition}" }
                    }
                }
                div { class: "launch-actions",
                    if theme == LauncherTheme::WinUi {
                        Label { r#for: "quick-version", "游戏版本" }
                    }
                    Select { class: "home-version-picker", "aria-label": "选择快速启动版本",
                        id: "quick-version",
                        disabled: versions.is_empty(),
                        onchange: move |event: FormEvent| {
                            let Some(source) = picker_source.clone() else { return; };
                            let id = event.value();
                            if !id.is_empty() && app.preferences.peek().library_source.as_ref() == Some(&source) {
                                app.select(InstanceKey { source, id });
                            }
                        },
                        if current_version.is_none() {
                            SelectOption { value: "", selected: true, disabled: true, hidden: !versions.is_empty(),
                                if versions.is_empty() { "当前目录无可用实例" } else { "选择游戏版本" }
                            }
                        }
                        for instance in &versions {
                            SelectOption { key: "{instance.id}", value: instance.id.clone(), selected: current_version == Some(instance.id.as_str()),
                                "{instance_title(instance)}"
                            }
                        }
                    }
                    QuickLaunchAction { app, selected: selected.as_ref().map(|(key, _)| key.clone()) }
                }
            }
            if theme == LauncherTheme::LinearStyle {
                {linear::instances(app, source.as_ref(), &versions, current_version)}
            }
            if theme != LauncherTheme::Classic {
                LaunchOverview { app, instance: selected.map(|(key, _)| key) }
            }
        }
    }
}

#[component]
fn LaunchOverview(app: App, instance: Option<InstanceKey>) -> Element {
    use crate::app::InstanceMemory;

    let settings = app.preferences.read();
    let overrides = instance.as_ref().map(|key| settings.instance_preferences(key)).unwrap_or_default();
    let directory = instance.as_ref().map(|key| &key.source).or(settings.library_source.as_ref());
    let source = directory.map_or("未选择目录", |source| settings.library_source_name(source));
    let path = directory.and_then(|source| app.library_path(source));
    let account = app.active_account().map_or_else(|| "无可用账号".to_owned(), |entry| {
        format!("{} · {}", entry.name, entry.id.label())
    });
    let java = overrides.java.as_deref().unwrap_or(&settings.java_path);
    let java = if java.is_empty() { "自动选择" } else { java };
    let memory = match overrides.memory {
        InstanceMemory::Manual(mb) => format!("{} MB", mb.clamp(1024, 32768)),
        InstanceMemory::Inherit if !settings.automatic_memory => format!("{} MB", settings.memory_mb),
        _ => "自动分配".to_owned(),
    };
    rsx! {
        section { class: "launch-overview", aria_label: "启动配置",
            h2 { "启动配置" }
            for (glyph, label, value, page) in [
                ("user", "游戏账号", account.as_str(), Page::Accounts),
                ("folder", "游戏目录", source, Page::Library),
                ("monitor", "Java", java, Page::Settings),
                ("server", "内存分配", memory.as_str(), Page::Settings),
            ] {
                {
                    let target = instance.clone();
                    let tooltip = match page {
                        Page::Library => path.as_ref().map(|p| p.display().to_string()),
                        Page::Settings if glyph == "monitor" => Some(value.to_owned()),
                        _ => None,
                    };
                    rsx! {
                        Button { key: "{glyph}", variant: ButtonVariant::Plain, class: "overview-row",
                            "data-tooltip": tooltip,
                            onclick: move |_| match (&target, page) {
                                (Some(key), Page::Settings) => app.show_instance(key.clone()),
                                _ => app.navigate(page),
                            },
                            Icon { name: glyph } "{label}" span { "{value}" } Icon { name: "chevron-right" }
                        }
                    }
                }
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LibraryGroup {
    All,
    Vanilla,
    Modded,
    Modpacks,
    Favorites,
}

impl LibraryGroup {
    const ALL: [Self; 5] = [
        Self::All,
        Self::Vanilla,
        Self::Modded,
        Self::Modpacks,
        Self::Favorites,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::All => "全部",
            Self::Vanilla => "原版",
            Self::Modded => "模组",
            Self::Modpacks => "整合包",
            Self::Favorites => "收藏",
        }
    }

    fn includes(self, instance: &game::Instance, favorite: bool) -> bool {
        let modpack = instance.modpack_id.is_some();
        let modded = instance.loader != LoaderKind::Vanilla || instance.uses_optifine;
        match self {
            Self::All => true,
            Self::Vanilla => !modpack && !modded,
            Self::Modded => !modpack && modded,
            Self::Modpacks => modpack,
            Self::Favorites => favorite,
        }
    }
}

#[component]
fn Library(app: App) -> Element {
    let mut removal = use_signal(|| None::<(InstanceKey, String)>);
    let mut group = use_signal(|| LibraryGroup::All);
    let active_group = group();
    let preferences = app.preferences.read();
    let source = preferences.library_source.clone();
    let directory_key = match &source {
        Some(LibrarySource::Portable) => "portable".to_owned(),
        Some(LibrarySource::Official) => "official".to_owned(),
        Some(LibrarySource::Folder(path)) => format!("folder:{path:?}"),
        None => "none".to_owned(),
    };
    let content_key = format!("{directory_key}:{}", active_group.label());
    let mut visible = Vec::new();
    if let Some(source) = &source {
        for instance in app.library_instances(source) {
            let key = InstanceKey {
                id: instance.id.clone(),
                source: source.clone(),
            };
            let favorite = preferences.is_favorite(&key);
            if active_group.includes(&instance, favorite) {
                visible.push((key, instance, favorite));
            }
        }
    }
    let selected = app.selected_instance();
    let quick_play = app.quick_play().map(|(key, _)| key);
    rsx! {
        PageHeading { title: "游戏实例", subtitle: "管理已安装的 Minecraft Java Edition 版本。", class: "library-heading",
            div { class: "library-heading-actions",
                PageTabs { label: "游戏实例分组",
                    for tab in LibraryGroup::ALL {
                        PageTab { key: "{tab.label()}", label: tab.label(), selected: active_group == tab,
                            onclick: move |_| group.set(tab),
                        }
                    }
                }
                LibraryDirectoryPicker { app }
            }
        }
        for content_key in std::iter::once(&content_key) {
          div { key: "{content_key}", class: "library-content",
            if !visible.is_empty() {
                section { class: "panel rows", "aria-label": "已安装版本",
                    for (instance_key, instance, favorite) in visible.iter().cloned() {
                        Instance { key: "{instance.id}", saved: selected.as_ref() == Some(&instance_key),
                            active: quick_play.as_ref() == Some(&instance_key), app, instance_key, instance, favorite,
                            on_remove: move |request| removal.set(Some(request)) }
                    }
                }
            } else if active_group != LibraryGroup::All {
                section { class: "panel empty",
                    div { class: "empty-icon", Icon { name: "layers" } }
                    h2 {
                        if active_group == LibraryGroup::Favorites { "当前目录没有收藏的实例" }
                        else { "当前目录没有{active_group.label()}实例" }
                    }
                }
            } else {
                section { class: "panel empty",
                    div { class: "empty-icon", Icon { name: "layers" } }
                    h2 { "还没有游戏实例" }
                    p { "选择已有的游戏目录，或在下载中心安装一个版本。" }
                    Button { variant: ButtonVariant::Primary, onclick: move |_| app.navigate(Page::Download),
                        Icon { name: "download" } "前往下载" }
                }
            }
          }
        }
        if let Some((key, name)) = removal() {
            ConfirmDialog {
                id: "instance-remove-dialog", title_id: "instance-remove-title",
                description_id: "instance-remove-warning", title: "移除实例",
                description: "是否确认移除《{name}》实例，此操作将会把此实例目录放入系统回收站里",
                confirm_label: "移除", disabled: app.instance_mutation_busy(&key),
                on_cancel: move |_| removal.set(None),
                on_confirm: move |_| {
                    if app.remove_instance(key.clone()) {
                        removal.set(None);
                    }
                },
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum DirectoryEdit {
    Name,
    Path,
}

#[component]
fn LibraryDirectoryPicker(app: App) -> Element {
    let mut expanded = use_signal(|| false);
    let mut editing = use_signal(|| None::<(LibrarySource, DirectoryEdit)>);
    let mut draft = use_signal(String::new);
    let mut browsing = use_signal(|| false);
    let window = use_window();
    let preferences = app.preferences.read();
    let current = preferences.library_source.clone();
    let current_name = current.as_ref().map_or("选择游戏路径", |source| {
        preferences.library_source_name(source)
    });
    let current_path = current.as_ref().and_then(|source| app.library_path(source));
    let current_text = current_path.as_ref().map(|path| path.display().to_string());
    rsx! {
        if expanded() {
            DismissLayer { class: "library-directory-dismiss", on_dismiss: move |_| { expanded.set(false); editing.set(None); } }
        }
        div { class: "library-directory",
            onkeydown: move |event| {
                if event.key() == Key::Escape && expanded() {
                    event.prevent_default();
                    event.stop_propagation();
                    if editing().is_some() { editing.set(None); } else { expanded.set(false); }
                }
            },
            PickerTrigger { class: "directory-trigger", label: "选择游戏路径",
                expanded: expanded(), popup_id: "library-directory-options",
                tooltip: current_text.clone(),
                onclick: move |_| { expanded.toggle(); editing.set(None); },
                Icon { name: "folder" }
                span { class: "directory-current-name", "{current_name}" }
                if let Some(ref path) = current_text { span { class: "directory-current-path", "{path}" } }
            }
            if expanded() {
                PickerMenu { class: "directory-options", id: "library-directory-options", label: "游戏目录",
                    for source in preferences.library_sources.iter().cloned() {
                        { let folder_path = app.library_path(&source);
                          let path = folder_path.as_ref().map(|path| path.display().to_string()).unwrap_or_default();
                          let row_key = format!("{}:{path}", source.label());
                          let label = preferences.library_source_name(&source).to_owned();
                          let custom_name = preferences.custom_library_source_name(&source).unwrap_or_default().to_owned();
                          let default_name = source.label();
                          let active = current.as_ref() == Some(&source);
                          let rename_source = source.clone();
                          let path_source = source.clone();
                          let remove_source = source.clone();
                          let edit_kind = editing.with(|edit| edit.as_ref().filter(|(target, _)| target == &source).map(|(_, kind)| *kind));
                          let browse_window = window.clone();
                          rsx! {
                            if let Some(kind) = edit_kind {
                                { let (field_label, placeholder, save_label) = match kind {
                                    DirectoryEdit::Name => ("目录名称", default_name, "保存名称"),
                                    DirectoryEdit::Path => ("游戏路径", "游戏路径", "保存路径"),
                                  };
                                  rsx! {
                                Form { key: "{row_key}", class: "directory-option directory-edit", "aria-label": field_label,
                                    onsubmit: move |event: FormEvent| {
                                        event.prevent_default();
                                        let value = draft();
                                        let saved = match kind {
                                            DirectoryEdit::Name => app.rename_library_source(&source, &value),
                                            DirectoryEdit::Path => app.update_library_path(Some(&source), PathBuf::from(value.trim().trim_matches('"'))),
                                        };
                                        if saved { editing.set(None); }
                                    },
                                    TextInput { "aria-label": field_label, placeholder,
                                        value: "{draft}",
                                        onmounted: move |event: MountedEvent| async move { let _ = event.set_focus(true).await; },
                                        oninput: move |event: FormEvent| draft.set(event.value()),
                                    }
                                    if kind == DirectoryEdit::Path {
                                        Button { variant: ButtonVariant::Icon, r#type: "button", "data-tooltip": "选择文件夹", "aria-label": "选择文件夹", disabled: browsing(),
                                            onclick: move |_| {
                                                let mut dialog = rfd::AsyncFileDialog::new().set_title("选择 Minecraft 游戏文件夹").set_parent(&browse_window.window);
                                                let entered = PathBuf::from(draft().trim().trim_matches('"'));
                                                if let Some(path) = [Some(&entered), folder_path.as_ref()].into_iter().flatten().find(|path| path.is_absolute() && path.is_dir()) {
                                                    dialog = dialog.set_directory(path);
                                                }
                                                browsing.set(true);
                                                async move {
                                                    let picked = dialog.pick_folder().await;
                                                    browsing.set(false);
                                                    if let Some(folder) = picked { draft.set(folder.path().display().to_string()); }
                                                }
                                            },
                                            Icon { name: "folder" }
                                        }
                                    }
                                    Button { variant: ButtonVariant::Icon, r#type: "submit", "data-tooltip": save_label, "aria-label": save_label, Icon { name: "check" } }
                                    Button { variant: ButtonVariant::Icon, r#type: "button", "data-tooltip": "取消编辑", "aria-label": "取消编辑",
                                        onclick: move |_| editing.set(None), Icon { name: "close" } }
                                }
                                  }
                                }
                            } else {
                                div { key: "{row_key}", class: "directory-option",
                                    PickerItem { class: "directory-option-select", selected: active, tooltip: path.clone(),
                                        onclick: move |_| {
                                            if app.use_library_source(source.clone()) { expanded.set(false); editing.set(None); }
                                        },
                                        Icon { name: "folder" }
                                        span { class: "directory-option-copy",
                                            strong { "{label}" }
                                            small { "{path}" }
                                        }
                                    }
                                    Button { variant: ButtonVariant::Icon, "data-tooltip": "修改名称", "aria-label": "修改名称",
                                        onclick: move |_| {
                                            draft.set(custom_name.clone());
                                            editing.set(Some((rename_source.clone(), DirectoryEdit::Name)));
                                        }, Icon { name: "edit" } }
                                    Button { variant: ButtonVariant::Icon, "data-tooltip": "修改路径", "aria-label": "修改路径",
                                        onclick: move |_| {
                                            draft.set(path.clone());
                                            editing.set(Some((path_source.clone(), DirectoryEdit::Path)));
                                        }, Icon { name: "folder" } }
                                    Button { variant: ButtonVariant::Icon, class: "directory-remove", "data-tooltip": "移除目录", "aria-label": "移除目录",
                                        onclick: move |_| { if app.remove_library_source(&remove_source) { editing.set(None); } }, Icon { name: "trash" } }
                                }
                            }
                          }
                        }
                    }
                    PickerItem { class: "directory-browse", disabled: browsing(),
                        onclick: move |_| {
                            let mut dialog = rfd::AsyncFileDialog::new().set_title("选择 Minecraft 游戏文件夹").set_parent(&window.window);
                            if let Some(path) = current_path.as_ref().filter(|path| path.is_dir()) { dialog = dialog.set_directory(path); }
                            browsing.set(true);
                            async move {
                                let picked = dialog.pick_folder().await;
                                browsing.set(false);
                                if let Some(folder) = picked {
                                    if app.update_library_path(None, folder.path().to_owned()) { expanded.set(false); editing.set(None); }
                                }
                            }
                        },
                        Icon { name: "folder" } "选择添加目录"
                    }
                }
            }
        }
    }
}

#[component]
fn Instance(
    app: App,
    instance_key: InstanceKey,
    instance: game::Instance,
    saved: bool,
    active: bool,
    favorite: bool,
    on_remove: EventHandler<(InstanceKey, String)>,
) -> Element {
    let folder = app.instance_game_dir(&instance_key);
    let settings_key = instance_key.clone();
    let version = &instance.game_version;
    let format = loader_title(&instance);
    let title = instance
        .name
        .clone()
        .unwrap_or_else(|| format!("Minecraft {version}"));
    let removal_key = instance_key.clone();
    let removal_name = title.clone();
    let favorite_key = instance_key.clone();
    let favorite_tooltip = if favorite { "取消收藏" } else { "收藏实例" };
    let removal_blocked = cfg!(windows) && app.instance_mutation_busy(&instance_key);
    let launch_blocked = app.launch_blocked(&instance_key);
    let launch_label = app
        .instance_session_state(&instance_key)
        .map_or("启动", |state| state.button());
    rsx! {
        article { class: "row instance-row", "data-active": active,
            InstanceIcon { app, instance_key: instance_key.clone(), loader: instance.loader }
            div { class: "row-text",
                h2 { title: "{title}", "{title}" }
                p {
                    if instance.name.is_some() { "Minecraft {version} · " }
                    "Java Edition · {format}"
                    if saved && !active { " · 实例库已选" }
                }
            }
            Button { variant: ButtonVariant::Icon, r#type: "button", class: "action-icon instance-favorite",
                aria_label: "收藏实例", aria_pressed: favorite, "data-tooltip": favorite_tooltip,
                onclick: move |_| app.toggle_instance_favorite(favorite_key.clone()),
                Icon { name: "heart" }
            }
            if let Some(folder) = folder {
                IconButton { icon: "folder", class: "action-icon", label: "打开游戏目录",
                    onclick: move |_| app.open_path(folder.clone(), false) }
            }
            Button { onclick: move |_| app.show_instance(settings_key.clone()),
                "实例设置"
            }
            if cfg!(windows) {
                Button { class: "remove-instance", disabled: removal_blocked,
                    onclick: move |_| on_remove.call((removal_key.clone(), removal_name.clone())),
                    Icon { name: "trash" } "移除"
                }
            }
            Button { variant: ButtonVariant::Primary, disabled: launch_blocked, onclick: move |_| app.launch(instance_key.clone()),
                Icon { name: "play" } "{launch_label}"
            }
        }
    }
}

#[component]
fn InstanceIcon(
    app: App,
    instance_key: Option<InstanceKey>,
    loader: Option<LoaderKind>,
    class: Option<&'static str>,
) -> Element {
    let files = use_memo(use_reactive((&instance_key,), move |(instance_key,)| {
        instance_key
            .as_ref()
            .map(|key| {
                let settings = app.preferences.read().instance_preferences(key);
                (settings.custom_icon, settings.default_icon)
            })
            .unwrap_or_default()
    }));
    let icon = use_resource(move || {
        let files = files();
        let data = app.paths.read().data.clone();
        async move {
            if files.0.is_none() && files.1.is_none() {
                return None;
            }
            tokio::task::spawn_blocking(move || {
                let source = [&files.0, &files.1]
                    .into_iter()
                    .filter_map(|file| file.as_deref())
                    .find_map(|file| instance_presentation::load_icon(&data, file).ok())?;
                Some((files, source))
            })
            .await
            .ok()
            .flatten()
        }
    });
    let mut broken = use_signal(|| None::<(Option<String>, Option<String>)>);
    let current = files.read();
    let image = icon.read();
    let loaded = image
        .as_ref()
        .and_then(|image| image.as_ref())
        .filter(|(files, _)| files == &*current && broken.read().as_ref() != Some(files));
    let failed_files = loaded.map(|(files, _)| files.clone());
    let fallback = loader.map(instance_presentation::default_icon);
    let source = loaded.map(|(_, image)| image.as_str()).or(fallback);
    let class = class.unwrap_or_default();
    rsx! {
        div { class: "tile-icon {class}", aria_hidden: true,
            if let Some(source) = source {
                img { class: "instance-icon", src: "{source}", alt: "",
                    onerror: move |_| {
                        if let Some(files) = failed_files.clone() {
                            broken.set(Some(files));
                        }
                    }
                }
            } else {
                Icon { name: "cube" }
            }
        }
    }
}

fn loader_title(instance: &game::Instance) -> String {
    match &instance.loader_version {
        Some(version) => format!("{} {}", instance.loader.label(), version),
        None => instance.loader.label().to_owned(),
    }
}

fn instance_title(instance: &game::Instance) -> String {
    if let Some(name) = &instance.name {
        return name.clone();
    }
    if instance.loader == LoaderKind::Vanilla {
        instance.game_version.clone()
    } else {
        format!("{} · {}", instance.game_version, loader_title(instance))
    }
}

#[component]
fn Downloads(mut app: App) -> Element {
    const VERSIONS_PER_PAGE: usize = 30;

    let catalog = app.catalog.read();
    let search = (app.download_search)();
    let query = search.trim().to_ascii_lowercase();
    let kind = (app.download_kind)();
    let filtered: Vec<_> = match &*catalog {
        Catalog::Ready(catalog) => catalog
            .downloadable
            .iter()
            .filter(|version| {
                version.matches_category(&kind) && version.id.to_ascii_lowercase().contains(&query)
            })
            .collect(),
        _ => Vec::new(),
    };
    let pages = filtered.len().div_ceil(VERSIONS_PER_PAGE);
    let page = (app.download_page)().min(pages.saturating_sub(1));
    let list_title = match kind.as_str() {
        "snapshot" => "预览版本",
        "april_fools" => "愚人节版本",
        "old" => "远古版本",
        _ => "正式版本",
    };
    rsx! {
        DownloadHeading { app }
        if (app.resource_kind)() == crate::resources::ResourceKind::Game {
        section { class: "panel catalog", "aria-label": "游戏版本列表",
            div { class: "catalog-toolbar",
                div { class: "catalog-title", Icon { name: "layers" } h2 { "{list_title}" } }
                Select { class: "version-type", "aria-label": "版本类型",
                    onchange: move |e: FormEvent| {
                        app.download_kind.set(e.value());
                        app.download_page.set(0);
                    },
                    SelectOption { value: "release", selected: kind == "release", "正式版" }
                    SelectOption { value: "snapshot", selected: kind == "snapshot", "预览版" }
                    SelectOption { value: "april_fools", selected: kind == "april_fools", "愚人节版" }
                    SelectOption { value: "old", selected: kind == "old", "远古版" }
                }
                if pages > 0 {
                    Pagination { label: "游戏版本分页", page, pages,
                        on_change: move |next| app.download_page.set(next),
                    }
                }
                SearchInput { placeholder: "搜索版本", "aria-label": "搜索版本",
                    value: "{search}", oninput: move |e: FormEvent| {
                        app.download_search.set(e.value());
                        app.download_page.set(0);
                    }
                }
                Button { variant: ButtonVariant::Icon, class: "action-icon", "data-tooltip": "刷新列表", "aria-label": "刷新列表",
                    disabled: matches!(&*catalog, Catalog::Loading),
                    onclick: move |_| app.refresh_catalog(), Icon { name: "refresh" } }
            }
            match &*catalog {
                Catalog::Idle | Catalog::Loading => rsx! {
                    p { class: "catalog-message", role: "status", span { class: "spinner" } "正在读取游戏版本列表…" }
                },
                Catalog::Failed(detail) => rsx! {
                    div { class: "catalog-message", role: "alert",
                        p { "读取版本列表失败" }
                        small { "{detail}" }
                        Button { onclick: move |_| app.refresh_catalog(), "重试" }
                    }
                },
                Catalog::Ready(_) => {
                    if filtered.is_empty() {
                        rsx! { p { class: "catalog-message", "找不到匹配的版本。" } }
                    } else {
                        rsx! {
                            div { key: "{kind}-{query}-{page}", class: "version-list",
                                for version in filtered.into_iter().skip(page * VERSIONS_PER_PAGE).take(VERSIONS_PER_PAGE) {
                                    VersionRow {
                                        key: "{version.id}",
                                        version: version.clone(),
                                        app
                                    }
                                }
                            }
                        }
                    }
                },
            }
        }
        } else {
            ResourceCatalog { key: "{(app.resource_kind)().label()}", app, kind: (app.resource_kind)() }
        }
    }
}

#[component]
fn VersionRow(app: App, version: game::Version) -> Element {
    let category = version.category().to_owned();
    let id = version.id.clone();
    let date = version
        .release_time
        .split('T')
        .next()
        .unwrap_or_default()
        .to_owned();
    rsx! {
        Button { variant: ButtonVariant::Plain, class: "row version-row catalog-open-row", aria_label: "{id}",
            onclick: move |_| app.show_download(version.clone()),
            span { class: "version-category-icon", "data-category": category, aria_hidden: "true" }
            span { class: "row-text",
                strong { "{id}" }
                time { datetime: "{date}", "{date}" }
            }
            Icon { name: "chevron-right" }
        }
    }
}

#[component]
fn GameDownloadProgress(progress: Signal<game::Progress>) -> Element {
    let game::Progress { stage, done, total } = progress();
    rsx! {
        Progress { done: done as u64, total: total as u64, label: "安装进度", announce: true,
            "{stage}"
            if total > 0 { " · {done}/{total}" }
        }
    }
}

#[component]
fn ResourceDownloadProgress(
    progress: Signal<TransferProgress>,
    #[props(default)] install_label: Option<&'static str>,
) -> Element {
    let Ok(progress) = progress.try_read_unchecked() else {
        return rsx! {};
    };
    let TransferProgress { stage, done, total } = *progress;
    let label = if stage.is_some() {
        install_label.unwrap_or("整合包安装进度")
    } else {
        "下载进度"
    };
    rsx! {
        Progress { done, total, label,
            if let Some(stage) = stage {
                "{stage}"
                if total > 0 { " · {done}/{total}" }
            } else if total > 0 {
                "{done / 1024} / {total / 1024} KiB"
            } else {
                "{done / 1024} KiB"
            }
        }
    }
}

#[component]
fn DownloadFloat(app: App) -> Element {
    let game = app.download.read();
    let resources = app.resource_downloads.read();
    let files = app.file_downloads.read();
    if game.is_none() && resources.is_empty() && files.is_empty() {
        return rsx! {};
    }
    let game_progress = game.as_ref().map(|_| app.download_progress);
    let resource_progress = resources
        .iter()
        .map(|task| task.progress)
        .chain(files.iter().map(|task| task.progress))
        .collect();
    rsx! {
        aside { class: "download-float", "aria-label": "实时下载进度",
            onmousedown: |event: MouseEvent| event.stop_propagation(),
            div { class: "download-float-surface panel",
                DownloadRing { game_progress, resource_progress }
                div { class: "download-float-content",
                    if let Some(task) = game.as_ref() {
                        div { class: "download-float-job",
                            div { class: "download-float-heading",
                                div { class: "tile-icon", "aria-hidden": true, Icon { name: "download" } }
                                div { class: "download-float-title",
                                    strong { "Minecraft {task.version}" }
                                    span {
                                        "{task.loader.label()}"
                                        if let Some(version) = &task.loader_version { " {version}" }
                                    }
                                }
                            }
                            GameDownloadProgress { progress: app.download_progress }
                        }
                    }
                    for task in resources.iter() {
                        ResourceDownloadRow { key: "resource-{task.id}", task: task.clone() }
                    }
                    for task in files.iter() {
                        div { key: "file-{task.id}", class: "download-float-job",
                            div { class: "download-float-heading",
                                div { class: "tile-icon",
                                    if task.java_major.is_some() { Icon { name: "download" } }
                                    else { Icon { name: "file" } }
                                }
                                div { class: "download-float-title",
                                    strong { "data-tooltip": "{task.filename}", "{task.filename}" }
                                    span { if task.java_major.is_some() { "MCJRE" } else { "文件下载" } }
                                }
                            }
                            ResourceDownloadProgress { progress: task.progress,
                                install_label: task.java_major.map(|_| "Java 安装进度"),
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn ResourceDownloadRow(task: ResourceDownload) -> Element {
    let title = resource_title(&task.project);
    let mut description = task.kind.label().to_owned();
    if let Some(instance) = task.instance.as_ref() {
        description.push_str(" · ");
        description.push_str(&instance.id);
    }
    description.push_str(" · ");
    description.push_str(&task.filename);
    rsx! {
        div { class: "download-float-job",
            div { class: "download-float-heading",
                ResourceIcon { url: task.project.cdn_icon_url() }
                div { class: "download-float-title",
                    div { class: "resource-title",
                        strong { "data-tooltip": "{title}", "{title}" }
                        ResourceByline { author: task.project.author.clone() }
                    }
                    span { "data-tooltip": "{description}", "{description}" }
                }
            }
            ResourceDownloadProgress { progress: task.progress }
        }
    }
}

#[component]
fn DownloadRing(
    game_progress: Option<Signal<game::Progress>>,
    resource_progress: Vec<Signal<TransferProgress>>,
) -> Element {
    let stages = game_progress
        .into_iter()
        .map(|progress| {
            let progress = progress.read();
            (progress.done as u64, progress.total as u64)
        })
        .chain(resource_progress.iter().filter_map(|progress| {
            let progress = progress.try_read_unchecked().ok()?;
            Some((progress.done, progress.total))
        }));
    let (sum, count) = stages
        .filter(|(_, total)| *total > 0)
        .fold((0.0, 0), |(sum, count), (done, total)| {
            (sum + done.min(total) as f64 / total as f64, count + 1)
        });
    let fraction = sum / f64::from(count.max(1));
    rsx! {
        div { class: "download-ring", style: "--download-angle: {fraction}turn",
            "data-indeterminate": count == 0, "aria-hidden": true,
            Icon { name: "download" }
        }
    }
}

#[component]
fn DownloadDetail(app: App, version: game::Version) -> Element {
    let preferences = app.preferences.read();
    let source = preferences.library_source.clone();
    let destination = source.as_ref().and_then(|source| app.library_path(source));
    let directory_name = source
        .as_ref()
        .map(|source| preferences.library_source_name(source).to_owned());
    drop(preferences);
    let active = (app.download)();
    let task = active
        .as_ref()
        .filter(|task| task.version == version.id && source.as_ref() == Some(&task.source));
    let last_result = (app.download_result)()
        .filter(|result| result.version == version.id && source.as_ref() == Some(&result.source));
    let mut current_loader = use_signal(|| {
        task.as_ref()
            .map(|task| task.loader)
            .or_else(|| last_result.as_ref().map(|result| result.loader))
            .unwrap_or_default()
    });
    let mut chosen = use_signal(|| {
        task.as_ref()
            .and_then(|task| task.loader_version.clone())
            .or_else(|| {
                last_result
                    .as_ref()
                    .and_then(|result| result.loader_version.clone())
            })
            .unwrap_or_default()
    });
    let mut instance_name = use_signal(|| {
        let existing = task
            .map(|task| {
                (
                    task.loader,
                    task.loader_version.as_deref(),
                    task.instance_id.as_str(),
                )
            })
            .or_else(|| {
                last_result.as_ref().map(|result| {
                    (
                        result.loader,
                        result.loader_version.as_deref(),
                        result.instance_id.as_str(),
                    )
                })
            });
        existing
            .filter(|(loader, loader_version, id)| {
                game::Instance::new(&version.id, *loader, *loader_version)
                    .is_ok_and(|instance| instance.directory_name() != *id)
            })
            .map_or_else(String::new, |(_, _, id)| id.to_owned())
    });
    let mut retry = use_signal(|| 0u32);
    let mut fabric_api = use_signal(|| {
        task.as_ref()
            .map(|task| task.fabric_api.clone())
            .or_else(|| last_result.as_ref().map(|result| result.fabric_api.clone()))
            .unwrap_or_default()
    });
    let mut retry_fabric_api = use_signal(|| 0u32);
    let game_id = version.id.clone();
    let fetch_id = game_id.clone();
    let available = use_resource(move || {
        let loader = current_loader();
        let fetch_id = fetch_id.clone();
        let _ = retry();
        async move {
            (
                loader,
                loaders::versions(loader, &fetch_id)
                    .await
                    .map_err(|error| format!("{error:#}")),
            )
        }
    });
    let api_game_id = game_id.clone();
    let api_releases = use_resource(move || {
        let enabled = current_loader() == LoaderKind::Fabric;
        let _ = retry_fabric_api();
        let cache = app.paths.read().cache.clone();
        let game_id = api_game_id.clone();
        async move {
            if enabled {
                Some(
                    resources::fabric_api_releases(&cache, &game_id)
                        .await
                        .map_err(|error| format!("{error:#}")),
                )
            } else {
                None
            }
        }
    });
    let loader = current_loader();
    let versions = available.read();
    let compatible = versions
        .as_ref()
        .filter(|(resolved, _)| *resolved == loader)
        .map(|(_, result)| result);
    let selected_version = compatible
        .and_then(|result| result.as_ref().ok())
        .and_then(|items| {
            let selected = chosen();
            items
                .iter()
                .find(|item| item.id == selected)
                .or_else(|| items.iter().find(|item| item.stable))
                .or_else(|| items.first())
                .map(|item| item.id.clone())
        });
    let api_choice = if loader == LoaderKind::Fabric {
        fabric_api()
    } else {
        FabricApiChoice::default()
    };
    let api_releases = api_releases.read();
    let api_list = api_releases.as_ref().and_then(Option::as_ref);
    let api_items = api_list
        .and_then(|list| list.as_ref().ok())
        .map(Vec::as_slice)
        .unwrap_or_default();
    let unavailable_api = match &api_choice {
        FabricApiChoice::Version(id) if !api_items.iter().any(|item| &item.id == id) => {
            Some(id.as_str())
        }
        _ => None,
    };
    let description = game::Instance::new(&game_id, loader, selected_version.as_deref()).ok();
    let auto_name = description
        .as_ref()
        .map(game::Instance::directory_name)
        .unwrap_or_default();
    let entered_name = instance_name();
    let instance_id = if entered_name.trim().is_empty() {
        auto_name.clone()
    } else {
        entered_name.trim().to_owned()
    };
    let name_error = (!entered_name.trim().is_empty())
        .then(|| game::validate_instance_name(&instance_id).err())
        .flatten()
        .map(|error| error.to_string());
    let can_install = destination.is_some()
        && description.is_some()
        && unavailable_api.is_none()
        && name_error.is_none();
    let exists = source
        .as_ref()
        .zip(description.as_ref())
        .is_some_and(|(source, description)| {
            app.has_matching_managed_install(source, &instance_id, description)
        });
    let target_in_use = can_install
        && source
            .as_ref()
            .is_some_and(|source| app.game_install_session_active(source, &instance_id));
    let lock_loader = task.is_some();
    let busy = active.is_some();
    let result = last_result.filter(|task| {
        task.loader == loader
            && task.loader_version == selected_version
            && task.fabric_api == api_choice
            && task.instance_id == instance_id
    });
    let working_here =
        task.is_some_and(|task| task.loader == loader && task.loader_version == selected_version);
    let date = version.release_time.split('T').next().unwrap_or_default();
    let title = format!("Minecraft {game_id}");
    let action = if working_here {
        "正在安装"
    } else if target_in_use {
        "实例使用中"
    } else if exists {
        "修复实例"
    } else {
        "安装游戏"
    };
    rsx! {
        BackButton { label: "返回下载中心", onclick: move |_| app.return_to_parent() }
        PageHeading { title, class: "detail-heading", subtitle: "Java Edition · {date}" }
        section { class: "panel detail-panel",
            div { class: "detail-section",
                h2 { "模组加载器" }
                div { class: "loader-types", role: "group", "aria-label": "模组加载器",
                    for item in LoaderKind::ALL {
                        Button { variant: ButtonVariant::Plain, class: if item == loader { "button loader-type chosen" } else { "button secondary loader-type" },
                            "aria-pressed": item == loader,
                            disabled: lock_loader,
                            onclick: move |_| { chosen.set(String::new()); current_loader.set(item); },
                            "{item.label()}"
                        }
                    }
                }
                if loader != LoaderKind::Vanilla {
                    match compatible {
                        None => rsx! { p { class: "detail-note", role: "status", span { class: "spinner" } "正在读取加载器版本…" } },
                        Some(Ok(items)) if items.is_empty() => rsx! { p { class: "detail-note", "暂无兼容此游戏版本的加载器。" } },
                        Some(Ok(items)) => rsx! {
                            Label { class: "loader-version", span { "加载器版本" }
                                Select { disabled: lock_loader,
                                    onchange: move |e: FormEvent| chosen.set(e.value()),
                                    for LoaderVersion { id, stable } in items {
                                        SelectOption { key: "{id}", value: "{id}", selected: selected_version.as_ref() == Some(id),
                                            "{id}" if *stable { "（稳定版）" }
                                            else if loader == LoaderKind::OptiFine { "（预览版）" }
                                        }
                                    }
                                }
                            }
                        },
                        Some(Err(error)) => rsx! {
                            div { class: "detail-note", role: "alert",
                                "{error}"
                                Button { onclick: move |_| retry += 1, "重试" }
                            }
                        },
                    }
                }
                if loader == LoaderKind::Fabric {
                    Label { class: "loader-version", span { "Fabric API" }
                        Select { id: "fabric-api-version",
                            disabled: lock_loader,
                            onchange: move |event: FormEvent| {
                                fabric_api.set(match event.value().as_str() {
                                    "auto" => FabricApiChoice::Auto,
                                    "skip" => FabricApiChoice::Skip,
                                    id => FabricApiChoice::Version(id.to_owned()),
                                });
                            },
                            SelectOption { value: "auto", selected: api_choice == FabricApiChoice::Auto, "自动匹配" }
                            SelectOption { value: "skip", selected: api_choice == FabricApiChoice::Skip, "不安装" }
                            if let Some(id) = unavailable_api {
                                SelectOption { value: id, selected: true, disabled: true, "{id}" }
                            }
                            for release in api_items {
                                SelectOption { key: "{release.id}", value: "{release.id}",
                                    selected: matches!(&api_choice, FabricApiChoice::Version(id) if id == &release.id),
                                    "{release.version_number}"
                                    match release.version_type.as_str() {
                                        "release" => "（稳定版）",
                                        "beta" => "（测试版）",
                                        "alpha" => "（预览版）",
                                        _ => "",
                                    }
                                }
                            }
                        }
                    }
                    match api_list {
                        None => rsx! {
                            p { class: "detail-note", role: "status", span { class: "spinner" } "正在读取 Fabric API 版本…" }
                        },
                        Some(Ok(items)) if items.is_empty() => rsx! {
                            p { class: "detail-note", "暂无适用于此 Minecraft 版本的 Fabric API。" }
                        },
                        Some(Err(error)) => rsx! {
                            div { class: "detail-note", role: "alert", "data-tooltip": "{error}",
                                "读取 Fabric API 版本失败"
                                Button { onclick: move |_| retry_fabric_api += 1, "重试" }
                            }
                        },
                        _ if unavailable_api.is_some() => rsx! {
                            p { class: "detail-note", "已选的 Fabric API 版本不可用，请重新选择。" }
                        },
                        _ => rsx! {},
                    }
                }
            }
            div { class: "detail-section",
                Label { class: "loader-version install-instance-name", span { "实例名称" }
                    TextInput { value: "{entered_name}", placeholder: "{auto_name}", disabled: lock_loader,
                        "aria-invalid": name_error.is_some(),
                        oninput: move |event: FormEvent| instance_name.set(event.value()),
                    }
                }
                if let Some(error) = name_error {
                    p { class: "detail-note", role: "alert", "{error}" }
                }
            }
            if working_here {
                GameDownloadProgress { progress: app.download_progress }
            }
            if let Some(result) = result {
                div { class: "detail-section install-result", role: "status",
                    if let Some(error) = result.error { strong { "安装失败" } p { "{error}" } }
                    else {
                        strong { "安装完成" }
                        Button { onclick: move |_| app.navigate(Page::Library), "查看实例" }
                    }
                }
            }
            div { class: "settings-footer",
                if let Some((name, path)) = directory_name.as_ref().zip(destination.as_ref()) {
                    p { class: "install-destination", "data-tooltip": path.display().to_string(), "安装到 {name}" }
                } else {
                    p { class: "install-destination", "请先在游戏实例中选择一个游戏目录。" }
                }
                Button { variant: ButtonVariant::Primary, disabled: busy || target_in_use || !can_install,
                    onclick: move |_| app.install(version.clone(), loader, selected_version.clone(), api_choice.clone(), instance_id.clone()),
                    Icon { name: "download" } "{action}"
                }
            }
        }
    }
}

#[component]
fn DownloadHeading(app: App) -> Element {
    match app.preferences.read().theme {
        LauncherTheme::LinearStyle => return rsx! { linear_download::Heading { app } },
        LauncherTheme::WinUi => return rsx! { winui_download::Heading { app } },
        LauncherTheme::MaterialDesign => return rsx! { material_download::Heading { app } },
        LauncherTheme::Classic => {}
    }
    let active = (app.resource_kind)();
    let subtitle = if active == ResourceKind::Game {
        "从 Mojang 下载 Minecraft Java Edition 和兼容的模组加载器。"
    } else {
        "浏览和下载 Modrinth 上的资源。"
    };
    rsx! {
        PageHeading { title: "下载中心", subtitle, class: "page-heading-with-tabs",
            PageTabs { label: "下载分类",
                for kind in ResourceKind::ALL {
                    PageTab { key: "{kind.label()}", label: kind.label(), selected: active == kind,
                        onclick: move |_| app.switch_resource(kind) }
                }
            }
        }
    }
}

#[component]
fn ResourceCatalog(mut app: App, kind: ResourceKind) -> Element {
    let mut draft = use_signal(|| (app.resource_query)());
    let mut force_refresh = use_signal(|| false);
    let mut last_results = use_signal(|| None);
    let request = use_memo(move || {
        (
            app.paths.read().cache.clone(),
            (app.resource_query)(),
            (app.resource_page)(),
        )
    });
    let mut items = use_resource(move || {
        let request = request();
        let refresh = *force_refresh.peek();
        if refresh {
            force_refresh.set(false);
        }
        async move {
            let (cache, query, page) = &request;
            match app
                .search_resources(cache, kind, query, *page, refresh)
                .await
            {
                Ok(projects) => {
                    last_results.set(Some((request, projects)));
                    None
                }
                Err(error) => Some((request, error)),
            }
        }
    });
    let refresh = use_callback(move |_: MouseEvent| {
        force_refresh.set(true);
        items.restart();
    });
    let requested = request();
    let page = requested.2;
    let loading = items.pending();
    let results = last_results.read();
    let projects = results
        .as_ref()
        .filter(|(request, _)| request == &requested)
        .map(|(_, projects)| projects);
    let total = results
        .as_ref()
        .filter(|((root, query, _), _)| root == &requested.0 && query == &requested.1)
        .map(|(_, projects)| projects.total);
    let page_count = total.map_or(0, |total| total.div_ceil(resources::PAGE_SIZE));
    let failure = items.read();
    let error = failure
        .as_ref()
        .and_then(Option::as_ref)
        .filter(|(request, _)| !loading && request == &requested)
        .map(|(_, error)| error);
    let label = kind.label();
    rsx! {
        section { class: "panel catalog", "aria-label": "资源列表",
            div { class: "catalog-toolbar",
                div { class: "catalog-title",
                    Icon { name: "layers" } h2 { "{label}" }
                    if let Some(total) = total {
                        span { class: "catalog-result-count", aria_label: "共 {total} 项", "{grouped_count(total)}" }
                    }
                }
                if page_count > 0 {
                    Pagination { label: "资源分页", page, pages: page_count, pending: loading,
                        on_change: move |next| app.resource_page.set(next),
                    }
                }
                Form { class: "resource-form",
                    onsubmit: move |e: FormEvent| {
                        e.prevent_default();
                        let value = draft().trim().to_owned();
                        let same_query = value == (app.resource_query)();
                        if same_query && page == 0 {
                            if !loading { items.restart(); }
                            return;
                        }
                        if !same_query { app.resource_query.set(value); }
                        if page != 0 { app.resource_page.set(0); }
                    },
                    SearchInput { placeholder: "搜索{label}", "aria-label": "搜索{label}",
                        value: "{draft}", oninput: move |e: FormEvent| {
                            let value = e.value();
                            let clear_search = value.trim().is_empty() && !app.resource_query.peek().is_empty();
                            draft.set(value);
                            if clear_search {
                                app.resource_query.set(String::new());
                                app.resource_page.set(0);
                            }
                        }
                    }
                    Button { r#type: "submit", "搜索" }
                }
                IconButton { icon: "refresh", class: "action-icon", label: "刷新列表",
                    disabled: loading, onclick: refresh }
            }
            if let Some(projects) = projects {
                if loading {
                    p { class: "resource-refresh-status", role: "status", span { class: "spinner" } "正在刷新资源…" }
                } else if let Some(error) = error {
                    p { class: "resource-refresh-status resource-refresh-error", role: "alert",
                        "刷新失败，仍显示先前结果。"
                        small { "{error}" }
                    }
                }
                if projects.items.is_empty() {
                    p { class: "catalog-message", "找不到匹配的资源。" }
                } else {
                    div { class: "version-list resource-list", key: "{page}",
                        for project in &projects.items {
                            ResourceRow { key: "{project.id}", app, kind, project: project.clone() }
                        }
                    }
                }
            } else if let Some(error) = error {
                div { class: "catalog-message", role: "alert",
                    p { "读取资源失败" } small { "{error}" }
                    Button { onclick: refresh, "重试" }
                }
            } else {
                p { class: "catalog-message", role: "status", span { class: "spinner" } "正在读取资源…" }
            }
        }
    }
}

fn grouped_count(count: usize) -> String {
    let digits = count.to_string();
    let mut formatted = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.bytes().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            formatted.push(',');
        }
        formatted.push(char::from(digit));
    }
    formatted
}

#[component]
fn ResourceRow(app: App, kind: ResourceKind, project: Project) -> Element {
    let detail = project.clone();
    let title = resource_title(&project);
    let tags: Vec<_> = project
        .display_categories
        .iter()
        .chain(&project.categories)
        .filter_map(|category| resource_category(category))
        .collect();
    let tags: Vec<_> = tags
        .iter()
        .enumerate()
        .filter_map(|(index, tag)| (!tags[..index].contains(tag)).then_some(*tag))
        .take(2)
        .collect();
    let loaders = project
        .categories
        .iter()
        .filter_map(|category| match category.as_str() {
            "fabric" => Some("Fabric"),
            "quilt" => Some("Quilt"),
            "forge" => Some("Forge"),
            "neoforge" => Some("NeoForge"),
            "iris" => Some("Iris"),
            "optifine" => Some("OptiFine"),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join(" / ");
    let catalog = app.catalog.read();
    let release_dates = match &*catalog {
        Catalog::Ready(catalog) => Some(&catalog.release_dates),
        _ => None,
    };
    let versions = game::version_range(&project.versions, release_dates);
    let compatibility = [loaders, versions]
        .into_iter()
        .filter(|value| !value.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
    let version_list = project.versions.join("、");
    let updated = project
        .updated_at
        .as_deref()
        .and_then(|date| date.split_once('T'))
        .map(|(date, _)| date);
    let downloads = project.downloads.map(|count| match count {
        100_000_000.. => format!("{:.2} 亿", count as f64 / 100_000_000.0),
        10_000.. => format!("{:.1} 万", count as f64 / 10_000.0),
        _ => count.to_string(),
    });
    rsx! {
        Button { variant: ButtonVariant::Plain, class: "row resource-row catalog-open-row", aria_label: "{title}",
            onclick: move |_| app.show_resource(kind, detail.clone()),
            ResourceIcon { url: project.cdn_icon_url() }
            span { class: "row-text",
                span { class: "resource-title",
                    strong { "data-tooltip": "{title}", "{title}" }
                    ResourceByline { author: project.author.clone() }
                }
                span { class: "resource-summary",
                    for tag in tags { span { class: "resource-tag", "{tag}" } }
                    span { class: "resource-summary-description", "data-tooltip": "{project.description}", "{project.description}" }
                }
                span { class: "resource-meta",
                    if !compatibility.is_empty() {
                        span { class: "resource-compatibility", "data-tooltip": "{compatibility}\n{version_list}",
                            Icon { name: "layers" } "{compatibility}"
                        }
                    }
                    if let Some(downloads) = downloads {
                        span { "data-tooltip": "下载次数 {project.downloads.unwrap_or_default()}", Icon { name: "download" } "{downloads}" }
                    }
                    if let Some(updated) = updated {
                        span { "data-tooltip": "最近更新 {updated}", Icon { name: "clock" } "{updated}" }
                    }
                    span { "Modrinth" }
                }
            }
            Icon { name: "chevron-right" }
        }
    }
}

fn resource_category(category: &str) -> Option<&'static str> {
    Some(match category {
        "technology" => "科技",
        "magic" => "魔法",
        "adventure" => "冒险",
        "utility" => "实用",
        "optimization" => "性能优化",
        "vanilla-like" => "原版风",
        "realistic" => "写实风",
        "worldgen" => "世界生成",
        "food" => "食物",
        "game-mechanics" => "游戏机制",
        "transportation" => "运输",
        "storage" => "仓储",
        "decoration" => "装饰",
        "mobs" => "生物",
        "equipment" => "装备",
        "social" => "服务器",
        "library" => "支持库",
        "multiplayer" => "多人",
        "challenging" => "硬核",
        "combat" => "战斗",
        "quests" => "任务",
        "kitchen-sink" => "水槽包",
        "lightweight" => "轻量",
        "simplistic" => "简洁",
        "tweaks" => "改良",
        "audio" => "含声音",
        "fonts" => "含字体",
        "models" => "含模型",
        "gui" => "含界面",
        "locale" => "含语言",
        "core-shaders" => "核心着色器",
        "modded" => "兼容模组",
        "fantasy" => "幻想风",
        "semi-realistic" => "半写实风",
        "cartoon" => "卡通风",
        "colored-lighting" => "彩色光照",
        "path-tracing" => "路径追踪",
        "pbr" => "PBR",
        "reflections" => "反射",
        "vanilla" => "原版可用",
        "16x" => "16x",
        "32x" => "32x",
        "48x" => "48x",
        "64x" => "64x",
        "128x" => "128x",
        "256x" => "256x",
        "512x+" => "512x+",
        "8x-" => "8x-",
        _ => return None,
    })
}

fn resource_title(project: &Project) -> std::borrow::Cow<'_, str> {
    match project.localized_title() {
        Some(localized) => format!("{localized} ({})", project.title).into(),
        None => project.title.as_str().into(),
    }
}

#[component]
fn ResourceIcon(url: Option<String>) -> Element {
    rsx! {
        span { class: "tile-icon resource-icon", "aria-hidden": true,
            if let Some(src) = url {
                ResourceIconImage { key: "{src}", src }
            } else {
                Icon { name: "layers" }
            }
        }
    }
}

#[component]
fn ResourceIconImage(src: String) -> Element {
    let mut loaded = use_signal(|| false);
    let is_loaded = loaded();
    rsx! {
        img {
            class: if is_loaded { "resource-icon-image loaded" } else { "resource-icon-image" },
            src,
            alt: "",
            loading: "lazy",
            referrerpolicy: "no-referrer",
            onload: move |_| loaded.set(true),
            onerror: move |_| loaded.set(false),
        }
        if !is_loaded {
            Icon { name: "layers" }
        }
    }
}

#[component]
fn ResourceByline(author: Option<String>) -> Element {
    rsx! {
        if let Some(author) = author.as_deref().map(str::trim).filter(|author| !author.is_empty()) {
            small { class: "resource-byline", "data-tooltip": "by {author}", "by {author}" }
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum SettingsTab {
    Preferences,
    Personalization,
    Launcher,
}

#[component]
fn Settings(app: App) -> Element {
    let mut tab = use_signal(|| SettingsTab::Preferences);
    rsx! {
        PageHeading { title: "设置", class: "page-heading-with-tabs",
            PageTabs { label: "设置分页",
                for (page, label) in [
                    (SettingsTab::Preferences, "首选项"),
                    (SettingsTab::Personalization, "个性化"),
                    (SettingsTab::Launcher, "启动器设置"),
                ] {
                    PageTab { key: "{label}", label, selected: tab() == page,
                        onclick: move |_| tab.set(page) }
                }
            }
        }
        match tab() {
            SettingsTab::Preferences => rsx! { PreferenceSettings { app } },
            SettingsTab::Personalization => rsx! { PersonalizationSettings { app } },
            SettingsTab::Launcher => rsx! { LauncherSettings { app } },
        }
    }
}

#[component]
fn PreferenceSettings(app: App) -> Element {
    let preferences = (app.preferences)();
    let java_scan = app.java_scan.read();
    let java_description = if java_scan.pending {
        "正在查找本机 Java…".to_owned()
    } else {
        match java_scan.installations.as_ref() {
            Some(installations) if installations.is_empty() => {
                "未找到本机 Java。启动时可自动下载匹配版本。".to_owned()
            }
            Some(installations) => format!("找到 {} 个 Java。", installations.len()),
            None => "自动选择时，启动器会查找或下载匹配的 Java。".to_owned(),
        }
    };
    let mut memory_draft = use_signal(|| None::<String>);
    let memory = memory_draft().unwrap_or_else(|| preferences.memory_mb.to_string());
    let memory_invalid = parse_memory_limit(&memory).is_none();
    let automatic = preferences.automatic_memory;
    let download_source = preferences.download_source;
    let data = app.paths.read().data.clone();
    let location = data.display().to_string();
    rsx! {
        section { class: "panel settings", aria_label: "首选项",
            div { class: "settings-row",
                div { class: "setting-copy",
                    Label { r#for: "java-path", "Java 选择" }
                    p { id: "java-discovery-status", role: "status", "{java_description}" }
                }
                JavaPicker { app, input_id: "java-path", description_id: "java-discovery-status",
                    selected: Some(preferences.java_path.clone()), saved_paths: vec![preferences.java_path.clone()],
                    on_select: move |path: Option<String>| {
                        let mut settings = app.preferences.peek().clone();
                        let path = path.unwrap_or_default().trim().to_owned();
                        if settings.java_path != path {
                            settings.java_path = path;
                            app.save(settings, false);
                        }
                    },
                }
            }
            JavaDownloadSetting { app }
            div { class: "settings-row",
                div { class: "setting-copy",
                    Label { r#for: "vanilla-optimized-launch", "原版优化启动" }
                    p { id: "vanilla-optimized-launch-support", "Minecraft 26.3 原版" }
                }
                Switch { id: "vanilla-optimized-launch", aria_describedby: "vanilla-optimized-launch-support",
                    checked: preferences.vanilla_optimized_launch,
                    on_change: move |enabled| {
                        let mut settings = app.preferences.peek().clone();
                        if settings.vanilla_optimized_launch != enabled {
                            settings.vanilla_optimized_launch = enabled;
                            app.save(settings, false);
                        }
                    },
                }
            }
            div { class: "settings-row",
                div { class: "setting-copy",
                    h2 { id: "memory-mode-title", "内存分配" }
                    p { id: "memory-mode-description",
                        if automatic { "启动时根据系统可用内存和游戏实例自动分配。" }
                        else { "手动设置游戏可用的最大内存，范围 1024–32768 MB。" }
                    }
                }
                div { class: "memory-controls",
                    SegmentedControl { class: "memory-modes",
                        aria_labelledby: "memory-mode-title", aria_describedby: "memory-mode-description",
                        for (is_auto, label) in [(true, "自动"), (false, "手动")] {
                            SegmentOption { label, name: "memory-mode", checked: automatic == is_auto,
                                onchange: move |_| {
                                    let mut settings = app.preferences.peek().clone();
                                    if settings.automatic_memory != is_auto {
                                        settings.automatic_memory = is_auto;
                                        memory_draft.set(None);
                                        app.save(settings, false);
                                    }
                                },
                            }
                        }
                    }
                    if !automatic {
                        NumberField { unit: "MB", aria_label: "最大游戏内存（MB）",
                            min: "1024", max: "32768", value: memory, invalid: memory_invalid,
                            oninput: move |event: FormEvent| {
                                let value = event.value();
                                if let Some(limit) = parse_memory_limit(&value) {
                                    let mut settings = app.preferences.peek().clone();
                                    if settings.memory_mb != limit {
                                        settings.memory_mb = limit;
                                        app.save(settings, false);
                                    }
                                }
                                memory_draft.set(Some(value));
                            },
                            onblur: move |_| memory_draft.set(None),
                        }
                    }
                }
            }
            div { class: "settings-row",
                div { class: "setting-copy",
                    h2 { id: "download-source-title", "游戏下载源" }
                    p { id: "download-source-description", "镜像由 BMCLAPI 提供" }
                }
                SegmentedControl {
                    aria_labelledby: "download-source-title",
                    aria_describedby: "download-source-description",
                    for (source, label) in [
                        (DownloadSource::Automatic, "自动选择"),
                        (DownloadSource::Official, "官方源"),
                        (DownloadSource::Bmcl, "BMCL 源"),
                    ] {
                        SegmentOption { label, name: "download-source", checked: download_source == source,
                            onchange: move |_| {
                                let mut settings = app.preferences.peek().clone();
                                if settings.download_source != source {
                                    settings.download_source = source;
                                    app.save(settings, false);
                                }
                            },
                        }
                    }
                }
            }
            div { class: "settings-row",
                div { class: "setting-copy",
                    h2 { "启动器数据目录" }
                    p { "data-tooltip": "{location}", "{location}" }
                }
                Button { r#type: "button",
                    onclick: move |_| app.open_path(data.clone(), true),
                    Icon { name: "folder" } "打开目录"
                }
            }
        }
    }
}

fn parse_memory_limit(value: &str) -> Option<u32> {
    value.parse().ok().filter(|mb| (1024..=32768).contains(mb))
}

#[component]
fn PersonalizationSettings(app: App) -> Element {
    let preferences = app.preferences.read();
    let theme = preferences.theme;
    let startup_animation = preferences.startup_animation;
    rsx! {
        section { class: "panel personalization-settings", aria_label: "个性化",
            div { class: "settings-row",
                div { class: "setting-copy", h2 { id: "launcher-theme-title", "界面主题" } }
                SegmentedControl { class: "theme-modes", aria_labelledby: "launcher-theme-title",
                    for (mode, label) in LauncherTheme::ALL {
                        SegmentOption { key: "{mode.value()}", label, name: "launcher-theme", value: mode.value(),
                            checked: theme == mode,
                            onchange: move |_| {
                                let mut settings = app.preferences.peek().clone();
                                if settings.theme != mode {
                                    settings.theme = mode;
                                    app.save(settings, false);
                                }
                            },
                        }
                    }
                }
            }
            if theme == LauncherTheme::Classic {
                ClassicAppearance { app }
                BackgroundSetting { app, slot: BackgroundSlot::Classic }
            } else if theme == LauncherTheme::WinUi {
                winui::ColorMode { app }
                BackgroundSetting { app, slot: BackgroundSlot::WinUi }
            } else if theme == LauncherTheme::MaterialDesign {
                material::PaletteSetting { app }
            }
            div { class: "settings-row",
                div { class: "setting-copy",
                    h2 { id: "startup-animation-title", "启动动画" }
                }
                SegmentedControl {
                    aria_labelledby: "startup-animation-title",
                    for mode in StartupAnimation::ALL {
                        SegmentOption { label: mode.label(), name: "startup-animation", value: mode.value(),
                            checked: startup_animation == mode,
                            onchange: move |_| {
                                let mut settings = app.preferences.peek().clone();
                                if settings.startup_animation != mode {
                                    settings.startup_animation = mode;
                                    app.save(settings, false);
                                }
                            },
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn ClassicAppearance(app: App) -> Element {
    const COLORS: [(&str, &str); 4] = [
        (DEFAULT_THEME, "默认橙色"),
        ("#7ddbb1", "青绿色"),
        ("#8dc8ff", "浅蓝色"),
        ("#eaa2cc", "浅粉色"),
    ];
    let preferences = app.preferences.read();
    let color = preferences.theme_color.as_deref().unwrap_or(DEFAULT_THEME);
    rsx! {
        div { class: "settings-row",
            div { class: "setting-copy",
                h2 { "主题色" }
            }
            div { class: "personalization-controls",
                for (swatch, name) in COLORS {
                    Button { key: "{swatch}", r#type: "button", variant: ButtonVariant::Icon, class: "theme-swatch",
                        style: "--swatch: {swatch}", "aria-label": name, "data-tooltip": name,
                        "aria-pressed": color.eq_ignore_ascii_case(swatch),
                        onclick: move |_| app.set_theme_color((swatch != DEFAULT_THEME).then(|| swatch.to_owned())),
                    }
                }
                TextInput { class: "theme-custom-color", r#type: "color", value: "{color}",
                    "aria-label": "自定义主题色", "data-tooltip": "自定义主题色",
                    onchange: move |event: FormEvent| {
                        let color = event.value();
                        app.set_theme_color((!color.eq_ignore_ascii_case(DEFAULT_THEME)).then_some(color));
                    },
                }
            }
        }
    }
}

#[component]
fn BackgroundSetting(app: App, slot: BackgroundSlot) -> Element {
    use BackgroundKind::*;
    let saved = app.preferences.read().background_name(slot).is_some();
    let current = app.backgrounds.read().get(slot).map(|b| b.kind);
    let status = (app.background_status)();
    let description = status.unwrap_or(match current {
        Some(Image) => "自定义背景图片",
        Some(Video) => "动态视频背景",
        Some(Web) => "动态网页背景",
        None if slot == BackgroundSlot::WinUi => "星夜动态背景",
        None => "默认背景",
    });
    let window = use_window();
    rsx! {
        div { class: "settings-row background-setting",
            div { class: "setting-copy",
                h2 { id: "background-image-title", if slot == BackgroundSlot::Classic { "背景" } else { "背景图片" } }
                p { role: "status", "{description}" }
            }
            div { class: "personalization-controls",
                Button { r#type: "button", disabled: status.is_some() || !saved,
                    onclick: move |_| app.set_custom_background(slot, None), "移除背景" }
                for (kind, label, icon, hint) in [
                    (Image, "图片", "folder", "PNG、JPEG 或 WebP，最大 12 MiB"),
                    (Video, "视频", "play", "MP4 或 AVI，最大 256 MiB"),
                    (Web, "网页", "monitor", "本地自包含 HTML 或 HTM，UTF-8，最大 1 MiB"),
                ] {
                    if slot == BackgroundSlot::Classic || kind == Image {
                      {
                        let window = window.clone();
                        rsx! {
                            Button { r#type: "button", disabled: status.is_some(), "data-tooltip": hint,
                                onclick: move |_| {
                                    let window = window.clone();
                                    async move {
                                        let selected = rfd::AsyncFileDialog::new()
                                            .set_title(format!("选择背景{label}"))
                                            .set_parent(&window.window)
                                            .add_filter(label, kind.extensions())
                                            .pick_file().await;
                                        if let Some(file) = selected {
                                            app.set_custom_background(slot, Some((kind, file.path().to_owned())));
                                        }
                                    }
                                },
                                Icon { name: icon } "选择{label}"
                            }
                        }
                      }
                    }
                }
            }
        }
    }
}

#[component]
fn AccountMenu(app: App) -> Element {
    let accounts = app.accounts();
    let active = app.active_account();
    rsx! {
        PickerMenu { class: "account-menu", id: "account-menu", label: "选择账号",
            if accounts.is_empty() {
                PickerItem { class: "account-microsoft-link", onclick: move |_| {
                        app.navigate(Page::Accounts);
                        app.sign_in();
                    },
                    Icon { name: "microsoft" } "使用 Microsoft 登录" Icon { name: "chevron-right" }
                }
            } else {
                div { class: "account-options",
                    for AccountEntry { id, name } in accounts {
                        { let selected = active.as_ref().is_some_and(|entry| entry.id == id);
                        let microsoft = id == AccountId::Microsoft;
                        let kind = id.label();
                        rsx! {
                            PickerItem { class: "account-option", selected,
                                onclick: move |_| app.select_account(id.clone()),
                                Avatar { app, microsoft }
                                span { class: "identity", strong { "{name}" } small { "{kind}" } }
                            }
                        } }
                    }
                }
            }
            PickerItem { class: "account-center-link", onclick: move |_| app.navigate(Page::Accounts),
                Icon { name: "user" } "账号中心" Icon { name: "chevron-right" }
            }
        }
    }
}

#[component]
fn AccountCenter(app: App) -> Element {
    let accounts = app.accounts();
    let active = app.active_account();
    let has_microsoft = (app.microsoft_account)().is_some();
    let signing_in = (app.signing_in)();
    let device = (app.device)();
    let mut nickname = use_signal(String::new);
    let mut feedback = use_signal(|| None::<&'static str>);
    rsx! {
        div { class: "account-heading",
            PageHeading { title: "账号中心", subtitle: "选择启动游戏时使用的账号。" }
            Form { class: "account-add", "aria-label": "添加离线账号",
                onsubmit: move |event: FormEvent| {
                    event.prevent_default();
                    match app.add_offline(&nickname()) {
                        Ok(()) => { nickname.set(String::new()); feedback.set(None); }
                        Err(error) => feedback.set(Some(error)),
                    }
                },
                div { class: "account-add-fields",
                    TextInput { id: "offline-nickname", placeholder: "添加离线账号，3-16个字符、数字与下划线",
                        "aria-label": "离线账号昵称", "aria-invalid": feedback().is_some(),
                        "aria-describedby": feedback().map(|_| "offline-feedback"),
                        maxlength: "16", value: "{nickname}",
                        oninput: move |event: FormEvent| { nickname.set(event.value()); feedback.set(None); },
                    }
                    Button { variant: ButtonVariant::Primary, r#type: "submit", disabled: nickname().trim().is_empty(), "添加" }
                }
                if let Some(message) = feedback() {
                    p { class: "account-feedback", id: "offline-feedback", role: "alert", "{message}" }
                }
            }
        }
        section { class: "panel rows account-list", "aria-labelledby": "account-list-title",
            h2 { id: "account-list-title", class: "account-panel-heading", "账号列表" }
            if !has_microsoft {
                article { class: "row",
                    div { class: "tile-icon", Icon { name: "microsoft" } }
                    div { class: "row-text", h2 { "Microsoft 账号" } p { "使用 Minecraft Java Edition 正版账号" } }
                    if !signing_in {
                        Button { onclick: move |_| app.sign_in(), "使用 Microsoft 登录" }
                    }
                }
            }
            if signing_in {
                div { class: "device-flow",
                    if let Some(device) = device {
                        p { "请在浏览器中完成 Microsoft 授权。" }
                        TextInput { class: "device-code", readonly: true, "aria-label": "设备代码",
                            value: "{device.user_code}",
                            onclick: move |_| { document::eval("document.querySelector('.device-code')?.select()"); }
                        }
                        Button { variant: ButtonVariant::Primary, onclick: move |_| app.open_url(device.verification_url.clone()), "重新打开浏览器" }
                    } else {
                        p { role: "status", "正在向 Microsoft 请求设备代码…" }
                    }
                    Button { onclick: move |_| app.cancel_sign_in(), "取消" }
                }
            }
            for AccountEntry { id, name } in accounts {
                { let selected = active.as_ref().is_some_and(|entry| entry.id == id);
                let microsoft = id == AccountId::Microsoft;
                let kind = id.label();
                let key = format!("{kind}-{name}");
                rsx! {
                    article { class: "row", key: "{key}",
                        Avatar { app, microsoft }
                        div { class: "row-text", h2 { "{name}" } p { "{kind}" } }
                        if selected {
                            span { class: "current-account", Icon { name: "check" } "当前使用" }
                        } else {
                            Button { onclick: move |_| app.select_account(id.clone()), "设为当前" }
                        }
                        Button { class: "account-remove",
                            onclick: move |_| {
                                if microsoft { app.sign_out(); } else { app.remove_offline(&name); }
                            },
                            if microsoft { "退出登录" } else { "移除账号" }
                        }
                    }
                } }
            }
        }
    }
}

#[component]
fn Avatar(app: App, microsoft: bool) -> Element {
    let default_avatar = use_hook(crate::skins::default_avatar);
    let custom_avatar = if microsoft {
        let account = (app.microsoft_account)();
        let avatar = app.microsoft_avatar.read();
        avatar
            .as_ref()
            .and_then(Option::as_ref)
            .and_then(|(uuid, source)| {
                account
                    .as_ref()
                    .filter(|account| &account.uuid == uuid)
                    .map(|_| source.clone())
            })
    } else {
        None
    };
    let source = custom_avatar.unwrap_or(default_avatar);
    rsx! { span { class: "avatar", img { src: source, alt: "" } } }
}

#[component]
fn Icon(name: &'static str) -> Element {
    let path = match name {
        "home" => {
            "M3.5 10 12 2.5 20.5 10v10.2c0 .7-.6 1.3-1.3 1.3H4.8c-.7 0-1.3-.6-1.3-1.3z M9 21.5V12h6v9.5"
        }
        "layers" => "m2 8 10-5 10 5-10 5z M2 12l10 5 10-5 M2 16l10 5 10-5",
        "download" => "M12 3v12m-4-4 4 4 4-4 M3 15v4a2 2 0 0 0 2 2h14a2 2 0 0 0 2-2v-4",
        "settings" => {
            "m12 2 8.5 5v10l-8.5 5-8.5-5V7z M15.5 12a3.5 3.5 0 1 1-7 0 3.5 3.5 0 0 1 7 0Z"
        }
        "grid" => "M3 3h7v7H3z M14 3h7v7h-7z M3 14h7v7H3z M14 14h7v7h-7z",
        "user" => "M16 8a4 4 0 1 1-8 0 4 4 0 0 1 8 0z M5 21v-2a5 5 0 0 1 5-5h4a5 5 0 0 1 5 5v2",
        "chevrons" => "m7 10 5-5 5 5 M7 14l5 5 5-5",
        "chevron-left" => "m15 5-7 7 7 7",
        "chevron-right" => "m9 5 7 7-7 7",
        "chevron-down" => "m5 9 7 7 7-7",
        "minus" => "M5 12h14",
        "maximize-window" => "M5 5h14v14H5z",
        "restore-window" => "M5 9h10v10H5z M9 9V5h10v10h-4",
        "close" => "m6 6 12 12 M18 6 6 18",
        "cube" => "m12 2.5 9 5v9l-9 5-9-5v-9z M3 7.5l9 5 9-5m-9 5v9 M7.5 5l9 5",
        "play" => "M8 4.5v15l12-7.5z",
        "pause" => "M7 5v14M17 5v14",
        "stop" => "M5 5h14v14H5z",
        "search" => "M16 10a6 6 0 1 1-12 0 6 6 0 0 1 12 0z M15 15l5 5",
        "sun" => "M16 12a4 4 0 1 1-8 0 4 4 0 0 1 8 0Z M12 2v2m0 16v2M2 12h2m16 0h2M4.93 4.93l1.42 1.42m11.3 11.3 1.42 1.42M4.93 19.07l1.42-1.42m11.3-11.3 1.42-1.42",
        "moon" => "M20.9 13a9 9 0 0 1-9.9-9.9A9 9 0 1 0 20.9 13Z",
        "refresh" => "M20 10a8 8 0 1 0-1.6 7.5 M20 4v6h-6",
        "folder" => "M3 6h6l2 2h9a1 1 0 0 1 1 1v10H3z",
        "edit" => "m4 16-1 5 5-1L21 7l-4-4z M14 6l4 4",
        "trash" => "M4 7h16 M9 7V4h6v3 M6 7l1 13h10l1-13 M10 10v6 M14 10v6",
        "file" => "M5 3h9l5 5v13H5z M14 3v5h5 M8 13h8m-8 4h8",
        "external" => "M13 4h7v7m0-7-9 9 M10 5H5v14h14v-5",
        "heart" => {
            "M20.5 8c0 4.2-8.5 9.5-8.5 9.5S3.5 12.2 3.5 8a4.5 4.5 0 0 1 8.5-2 4.5 4.5 0 0 1 8.5 2Z"
        }
        "monitor" => "M3 4h18v12H3z M8 21h8m-4-5v5",
        "server" => "M3 4h18v6H3z M3 14h18v6H3z M6 7h.01m0 10h.01",
        "info" => "M21 12a9 9 0 1 1-18 0 9 9 0 0 1 18 0z M12 11v5m0-8h.01",
        "clock" => "M21 12a9 9 0 1 1-18 0 9 9 0 0 1 18 0z M12 7v5l3 2",
        "check" => "m5 12 4 4L19 6",
        "microsoft" => "M3 3h8v8H3z M13 3h8v8h-8z M3 13h8v8H3z M13 13h8v8h-8z",
        _ => "",
    };
    rsx! {
        svg {
            class: "icon", view_box: "0 0 24 24", fill: "none",
            stroke: "currentColor", stroke_width: "1.8", stroke_linecap: "round",
            stroke_linejoin: "round", "aria-hidden": "true",
            path { d: path }
        }
    }
}
