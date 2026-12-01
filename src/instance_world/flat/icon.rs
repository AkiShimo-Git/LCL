use std::{
    collections::{BTreeMap, HashMap, HashSet},
    io::{Cursor, Read, Seek},
};

use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::Value;
use zip::ZipArchive;

use super::read_entry;

const ASSETS: &str = "assets/minecraft";
const ICON_EDGE: u32 = 32;
const MODEL_DEPTH: u8 = 16;

type Textures = BTreeMap<String, String>;

#[derive(Default)]
pub(super) struct BlockIcons {
    models: HashMap<String, Textures>,
    textures: HashMap<String, Option<String>>,
}

impl BlockIcons {
    pub(super) fn get(
        &mut self,
        archive: &mut ZipArchive<impl Read + Seek>,
        block: &str,
    ) -> Option<String> {
        let model = format!("block/{block}");
        self.texture(archive, &model)
            .or_else(|| self.texture(archive, &format!("item/{block}")))
            .or_else(|| self.model_icon(archive, &model))
            .or_else(|| {
                let states: Value =
                    read_entry(archive, &format!("{ASSETS}/blockstates/{block}.json")).ok()?;
                let matches = states["variants"]
                    .as_object()
                    .into_iter()
                    .flat_map(|variants| variants.values().flat_map(state_models));
                let multipart = states["multipart"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .flat_map(|part| state_models(&part["apply"]));
                let mut seen = HashSet::new();
                matches
                    .chain(multipart)
                    .filter_map(asset_name)
                    .filter(|name| *name != model && seen.insert(*name))
                    .take(24)
                    .find_map(|name| self.model_icon(archive, name))
            })
    }

    fn model_icon(
        &mut self,
        archive: &mut ZipArchive<impl Read + Seek>,
        model: &str,
    ) -> Option<String> {
        let textures = self.model_textures(archive, model, MODEL_DEPTH);
        const PRIORITY: &[&str] = &[
            "front", "all", "top", "up", "end", "side", "north", "south", "east", "west",
            "texture", "cross", "layer0", "particle",
        ];
        PRIORITY
            .iter()
            .copied()
            .chain(textures.keys().map(String::as_str))
            .filter_map(|slot| resolve_texture(&textures, slot))
            .find_map(|path| self.texture(archive, path))
    }

    fn model_textures(
        &mut self,
        archive: &mut ZipArchive<impl Read + Seek>,
        model: &str,
        remaining: u8,
    ) -> Textures {
        if remaining == 0 {
            return Textures::new();
        }
        if let Some(textures) = self.models.get(model) {
            return textures.clone();
        }
        let path = format!("{ASSETS}/models/{model}.json");
        let textures = match read_entry::<Value>(archive, &path) {
            Ok(value) => {
                let mut textures = value["parent"]
                    .as_str()
                    .and_then(asset_name)
                    .map(|parent| self.model_textures(archive, parent, remaining - 1))
                    .unwrap_or_default();
                if let Some(own) = value["textures"].as_object() {
                    textures.extend(own.iter().filter_map(|(key, texture)| {
                        let path = texture.as_str().or_else(|| texture["sprite"].as_str())?;
                        Some((key.clone(), path.to_owned()))
                    }));
                }
                textures
            }
            Err(_) => Textures::new(),
        };
        self.models.insert(model.to_owned(), textures.clone());
        textures
    }

    fn texture(
        &mut self,
        archive: &mut ZipArchive<impl Read + Seek>,
        name: &str,
    ) -> Option<String> {
        if let Some(icon) = self.textures.get(name) {
            return icon.clone();
        }
        let icon = texture_icon(archive, name);
        self.textures.insert(name.to_owned(), icon.clone());
        icon
    }
}

fn state_models(state: &Value) -> impl Iterator<Item = &str> {
    let options = state
        .as_array()
        .map_or_else(|| std::slice::from_ref(state), Vec::as_slice);
    options.iter().filter_map(|option| option["model"].as_str())
}

fn asset_name(id: &str) -> Option<&str> {
    let path = id.strip_prefix("minecraft:").unwrap_or(id);
    (path.len() <= 256
        && path
            .bytes()
            .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || b"/._-".contains(&ch))
        && path.split('/').all(|part| !matches!(part, "" | "." | "..")))
    .then_some(path)
}

fn resolve_texture<'a>(textures: &'a Textures, slot: &str) -> Option<&'a str> {
    let mut slot = slot;
    for _ in 0..MODEL_DEPTH {
        let texture = textures.get(slot)?;
        if let Some(alias) = texture.strip_prefix('#') {
            slot = alias;
        } else {
            return asset_name(texture);
        }
    }
    None
}

fn texture_icon(archive: &mut ZipArchive<impl Read + Seek>, name: &str) -> Option<String> {
    const LIMIT: u64 = 1024 * 1024;
    let path = format!("{ASSETS}/textures/{name}.png");
    let mut bytes = Vec::new();
    {
        let entry = archive.by_name(&path).ok()?;
        if !entry.is_file() || entry.size() > LIMIT {
            return None;
        }
        entry.take(LIMIT + 1).read_to_end(&mut bytes).ok()?;
    }
    if bytes.len() as u64 > LIMIT {
        return None;
    }
    let metadata: Option<Value> = read_entry(archive, &format!("{path}.mcmeta")).ok();
    let png = icon_png(
        &bytes,
        metadata.as_ref().and_then(|value| value.get("animation")),
        tint(name),
    )?;
    Some(format!("data:image/png;base64,{}", STANDARD.encode(png)))
}

fn tint(name: &str) -> Option<[u8; 3]> {
    let color = match name {
        // Default grass, foliage and water colors for the launcher preview.
        "block/grass_block_top"
        | "block/grass"
        | "block/short_grass"
        | "block/tall_grass_top"
        | "block/tall_grass_bottom"
        | "block/fern"
        | "block/large_fern_top"
        | "block/large_fern_bottom"
        | "block/potted_fern" => 0x7cbd6b_u32,
        "block/spruce_leaves" => 0x619961,
        "block/birch_leaves" => 0x80a755,
        "block/oak_leaves"
        | "block/jungle_leaves"
        | "block/acacia_leaves"
        | "block/dark_oak_leaves"
        | "block/vine" => 0x48b518,
        "block/mangrove_leaves" => 0x92c648,
        "block/water_still" | "block/water_flow" => 0x3f76e4,
        _ => return None,
    };
    let [_, r, g, b] = color.to_be_bytes();
    Some([r, g, b])
}

fn icon_png(bytes: &[u8], animation: Option<&Value>, tint: Option<[u8; 3]>) -> Option<Vec<u8>> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    decoder.set_limits(png::Limits {
        bytes: 4 * 1024 * 1024,
    });
    let mut reader = decoder.read_info().ok()?;
    if reader.info().width.max(reader.info().height) > 1024 {
        return None;
    }
    let mut pixels = vec![0; reader.output_buffer_size()?];
    let frame = reader.next_frame(&mut pixels).ok()?;
    if animation.is_none() && tint.is_none() && frame.width.max(frame.height) <= ICON_EDGE {
        return Some(bytes.to_vec());
    }
    let (x, y, width, height) = texture_frame(frame.width, frame.height, animation)?;
    let edge = width.max(height).max(ICON_EDGE);
    let (w, h) = (
        (width * ICON_EDGE / edge).max(1),
        (height * ICON_EDGE / edge).max(1),
    );
    let channels = frame.color_type.samples();
    let mut image = Vec::with_capacity(w as usize * h as usize * 4);
    for row in 0..h {
        let offset = (y + row * height / h) as usize * frame.line_size;
        for col in 0..w {
            let start = offset + (x + col * width / w) as usize * channels;
            let (mut rgb, alpha) = match &pixels[start..start + channels] {
                [gray] => ([*gray; 3], 255),
                [gray, alpha] => ([*gray; 3], *alpha),
                [r, g, b] => ([*r, *g, *b], 255),
                [r, g, b, alpha] => ([*r, *g, *b], *alpha),
                _ => return None,
            };
            if let Some(tint) = tint {
                for (channel, tint) in rgb.iter_mut().zip(tint) {
                    *channel = (u16::from(*channel) * u16::from(tint) / 255) as u8;
                }
            }
            image.extend(rgb);
            image.push(alpha);
        }
    }
    let mut output = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut output, w, h);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_compression(png::Compression::Fast);
        encoder.write_header().ok()?.write_image_data(&image).ok()?;
    }
    Some(output)
}

fn texture_frame(
    width: u32,
    height: u32,
    animation: Option<&Value>,
) -> Option<(u32, u32, u32, u32)> {
    let Some(animation) = animation else {
        return Some((0, 0, width, height));
    };
    let dimension = |key| {
        animation[key]
            .as_u64()
            .and_then(|size| u32::try_from(size).ok())
    };
    let (w, h) = match (dimension("width"), dimension("height")) {
        (Some(w), Some(h)) => (w, h),
        (Some(w), None) => (w, height),
        (None, Some(h)) => (width, h),
        (None, None) => (width.min(height), width.min(height)),
    };
    if w == 0 || h == 0 || width % w != 0 || height % h != 0 {
        return None;
    }
    let (columns, rows) = (width / w, height / h);
    let index = animation["frames"]
        .as_array()
        .and_then(|frames| frames.first())
        .and_then(|frame| frame.as_u64().or_else(|| frame["index"].as_u64()))
        .filter(|index| *index < u64::from(columns * rows))
        .unwrap_or(0) as u32;
    Some(((index % columns) * w, (index / columns) * h, w, h))
}
