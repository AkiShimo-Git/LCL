use dioxus::{html::FormValue, prelude::*};

use super::Icon;

mod picker;
pub(super) use picker::{PickerItem, PickerMenu, PickerTrigger, Select, SelectOption};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum ButtonVariant {
    Primary,
    #[default]
    Secondary,
    Icon,
    Plain,
    Back,
    Danger,
}

fn control_class(base: &str, extra: Option<String>) -> Option<String> {
    match (base, extra) {
        ("", extra) => extra,
        (base, None) => Some(base.to_owned()),
        (base, Some(extra)) => Some(format!("{base} {extra}")),
    }
}

#[component]
pub(super) fn Button(
    #[props(default)] variant: ButtonVariant,
    class: Option<String>,
    #[props(default)] children: Element,
    onclick: Option<EventHandler<MouseEvent>>,
    onmounted: Option<EventHandler<MountedEvent>>,
    onmousedown: Option<EventHandler<MouseEvent>>,
    onpointerenter: Option<EventHandler<PointerEvent>>,
    onpointerdown: Option<EventHandler<PointerEvent>>,
    onanimationend: Option<EventHandler<AnimationEvent>>,
    #[props(extends = GlobalAttributes, extends = button)] mut attributes: Vec<Attribute>,
) -> Element {
    let base = match variant {
        ButtonVariant::Primary => "button primary",
        ButtonVariant::Secondary => "button secondary",
        ButtonVariant::Icon => "icon-button",
        ButtonVariant::Plain => "",
        ButtonVariant::Back => "back-link",
        ButtonVariant::Danger => "button danger",
    };
    attributes.extend(onclick.map(dioxus_elements::onclick));
    attributes.extend(onmounted.map(dioxus_elements::onmounted));
    attributes.extend(onmousedown.map(dioxus_elements::onmousedown));
    attributes.extend(onpointerenter.map(dioxus_elements::onpointerenter));
    attributes.extend(onpointerdown.map(dioxus_elements::onpointerdown));
    attributes.extend(onanimationend.map(dioxus_elements::onanimationend));
    rsx! { button { class: control_class(base, class), ..attributes, {children} } }
}

#[component]
pub(super) fn PageTabs(label: &'static str, class: Option<String>, children: Element) -> Element {
    rsx! {
        nav {
            class: control_class("page-tabs", class),
            aria_label: label,
            onmounted: move |_| { document::eval(include_str!("../../assets/page-tabs.js")); },
            span { class: "page-tab-highlight", aria_hidden: true }
            {children}
        }
    }
}

#[component]
pub(super) fn PageTab(
    label: &'static str,
    selected: bool,
    #[props(default)] disabled: bool,
    onclick: EventHandler<MouseEvent>,
) -> Element {
    rsx! {
        Button {
            variant: ButtonVariant::Plain, class: "page-tab", r#type: "button",
            aria_pressed: selected, disabled, onclick, "{label}"
        }
    }
}

#[component]
pub(super) fn TextInput(
    class: Option<String>,
    oninput: Option<EventHandler<FormEvent>>,
    onchange: Option<EventHandler<FormEvent>>,
    onmounted: Option<EventHandler<MountedEvent>>,
    onclick: Option<EventHandler<MouseEvent>>,
    onblur: Option<EventHandler<FocusEvent>>,
    #[props(extends = GlobalAttributes, extends = input)] mut attributes: Vec<Attribute>,
) -> Element {
    attributes.extend(oninput.map(dioxus_elements::oninput));
    attributes.extend(onchange.map(dioxus_elements::onchange));
    attributes.extend(onmounted.map(dioxus_elements::onmounted));
    attributes.extend(onclick.map(dioxus_elements::onclick));
    attributes.extend(onblur.map(dioxus_elements::onblur));
    rsx! { input { class: control_class("field", class), autocomplete: "off", ..attributes } }
}

#[component]
pub(super) fn NumberInput(
    class: Option<String>,
    oninput: EventHandler<FormEvent>,
    onblur: Option<EventHandler<FocusEvent>>,
    #[props(extends = GlobalAttributes, extends = input)] mut attributes: Vec<Attribute>,
) -> Element {
    attributes.extend(onblur.map(dioxus_elements::onblur));
    rsx! { input { class: control_class("field", class), r#type: "number", autocomplete: "off", oninput, ..attributes } }
}

#[component]
pub(super) fn NumberField(
    unit: &'static str,
    aria_label: &'static str,
    min: &'static str,
    max: &'static str,
    value: String,
    #[props(default)] invalid: bool,
    oninput: EventHandler<FormEvent>,
    onblur: EventHandler<FocusEvent>,
) -> Element {
    rsx! {
        div { class: "number-field",
            NumberInput { aria_label, min, max, value, aria_invalid: invalid, oninput, onblur }
            span { aria_hidden: true, "{unit}" }
        }
    }
}

#[component]
pub(super) fn TextArea(
    class: Option<String>,
    oninput: EventHandler<FormEvent>,
    #[props(extends = GlobalAttributes, extends = textarea)] attributes: Vec<Attribute>,
) -> Element {
    rsx! {
        textarea { class: control_class("field", class), autocomplete: "off", oninput, ..attributes }
    }
}

#[component]
pub(super) fn SearchInput(
    oninput: Option<EventHandler<FormEvent>>,
    #[props(extends = GlobalAttributes, extends = input)] mut attributes: Vec<Attribute>,
) -> Element {
    attributes.extend(oninput.map(dioxus_elements::oninput));
    rsx! {
        label { class: "search",
            Icon { name: "search" }
            input { r#type: "search", autocomplete: "off", ..attributes }
        }
    }
}

#[component]
pub(super) fn SegmentOption(
    label: String,
    onchange: EventHandler<FormEvent>,
    #[props(extends = GlobalAttributes, extends = input)] attributes: Vec<Attribute>,
) -> Element {
    rsx! {
        label { class: "setting-segment",
            input { r#type: "radio", onchange, ..attributes }
            span { "{label}" }
        }
    }
}

#[component]
pub(super) fn SegmentedControl(
    class: Option<String>,
    aria_labelledby: &'static str,
    aria_describedby: Option<&'static str>,
    children: Element,
) -> Element {
    rsx! {
        div { class: control_class("setting-segments", class), role: "radiogroup",
            aria_labelledby, aria_describedby, {children}
        }
    }
}

#[component]
pub(super) fn Checkbox(
    checked: bool,
    #[props(default)] disabled: bool,
    on_change: EventHandler<bool>,
    #[props(extends = GlobalAttributes, extends = input)] attributes: Vec<Attribute>,
) -> Element {
    rsx! {
        input { class: "setting-checkbox", r#type: "checkbox", checked, disabled,
            onchange: move |event| on_change.call(event.checked()), ..attributes }
    }
}

#[component]
pub(super) fn Switch(
    checked: bool,
    #[props(default)] disabled: bool,
    on_change: EventHandler<bool>,
    #[props(extends = GlobalAttributes, extends = input)] attributes: Vec<Attribute>,
) -> Element {
    rsx! {
        input { class: "setting-switch", r#type: "checkbox", role: "switch", checked, disabled,
            onchange: move |event| on_change.call(event.checked()), ..attributes }
    }
}

#[component]
pub(super) fn Form(
    children: Element,
    onsubmit: EventHandler<FormEvent>,
    #[props(extends = GlobalAttributes, extends = form)] attributes: Vec<Attribute>,
) -> Element {
    rsx! { form { autocomplete: "off", onsubmit, ..attributes, {children} } }
}

#[component]
pub(super) fn Modal(
    id: &'static str,
    title_id: &'static str,
    description_id: Option<&'static str>,
    class: Option<String>,
    on_cancel: EventHandler<()>,
    children: Element,
) -> Element {
    rsx! {
        dialog {
            id, class: control_class("panel resource-install-dialog", class),
            aria_labelledby: title_id, aria_describedby: description_id,
            onmounted: move |_| async move {
                let id = serde_json::Value::from(id);
                let script = format!("document.getElementById({id})?.showModal();");
                let _ = document::eval(&script).await;
            },
            oncancel: move |event| {
                event.prevent_default();
                on_cancel.call(());
            },
            {children}
        }
    }
}

#[component]
pub(super) fn ConfirmDialog(
    id: &'static str,
    title_id: &'static str,
    description_id: &'static str,
    title: &'static str,
    description: String,
    detail: Option<String>,
    confirm_label: &'static str,
    #[props(default)] disabled: bool,
    on_cancel: EventHandler<()>,
    on_confirm: EventHandler<()>,
) -> Element {
    rsx! {
        Modal { id, title_id, description_id, on_cancel,
            Form {
                onsubmit: move |event: FormEvent| {
                    event.prevent_default();
                    if !disabled {
                        on_confirm.call(());
                    }
                },
                header {
                    div {
                        h2 { id: title_id, "{title}" }
                        if let Some(detail) = detail { p { "{detail}" } }
                    }
                }
                p { id: description_id, class: "resource-install-help", "{description}" }
                footer {
                    Button { r#type: "button", onmounted: move |event: MountedEvent| async move {
                            let _ = event.set_focus(true).await;
                        }, onclick: move |_| on_cancel.call(()), "取消" }
                    Button { r#type: "submit", variant: ButtonVariant::Danger, disabled, "{confirm_label}" }
                }
            }
        }
    }
}

#[component]
pub(super) fn Popconfirm(
    class: Option<String>,
    message: &'static str,
    confirm_label: &'static str,
    on_cancel: EventHandler<()>,
    on_confirm: EventHandler<()>,
) -> Element {
    rsx! {
        div { class: control_class("popconfirm", class), role: "dialog",
            aria_label: message,
            onkeydown: move |event| {
                if event.key() == Key::Escape {
                    event.prevent_default();
                    event.stop_propagation();
                    on_cancel.call(());
                }
            },
            p { "{message}" }
            footer {
                Button { r#type: "button", onmounted: move |event: MountedEvent| async move {
                        let _ = event.set_focus(true).await;
                    }, onclick: move |_| on_cancel.call(()), "取消" }
                Button { r#type: "button", variant: ButtonVariant::Primary,
                    onclick: move |_| on_confirm.call(()), "{confirm_label}" }
            }
        }
    }
}

#[component]
pub(super) fn Pagination(
    label: &'static str,
    page: usize,
    pages: usize,
    on_change: EventHandler<usize>,
    #[props(default)] pending: bool,
) -> Element {
    let mut editing = use_signal(|| false);
    let mut restore_focus = use_signal(|| false);
    let current = page + 1;
    let digits = pages.to_string().len();
    rsx! {
        nav { class: "pagination", aria_label: label,
            IconButton { icon: "chevron-left", label: "上一页", class: "action-icon",
                disabled: pending || page == 0,
                onclick: move |_| on_change.call(page.saturating_sub(1)) }
            div { class: "pagination-page", style: "--page-digits: {digits}",
                onkeydown: move |event: KeyboardEvent| {
                    if editing() && event.key() == Key::Escape {
                        event.prevent_default();
                        event.stop_propagation();
                        restore_focus.set(true);
                        editing.set(false);
                    }
                },
                if editing() && !pending {
                    Form { class: "pagination-page-form",
                        onsubmit: move |event: FormEvent| {
                            event.prevent_default();
                            if !editing() { return; }
                            restore_focus.set(true);
                            editing.set(false);
                            if let Some(FormValue::Text(value)) = event.get_first("page")
                                && let Ok(page_number) = value.parse::<usize>()
                                && page_number > 0 && pages > 0
                            {
                                let next = page_number.min(pages) - 1;
                                if next != page { on_change.call(next); }
                            }
                        },
                        TextInput { id: "pagination-page-input", class: "pagination-page-input",
                            name: "page", inputmode: "numeric", initial_value: "{current}",
                            aria_label: "跳转页码，最多 {pages} 页", "data-max-page": "{pages}",
                            onblur: move |_| editing.set(false),
                            onmounted: move |_| { document::eval(include_str!("../../assets/pagination-input.js")); },
                        }
                        span { aria_hidden: true, "/{pages}" }
                    }
                } else {
                    Button { variant: ButtonVariant::Plain, class: "pagination-page-button", r#type: "button",
                        aria_label: "跳转页码，当前第 {current} 页，共 {pages} 页", aria_disabled: pending,
                        onmounted: move |event: MountedEvent| async move {
                            if *restore_focus.peek() {
                                restore_focus.set(false);
                                let _ = event.set_focus(true).await;
                            }
                        },
                        onclick: move |_| { if !pending { editing.set(true); } },
                        span { aria_live: "polite", "{current}/{pages}" }
                    }
                }
            }
            IconButton { icon: "chevron-right", label: "下一页", class: "action-icon",
                disabled: pending || page + 1 >= pages,
                onclick: move |_| on_change.call(page + 1) }
        }
    }
}

#[component]
pub(super) fn IconButton(
    icon: &'static str,
    label: String,
    class: Option<String>,
    #[props(default)] disabled: bool,
    #[props(default = true)] tooltip: bool,
    onmousedown: Option<EventHandler<MouseEvent>>,
    onclick: EventHandler<MouseEvent>,
) -> Element {
    rsx! {
        Button { variant: ButtonVariant::Icon, r#type: "button", class, disabled,
            aria_label: label.clone(), "data-tooltip": tooltip.then_some(label),
            onmousedown, onclick, Icon { name: icon }
        }
    }
}

#[component]
pub(super) fn BackButton(label: String, onclick: EventHandler<MouseEvent>) -> Element {
    rsx! {
        Button { variant: ButtonVariant::Back, r#type: "button", onclick,
            Icon { name: "chevron-left" } "{label}"
        }
    }
}

#[component]
pub(super) fn PageHeading(
    title: String,
    subtitle: Option<String>,
    class: Option<String>,
    #[props(default)] children: Element,
) -> Element {
    rsx! {
        header { class: control_class("page-heading", class),
            div {
                h1 { "{title}" }
                if let Some(subtitle) = subtitle { p { "{subtitle}" } }
            }
            {children}
        }
    }
}

#[component]
pub(super) fn Label(
    children: Element,
    #[props(extends = GlobalAttributes, extends = label)] attributes: Vec<Attribute>,
) -> Element {
    rsx! { label { ..attributes, {children} } }
}

#[component]
pub(super) fn Progress(
    done: u64,
    total: u64,
    label: &'static str,
    #[props(default)] announce: bool,
    #[props(default)] children: Element,
) -> Element {
    let done = done.min(total);
    let determinate = total > 0;
    let fraction = done as f64 / total.max(1) as f64;
    rsx! {
        div { class: "progress-box", role: announce.then_some("status"),
            div { span { {children} } }
            div {
                class: "progress-track",
                role: "progressbar",
                "aria-label": label,
                "aria-valuemin": "0",
                "aria-valuemax": "{total.max(1)}",
                "aria-valuenow": determinate.then_some(done),
                "data-indeterminate": !determinate,
                style: "--progress-fraction: {fraction}",
            }
        }
    }
}

#[component]
pub(super) fn DismissLayer(class: String, on_dismiss: EventHandler<MouseEvent>) -> Element {
    rsx! { div { class, onclick: on_dismiss } }
}
