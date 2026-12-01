use std::path::PathBuf;

use dioxus::{desktop::use_window, prelude::*};

use super::{
    Icon, InstanceIcon,
    controls::{
        BackButton, Button, ButtonVariant, Form, Label, NumberInput, PageHeading, PageTab,
        PageTabs, Select, SelectOption, TextInput,
    },
    instance_resources::{InstanceResource, InstanceResources, ShaderSettings},
    java_picker::JavaPicker,
    loader_title,
};
use crate::{
    app::{App, InstanceKey, InstanceMemory, InstanceShaderPage, LaunchSettingsSection, PlayState},
    game::Instance,
    instance_servers::{ServerChange, ServerList},
};

#[derive(Clone, Copy, PartialEq)]
enum Section {
    Basics,
    Resource(InstanceResource),
    Servers,
}

impl Section {
    const ALL: [Self; 8] = [
        Self::Basics,
        Self::Resource(InstanceResource::Mods),
        Self::Resource(InstanceResource::DataPacks),
        Self::Resource(InstanceResource::ResourcePacks),
        Self::Resource(InstanceResource::Shaders),
        Self::Resource(InstanceResource::Screenshots),
        Self::Resource(InstanceResource::Worlds),
        Self::Servers,
    ];

    fn available_for(self, instance: &Instance) -> bool {
        match self {
            Self::Resource(InstanceResource::Mods) => instance.loader.supports_mods(),
            Self::Resource(InstanceResource::Shaders) => {
                instance.uses_optifine || instance.loader.supports_mods()
            }
            _ => true,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Basics => "基础设置",
            Self::Resource(resource) => resource.label(),
            Self::Servers => "服务器",
        }
    }
}

#[component]
pub(super) fn InstanceSettings(mut app: App, instance_key: InstanceKey) -> Element {
    let mut section = use_signal(|| Section::Basics);
    let instance = app.describe(&instance_key);
    let shader_page = (app.shader_page)();
    let shader_section = Section::Resource(InstanceResource::Shaders);
    let focus = app
        .instance_settings_focus
        .read()
        .as_ref()
        .filter(|(key, _)| key == &instance_key)
        .map(|(_, section)| *section);
    let selected = match focus {
        Some(LaunchSettingsSection::Basics) => Section::Basics,
        Some(LaunchSettingsSection::Mods | LaunchSettingsSection::ModTrash) => {
            Section::Resource(InstanceResource::Mods)
        }
        None if shader_page.is_some() => shader_section,
        None => section(),
    };
    let current = if instance
        .as_ref()
        .is_some_and(|instance| selected.available_for(instance))
    {
        selected
    } else {
        Section::Basics
    };
    let folder = app.instance_game_dir(&instance_key);
    let locked = (app.local_resource_write)()
        || (app.play)() != PlayState::Idle
        || (app.game_download_active)();
    let locked = locked
        || match current {
            Section::Basics => (app.resource_install_active)(),
            _ => folder.as_deref().is_some_and(|game_dir| {
                app.resource_downloads
                    .read()
                    .iter()
                    .any(|download| download.installs_to(game_dir))
            }),
        };
    if let Some(InstanceShaderPage::Settings(pack)) = shader_page.as_ref()
        && let Some(game_dir) = folder.as_ref()
        && current == shader_section
    {
        return rsx! {
            ShaderSettings { key: "{pack.to_string_lossy()}", app, game_dir: game_dir.clone(), pack: pack.clone(), locked }
        };
    }
    rsx! {
        BackButton { label: "返回游戏实例", onclick: move |_| app.return_to_parent() }
        if let (Some(instance), Some(game_dir)) = (instance, folder) {
            PageHeading { class: "instance-settings-heading", title: "实例设置",
                subtitle: {
                    let version = format!("Minecraft {} · {}", instance.game_version, loader_title(&instance));
                    if let Some(name) = &instance.name { format!("{name} · {version}") } else { version }
                },
            }
            PageTabs { class: "instance-settings-tabs", label: "实例设置分类",
                for item in Section::ALL.into_iter().filter(|item| item.available_for(&instance)) {
                    PageTab { key: "{item.label()}", label: item.label(), selected: item == current,
                        onclick: move |_| {
                            if app.instance_settings_focus.peek().is_some() {
                                app.instance_settings_focus.set(None);
                            }
                            if item == shader_section {
                                app.show_instance_shaders(Some(InstanceShaderPage::List));
                            } else {
                                section.set(item);
                                if app.shader_page.peek().is_some() {
                                    app.show_instance_shaders(None);
                                }
                            }
                        }
                    }
                }
            }
            match current {
                Section::Basics => rsx! { InstanceBasics { app, instance_key, instance, game_dir, locked } },
                Section::Resource(category) => rsx! {
                    InstanceResources { key: "{category.label()}", app, game_dir, category, locked,
                        open_trash: focus == Some(LaunchSettingsSection::ModTrash),
                        uses_optifine: instance.uses_optifine,
                        client_jar: match category {
                            InstanceResource::Worlds => app.world_creation_client(&instance_key, &instance.game_version),
                            InstanceResource::ResourcePacks => app.instance_client_jar(&instance_key),
                            _ => None,
                        },
                        world_assets: (category == InstanceResource::Worlds)
                            .then(|| app.library_path(&instance_key.source).map(|root| root.join("assets"))).flatten(),
                    }
                },
                Section::Servers => rsx! { InstanceServers { app, game_dir, locked } },
            }
        } else {
            section { class: "panel empty", h2 { "找不到此游戏实例" } }
        }
    }
}

#[component]
fn InstanceBasics(
    app: App,
    instance_key: InstanceKey,
    instance: Instance,
    game_dir: PathBuf,
    locked: bool,
) -> Element {
    let preferences = app.preferences.read();
    let stored = preferences.instance_preferences(&instance_key);
    let source = preferences
        .library_source_name(&instance_key.source)
        .to_owned();
    let global_java = preferences.java_path.clone();
    let active = app.quick_play().is_some_and(|(key, _)| key == instance_key);
    let saved = app.selected_instance().as_ref() == Some(&instance_key);
    let mut java = use_signal(|| stored.java.clone());
    let mut memory_mode = use_signal(|| {
        match stored.memory {
            InstanceMemory::Inherit => "inherit",
            InstanceMemory::Automatic => "auto",
            InstanceMemory::Manual(_) => "manual",
        }
        .to_owned()
    });
    let mut memory = use_signal(|| {
        match stored.memory {
            InstanceMemory::Manual(value) => value,
            _ => preferences.memory_mb,
        }
        .to_string()
    });
    let java_path = java();
    let memory_mode_now = memory_mode();
    let manual = memory_mode_now == "manual";
    let amount = memory()
        .parse::<u32>()
        .ok()
        .filter(|value| (1024..=32768).contains(value));
    let new_memory = match memory_mode_now.as_str() {
        "auto" => Some(InstanceMemory::Automatic),
        "manual" => amount.map(InstanceMemory::Manual),
        _ => Some(InstanceMemory::Inherit),
    };
    let can_save =
        new_memory.is_some_and(|memory| memory != stored.memory || java_path != stored.java);
    let scan = app.java_scan.read();
    let path_text = game_dir.display().to_string();
    let home_key = instance_key.clone();
    let launch_key = instance_key.clone();
    rsx! {
        section { class: "panel settings instance-settings",
            InstanceIdentity { key: "{instance_key.id}", app, instance_key: instance_key.clone(), instance, locked }
            div { class: "settings-row",
                div { class: "setting-copy", h2 { "实例目录 · {source}" } p { "{path_text}" } }
                Button { onclick: move |_| app.open_path(game_dir.clone(), false),
                    Icon { name: "folder" } "打开游戏目录"
                }
            }
            div { class: "settings-row",
                div { class: "setting-copy",
                    Label { r#for: "instance-java", "Java 选择" }
                    if scan.pending { p { "正在查找本机 Java…" } }
                    else if let Some(found) = &scan.installations { p { "找到 {found.len()} 个 Java" } }
                }
                JavaPicker { app, input_id: "instance-java", allow_inherit: true,
                    selected: java_path.clone(), saved_paths: vec![stored.java.unwrap_or_default(), global_java],
                    on_select: move |path| java.set(path)
                }
            }
            div { class: "settings-row",
                div { class: "setting-copy", Label { r#for: "instance-memory-mode", "内存分配" } }
                div { class: "memory-controls",
                    Select { id: "instance-memory-mode",
                        value: "{memory_mode_now}", onchange: move |event: FormEvent| memory_mode.set(event.value()),
                        SelectOption { value: "inherit", selected: memory_mode_now == "inherit", "跟随全局设置" }
                        SelectOption { value: "auto", selected: memory_mode_now == "auto", "自动" }
                        SelectOption { value: "manual", selected: memory_mode_now == "manual", "手动" }
                    }
                    if manual {
                        div { class: "number-field",
                            NumberInput { min: "1024", max: "32768", aria_label: "实例内存大小（MB）",
                                value: "{memory}", oninput: move |event: FormEvent| memory.set(event.value())
                            }
                            span { "MB" }
                        }
                    }
                }
            }
            div { class: "settings-row",
                div { class: "setting-copy",
                    h2 { "首页快速游戏" }
                    if active && saved { p { "当前已选中此实例。" } }
                }
                Button { disabled: active && saved, onclick: move |_| app.select(home_key.clone()),
                    if active && saved { "首页已选" } else { "设为首页版本" }
                }
            }
            div { class: "settings-footer instance-settings-actions",
                Button { disabled: !can_save || locked, onclick: move |_| {
                    if let Some(memory) = new_memory {
                        app.save_instance_preferences(instance_key.clone(), java_path.clone(), memory);
                    }
                }, "保存实例设置" }
                Button { variant: ButtonVariant::Primary, disabled: locked, onclick: move |_| app.launch(launch_key.clone()),
                    Icon { name: "play" } "启动"
                }
            }
        }
    }
}

#[component]
fn InstanceIdentity(
    app: App,
    instance_key: InstanceKey,
    instance: Instance,
    locked: bool,
) -> Element {
    let current = instance.name.as_deref().unwrap_or(&instance.id);
    let rename_key = instance_key.clone();
    let restore_key = instance_key.clone();
    let import_key = instance_key.clone();
    let mut name = use_signal(|| current.to_owned());
    let mut browsing = use_signal(|| false);
    let window = use_window();
    let has_custom_icon = app
        .preferences
        .read()
        .instance_preferences(&instance_key)
        .custom_icon
        .is_some();
    let locked = locked || browsing();
    let can_rename = name.with(|name| {
        let name = name.trim();
        !name.is_empty() && name != current
    });
    rsx! {
        Form { class: "settings-row", onsubmit: move |event: FormEvent| {
            event.prevent_default();
            if !locked && can_rename {
                app.rename_instance(rename_key.clone(), name().trim().to_owned());
            }
        },
            div { class: "setting-copy",
                Label { r#for: "instance-name", "实例名称" }
            }
            div { class: "instance-name-controls",
                TextInput { id: "instance-name", value: "{name}", disabled: locked,
                    oninput: move |event: FormEvent| name.set(event.value()) }
                Button { r#type: "submit", disabled: locked || !can_rename, "保存名称" }
            }
        }
        div { class: "settings-row",
            div { class: "setting-copy",
                h2 { "实例图标" }
            }
            div { class: "instance-icon-controls",
                InstanceIcon { app, instance_key, loader: instance.loader }
                Button { r#type: "button", disabled: locked || !has_custom_icon,
                    onclick: move |_| app.set_instance_custom_icon(restore_key.clone(), None),
                    "恢复默认"
                }
                Button { r#type: "button", disabled: locked,
                    onclick: move |_| {
                        browsing.set(true);
                        let window = window.clone();
                        let key = import_key.clone();
                        async move {
                            let selected = rfd::AsyncFileDialog::new()
                                .set_title("选择实例图标")
                                .set_parent(&window.window)
                                .add_filter("图片", &["png", "jpg", "jpeg", "webp", "gif", "ico", "avif"])
                                .pick_file().await;
                            browsing.set(false);
                            if let Some(file) = selected {
                                app.set_instance_custom_icon(key, Some(file.path().to_owned()));
                            }
                        }
                    },
                    Icon { name: "folder" } "选择图片"
                }
            }
        }
    }
}

#[derive(Clone, PartialEq)]
struct ServerForm {
    index: Option<usize>,
    name: String,
    address: String,
}

#[component]
fn InstanceServers(app: App, game_dir: PathBuf, locked: bool) -> Element {
    let mut listing = use_signal(|| load_servers(&game_dir));
    let mut form = use_signal(|| None::<ServerForm>);
    let mut removal = use_signal(|| None::<usize>);
    let refresh_path = game_dir.clone();
    let rows = listing.read();
    let editable = rows.is_ok() && !locked;
    rsx! {
        section { class: "panel rows",
            div { class: "instance-resource-heading",
                h2 { "服务器" }
                Button { onclick: move |_| {
                    form.set(None); removal.set(None); listing.set(load_servers(&refresh_path));
                }, Icon { name: "refresh" } "刷新" }
                Button { variant: ButtonVariant::Primary, disabled: !editable, onclick: move |_| {
                    removal.set(None);
                    form.set(Some(ServerForm { index: None, name: String::new(), address: String::new() }));
                }, "添加服务器" }
            }
            match &*rows {
                Err(error) => rsx! { p { class: "instance-resource-message", "无法读取服务器列表。{error}" } },
                Ok(list) => {
                    let servers = list.servers();
                    rsx! {
                        if servers.is_empty() {
                            p { class: "instance-resource-message", "此实例还没有服务器。" }
                        }
                        for server in servers {
                            { let index = server.index; let confirmed = removal() == Some(index);
                              let name = server.name.clone(); let address = server.address.clone(); rsx! {
                                article { class: "row", key: "{index}",
                                    div { class: "tile-icon", Icon { name: "server" } }
                                    div { class: "row-text", h3 { "{server.name}" } p { "{server.address}" } }
                                    Button { disabled: !editable, onclick: move |_| {
                                        removal.set(None);
                                        form.set(Some(ServerForm { index: Some(index), name: name.clone(), address: address.clone() }));
                                    }, "编辑" }
                                    Button { disabled: !editable, onclick: move |_| {
                                        if removal() == Some(index) {
                                            if apply_server_change(app, listing, ServerChange::Remove { index }) { removal.set(None); }
                                        } else {
                                            form.set(None);
                                            removal.set(Some(index));
                                        }
                                    }, if confirmed { "确认移除" } else { "移除" } }
                                    if confirmed {
                                        Button { onclick: move |_| removal.set(None), "取消" }
                                    }
                                }
                            } }
                        }
                    }
                }
            }
            if let Some(entry) = form() {
                Form { class: "instance-server-form",
                    onsubmit: move |event: FormEvent| {
                        event.prevent_default();
                        if !editable { return; }
                        if let Some(entry) = form() {
                            let name = entry.name.trim();
                            let address = entry.address.trim();
                            let change = match entry.index {
                                Some(index) => ServerChange::Edit { index, name, address },
                                None => ServerChange::Add { name, address },
                            };
                            if apply_server_change(app, listing, change) { form.set(None); }
                        }
                    },
                    TextInput { aria_label: "服务器名称", placeholder: "服务器名称", value: "{entry.name}", required: true,
                        oninput: move |event: FormEvent| { if let Some(entry) = form.write().as_mut() { entry.name = event.value(); } }
                    }
                    TextInput { aria_label: "服务器地址", placeholder: "服务器地址", value: "{entry.address}", required: true,
                        oninput: move |event: FormEvent| { if let Some(entry) = form.write().as_mut() { entry.address = event.value(); } }
                    }
                    Button { variant: ButtonVariant::Primary, r#type: "submit", disabled: !editable, "保存" }
                    Button { r#type: "button", onclick: move |_| form.set(None), "取消" }
                }
            }
        }
    }
}

fn load_servers(path: &std::path::Path) -> Result<ServerList, String> {
    ServerList::load(path).map_err(|error| format!("{error:#}"))
}

fn apply_server_change(
    app: App,
    mut listing: Signal<Result<ServerList, String>>,
    change: ServerChange<'_>,
) -> bool {
    let Ok(list) = &mut *listing.write() else {
        return false;
    };
    if let Err(error) = list.mutate(change) {
        app.notify("更新服务器失败", format!("{error:#}"), true);
        return false;
    }
    true
}
