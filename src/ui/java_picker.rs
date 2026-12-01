use dioxus::prelude::*;

use crate::{app::App, java_discovery::display_path};

use super::{
    Icon,
    controls::{Button, Select, SelectOption},
};

const INHERIT: &str = "inherit";
const AUTO: &str = "auto";
const IMPORT: &str = "import";
const PATH_PREFIX: &str = "path:";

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
