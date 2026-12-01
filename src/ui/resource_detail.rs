use std::{cmp::Reverse, collections::HashSet, rc::Rc};

use dioxus::prelude::*;

use super::{
    Icon, ResourceByline, ResourceIcon,
    controls::{BackButton, Button, ButtonVariant, Form, IconButton, Label, Modal, Pagination, Select, SelectOption, TextInput},
    resource_category, resource_title,
};
use crate::{
    app::{App, Catalog, PlayState, ResourceInstallTarget},
    game,
    resources::{
        self, Project, ProjectDependency, ProjectDetails, ProjectMember, Release, ResourceFile,
        ResourceKind,
    },
};

const VERSIONS_PER_PAGE: usize = 12;
const COLLAPSED_DEPENDENCIES: usize = 3;

#[derive(Clone, Default, PartialEq)]
struct InstallRequest {
    release: Option<String>,
    file: Option<ResourceFile>,
}

#[component]
pub(super) fn ResourceDetail(app: App, project: Project, kind: ResourceKind) -> Element {
    let title = resource_title(&project);
    let parent = app.resource_parent();
    let back_label = parent.as_ref().map_or_else(
        || "返回下载中心".to_owned(),
        |parent| format!("返回 {} 资源页", resource_title(parent)),
    );
    let source = project.clone();
    let mut force_refresh = use_signal(|| false);
    let mut releases = use_resource(move || {
        let cache = app.paths.read().cache.clone();
        let refresh = *force_refresh.peek();
        if refresh {
            force_refresh.set(false);
        }
        let project = source.clone();
        async move {
            resources::releases(&cache, &project, refresh)
                .await
                .map(|mut releases| {
                    if kind == ResourceKind::Modpack {
                        for release in &mut releases {
                            release.files.retain(ResourceFile::is_modpack_archive);
                        }
                    }
                    releases.retain(|release| !release.files.is_empty());
                    releases.sort_by(|a, b| b.date_published.cmp(&a.date_published));
                    Rc::new(releases)
                })
                .map_err(|error| format!("{error:#}"))
        }
    });
    let source = project.clone();
    let details = use_resource(move || {
        let cache = app.paths.read().cache.clone();
        let project = source.clone();
        async move {
            resources::project_details(&cache, &project, false)
                .await
                .ok()
        }
    });
    let source = project.clone();
    let members = use_resource(move || {
        let cache = app.paths.read().cache.clone();
        let project = source.clone();
        async move {
            resources::project_members(&cache, &project, false)
                .await
                .ok()
        }
    });
    let source = project.clone();
    let dependencies = use_resource(move || {
        let cache = app.paths.read().cache.clone();
        let source_releases = releases();
        let project = source.clone();
        async move {
            let items = source_releases?.ok()?;
            resources::project_dependencies(&cache, &project, &items, false)
                .await
                .ok()
        }
    });
    let mut install = use_signal(|| None::<InstallRequest>);
    let mut targets = use_signal(Vec::<ResourceInstallTarget>::new);
    let mut start_install = move |request: InstallRequest| {
        if kind != ResourceKind::Modpack {
            targets.set(app.resource_install_targets(kind));
        }
        install.set(Some(request));
    };
    let releases_result = releases.read();
    let available = releases_result
        .as_ref()
        .and_then(|result| result.as_ref().ok());
    let details = details.read();
    let metadata = details.as_ref().and_then(Option::as_ref);
    let creators = members.read();
    let creators = creators.as_ref().and_then(Option::as_ref);
    let dependencies = dependencies.read();
    let dependencies = dependencies.as_ref().and_then(Option::as_ref);
    let categories = project
        .display_categories
        .iter()
        .filter_map(|category| resource_category(category));

    rsx! {
        BackButton { label: back_label, onclick: move |_| app.return_to_parent() }
        header { class: "page-heading resource-detail-heading",
            ResourceIcon { url: project.cdn_icon_url() }
            div { class: "resource-hero-copy",
                div { class: "resource-title",
                    h1 { "data-tooltip": "{title}", "{title}" }
                    ResourceByline { author: project.author.clone() }
                }
                p { class: "resource-description", "{project.description}" }
                div { class: "resource-hero-meta",
                    if let Some(count) = project.downloads {
                        span { "data-tooltip": "{count} 次下载", Icon { name: "download" } "{compact_count(count)} 次下载" }
                    }
                    if let Some(count) = metadata.and_then(|details| details.follows) {
                        span { "data-tooltip": "{count} 人关注", Icon { name: "heart" } "{compact_count(count)} 人关注" }
                    }
                    for category in categories {
                        span { class: "resource-tag", "{category}" }
                    }
                }
            }
            Button { variant: ButtonVariant::Primary, class: "resource-install-open",
                disabled: available.is_none_or(|items| items.is_empty()) || releases.pending(),
                onclick: move |_| start_install(InstallRequest::default()),
                Icon { name: "download" } "下载"
            }
        }
        div { class: "resource-detail-layout",
            section { class: "resource-versions", aria_labelledby: "resource-versions-title",
                match releases_result.as_ref().filter(|_| !releases.pending()) {
                    Some(Ok(items)) => rsx! {
                        VersionList { app, items: items.clone(), on_install: start_install }
                    },
                    result => rsx! {
                        h2 { class: "resource-versions-title", id: "resource-versions-title", "版本" }
                        section { class: "panel resource-versions-panel",
                            if let Some(Err(error)) = result {
                                div { class: "resource-version-status", role: "alert",
                                    p { "{error}" }
                                    Button {
                                        onclick: move |_| { force_refresh.set(true); releases.restart(); },
                                        "重试"
                                    }
                                }
                            } else {
                                p { class: "resource-version-status", role: "status",
                                    span { class: "spinner" } "正在读取版本…"
                                }
                            }
                        }
                    },
                }
            }
            ResourceSidebar {
                app, kind, project: project.clone(), metadata: metadata.cloned(), creators: creators.cloned(),
                dependencies: dependencies.cloned().unwrap_or_default(),
            }
        }
        if let (Some(request), Some(items)) = (install(), available) {
            InstallDialog { app, project: project.clone(), kind, request, items: items.clone(), targets: targets(),
                on_close: move |_| install.set(None),
            }
        }
    }
}

#[component]
fn VersionList(
    app: App,
    items: Rc<Vec<Release>>,
    on_install: EventHandler<InstallRequest>,
) -> Element {
    let mut game_filter = use_signal(String::new);
    let mut platform_filter = use_signal(String::new);
    let mut page = use_signal(|| 0usize);
    let mut expanded = use_signal(String::new);
    let catalog = app.catalog.read();
    let dates = match &*catalog {
        Catalog::Ready(catalog) => Some(&catalog.release_dates),
        _ => None,
    };
    let mut seen = HashSet::new();
    let mut game_versions = items
        .iter()
        .flat_map(|release| release.game_versions.iter())
        .filter(|version| seen.insert(version.as_str()))
        .collect::<Vec<_>>();
    // Version metadata is already sorted newest first. Keep that order for unknown dates.
    game_versions.sort_by_cached_key(|id| Reverse(game::version_release_date(id, dates)));
    let platforms = platform_options(
        items
            .iter()
            .flat_map(|release| release.loaders.iter().map(String::as_str)),
        false,
    );
    let game_filter_value = game_filter();
    let platform_filter_value = platform_filter();
    let matches = items
        .iter()
        .filter(|release| {
            (game_filter_value.is_empty() || release.game_versions.contains(&game_filter_value))
                && (platform_filter_value.is_empty()
                    || release.loaders.contains(&platform_filter_value))
        })
        .collect::<Vec<_>>();
    let pages = matches.len().div_ceil(VERSIONS_PER_PAGE).max(1);
    let current = page().min(pages - 1);
    let opened = expanded();

    rsx! {
        div { class: "resource-versions-toolbar",
            h2 { id: "resource-versions-title", "版本" }
            if !game_versions.is_empty() {
                Select { id: "resource-game-filter",
                    aria_label: "Minecraft 版本", value: "{game_filter_value}",
                    onchange: move |event: FormEvent| { game_filter.set(event.value()); page.set(0); },
                    SelectOption { value: "", "所有版本" }
                    for version in game_versions {
                        SelectOption { value: "{version}", "{version}" }
                    }
                }
            }
            if !platforms.is_empty() {
                Select { id: "resource-platform-filter",
                    aria_label: "加载器", value: "{platform_filter_value}",
                    onchange: move |event: FormEvent| { platform_filter.set(event.value()); page.set(0); },
                    SelectOption { value: "", "全部加载器" }
                    for platform in platforms {
                        SelectOption { value: "{platform}", {platform_label(platform)} }
                    }
                }
            }
            if !matches.is_empty() {
                Pagination { label: "版本分页", page: current, pages,
                    on_change: move |next| { page.set(next); expanded.set(String::new()); },
                }
            }
        }
        section { class: "panel resource-versions-panel",
            if matches.is_empty() {
                p { class: "resource-version-status",
                    if items.is_empty() { "这个资源暂时没有可下载的版本。" }
                    else { "没有符合筛选条件的版本。" }
                }
            } else {
                div { class: "resource-version-grid resource-version-columns", aria_hidden: "true",
                    span { "版本" } span { "兼容性" } span { "发布日期" } span { class: "resource-version-popularity", "下载量" } span {}
                }
                for release in matches.into_iter().skip(current * VERSIONS_PER_PAGE).take(VERSIONS_PER_PAGE) {
                    {
                        let id = release.id.clone();
                        let is_expanded = opened == id;
                        let range = game::version_range(&release.game_versions, dates);
                        rsx! {
                            VersionRow { key: "{release.id}", release: release.clone(), range,
                                expanded: is_expanded, on_install,
                                on_toggle: move |_| expanded.set(if is_expanded { String::new() } else { id.clone() }),
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn VersionRow(
    release: Release,
    range: String,
    expanded: bool,
    on_install: EventHandler<InstallRequest>,
    on_toggle: EventHandler<()>,
) -> Element {
    let name = release_name(&release).to_owned();
    let channel = release_channel(&release.version_type);
    let loaders = display_platforms(&release.loaders, false);
    let full_versions = release.game_versions.join("、");
    let date = display_date(release.date_published.as_deref()).unwrap_or("—");
    let downloads = release
        .downloads
        .map(compact_count)
        .unwrap_or_else(|| "—".into());
    let primary = primary_file(&release).cloned();
    let id = release.id.clone();

    rsx! {
        article { class: "resource-version-row",
            div { class: "resource-version-grid resource-version-summary",
                Button { variant: ButtonVariant::Plain, class: "resource-release-toggle", "data-tooltip": "{name}", aria_expanded: expanded,
                    onclick: move |_| on_toggle.call(()),
                    span { class: "resource-release-channel", "data-channel": channel,
                        "data-tooltip": "{channel}", "{channel.chars().next().unwrap_or('·')}"
                    }
                    span { class: "resource-release-name",
                        strong { "{name}" }
                        if name != release.version_number { small { "{release.version_number}" } }
                    }
                }
                div { class: "resource-version-compatibility", "data-tooltip": "{full_versions}",
                    span { "{range}" }
                    if !loaders.is_empty() { small { "data-tooltip": "{loaders}", "{loaders}" } }
                }
                time { datetime: "{date}", "{date}" }
                span { class: "resource-version-popularity", "{downloads}" }
                IconButton { icon: "download", class: "resource-version-download", label: "下载 {name}",
                    disabled: primary.is_none(),
                    onclick: move |_| on_install.call(InstallRequest { release: Some(id.clone()), file: primary.clone() })
                }
            }
            if expanded {
                div { class: "resource-version-files",
                    if !full_versions.is_empty() { p { "Minecraft {full_versions}" } }
                    for file in release.files.iter().cloned() {
                        {
                            let filename = file.filename.clone();
                            let size = file_size(file.size);
                            let id = release.id.clone();
                            rsx! {
                                div { class: "resource-version-file", key: "{filename}",
                                    Icon { name: "file" }
                                    span { "data-tooltip": "{filename}", "{filename}" }
                                    small { "{size}" }
                                    IconButton { icon: "download", label: "下载 {filename}",
                                        onclick: move |_| on_install.call(InstallRequest { release: Some(id.clone()), file: Some(file.clone()) })
                                    }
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
fn ResourceSidebar(
    app: App,
    kind: ResourceKind,
    project: Project,
    metadata: Option<ProjectDetails>,
    creators: Option<Vec<ProjectMember>>,
    dependencies: Vec<ProjectDependency>,
) -> Element {
    let mut dependencies_expanded = use_signal(|| false);
    let expanded = dependencies_expanded();
    let dependency_count = dependencies.len();
    let visible_dependencies = if expanded {
        dependency_count
    } else {
        COLLAPSED_DEPENDENCIES
    };
    let catalog = app.catalog.read();
    let dates = match &*catalog {
        Catalog::Ready(catalog) => Some(&catalog.release_dates),
        _ => None,
    };
    let versions = metadata
        .as_ref()
        .filter(|data| !data.game_versions.is_empty())
        .map_or(project.versions.as_slice(), |data| &data.game_versions);
    let range = game::version_range(versions, dates);
    let versions_full = versions.join("、");
    let platforms = metadata
        .as_ref()
        .map(|data| display_platforms(&data.loaders, true))
        .unwrap_or_default();
    let client = metadata
        .as_ref()
        .and_then(|data| data.client_side.as_deref())
        .and_then(environment_label);
    let server = metadata
        .as_ref()
        .and_then(|data| data.server_side.as_deref())
        .and_then(environment_label);
    let published = display_date(metadata.as_ref().and_then(|data| data.published.as_deref()));
    let updated = display_date(
        metadata
            .as_ref()
            .and_then(|data| data.updated.as_deref())
            .or(project.updated_at.as_deref()),
    );
    let license = metadata.as_ref().and_then(|data| data.license.as_ref());
    let links = resources::project_permalink(kind, &project)
        .map(|url| ("Modrinth", url))
        .into_iter()
        .chain(resources::mcmod_url(kind, &project).map(|url| ("MC 百科", url)))
        .chain(metadata.iter().flat_map(ProjectDetails::links));

    rsx! {
        aside { class: "resource-sidebar", aria_label: "项目信息",
            if dependency_count > 0 {
                section { class: "panel resource-sidebar-panel", h2 { "依赖" }
                    div { id: "resource-dependency-list",
                        for dependency in dependencies.into_iter().take(visible_dependencies) {
                            {
                                let title = resource_title(&dependency.project).into_owned();
                                let status = if dependency.required { "必需" } else { "可选" };
                                let icon_url = dependency.project.cdn_icon_url();
                                rsx! {
                                    Button { key: "{dependency.project.id}", variant: ButtonVariant::Plain, class: "resource-sidebar-link resource-dependency",
                                        "data-tooltip": "{title}", onclick: move |_| app.show_resource_dependency(dependency.kind, dependency.project.clone()),
                                        ResourceIcon { url: icon_url }
                                        span { strong { "{title}" } small { "{status}" } }
                                        Icon { name: "chevron-right" }
                                    }
                                }
                            }
                        }
                    }
                    if dependency_count > COLLAPSED_DEPENDENCIES {
                        Button { variant: ButtonVariant::Plain, class: "resource-sidebar-link resource-dependency-toggle",
                            aria_expanded: expanded, aria_controls: "resource-dependency-list",
                            onclick: move |_| dependencies_expanded.toggle(),
                            span { if expanded { "收起" } else { "展开全部（{dependency_count}）" } }
                            Icon { name: "chevron-down" }
                        }
                    }
                }
            }
            if !range.is_empty() || !platforms.is_empty() || client.is_some() || server.is_some() {
                section { class: "panel resource-sidebar-panel", h2 { "兼容性" }
                    if !range.is_empty() { p { "data-tooltip": "{versions_full}", Icon { name: "cube" } "Minecraft {range}" } }
                    if !platforms.is_empty() { p { Icon { name: "layers" } "{platforms}" } }
                    if let Some(status) = client {
                        p { Icon { name: "monitor" } span { "客户端" } small { "{status}" } }
                    }
                    if let Some(status) = server {
                        p { Icon { name: "server" } span { "服务端" } small { "{status}" } }
                    }
                }
            }
            section { class: "panel resource-sidebar-panel", h2 { "链接" }
                for (label, url) in links {
                    Button { variant: ButtonVariant::Plain, class: "resource-sidebar-link", "data-tooltip": "{url}",
                        onclick: move |_| app.open_url(url.clone()),
                        span { "{label}" } Icon { name: "external" }
                    }
                }
            }
            if let Some(creators) = creators.as_ref().filter(|creators| !creators.is_empty()) {
                section { class: "panel resource-sidebar-panel", h2 { "创作者" }
                    for member in creators {
                        {
                            let username = &member.user.username;
                            let role = member_role(&member.role);
                            let url = member.profile_url();
                            rsx! {
                                Button { key: "{username}", variant: ButtonVariant::Plain, class: "resource-sidebar-link resource-creator",
                                    disabled: url.is_none(), "data-tooltip": "{username}",
                                    onclick: move |_| {
                                        if let Some(url) = url.clone() { app.open_url(url); }
                                    },
                                    span { class: "resource-creator-avatar",
                                        if let Some(url) = member.user.cdn_avatar_url() {
                                            img { src: "{url}", loading: "lazy", referrerpolicy: "no-referrer", alt: "" }
                                        } else { Icon { name: "user" } }
                                    }
                                    span { strong { "{username}" } small { "{role}" } }
                                }
                            }
                        }
                    }
                }
            } else if let Some(author) = project.author.as_deref() {
                section { class: "panel resource-sidebar-panel", h2 { "创作者" }
                    p { Icon { name: "user" } "{author}" }
                }
            }
            if published.is_some() || updated.is_some() || license.is_some() {
                section { class: "panel resource-sidebar-panel", h2 { "详情" }
                    if let Some(license) = license {
                        {
                            let id = if license.id.is_empty() { license.name.as_str() } else { license.id.as_str() };
                            match license.url.as_deref().and_then(resources::validated_external_url) {
                                Some(url) => rsx! {
                                    Button { variant: ButtonVariant::Plain, class: "resource-sidebar-link", "data-tooltip": "{license.name}",
                                        onclick: move |_| app.open_url(url.clone()),
                                        span { "许可证 · {id}" } Icon { name: "external" }
                                    }
                                },
                                None => rsx! { p { Icon { name: "file" } "许可证 · {id}" } },
                            }
                        }
                    }
                    if let Some(date) = published { p { Icon { name: "clock" } span { "发布于" } small { "{date}" } } }
                    if let Some(date) = updated { p { Icon { name: "refresh" } span { "更新于" } small { "{date}" } } }
                }
            }
        }
    }
}

#[component]
fn InstallDialog(
    app: App,
    project: Project,
    kind: ResourceKind,
    request: InstallRequest,
    items: Rc<Vec<Release>>,
    targets: Vec<ResourceInstallTarget>,
    on_close: EventHandler<()>,
) -> Element {
    let package = kind == ResourceKind::Modpack;
    let requested_version = request.release.unwrap_or_default();
    let has_requested_version = !requested_version.is_empty();
    let requested_release = items.iter().find(|release| release.id == requested_version);
    let targets = targets
        .into_iter()
        .filter(|target| {
            !has_requested_version
                || requested_release.is_some_and(|release| target.matches(kind, release))
        })
        .collect::<Vec<_>>();
    let mut target_index = use_signal(|| {
        if !has_requested_version || targets.is_empty() {
            return None;
        }
        let saved = app.selected_instance();
        Some(
            targets
                .iter()
                .position(|target| Some(&target.key) == saved.as_ref())
                .unwrap_or(0),
        )
    });
    let mut version_id = use_signal(|| requested_version.clone());
    let mut file_choice = use_signal(|| None::<usize>);
    let mut instance_name = use_signal(String::new);
    let target_value = target_index();
    let target = target_value.and_then(|index| targets.get(index));
    let compatible = items
        .iter()
        .filter(|release| package || target.is_some_and(|target| target.matches(kind, release)))
        .collect::<Vec<_>>();
    let version_value = version_id();
    let release = compatible
        .iter()
        .find(|release| release.id == version_value)
        .copied()
        .or_else(|| compatible.first().copied());
    let version_value = release.map_or("", |release| release.id.as_str());
    let file_index = release.and_then(|release| {
        file_choice()
            .filter(|index| *index < release.files.len())
            .or_else(|| {
                request
                    .file
                    .as_ref()
                    .and_then(|chosen| release.files.iter().position(|file| file == chosen))
            })
            .or_else(|| release.files.iter().position(|file| file.primary))
            .or(Some(0))
    });
    let file = release
        .and_then(|release| release.files.get(file_index?))
        .cloned();
    let selected_release = release.cloned();
    let instance = target.map(|target| target.key.clone());
    let is_datapack = kind == ResourceKind::DataPack;
    let package_library = if package {
        let preferences = app.preferences.read();
        preferences
            .library_source
            .as_ref()
            .map(|source| preferences.library_source_name(source).to_owned())
    } else {
        None
    };
    let title = if package {
        "安装整合包"
    } else if is_datapack {
        "下载数据包"
    } else {
        "安装资源"
    };
    let action = if is_datapack {
        title
    } else {
        "下载并安装"
    };
    let entered_name = instance_name();
    let name_error = if package && !entered_name.trim().is_empty() {
        game::validate_instance_name(entered_name.trim()).err().map(|error| error.to_string())
    } else {
        None
    };
    let can_submit = file.is_some()
        && if package {
            package_library.is_some() && name_error.is_none()
        } else {
            (app.play)() == PlayState::Idle && !(app.local_resource_write)()
        };
    let project_title = resource_title(&project).into_owned();
    let auto_name = if package {
        let title = match project.localized_title() {
            Some(title) => title,
            None => &project.title,
        };
        game::default_modpack_name(title)
    } else {
        String::new()
    };
    let submitted_name = entered_name.clone();

    rsx! {
        Modal { id: "resource-install-dialog", title_id: "resource-install-title", on_cancel: on_close,
            Form {
                onsubmit: move |event: FormEvent| {
                    event.prevent_default();
                    if !can_submit { return; }
                    if let (Some(release), Some(file)) = (selected_release.clone(), file.clone()) {
                        if package {
                            app.install_modpack(project.clone(), release, file, submitted_name.clone());
                        } else if let Some(instance) = instance.clone() {
                            app.install_resource(kind, project.clone(), release, file, instance);
                        }
                        on_close.call(());
                    }
                },
                header {
                    div { h2 { id: "resource-install-title", "{title}" } p { "{project_title}" } }
                    IconButton { icon: "close", label: "关闭", tooltip: false,
                        onclick: move |_| on_close.call(())
                    }
                }
                if !package {
                    Label { r#for: "resource-install-instance", if is_datapack { "目标实例" } else { "安装实例" } }
                    Select { id: "resource-install-instance",
                        disabled: targets.is_empty(),
                        onchange: move |event: FormEvent| {
                            target_index.set(event.value().parse().ok());
                            version_id.set(requested_version.clone());
                            file_choice.set(None);
                        },
                        if targets.is_empty() {
                            SelectOption { value: "", selected: true, "无可用的实例" }
                        } else if !has_requested_version {
                            SelectOption { value: "", selected: target_value.is_none(), "选择已安装的游戏实例" }
                        }
                        for (index, target) in targets.iter().enumerate() {
                            SelectOption { key: "{index}", value: "{index}", selected: target_value == Some(index),
                                "{target.instance.name.as_deref().unwrap_or(&target.instance.id)} · {target.instance.loader.label()}"
                            }
                        }
                    }
                    if targets.is_empty() {
                        p { class: "resource-install-help",
                            if has_requested_version { "当前游戏目录没有兼容此版本的实例。" }
                            else if kind == ResourceKind::Mod { "当前游戏目录没有安装模组加载器的实例。" }
                            else { "当前游戏目录没有已安装的实例。" }
                        }
                    }
                }
                Label { r#for: "resource-install-version", if package { "整合包版本" } else if is_datapack { "下载版本" } else { "安装版本" } }
                Select { id: "resource-install-version",
                    disabled: compatible.is_empty(),
                    onchange: move |event: FormEvent| { version_id.set(event.value()); file_choice.set(None); },
                    if compatible.is_empty() {
                        SelectOption { value: "", selected: true,
                            if package || target.is_some() { "没有匹配的版本" } else if is_datapack { "请先选择目标实例" } else { "请先选择安装实例" }
                        }
                    }
                    for release in &compatible {
                        SelectOption { key: "{release.id}", value: "{release.id}", selected: release.id == version_value,
                            "{release_name(release)}"
                        }
                    }
                }
                if let Some(release) = release.filter(|release| release.files.len() > 1) {
                    Label { r#for: "resource-install-file", "下载文件" }
                    Select { id: "resource-install-file",
                        onchange: move |event: FormEvent| file_choice.set(event.value().parse().ok()),
                        for (index, file) in release.files.iter().enumerate() {
                            SelectOption { key: "{file.filename}", value: "{index}", selected: file_index == Some(index), "{file.filename}" }
                        }
                    }
                }
                if package {
                    Label { r#for: "modpack-instance-name", "实例名称" }
                    TextInput { id: "modpack-instance-name", value: "{entered_name}", placeholder: "{auto_name}",
                        "aria-invalid": name_error.is_some(),
                        oninput: move |event: FormEvent| instance_name.set(event.value()),
                    }
                    if let Some(error) = name_error {
                        p { class: "resource-install-help", role: "alert", "{error}" }
                    }
                }
                if let Some(directory) = package_library.as_deref() {
                    p { class: "resource-install-help", "安装目录 · {directory}" }
                } else if package {
                    p { class: "resource-install-help", "请先在游戏实例中选择一个游戏目录。" }
                } else if is_datapack {
                    p { class: "resource-install-help", "下载到实例的公共数据包目录。可在实例设置中选择作用存档。" }
                }
                footer {
                    Button { r#type: "button", onclick: move |_| on_close.call(()), "取消" }
                    Button { r#type: "submit", variant: ButtonVariant::Primary, class: "resource-install-submit", disabled: !can_submit,
                        Icon { name: "download" } "{action}"
                    }
                }
            }
        }
    }
}

fn release_name(release: &Release) -> &str {
    if release.name.trim().is_empty() {
        &release.version_number
    } else {
        &release.name
    }
}

fn primary_file(release: &Release) -> Option<&ResourceFile> {
    release
        .files
        .iter()
        .find(|file| file.primary)
        .or_else(|| release.files.first())
}

fn release_channel(kind: &str) -> &str {
    match kind {
        "release" => "Release",
        "beta" => "Beta",
        "alpha" => "Alpha",
        _ => "·",
    }
}

fn platform_options<'a>(
    values: impl Iterator<Item = &'a str>,
    include_server_platforms: bool,
) -> Vec<&'a str> {
    let mut seen = HashSet::new();
    let mut values = values
        .filter(|value| include_server_platforms || !is_server_platform(value))
        .filter(|value| *value != "minecraft" && seen.insert(*value))
        .collect::<Vec<_>>();
    values.sort_unstable_by_key(|value| platform_label(value).to_ascii_lowercase());
    values
}

fn is_server_platform(value: &str) -> bool {
    matches!(
        value,
        "bukkit"
            | "bungeecord"
            | "folia"
            | "geyser"
            | "paper"
            | "purpur"
            | "spigot"
            | "sponge"
            | "velocity"
            | "waterfall"
    )
}

fn display_platforms(loaders: &[String], include_server_platforms: bool) -> String {
    platform_options(loaders.iter().map(String::as_str), include_server_platforms)
        .into_iter()
        .map(platform_label)
        .collect::<Vec<_>>()
        .join(" / ")
}

fn platform_label(platform: &str) -> &str {
    match platform {
        "fabric" => "Fabric",
        "quilt" => "Quilt",
        "forge" => "Forge",
        "neoforge" => "NeoForge",
        "iris" => "Iris",
        "optifine" => "OptiFine",
        "datapack" => "数据包",
        _ => platform,
    }
}

fn environment_label(value: &str) -> Option<&'static str> {
    match value {
        "required" => Some("必需"),
        "optional" => Some("可选"),
        "unsupported" => Some("不支持"),
        _ => None,
    }
}

fn member_role(role: &str) -> &str {
    match role {
        "Owner" => "所有者",
        "Developer" => "开发者",
        "Member" => "成员",
        _ => role,
    }
}

fn display_date(date: Option<&str>) -> Option<&str> {
    date.and_then(|value| value.split_once('T').map(|(date, _)| date))
        .filter(|date| !date.is_empty())
}

fn compact_count(count: u64) -> String {
    match count {
        100_000_000.. => format!("{:.2} 亿", count as f64 / 100_000_000.0),
        10_000.. => format!("{:.1} 万", count as f64 / 10_000.0),
        _ => count.to_string(),
    }
}

fn file_size(size: u64) -> String {
    match size {
        1_048_576.. => format!("{:.1} MB", size as f64 / 1_048_576.0),
        1024.. => format!("{:.1} KB", size as f64 / 1024.0),
        _ => format!("{size} B"),
    }
}
