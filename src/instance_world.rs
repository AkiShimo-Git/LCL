use std::{
    fs::{self, OpenOptions},
    hash::{BuildHasher, RandomState},
    io::{ErrorKind, Read, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail, ensure};
use flate2::{Compression, write::GzEncoder};
use serde::Deserialize;
use serde_json::{Value, json};
use zip::ZipArchive;

use crate::startup::{ensure_data_dir, open_unredirected};

mod flat;

pub(crate) use flat::{
    FlatBlock, FlatChoice, FlatLayer, FlatPreset, FlatWorldOptions, cached_block_icons,
    load_block_icon, load_flat_catalog, localize_flat_choices,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum GameMode {
    Survival,
    Hardcore,
    Creative,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Difficulty {
    Peaceful,
    Easy,
    Normal,
    Hard,
}

impl Difficulty {
    fn name(self) -> &'static str {
        match self {
            Self::Peaceful => "peaceful",
            Self::Easy => "easy",
            Self::Normal => "normal",
            Self::Hard => "hard",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum WorldPreset {
    Normal,
    Flat,
    LargeBiomes,
    Amplified,
}

impl WorldPreset {
    fn file(self) -> &'static str {
        match self {
            Self::Normal => "data/minecraft/worldgen/world_preset/normal.json",
            Self::Flat => "data/minecraft/worldgen/world_preset/flat.json",
            Self::LargeBiomes => "data/minecraft/worldgen/world_preset/large_biomes.json",
            Self::Amplified => "data/minecraft/worldgen/world_preset/amplified.json",
        }
    }
}

#[derive(Clone)]
pub(crate) struct WorldOptions {
    pub(crate) name: String,
    pub(crate) seed: String,
    pub(crate) game_mode: GameMode,
    pub(crate) difficulty: Difficulty,
    pub(crate) commands: bool,
    pub(crate) preset: WorldPreset,
    pub(crate) flat: Option<FlatWorldOptions>,
    pub(crate) structures: bool,
    pub(crate) bonus_chest: bool,
}

#[derive(Deserialize)]
struct ClientVersion {
    name: String,
    world_version: i32,
    series_id: String,
    stable: bool,
}

#[derive(Deserialize)]
struct Preset {
    dimensions: Value,
}

pub(crate) fn create_world(
    game_dir: &Path,
    client_jar: &Path,
    options: &WorldOptions,
) -> Result<PathBuf> {
    let name = options.name.trim();
    ensure!(
        !name.is_empty() && name.chars().count() <= 80,
        "世界名称需要 1 到 80 个字符"
    );
    let file = open_unredirected(OpenOptions::new().read(true), client_jar)?;
    let mut archive = ZipArchive::new(file).context("无法打开 Minecraft 客户端")?;
    let version: ClientVersion = read_entry(&mut archive, "version.json")?;
    ensure!(
        version.world_version >= 3218,
        "快速创建需要 Minecraft 1.19.3 或更新版本"
    );
    let mut preset: Preset = read_entry(&mut archive, options.preset.file())?;
    ensure!(preset.dimensions.is_object(), "客户端的世界预设格式无效");
    if let (WorldPreset::Flat, Some(options)) = (options.preset, &options.flat) {
        let settings = preset
            .dimensions
            .pointer_mut("/minecraft:overworld/generator/settings")
            .context("客户端的超平坦世界预设缺少生成设置")?;
        *settings = flat::generator_settings(&mut archive, options)?;
    }

    let millis = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as i64;
    let hardcore = options.game_mode == GameMode::Hardcore;
    let difficulty = if hardcore {
        Difficulty::Hard
    } else {
        options.difficulty
    };
    let mut world_gen = json!({
        "seed": encode_seed(&options.seed),
        "bonus_chest": options.bonus_chest && !hardcore,
        "dimensions": preset.dimensions,
    });
    let mut level = json!({
        "DataVersion": version.world_version,
        "Version": {
            "Id": version.world_version,
            "Name": version.name,
            "Series": version.series_id,
            "Snapshot": !version.stable
        },
        "version": 19133,
        "LevelName": name,
        "LastPlayed": millis,
        "Time": 0,
        "GameType": i32::from(options.game_mode == GameMode::Creative),
        "hardcore": hardcore,
        "allowCommands": options.commands && !hardcore,
        "initialized": false,
        "enabled_features": ["minecraft:vanilla"],
        "DataPacks": { "Enabled": ["vanilla"], "Disabled": [] }
    });

    // 26.1 Snapshot 6 moved world generation and difficulty to the new layout.
    let modern = version.world_version >= 4774;
    if modern {
        level["difficulty_settings"] = json!({
            "difficulty": difficulty.name(),
            "hardcore": hardcore,
            "locked": hardcore
        });
        level.as_object_mut().unwrap().remove("hardcore");
        if version.world_version >= 5023 {
            level["version_history"] = json!([version.world_version]);
        }
        world_gen["generate_structures"] = options.structures.into();
    } else {
        level["Difficulty"] = i32::from(difficulty as u8).into();
        level["DifficultyLocked"] = hardcore.into();
        world_gen["generate_features"] = options.structures.into();
        level["WorldGenSettings"] = world_gen.clone();
    }
    let level = compressed_nbt(&json!({ "Data": level }))?;
    let world_gen = modern
        .then(|| {
            compressed_nbt(&json!({
                "DataVersion": version.world_version,
                "data": world_gen
            }))
        })
        .transpose()?;

    let game_dir = fs::canonicalize(game_dir).context("找不到实例目录")?;
    let saves = game_dir.join("saves");
    ensure_data_dir(&saves)?;
    let folder = reserve_world(&saves, name)?;
    let result = (|| -> Result<()> {
        if let Some(world_gen) = world_gen {
            let data = folder.join("data");
            fs::create_dir(&data)?;
            let minecraft = data.join("minecraft");
            fs::create_dir(&minecraft)?;
            write_new(&minecraft.join("world_gen_settings.dat"), &world_gen)?;
        }
        write_new(&folder.join("level.dat"), &level)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(folder.join("level.dat"));
        let _ = fs::remove_file(folder.join("data/minecraft/world_gen_settings.dat"));
        let _ = fs::remove_dir(folder.join("data/minecraft"));
        let _ = fs::remove_dir(folder.join("data"));
        let _ = fs::remove_dir(&folder);
    }
    result.with_context(|| format!("写入世界「{name}」"))?;
    Ok(folder)
}

fn read_entry<T: serde::de::DeserializeOwned>(
    archive: &mut ZipArchive<impl Read + std::io::Seek>,
    name: &str,
) -> Result<T> {
    const ENTRY_LIMIT: u64 = 128 * 1024;
    let entry = archive
        .by_name(name)
        .with_context(|| format!("客户端缺少 {name}"))?;
    ensure!(entry.size() <= ENTRY_LIMIT, "客户端的世界预设过大");
    serde_json::from_reader(entry.take(ENTRY_LIMIT + 1)).with_context(|| format!("读取 {name}"))
}

fn encode_seed(text: &str) -> i64 {
    let text = text.trim();
    if text.is_empty() {
        return RandomState::new().hash_one(SystemTime::now()) as i64;
    }
    text.parse().unwrap_or_else(|_| {
        i64::from(text.encode_utf16().fold(0_i32, |hash, character| {
            hash.wrapping_mul(31).wrapping_add(i32::from(character))
        }))
    })
}

fn reserve_world(saves: &Path, name: &str) -> Result<PathBuf> {
    let mut stem: String = name
        .chars()
        .map(|chr| {
            if chr.is_control() || "<>:\"/\\|?*.".contains(chr) {
                '_'
            } else {
                chr
            }
        })
        .collect();
    let uppercase = stem.to_ascii_uppercase();
    if matches!(uppercase.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ["COM", "LPT"].into_iter().any(|prefix| {
            uppercase.strip_prefix(prefix).is_some_and(|number| {
                matches!(
                    number,
                    "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
        })
    {
        stem.insert(0, '_');
    }
    for attempt in 0..1000 {
        let path = if attempt == 0 {
            saves.join(&stem)
        } else {
            saves.join(format!("{stem}-{attempt}"))
        };
        match fs::create_dir(&path) {
            Ok(()) => return Ok(path),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(error).with_context(|| format!("创建存档目录 {}", path.display()));
            }
        }
    }
    bail!("同名存档过多，请修改世界名称")
}

fn write_new(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

fn compressed_nbt(value: &Value) -> Result<Vec<u8>> {
    let mut bytes = vec![10, 0, 0];
    nbt_payload(&mut bytes, "", value)?;
    let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
    encoder.write_all(&bytes)?;
    Ok(encoder.finish()?)
}

fn nbt_tag(key: &str, value: &Value) -> Result<u8> {
    Ok(match value {
        Value::Bool(_) => 1,
        Value::Number(_) if key == "Difficulty" => 1,
        Value::Number(_) if matches!(key, "seed" | "LastPlayed" | "Time") => 4,
        Value::Number(number) if number.is_i64() => 3,
        Value::Number(_) => 6,
        Value::String(_) => 8,
        Value::Array(_) => 9,
        Value::Object(_) => 10,
        Value::Null => bail!("世界预设包含无效字段 {key}"),
    })
}

fn nbt_payload(bytes: &mut Vec<u8>, key: &str, value: &Value) -> Result<()> {
    match value {
        Value::Bool(value) => bytes.push(u8::from(*value)),
        Value::Number(number) => match nbt_tag(key, value)? {
            1 => bytes.push(u8::try_from(number.as_u64().context("无效的字节数值")?)?),
            3 => bytes.extend(i32::try_from(number.as_i64().context("无效的整数")?)?.to_be_bytes()),
            4 => bytes.extend(
                number
                    .as_i64()
                    .context("无效的世界种子或时间")?
                    .to_be_bytes(),
            ),
            _ => bytes.extend(number.as_f64().context("无效的浮点数")?.to_be_bytes()),
        },
        Value::String(value) => nbt_string(bytes, value)?,
        Value::Array(values) => {
            let tag = values
                .first()
                .map(|value| nbt_tag("", value))
                .transpose()?
                .unwrap_or(0);
            bytes.push(tag);
            bytes.extend(i32::try_from(values.len())?.to_be_bytes());
            for value in values {
                ensure!(nbt_tag("", value)? == tag, "世界预设的列表包含不同类型");
                nbt_payload(bytes, "", value)?;
            }
        }
        Value::Object(properties) => {
            for (key, value) in properties {
                bytes.push(nbt_tag(key, value)?);
                nbt_string(bytes, key)?;
                nbt_payload(bytes, key, value)?;
            }
            bytes.push(0);
        }
        Value::Null => bail!("世界预设包含无效字段 {key}"),
    }
    Ok(())
}

fn nbt_string(bytes: &mut Vec<u8>, text: &str) -> Result<()> {
    // Java DataOutput writes modified UTF-8, including separate UTF-16 surrogates.
    let length_index = bytes.len();
    bytes.extend([0, 0]);
    for unit in text.encode_utf16() {
        match unit {
            1..=0x7f => bytes.push(unit as u8),
            0..=0x7ff => bytes.extend([(0xc0 | unit >> 6) as u8, (0x80 | unit & 0x3f) as u8]),
            _ => bytes.extend([
                (0xe0 | unit >> 12) as u8,
                (0x80 | (unit >> 6) & 0x3f) as u8,
                (0x80 | unit & 0x3f) as u8,
            ]),
        }
    }
    let length = u16::try_from(bytes.len() - length_index - 2)?;
    bytes[length_index..length_index + 2].copy_from_slice(&length.to_be_bytes());
    Ok(())
}
