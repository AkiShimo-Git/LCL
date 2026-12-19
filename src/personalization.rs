use crate::{game, instance_files::resolve_directory, startup::open_unredirected};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};
use std::{
    fs::{self, OpenOptions},
    io::{ErrorKind, Read, Write},
    path::Path,
    sync::Arc,
};

pub(crate) mod ffmpeg;
pub(crate) mod media;
mod video;
mod web;

pub(crate) const DEFAULT_THEME: &str = "#ffb347";
const MAX_BACKGROUND_SIZE: u64 = 12 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum LauncherTheme {
    LinearStyle,
    MaterialDesign,
    #[serde(rename = "winui")]
    WinUi,
    #[default]
    #[serde(other)]
    Classic,
}

impl LauncherTheme {
    pub const ALL: [(Self, &'static str); 4] = [
        (Self::Classic, "默认"),
        (Self::MaterialDesign, "MD3"),
        (Self::LinearStyle, "Linear"),
        (Self::WinUi, "WinUI"),
    ];

    pub fn value(self) -> &'static str {
        match self {
            Self::LinearStyle => "linear-style",
            Self::MaterialDesign => "material-design",
            Self::Classic => "classic",
            Self::WinUi => "winui",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum MaterialPalette {
    Purple,
    Teal,
    Green,
    Yellow,
    Orange,
    Pink,
    #[default]
    #[serde(other)]
    Blue,
}

impl MaterialPalette {
    pub const ALL: [(Self, &'static str); 7] = [
        (Self::Blue, "蓝色"),
        (Self::Purple, "紫色"),
        (Self::Teal, "青色"),
        (Self::Green, "绿色"),
        (Self::Yellow, "黄色"),
        (Self::Orange, "橙色"),
        (Self::Pink, "粉色"),
    ];

    pub fn value(self) -> &'static str {
        match self {
            Self::Blue => "blue",
            Self::Purple => "purple",
            Self::Teal => "teal",
            Self::Green => "green",
            Self::Yellow => "yellow",
            Self::Orange => "orange",
            Self::Pink => "pink",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum MaterialMode {
    Dark,
    #[default]
    #[serde(other)]
    Light,
}

impl MaterialMode {
    pub fn value(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    pub fn toggle(self) -> Self {
        match self {
            Self::Light => Self::Dark,
            Self::Dark => Self::Light,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum WinUiMode {
    Light,
    Dark,
    #[default]
    #[serde(other)]
    System,
}

impl WinUiMode {
    pub fn value(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum BackgroundSlot {
    Classic,
    WinUi,
}

#[derive(Clone, Default, PartialEq)]
pub(crate) struct Backgrounds {
    classic: Option<Background>,
    winui: Option<Background>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BackgroundKind {
    Image,
    Video,
    Web,
}

impl BackgroundKind {
    pub fn extensions(self) -> &'static [&'static str] {
        match self {
            Self::Image => &["png", "jpg", "jpeg", "webp"],
            Self::Video => &["mp4", "avi"],
            Self::Web => &["html", "htm"],
        }
    }

    fn check(self, slot: BackgroundSlot, source: &Path) -> Result<()> {
        ensure!(
            slot == BackgroundSlot::Classic || self == Self::Image,
            "WinUI 仅支持图片背景"
        );
        ensure!(
            source.extension().is_some_and(|ext| self
                .extensions()
                .iter()
                .any(|s| ext.eq_ignore_ascii_case(s))),
            "不支持该文件类型，请选择 {} 文件",
            self.extensions().join("、")
        );
        Ok(())
    }
}

#[derive(Clone, PartialEq)]
pub(crate) struct Background {
    pub kind: BackgroundKind,
    pub url: Arc<str>,
}

impl Backgrounds {
    pub fn get(&self, slot: BackgroundSlot) -> Option<&Background> {
        match slot {
            BackgroundSlot::Classic => self.classic.as_ref(),
            BackgroundSlot::WinUi => self.winui.as_ref(),
        }
    }

    pub fn set(&mut self, slot: BackgroundSlot, background: Option<Background>) {
        let target = match slot {
            BackgroundSlot::Classic => &mut self.classic,
            BackgroundSlot::WinUi => &mut self.winui,
        };
        *target = background;
    }
}

pub(crate) fn theme_color(value: &str) -> Option<String> {
    let hex = value.strip_prefix('#')?;
    (hex.len() == 6 && hex.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .then(|| value.to_ascii_lowercase())
}

pub(crate) fn load_background(data: &Path, slot: BackgroundSlot, name: &str) -> Result<Background> {
    let kind = stored_kind(name).context("背景文件名无效")?;
    kind.check(slot, Path::new(name))?;
    let url = match kind {
        BackgroundKind::Image => load_image(data, name)?,
        BackgroundKind::Video => media::video_url(data, name)?,
        BackgroundKind::Web => web::load_web(data, name)?,
    };
    Ok(Background {
        kind,
        url: url.into(),
    })
}

fn load_image(data: &Path, name: &str) -> Result<String> {
    let directory =
        resolve_directory(data, Path::new("appearance"), false)?.context("找不到背景图片目录")?;
    let (image, mime, _) = read_background(&directory.join(name))?;
    Ok(data_url(mime, &image))
}

pub(crate) fn import_background(
    data: &Path,
    slot: BackgroundSlot,
    kind: BackgroundKind,
    source: &Path,
) -> Result<(String, Background)> {
    kind.check(slot, source)?;
    let (name, url) = match kind {
        BackgroundKind::Image => import_image(data, source)?,
        BackgroundKind::Video => {
            let name = video::import_video(data, source)?;
            let url = media::video_url(data, &name)?;
            (name, url)
        }
        BackgroundKind::Web => web::import_web(data, source)?,
    };
    Ok((
        name,
        Background {
            kind,
            url: url.into(),
        },
    ))
}

fn import_image(data: &Path, source: &Path) -> Result<(String, String)> {
    let (image, mime, extension) = read_background(source)?;
    let name = format!("{:x}.{extension}", Sha1::digest(&image));
    let directory =
        resolve_directory(data, Path::new("appearance"), true)?.context("无法建立背景图片目录")?;
    let destination = directory.join(&name);
    let temporary = game::TemporaryFile::beside(&destination);
    let mut output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary.0)?;
    output.write_all(&image)?;
    output.flush()?;
    drop(output);

    match game::publish_new_file(&temporary.0, &destination) {
        Ok(()) => (),
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {
            ensure!(
                read_background(&destination)?.0 == image,
                "已保存的背景图片内容不完整"
            );
        }
        Err(error) => return Err(error).context("保存背景图片失败"),
    }
    Ok((name, data_url(mime, &image)))
}

pub(crate) fn remove_background(data: &Path, name: &str) {
    if stored_kind(name).is_some()
        && let Ok(Some(directory)) = resolve_directory(data, Path::new("appearance"), false)
    {
        let _ = fs::remove_file(directory.join(name));
    }
}

fn stored_kind(name: &str) -> Option<BackgroundKind> {
    let (hash, extension) = name.split_once('.')?;
    if hash.len() != 40 || !hash.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    match extension {
        "jpg" | "png" | "webp" => Some(BackgroundKind::Image),
        "mp4" => Some(BackgroundKind::Video),
        "html" => Some(BackgroundKind::Web),
        _ => None,
    }
}

fn read_background(path: &Path) -> Result<(Vec<u8>, &'static str, &'static str)> {
    let file = open_unredirected(OpenOptions::new().read(true), path)?;
    ensure!(
        file.metadata()?.len() <= MAX_BACKGROUND_SIZE,
        "背景图片大小不能超过 12 MB"
    );
    let mut image = Vec::new();
    file.take(MAX_BACKGROUND_SIZE + 1).read_to_end(&mut image)?;
    ensure!(
        image.len() as u64 <= MAX_BACKGROUND_SIZE,
        "背景图片大小不能超过 12 MB"
    );
    let (mime, extension) = match image.as_slice() {
        [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, ..] if image.len() >= 33 => {
            ("image/png", "png")
        }
        [0xff, 0xd8, 0xff, ..] if image.ends_with(&[0xff, 0xd9]) => ("image/jpeg", "jpg"),
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] if image.len() >= 20 => ("image/webp", "webp"),
        _ => bail!("请选择有效的 PNG、JPEG 或 WebP 图片"),
    };
    Ok((image, mime, extension))
}

fn data_url(mime: &str, image: &[u8]) -> String {
    format!("data:{mime};base64,{}", STANDARD.encode(image))
}

#[cfg(test)]
mod tests {
    use super::{BackgroundSlot, LauncherTheme, MaterialMode, MaterialPalette, WinUiMode};
    use crate::app::Preferences;

    #[test]
    fn video_input_is_limited_to_mp4_and_avi_in_the_default_theme() {
        use super::{BackgroundKind::Video, BackgroundSlot::*, Path, stored_kind};
        for file in ["movie.MP4", "movie.Avi"] {
            assert!(Video.check(Classic, Path::new(file)).is_ok());
            assert!(Video.check(WinUi, Path::new(file)).is_err());
        }
        for file in ["a.flv", "a.mpe", "a.mp4.exe", "a.webm", "a.mov", "a"] {
            assert!(Video.check(Classic, Path::new(file)).is_err());
        }
        let hash = "a".repeat(40);
        assert_eq!(stored_kind(&format!("{hash}.mp4")), Some(Video));
        assert_eq!(stored_kind(&format!("{hash}.avi")), None);
        assert_eq!(stored_kind(&format!("../{hash}.html")), None);
    }

    #[test]
    fn missing_or_unknown_theme_uses_classic() {
        assert_eq!(LauncherTheme::ALL[0], (LauncherTheme::default(), "默认"));
        for saved in ["", "theme = 'unknown'"] {
            let settings: Preferences = toml::from_str(saved).unwrap();
            assert_eq!(settings.theme, LauncherTheme::Classic);
        }
    }

    #[test]
    fn switching_themes_preserves_classic_appearance() {
        let mut settings: Preferences =
            serde_json::from_str(r##"{"theme_color":"#7ddbb1","background_image":"custom.png"}"##)
                .unwrap();
        for (theme, _) in LauncherTheme::ALL {
            assert!(settings.winui_background_image.is_none());
            settings.theme = theme;
            let saved = toml::to_string_pretty(&settings).unwrap();
            assert!(saved.contains(&format!("theme = \"{}\"", theme.value())));
            settings = toml::from_str(&saved).unwrap();
            assert_eq!(settings.theme, theme);
            assert_eq!(settings.theme_color.as_deref(), Some("#7ddbb1"));
            assert_eq!(settings.background_image.as_deref(), Some("custom.png"));
        }
    }

    #[test]
    fn backgrounds_round_trip_and_release_only_the_last_reference() {
        use BackgroundSlot::{Classic, WinUi};
        let mut settings = Preferences::default();
        assert_eq!(
            settings.replace_background(Classic, Some("a.png".into())),
            None
        );
        assert_eq!(
            settings.replace_background(WinUi, Some("b.jpg".into())),
            None
        );
        let saved = toml::to_string(&settings).unwrap();
        let mut settings: Preferences = toml::from_str(&saved).unwrap();
        assert_eq!(settings.background_name(Classic), Some("a.png"));
        assert_eq!(settings.background_name(WinUi), Some("b.jpg"));
        assert_eq!(
            settings
                .replace_background(WinUi, Some("a.png".into()))
                .as_deref(),
            Some("b.jpg")
        );
        assert_eq!(settings.replace_background(Classic, None), None);
        assert_eq!(settings.background_name(WinUi), Some("a.png"));
        assert_eq!(
            settings.replace_background(WinUi, Some("a.png".into())),
            None
        );
        assert_eq!(
            settings.replace_background(WinUi, None).as_deref(),
            Some("a.png")
        );
        assert!(
            !toml::to_string(&settings)
                .unwrap()
                .contains("background_image")
        );
    }

    #[test]
    fn winui_mode_is_independent_and_defaults_to_system() {
        for saved in ["theme = 'winui'", "theme = 'winui'\nwinui_mode = 'unknown'"] {
            let settings: Preferences = toml::from_str(saved).unwrap();
            assert_eq!(settings.theme, LauncherTheme::WinUi);
            assert_eq!(settings.winui_mode, WinUiMode::System);
        }
        let mut settings = Preferences::default();
        for mode in [WinUiMode::System, WinUiMode::Light, WinUiMode::Dark] {
            settings.winui_mode = mode;
            let saved = toml::to_string(&settings).unwrap();
            assert!(saved.contains(&format!("winui_mode = \"{}\"", mode.value())));
            assert_eq!(
                toml::from_str::<Preferences>(&saved).unwrap().winui_mode,
                mode
            );
        }
    }

    #[test]
    fn material_palettes_default_and_round_trip_independently() {
        for saved in ["", "theme = 'material-design'", "material_palette = 'unknown'", "material_mode = 'unknown'"] {
            let settings: Preferences = toml::from_str(saved).unwrap();
            assert_eq!(settings.material_palette, MaterialPalette::Blue);
            assert_eq!(settings.material_mode, MaterialMode::Light);
        }
        assert_eq!(MaterialPalette::ALL.len(), 7);
        let mut settings = Preferences::default();
        settings.theme_color = Some("#7ddbb1".into());
        settings.winui_mode = WinUiMode::Dark;
        for (palette, _) in MaterialPalette::ALL {
            settings.material_palette = palette;
            for mode in [MaterialMode::Light, MaterialMode::Dark] {
                settings.material_mode = mode;
                assert_eq!(mode.toggle().toggle(), mode);
                for (theme, _) in LauncherTheme::ALL {
                    settings.theme = theme;
                    let saved = toml::to_string(&settings).unwrap();
                    assert!(saved.contains(&format!("material_palette = \"{}\"", palette.value())));
                    assert!(saved.contains(&format!("material_mode = \"{}\"", mode.value())));
                    settings = toml::from_str(&saved).unwrap();
                    assert_eq!(settings.material_palette, palette);
                    assert_eq!(settings.material_mode, mode);
                    assert_eq!(settings.theme, theme);
                    assert_eq!(settings.theme_color.as_deref(), Some("#7ddbb1"));
                    assert_eq!(settings.winui_mode, WinUiMode::Dark);
                }
            }
        }
    }
}
