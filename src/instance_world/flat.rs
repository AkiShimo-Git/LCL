use std::{
    collections::BTreeSet,
    fs::OpenOptions,
    io::{Read, Seek},
    path::Path,
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use zip::ZipArchive;

use super::{open_unredirected, read_entry};

mod icon;
mod icon_library;
mod locale;

pub(crate) use icon_library::{cached_block_icons, load_block_icon};
pub(crate) use locale::localize_flat_choices;
use locale::{Language, block_label, local_language};

const PRESET_PATH: &str = "data/minecraft/worldgen/flat_level_generator_preset/";
const VISIBLE_PRESETS: &str =
    "data/minecraft/tags/worldgen/flat_level_generator_preset/visible.json";
const OVERWORLD_DIMENSION: &str = "data/minecraft/dimension_type/overworld.json";
const ENGLISH_LANGUAGE: &str = "assets/minecraft/lang/en_us.json";
const BLOCKS: &str = "assets/minecraft/blockstates/";
const BIOMES: &str = "data/minecraft/worldgen/biome/";
const STRUCTURE_SETS: &str = "data/minecraft/worldgen/structure_set/";

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct FlatWorldOptions {
    pub(crate) preset: String,
    pub(crate) layers: Vec<FlatLayer>,
    pub(crate) biome: Option<String>,
    pub(crate) structures: Option<Vec<String>>,
    pub(crate) features: Option<bool>,
    pub(crate) lakes: Option<bool>,
}

#[derive(Clone, Deserialize, Serialize, PartialEq, Eq)]
pub(crate) struct FlatLayer {
    pub(crate) block: String,
    pub(crate) height: u32,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct FlatCatalog {
    pub(crate) presets: Vec<FlatPreset>,
    pub(crate) blocks: Vec<FlatBlock>,
    pub(crate) biomes: Vec<FlatChoice>,
    pub(crate) structure_sets: Vec<FlatChoice>,
    pub(crate) max_height: u32,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct FlatPreset {
    pub(crate) id: String,
    pub(crate) label: String,
    pub(crate) layers: Vec<FlatLayer>,
    pub(crate) biome: String,
    pub(crate) structures: Option<Vec<String>>,
    pub(crate) features: bool,
    pub(crate) lakes: bool,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct FlatChoice {
    pub(crate) id: String,
    pub(crate) label: String,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct FlatBlock {
    pub(crate) id: String,
    pub(crate) label: String,
    pub(crate) icon: Option<String>,
}

#[derive(Deserialize)]
struct VisiblePresets {
    values: Vec<String>,
}

#[derive(Deserialize)]
struct PresetFile {
    settings: Value,
}

#[derive(Deserialize)]
struct Dimension {
    height: u32,
}

pub(crate) fn load_flat_catalog(client_jar: &Path, assets: &Path) -> Result<FlatCatalog> {
    let file = open_unredirected(OpenOptions::new().read(true), client_jar)?;
    let mut archive = ZipArchive::new(file).context("无法打开 Minecraft 客户端")?;
    let max_height = max_height(&mut archive)?;
    let visible: VisiblePresets = read_entry(&mut archive, VISIBLE_PRESETS)?;
    let english = embedded_language(&mut archive).unwrap_or_default();
    let chinese = local_language(&mut archive, client_jar, assets).unwrap_or_default();

    let mut presets = Vec::with_capacity(visible.values.len());
    for id in visible.values {
        let name = vanilla_name(&id).context("客户端的超平坦预设 ID 无效")?;
        let preset = read_preset(&mut archive, &id)?;
        let layers = serde_json::from_value(preset.settings["layers"].clone())
            .with_context(|| format!("读取超平坦预设 {id} 的地层"))?;
        let key = format!("flat_world_preset.minecraft.{name}");
        let label = chinese
            .get(&key)
            .cloned()
            .or_else(|| preset_chinese_name(name).map(str::to_owned))
            .or_else(|| english.get(&key).cloned())
            .unwrap_or_else(|| id.clone());
        let biome = preset.settings["biome"]
            .as_str()
            .with_context(|| format!("读取超平坦预设 {id} 的生物群系"))?
            .to_owned();
        let structures = match preset.settings.get("structure_overrides") {
            None => None,
            Some(Value::String(id)) => Some(vec![id.clone()]),
            Some(value) => Some(
                serde_json::from_value(value.clone())
                    .with_context(|| format!("读取超平坦预设 {id} 的结构集"))?,
            ),
        };
        presets.push(FlatPreset {
            id,
            label,
            layers,
            biome,
            structures,
            features: preset.settings["features"].as_bool().unwrap_or_default(),
            lakes: preset.settings["lakes"].as_bool().unwrap_or_default(),
        });
    }
    ensure!(!presets.is_empty(), "客户端没有可用的超平坦预设");

    let names = registry_names(&archive, BLOCKS)
        .into_iter()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let mut icons = icon::BlockIcons::default();
    let blocks = names
        .into_iter()
        .map(|name| {
            let id = format!("minecraft:{name}");
            let label = block_label(&chinese, &name)
                .or_else(|| block_label(&english, &name))
                .map(str::to_owned)
                .unwrap_or_else(|| id.clone());
            let icon = icons.get(&mut archive, &name);
            FlatBlock { id, label, icon }
        })
        .collect::<Vec<_>>();
    ensure!(!blocks.is_empty(), "客户端没有可用的超平坦方块");

    let biomes = registry_names(&archive, BIOMES)
        .into_iter()
        .map(|name| {
            let key = format!("biome.minecraft.{name}");
            FlatChoice {
                id: format!("minecraft:{name}"),
                label: chinese
                    .get(&key)
                    .or_else(|| english.get(&key))
                    .cloned()
                    .unwrap_or_else(|| name.replace('_', " ")),
            }
        })
        .collect();
    let structure_sets = registry_names(&archive, STRUCTURE_SETS)
        .into_iter()
        .map(|name| FlatChoice {
            id: format!("minecraft:{name}"),
            label: structure_name(name)
                .map(str::to_owned)
                .unwrap_or_else(|| name.replace('_', " ")),
        })
        .collect();

    Ok(FlatCatalog {
        presets,
        blocks,
        biomes,
        structure_sets,
        max_height,
    })
}

pub(super) fn generator_settings(
    archive: &mut ZipArchive<impl Read + Seek>,
    options: &FlatWorldOptions,
) -> Result<Value> {
    let mut preset = read_preset(archive, &options.preset)?;
    if !options.layers.is_empty() {
        let max_height = max_height(archive)?;
        let mut height = 0_u32;
        for layer in &options.layers {
            ensure!(layer.height > 0, "每层厚度必须大于 0");
            height = height
                .checked_add(layer.height)
                .filter(|&height| height <= max_height)
                .with_context(|| format!("地层总厚度不能超过 {max_height}"))?;
            ensure!(
                has_registry_entry(archive, BLOCKS, &layer.block),
                "此客户端没有方块 {}",
                layer.block
            );
        }
        preset.settings["layers"] = serde_json::to_value(&options.layers)?;
    }

    if let Some(biome) = &options.biome {
        ensure!(
            has_registry_entry(archive, BIOMES, biome),
            "此客户端没有生物群系 {biome}"
        );
        preset.settings["biome"] = Value::String(biome.clone());
    }
    if let Some(structures) = &options.structures {
        for id in structures {
            ensure!(
                has_registry_entry(archive, STRUCTURE_SETS, id),
                "此客户端没有结构集 {id}"
            );
        }
        preset.settings["structure_overrides"] = serde_json::to_value(structures)?;
    }
    if let Some(features) = options.features {
        preset.settings["features"] = features.into();
    }
    if let Some(lakes) = options.lakes {
        preset.settings["lakes"] = lakes.into();
    }
    Ok(preset.settings)
}

fn max_height(archive: &mut ZipArchive<impl Read + Seek>) -> Result<u32> {
    let dimension: Dimension = read_entry(archive, OVERWORLD_DIMENSION)?;
    ensure!(dimension.height > 0, "客户端的主世界高度无效");
    Ok(dimension.height)
}

fn read_preset(archive: &mut ZipArchive<impl Read + Seek>, id: &str) -> Result<PresetFile> {
    let name = vanilla_name(id).context("超平坦预设 ID 无效")?;
    let preset: PresetFile = read_entry(archive, &format!("{PRESET_PATH}{name}.json"))?;
    ensure!(
        preset.settings.is_object(),
        "超平坦预设 {id} 的生成设置无效"
    );
    Ok(preset)
}

fn vanilla_name(id: &str) -> Option<&str> {
    id.strip_prefix("minecraft:").filter(|name| {
        !name.is_empty()
            && name
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
    })
}

fn registry_names<'a, R: Read + Seek>(
    archive: &'a ZipArchive<R>,
    prefix: &str,
) -> BTreeSet<&'a str> {
    archive
        .file_names()
        .filter_map(|name| name.strip_prefix(prefix)?.strip_suffix(".json"))
        .collect()
}

fn has_registry_entry(archive: &ZipArchive<impl Read + Seek>, prefix: &str, id: &str) -> bool {
    vanilla_name(id).is_some_and(|name| {
        archive
            .index_for_name(&format!("{prefix}{name}.json"))
            .is_some()
    })
}

fn structure_name(id: &str) -> Option<&'static str> {
    Some(match id {
        "abandoned_camp" => "废弃营地",
        "ancient_cities" => "远古城市",
        "buried_treasures" => "埋藏的宝藏",
        "desert_pyramids" => "沙漠神殿",
        "end_cities" => "末地城",
        "igloos" => "雪屋",
        "jungle_temples" => "丛林神庙",
        "mineshafts" => "废弃矿井",
        "nether_complexes" => "下界要塞与堡垒遗迹",
        "nether_fossils" => "下界化石",
        "ocean_monuments" => "海底神殿",
        "ocean_ruins" => "海底废墟",
        "pillager_outposts" => "掠夺者前哨站",
        "ruined_portals" => "废弃传送门",
        "shipwrecks" => "沉船",
        "strongholds" => "要塞",
        "swamp_huts" => "沼泽小屋",
        "trail_ruins" => "古迹废墟",
        "trial_chambers" => "试炼密室",
        "villages" => "村庄",
        "woodland_mansions" => "林地府邸",
        _ => return None,
    })
}

fn embedded_language(archive: &mut ZipArchive<impl Read + Seek>) -> Result<Language> {
    const LANGUAGE_LIMIT: u64 = 8 * 1024 * 1024;
    let entry = archive.by_name(ENGLISH_LANGUAGE)?;
    ensure!(entry.size() <= LANGUAGE_LIMIT, "客户端语言文件过大");
    Ok(serde_json::from_reader(entry.take(LANGUAGE_LIMIT + 1))?)
}

fn preset_chinese_name(name: &str) -> Option<&'static str> {
    Some(match name {
        "classic_flat" => "经典平坦",
        "tunnelers_dream" => "挖掘工的梦想",
        "water_world" => "水世界",
        "overworld" => "主世界",
        "snowy_kingdom" => "雪之王国",
        "bottomless_pit" => "无底深渊",
        "desert" => "沙漠",
        "redstone_ready" => "红石俱备",
        "the_void" => "虚空",
        _ => return None,
    })
}
