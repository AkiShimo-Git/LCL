use std::{rc::Rc, time::Duration};

use dioxus::prelude::*;

use super::{
    Icon,
    controls::{
        Button, ButtonVariant, Checkbox, Label, Modal, NumberInput, PageTab, PageTabs, PickerItem,
        PickerMenu, PickerTrigger, SearchInput, Select, SelectOption, Switch,
    },
};
use crate::{
    instance_world::{self, FlatBlock, FlatChoice, FlatLayer, FlatPreset, FlatWorldOptions},
    startup::LauncherPaths,
};

struct LayerDraft {
    key: usize,
    block: String,
    height: String,
}

#[derive(Clone, Copy, PartialEq)]
enum LayerEdit {
    Add,
    Existing(usize),
}

#[derive(Default)]
pub(super) struct FlatWorldDraft {
    pub(super) preset: String,
    layers: Vec<LayerDraft>,
    biome: String,
    structures: Option<Vec<String>>,
    features: bool,
    lakes: bool,
    next_key: usize,
}

impl FlatWorldDraft {
    pub(super) fn new(preset: &FlatPreset) -> Self {
        Self {
            preset: preset.id.clone(),
            layers: preset
                .layers
                .iter()
                .enumerate()
                .map(|(key, layer)| LayerDraft {
                    key,
                    block: layer.block.clone(),
                    height: layer.height.to_string(),
                })
                .collect(),
            biome: preset.biome.clone(),
            structures: None,
            features: preset.features,
            lakes: preset.lakes,
            next_key: preset.layers.len(),
        }
    }

    pub(super) fn edited(&self, preset: &FlatPreset) -> bool {
        self.biome != preset.biome
            || self.structures.is_some()
            || self.features != preset.features
            || self.lakes != preset.lakes
            || self.layers.len() != preset.layers.len()
            || self
                .layers
                .iter()
                .zip(&preset.layers)
                .any(|(draft, original)| {
                    draft.block != original.block
                        || draft.height.parse::<u32>().ok() != Some(original.height)
                })
    }

    fn move_layer(&mut self, source: usize, target: usize) {
        if source == target {
            return;
        }
        let index = |key| self.layers.iter().position(|layer| layer.key == key);
        if let (Some(from), Some(to)) = (index(source), index(target)) {
            let layer = self.layers.remove(from);
            self.layers.insert(to, layer);
        }
    }

    pub(super) fn configuration(
        &self,
        preset: &FlatPreset,
        max_height: u32,
    ) -> Option<FlatWorldOptions> {
        let mut height = 0_u32;
        let layers = self
            .layers
            .iter()
            .map(|layer| {
                let thickness = parse_height(&layer.height, max_height.saturating_sub(height))?;
                height += thickness;
                Some(FlatLayer {
                    block: layer.block.clone(),
                    height: thickness,
                })
            })
            .collect::<Option<Vec<_>>>()?;
        if layers.is_empty() {
            return None;
        }
        Some(FlatWorldOptions {
            preset: self.preset.clone(),
            layers: if layers == preset.layers {
                Vec::new()
            } else {
                layers
            },
            biome: (self.biome != preset.biome).then(|| self.biome.clone()),
            structures: self.structures.clone(),
            features: (self.features != preset.features).then_some(self.features),
            lakes: (self.lakes != preset.lakes).then_some(self.lakes),
        })
    }
}

#[component]
pub(super) fn FlatWorldEditor(
    mut draft: Signal<FlatWorldDraft>,
    blocks: Rc<[FlatBlock]>,
    icon_paths: LauncherPaths,
    max_height: u32,
    biomes: Rc<[FlatChoice]>,
    structure_sets: Rc<[FlatChoice]>,
    preset_structures: Option<Vec<String>>,
    generate_structures: bool,
    disabled: bool,
) -> Element {
    let mut show_generation = use_signal(|| false);
    let mut editing = use_signal(|| None::<LayerEdit>);

    let values = draft.read();
    let source = &values.layers;
    let total_height = source.iter().fold(0_u32, |total, layer| {
        total.saturating_add(layer.height.parse::<u32>().unwrap_or_default())
    });
    let remaining = max_height.saturating_sub(total_height);
    let active_edit = editing();
    let layer_to_edit = active_edit.and_then(|action| match action {
        LayerEdit::Add => None,
        LayerEdit::Existing(key) => source.iter().find(|layer| layer.key == key),
    });
    let previous_height = layer_to_edit
        .and_then(|layer| layer.height.parse().ok())
        .unwrap_or_default();
    let editor_max = max_height.saturating_sub(total_height.saturating_sub(previous_height));

    rsx! {
        section { class: "flat-world-editor", aria_labelledby: "flat-world-title",
            header { class: "flat-world-header",
                h2 { id: "flat-world-title", "超平坦设置" }
            }
            PageTabs { class: "flat-world-tabs", label: "超平坦设置",
                PageTab { label: "地层", disabled, selected: !show_generation(), onclick: move |_| show_generation.set(false) }
                PageTab { label: "群系与结构", disabled, selected: show_generation(), onclick: move |_| show_generation.set(true) }
            }
            if show_generation() {
                FlatGenerationSettings { biomes, structure_sets, draft, preset_structures,
                    generate_structures, disabled,
                }
            } else {
            div { class: "flat-world-layer-heading",
                h3 { "地层" }
                span { class: "flat-world-total", "aria-live": "polite", "总高度 {total_height} / {max_height}" }
                Button { r#type: "button", disabled: disabled || remaining == 0 || blocks.is_empty(),
                    onclick: move |_| editing.set(Some(LayerEdit::Add)),
                    "加层"
                }
            }
            if source.is_empty() {
                p { class: "flat-world-empty", "请至少添加一层方块。" }
            }
            ol { id: "flat-world-layers", class: "flat-world-layers", aria_label: "地层，表层在上",
                onmounted: move |_| async move {
                    let mut reorder = document::eval(include_str!("../../assets/flat-world-layers.js"));
                    while let Ok(Some([source, target])) = reorder.recv::<Option<[usize; 2]>>().await {
                        draft.write().move_layer(source, target);
                    }
                },
                for (index, layer) in source.iter().enumerate().rev() {
                    {
                        let draft_key = layer.key;
                        let block = blocks.iter().find(|block| block.id == layer.block);
                        let label = block.map_or(layer.block.as_str(), |block| block.label.as_str());
                        rsx! {
                            li { key: "{draft_key}", class: "flat-world-layer", "data-layer-key": "{draft_key}",
                                Button { r#type: "button", variant: ButtonVariant::Plain, class: "flat-world-layer-block",
                                    aria_label: "编辑{label}地层，厚度 {layer.height}", disabled,
                                    onclick: move |_| editing.set(Some(LayerEdit::Existing(draft_key))),
                                    span { class: "flat-world-layer-handle",
                                        CachedBlockIcon { key: "{layer.block}", paths: icon_paths.clone(), id: layer.block.clone(),
                                            fallback: block.and_then(|block| block.icon.clone()), fetch_delay: Duration::ZERO,
                                        }
                                    }
                                    span { class: "flat-world-layer-label",
                                        strong { "{label}" }
                                        if label != layer.block { small { "{layer.block}" } }
                                    }
                                    span { class: "flat-world-layer-height", "{layer.height} 层" }
                                }
                                div { class: "flat-world-layer-actions",
                                    Button { r#type: "button", variant: ButtonVariant::Icon, class: "flat-world-move-up",
                                        aria_label: "上移", "data-tooltip": "上移", disabled: disabled || index + 1 == source.len(),
                                        onclick: move |_| draft.write().layers.swap(index, index + 1),
                                        Icon { name: "chevron-down" }
                                    }
                                    Button { r#type: "button", variant: ButtonVariant::Icon,
                                        aria_label: "下移", "data-tooltip": "下移", disabled: disabled || index == 0,
                                        onclick: move |_| draft.write().layers.swap(index, index - 1),
                                        Icon { name: "chevron-down" }
                                    }
                                    Button { r#type: "button", variant: ButtonVariant::Icon,
                                        aria_label: "移除", "data-tooltip": "移除", disabled,
                                        onclick: move |_| { draft.write().layers.remove(index); },
                                        Icon { name: "trash" }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            }
            if !disabled && let Some(action) = active_edit {
                FlatLayerDialog {
                    adding: action == LayerEdit::Add,
                    blocks: Rc::clone(&blocks),
                    icon_paths: icon_paths.clone(),
                    initial_block: layer_to_edit.or_else(|| source.last())
                        .map(|layer| layer.block.clone())
                        .or_else(|| blocks.first().map(|block| block.id.clone()))
                        .unwrap_or_default(),
                    initial_height: layer_to_edit.map_or_else(|| "1".to_owned(), |layer| layer.height.clone()),
                    max_height: editor_max,
                    on_cancel: move |_| editing.set(None),
                    on_save: move |(block, height): (String, u32)| {
                        let mut draft = draft.write();
                        let height = height.to_string();
                        match action {
                            LayerEdit::Add => {
                                let key = draft.next_key;
                                draft.next_key += 1;
                                draft.layers.push(LayerDraft { key, block, height });
                            }
                            LayerEdit::Existing(key) => {
                                if let Some(layer) = draft.layers.iter_mut().find(|layer| layer.key == key) {
                                    layer.block = block;
                                    layer.height = height;
                                }
                            }
                        }
                        editing.set(None);
                    },
                }
            }
        }
    }
}

#[component]
fn FlatLayerDialog(
    adding: bool,
    blocks: Rc<[FlatBlock]>,
    icon_paths: LauncherPaths,
    initial_block: String,
    initial_height: String,
    max_height: u32,
    on_cancel: EventHandler<()>,
    on_save: EventHandler<(String, u32)>,
) -> Element {
    let mut block = use_signal(|| initial_block);
    let mut height = use_signal(|| initial_height);
    let mut picker_open = use_signal(|| false);
    let id = block();
    let thickness = height();
    let valid_height = parse_height(&thickness, max_height);
    rsx! {
        Modal { id: "flat-layer-dialog", title_id: "flat-layer-title", class: "flat-layer-dialog",
            on_cancel: move |_| {
                if picker_open() { picker_open.set(false); }
                else { on_cancel.call(()); }
            },
            div { class: "flat-layer-dialog-content",
                onmounted: move |_| async {
                    let _ = document::eval(r#"
                        document.getElementById('flat-layer-dialog')?.addEventListener('keydown', event => {
                            if (event.key !== 'Escape' || event.isComposing) return;
                            const trigger = event.currentTarget.querySelector('#flat-block-trigger[aria-expanded="true"]');
                            if (!trigger) return;
                            event.preventDefault();
                            if (!event.repeat) {
                                trigger.click();
                                trigger.focus();
                            }
                        });
                    "#).await;
                },
                header { h2 { id: "flat-layer-title", if adding { "添加地层" } else { "编辑地层" } } }
                div { class: "flat-layer-dialog-fields",
                    FlatBlockPicker { blocks, icon_paths, id: id.clone(), open: picker_open,
                        on_change: move |id| block.set(id),
                    }
                    div { class: "flat-world-field",
                        Label { r#for: "flat-layer-height", "厚度" }
                        NumberInput { id: "flat-layer-height", min: "1", max: "{max_height}", step: "1",
                            value: thickness, aria_invalid: valid_height.is_none(),
                            oninput: move |event: FormEvent| height.set(event.value()),
                        }
                    }
                }
                if valid_height.is_none() {
                    p { class: "flat-world-error", role: "status", "厚度须为 1 到 {max_height} 之间的整数。" }
                }
                footer {
                    Button { r#type: "button", onclick: move |_| on_cancel.call(()), "取消" }
                    Button { r#type: "button", variant: ButtonVariant::Primary,
                        disabled: valid_height.is_none() || id.is_empty(),
                        onclick: move |_| {
                            if let Some(height) = valid_height { on_save.call((id.clone(), height)); }
                        },
                        if adding { "加层" } else { "保存" }
                    }
                }
            }
        }
    }
}

#[component]
fn FlatBlockPicker(
    blocks: Rc<[FlatBlock]>,
    icon_paths: LauncherPaths,
    id: String,
    mut open: Signal<bool>,
    on_change: EventHandler<String>,
) -> Element {
    let selected = blocks.iter().find(|block| block.id == id);
    let label = selected.map_or(id.as_str(), |block| block.label.as_str());
    rsx! {
        div { class: "flat-world-field",
            span { class: "flat-block-picker-label", id: "flat-block-picker-label", "方块" }
            PickerTrigger { id: "flat-block-trigger", class: "flat-block-trigger",
                label: "方块", labelledby: "flat-block-picker-label flat-block-current",
                popup_id: "flat-block-options", expanded: open(),
                onclick: move |_| open.toggle(),
                CachedBlockIcon { key: "{id}", paths: icon_paths.clone(), id: id.clone(),
                    fallback: selected.and_then(|block| block.icon.clone()), fetch_delay: Duration::ZERO,
                }
                span { id: "flat-block-current", "{label}" }
            }
            if open() {
                FlatBlockOptions { blocks, icon_paths, selected: id,
                    on_select: move |id| async move {
                        on_change.call(id);
                        open.set(false);
                        let _ = document::eval("document.getElementById('flat-block-trigger')?.focus();").await;
                    },
                }
            }
        }
    }
}

#[component]
fn FlatBlockOptions(
    blocks: Rc<[FlatBlock]>,
    icon_paths: LauncherPaths,
    selected: String,
    on_select: EventHandler<String>,
) -> Element {
    let mut query = use_signal(String::new);
    let cached_names = use_resource(use_reactive((&icon_paths,), |(paths,)| {
        instance_world::cached_block_icons(paths.cache, paths.data)
    }));
    let cached_names = cached_names.read();
    let text = query();
    let term = text.trim().to_lowercase();
    let matches: Vec<_> = blocks
        .iter()
        .filter(|block| {
            term.is_empty()
                || block.label.to_lowercase().contains(&term)
                || block.id.contains(&term)
        })
        .collect();
    rsx! {
        PickerMenu { class: "flat-block-options", id: "flat-block-options", label: "选择方块",
            div {
                onmounted: move |_| async {
                    let _ = document::eval("document.getElementById('flat-block-search')?.focus();").await;
                },
                SearchInput { id: "flat-block-search", aria_label: "搜索方块名称或 ID", placeholder: "搜索方块名称或 ID",
                    value: text, oninput: move |event: FormEvent| query.set(event.value()),
                }
            }
            if matches.is_empty() {
                p { class: "flat-world-empty", role: "status", "没有匹配的方块" }
            } else {
                ul { class: "flat-block-results", aria_label: "方块列表",
                    for (index, choice) in matches.into_iter().enumerate() {
                        {
                            let id = choice.id.clone();
                            let preview = !term.is_empty() && index < 3;
                            let cached = id.strip_prefix("minecraft:").is_some_and(|name| {
                                cached_names.as_ref().is_some_and(|names| names.contains(name))
                            });
                            rsx! {
                                li { key: "{id}",
                                    PickerItem { class: "flat-block-option",
                                        selected: selected == id, onclick: move |_| on_select.call(id.clone()),
                                        if preview || cached {
                                            CachedBlockIcon { paths: icon_paths.clone(), id: choice.id.clone(),
                                                fallback: choice.icon.clone(),
                                                fetch_delay: preview.then_some(Duration::from_millis(300)),
                                            }
                                        } else {
                                            BlockIcon { url: choice.icon.clone() }
                                        }
                                        span { "{choice.label}" }
                                        small { "{choice.id}" }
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
fn FlatGenerationSettings(
    biomes: Rc<[FlatChoice]>,
    structure_sets: Rc<[FlatChoice]>,
    mut draft: Signal<FlatWorldDraft>,
    preset_structures: Option<Vec<String>>,
    generate_structures: bool,
    disabled: bool,
) -> Element {
    let values = draft.read();
    let selected_biome = &values.biome;
    let custom = values.structures.is_some();
    rsx! {
        div { class: "flat-world-generation",
            div { class: "flat-world-field",
                Label { r#for: "flat-world-biome", "生物群系" }
                Select { id: "flat-world-biome", value: selected_biome.clone(), disabled,
                    onchange: move |event: FormEvent| draft.write().biome = event.value(),
                    for choice in biomes.iter() {
                        SelectOption { key: "{choice.id}", value: choice.id.clone(), selected: choice.id == *selected_biome, "{choice.label}" }
                    }
                }
            }
            div { class: "flat-world-field",
                Label { r#for: "flat-world-structures", "结构生成" }
                Select { id: "flat-world-structures", value: if custom { "custom" } else { "preset" }, disabled,
                    onchange: {
                        let structure_sets = Rc::clone(&structure_sets);
                        move |event: FormEvent| {
                            draft.write().structures = (event.value() == "custom").then(|| {
                                preset_structures.clone().unwrap_or_else(|| {
                                    structure_sets.iter().map(|structure| structure.id.clone()).collect()
                                })
                            });
                        }
                    },
                    SelectOption { value: "preset", selected: !custom, "沿用预设" }
                    SelectOption { value: "custom", selected: custom, "手动选择" }
                }
            }
            div { class: "flat-world-generation-toggles",
                FlatGenerationToggle {
                    label: "生成地表装饰", description: "草、树、矿物等装饰性特性",
                    checked: values.features, disabled,
                    on_change: move |enabled| draft.write().features = enabled,
                }
                FlatGenerationToggle {
                    label: "生成湖", description: "岩浆湖/水湖",
                    checked: values.lakes, disabled,
                    on_change: move |enabled| draft.write().lakes = enabled,
                }
            }
            if !generate_structures {
                p { class: "flat-world-generation-note", "主弹窗的「生成结构」开启后生效。" }
            }
            if let Some(selected) = &values.structures {
                fieldset { class: "flat-world-structure-list", disabled,
                    legend { "生成的结构" }
                    div {
                        for choice in structure_sets.iter() {
                            {
                                let id = choice.id.clone();
                                rsx! {
                                    Label { key: "{choice.id}", class: "flat-world-structure-choice",
                                        Checkbox { checked: selected.contains(&choice.id), disabled,
                                            on_change: move |checked| {
                                                if let Some(selected) = &mut draft.write().structures {
                                                    if checked {
                                                        if !selected.contains(&id) { selected.push(id.clone()); }
                                                    } else {
                                                        selected.retain(|selected| selected != &id);
                                                    }
                                                }
                                            },
                                        }
                                        span { "data-tooltip": "{choice.label}", "{choice.label}" }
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
fn FlatGenerationToggle(
    label: &'static str,
    description: &'static str,
    checked: bool,
    disabled: bool,
    on_change: EventHandler<bool>,
) -> Element {
    rsx! {
        Label { class: "flat-world-generation-toggle",
            span {
                strong { "{label}" }
                small { "{description}" }
            }
            Switch { aria_label: label, checked, disabled, on_change }
        }
    }
}

#[component]
fn BlockIcon(url: Option<String>) -> Element {
    rsx! {
        span { class: "flat-block-icon", aria_hidden: true,
            if let Some(url) = url {
                img { src: url, alt: "", loading: "lazy", draggable: "false" }
            } else {
                Icon { name: "cube" }
            }
        }
    }
}

#[component]
fn CachedBlockIcon(
    paths: LauncherPaths,
    id: String,
    fallback: Option<String>,
    fetch_delay: Option<Duration>,
) -> Element {
    let preferred = use_resource(use_reactive(
        (&paths, &id, &fetch_delay),
        |(paths, id, fetch_delay)| async move {
            instance_world::load_block_icon(&paths.cache, &paths.data, &id, fetch_delay).await
        },
    ));
    let url = preferred
        .read()
        .as_ref()
        .and_then(Clone::clone)
        .or(fallback);
    rsx! { BlockIcon { url } }
}

fn parse_height(text: &str, max_height: u32) -> Option<u32> {
    text.parse()
        .ok()
        .filter(|height| (1..=max_height).contains(height))
}
