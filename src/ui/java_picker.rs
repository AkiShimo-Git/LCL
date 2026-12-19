use dioxus::prelude::*;

use crate::{app::App, game::McjreRelease, java_discovery::display_path};

use super::{
    Icon,
    controls::{Button, Label, Select, SelectOption},
};

const INHERIT: &str = "inherit";
const AUTO: &str = "auto";
const IMPORT: &str = "import";
const PATH_PREFIX: &str = "path:";

#[component]
pub(super) fn JavaDownloadSetting(app: App) -> Element {
    let mut choice = use_signal(|| None::<u32>);
    let mcjre = app.mcjre.read();
    let versions = &mcjre.releases;
    let loading = mcjre.checking && versions.is_empty();
    let selected = choice()
        .and_then(|major| versions.iter().find(|release| release.major == major))
        .or_else(|| versions.first());
    let selected_major = selected.map(|release| release.major);
    let downloading = selected_major.is_some_and(|major| {
        app.file_downloads
            .read()
            .iter()
            .any(|job| job.java_major == Some(major))
    });
    let installed = selected.is_some_and(|release| release.installed);
    let update_available = selected.is_some_and(|release| release.update_available);
    let retry = !loading && versions.is_empty() && mcjre.error.is_some();
    let summary = if loading {
        "加载版本中…".to_owned()
    } else if retry {
        "版本加载失败".to_owned()
    } else {
        selected.map_or_else(|| "暂无可用版本".to_owned(), java_download_label)
    };
    let selected_value = selected_major
        .map(|major| major.to_string())
        .unwrap_or_default();

    rsx! {
        div { class: "settings-row",
            div { class: "setting-copy",
                Label { r#for: "java-download-version", "Java 下载" }
                p { id: "java-download-source", "MCJRE · Windows x64"
                    if selected.is_some_and(|release| release.beta) { " · 测试版" }
                }
            }
            div { class: "java-controls",
                Select { class: "java-path", id: "java-download-version", aria_describedby: "java-download-source",
                    summary: summary.clone(), value: selected_value, disabled: loading || versions.is_empty(),
                    onchange: move |event: FormEvent| choice.set(event.value().parse().ok()),
                    if versions.is_empty() {
                        SelectOption { value: "", disabled: true, selected: true, "{summary}" }
                    }
                    for release in versions {
                        SelectOption { key: "{release.major}", value: "{release.major}",
                            selected: selected_major == Some(release.major), {java_download_label(release)}
                        }
                    }
                }
                if retry {
                    Button { class: "java-find", r#type: "button", "data-tooltip": mcjre.error.clone(),
                        onclick: move |_| app.check_mcjre_updates(true), "重试" }
                } else {
                    Button { class: "java-find", r#type: "button",
                        disabled: mcjre.checking || mcjre.updating || selected.is_none() || downloading || (installed && !update_available),
                        onclick: move |_| {
                            if let Some(major) = selected_major { app.download_java(major); }
                        },
                        if downloading && update_available { span { class: "spinner" } "更新中" }
                        else if downloading { span { class: "spinner" } "安装中" }
                        else if update_available { Icon { name: "refresh" } "更新" }
                        else if installed { "已安装" }
                        else { Icon { name: "download" } "下载" }
                    }
                }
            }
        }
    }
}

fn java_download_label(release: &McjreRelease) -> String {
    if release.update_available {
        format!("Java {} · 可更新", release.major)
    } else if release.installed {
        format!("Java {} · 已安装", release.major)
    } else {
        format!("Java {}", release.major)
    }
}

#[component]
pub(super) fn JavaPicker(
    app: App,
    input_id: &'static str,
    #[props(default)] description_id: Option<&'static str>,
    #[props(default)] allow_inherit: bool,
    selected: Option<String>,
    saved_paths: Vec<String>,
    on_select: EventHandler<Option<String>>,
) -> Element {
    let scan = app.java_scan.read();
    let mut choices = scan
        .installations
        .iter()
        .flatten()
        .map(|entry| {
            (
                entry.executable.to_string_lossy().into_owned(),
                entry.label(),
            )
        })
        .collect::<Vec<_>>();
    for path in saved_paths.into_iter().chain(selected.iter().cloned()) {
        if path.is_empty() {
            continue;
        }
        let visible_path = display_path(&path);
        if let Some((stored_path, _)) = choices
            .iter_mut()
            .find(|(stored_path, _)| display_path(stored_path).eq_ignore_ascii_case(&visible_path))
        {
            if selected.as_ref() == Some(&path) {
                *stored_path = path;
            }
        } else {
            choices.push((path, visible_path));
        }
    }

    let selected_value = match selected.as_deref() {
        None => INHERIT.to_owned(),
        Some("") => AUTO.to_owned(),
        Some(path) => format!("{PATH_PREFIX}{path}"),
    };
    let summary = match selected.as_deref() {
        None => "跟随全局设置".to_owned(),
        Some("") if !choices.is_empty() => format!("共有 {} 个 Java…", choices.len()),
        Some("") => "自动选择 Java".to_owned(),
        Some(path) => choices
            .iter()
            .find(|(value, _)| value == path)
            .map(|(_, label)| label.clone())
            .unwrap_or_else(|| display_path(path)),
    };
    let configured = selected
        .as_ref()
        .filter(|path| !path.is_empty())
        .cloned()
        .unwrap_or_else(|| app.preferences.peek().java_path.clone());
    let import_directory = configured.clone();
    let restore_value = selected_value.clone();

    rsx! {
        div { class: "java-controls",
            Select { class: "java-path", id: input_id, aria_describedby: description_id,
                summary: summary.clone(),
                "data-tooltip": "{summary}", value: "{selected_value}",
                onchange: move |event: FormEvent| {
                    let value = event.value();
                    let import_directory = import_directory.clone();
                    let restore_value = restore_value.clone();
                    async move {
                        match value.as_str() {
                            INHERIT => on_select.call(None),
                            AUTO => on_select.call(Some(String::new())),
                            IMPORT => {
                                let restore = document::eval(
                                    "const [id, value] = await dioxus.recv(); const select = document.getElementById(id); if (select) select.value = value;"
                                );
                                let _ = restore.send([input_id, restore_value.as_str()]);
                                let _ = restore.await;
                                if let Some(path) = app.import_java(import_directory).await {
                                    on_select.call(Some(path));
                                }
                            }
                            value => {
                                if let Some(path) = value.strip_prefix(PATH_PREFIX) {
                                    on_select.call(Some(path.to_owned()));
                                }
                            }
                        }
                    }
                },
                if allow_inherit {
                    SelectOption { value: INHERIT, selected: selected.is_none(),
                        "跟随全局设置"
                    }
                }
                SelectOption { value: AUTO, selected: selected.as_deref() == Some(""),
                    "自动选择 Java"
                }
                for (path, label) in choices {
                    SelectOption { key: "{path}", value: "{PATH_PREFIX}{path}",
                        selected: selected.as_ref() == Some(&path), "data-tooltip": "{label}",
                        span { class: "picker-summary", "{label}" }
                    }
                }
                SelectOption { value: IMPORT, disabled: scan.pending, "导入电脑中已有的 Java…" }
            }
            Button { class: "java-find", r#type: "button", disabled: scan.pending,
                onclick: move |_| app.find_java(configured.clone()),
                if scan.pending { span { class: "spinner" } }
                else { Icon { name: "search" } }
                "查找 Java"
            }
        }
    }
}
