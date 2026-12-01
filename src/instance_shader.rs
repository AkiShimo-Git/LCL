use std::{
    collections::BTreeMap,
    ffi::OsStr,
    fs::{self, File, OpenOptions},
    io::{self, BufReader, Read, Write},
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use anyhow::{Context, Result, ensure};
use zip::ZipArchive;

use crate::{
    game,
    startup::{is_redirected, open_unredirected},
};

const SETTINGS_LIMIT: usize = 256 * 1024;
const PROFILE_LIMIT: usize = 128;
const PROFILE_DEPTH: usize = 16;
const PROFILE_TOKEN_LIMIT: usize = 4096;
const SHADERPACKS: &str = "shaderpacks";
const PROFILE_PROPERTIES: &str = "shaders/shaders.properties";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ShaderSupport {
    pub(crate) iris: bool,
    pub(crate) oculus: bool,
    pub(crate) optifine: bool,
}

impl ShaderSupport {
    pub(crate) fn detect(game_dir: &Path, uses_optifine: bool) -> Self {
        let loaders = game::shader_loaders(game_dir, game_dir, "", false);
        let oculus = loaders.contains(&"oculus");
        Self {
            iris: !oculus && loaders.contains(&"iris"),
            oculus,
            optifine: uses_optifine || loaders.contains(&"optifine"),
        }
    }

    fn includes(self, engine: ShaderEngine) -> bool {
        match engine {
            ShaderEngine::Iris => self.iris,
            ShaderEngine::Oculus => self.oculus,
            ShaderEngine::OptiFine => self.optifine,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ShaderEngine {
    Iris,
    Oculus,
    OptiFine,
}

impl ShaderEngine {
    const ALL: [Self; 3] = [Self::Iris, Self::Oculus, Self::OptiFine];

    fn path(self, game_dir: &Path) -> PathBuf {
        match self {
            Self::Iris => game_dir.join("config").join("iris.properties"),
            Self::Oculus => game_dir.join("config").join("oculus.properties"),
            Self::OptiFine => game_dir.join("optionsshaders.txt"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ActiveShader {
    pub(crate) engine: ShaderEngine,
    pub(crate) pack: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ShaderProfile {
    pub(crate) name: String,
    options: BTreeMap<String, String>,
    pub(crate) has_program_directives: bool,
}

impl ShaderProfile {
    pub(crate) fn apply(&self, text: &str) -> Result<String> {
        ensure!(text.len() <= SETTINGS_LIMIT, "光影设置文件过大");
        let options: Vec<_> = self
            .options
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .collect();
        let updated = edit_properties(text, &options)?;
        ensure!(
            encode_file(&updated).len() <= SETTINGS_LIMIT,
            "光影设置文件过大"
        );
        Ok(updated)
    }
}

pub(crate) fn load_active(game_dir: &Path, support: ShaderSupport) -> Result<Option<ActiveShader>> {
    let game_dir = fs::canonicalize(game_dir).context("找不到实例的游戏目录")?;
    let Some(engine) = select_engine(&game_dir, support) else {
        return Ok(None);
    };
    let path = engine.path(&game_dir);
    let text = if config_directory(&game_dir, &path, false)? {
        read_file(&path)?
            .as_deref()
            .map(decode_file)
            .unwrap_or_default()
    } else {
        String::new()
    };
    let mut enabled = true;
    let mut pack = None;
    for (_, property) in properties(&text)? {
        if let Some((key, value)) = property {
            match key.as_str() {
                "enableShaders" if engine != ShaderEngine::OptiFine => enabled = value != "false",
                "shaderPack" => pack = Some(value),
                _ => {}
            }
        }
    }
    let pack = pack.filter(|pack| {
        enabled
            && !pack.is_empty()
            && if engine == ShaderEngine::OptiFine {
                pack != "OFF" && pack != "(internal)" && pack != "INTERNAL"
            } else {
                pack != "(internal)"
            }
    });
    Ok(Some(ActiveShader { engine, pack }))
}

pub(crate) fn set_active(
    game_dir: &Path,
    support: ShaderSupport,
    pack: Option<&OsStr>,
) -> Result<()> {
    let game_dir = fs::canonicalize(game_dir).context("找不到实例的游戏目录")?;
    let _lock = lock_settings(&game_dir)?;
    let engine = select_engine(&game_dir, support).context("此实例未找到支持的光影加载器")?;
    let pack = pack
        .map(|name| {
            pack_path(&game_dir, name)?;
            name.to_str()
                .context("光影包文件名包含无法写入游戏配置的字符")
        })
        .transpose()?;
    write_active(&game_dir, engine, pack)
}

pub(crate) fn publish_disabled(source: &Path, destination: &Path) -> Result<()> {
    let game_dir = destination
        .parent()
        .and_then(Path::parent)
        .context("找不到实例的游戏目录")?;
    let game_dir = fs::canonicalize(game_dir).context("找不到实例的游戏目录")?;
    let _lock = lock_settings(&game_dir)?;
    match fs::symlink_metadata(destination) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
        Ok(_) => return Err(io::Error::from(io::ErrorKind::AlreadyExists).into()),
    }
    let name = destination.file_name().and_then(OsStr::to_str);
    if let Some(active) = load_active(&game_dir, ShaderSupport::detect(&game_dir, false))?
        && name.is_some()
        && active.pack.as_deref() == name
    {
        write_active(&game_dir, active.engine, None)?;
    }
    Ok(game::publish_new_file(source, destination)?)
}

fn write_active(game_dir: &Path, engine: ShaderEngine, pack: Option<&str>) -> Result<()> {
    let path = engine.path(game_dir);
    config_directory(game_dir, &path, true)?;
    let original = read_file(&path)?;
    let text = original.as_deref().map(decode_file).unwrap_or_default();
    let edits = match (engine, pack) {
        (ShaderEngine::OptiFine, name) => vec![("shaderPack", name.unwrap_or("OFF"))],
        (_, Some(name)) => vec![("shaderPack", name), ("enableShaders", "true")],
        (_, None) => vec![("enableShaders", "false")],
    };
    let updated = edit_properties(&text, &edits)?;
    atomic_write(&path, original.as_deref(), &encode_file(&updated))
}

pub(crate) fn read_settings(game_dir: &Path, pack: &OsStr) -> Result<String> {
    let game_dir = fs::canonicalize(game_dir).context("找不到实例的游戏目录")?;
    let path = settings_path(&game_dir, pack)?;
    Ok(read_file(&path)?
        .as_deref()
        .map(decode_file)
        .unwrap_or_default())
}

pub(crate) fn write_settings(game_dir: &Path, pack: &OsStr, text: &str) -> Result<()> {
    let game_dir = fs::canonicalize(game_dir).context("找不到实例的游戏目录")?;
    let _lock = lock_settings(&game_dir)?;
    let path = settings_path(&game_dir, pack)?;
    ensure!(text.len() <= SETTINGS_LIMIT, "光影设置文件过大");
    properties(text).context("光影设置格式无效")?;
    let original = read_file(&path)?;
    atomic_write(&path, original.as_deref(), &encode_file(text))
}

pub(crate) fn read_profiles(game_dir: &Path, pack: &OsStr) -> Result<Vec<ShaderProfile>> {
    let game_dir = fs::canonicalize(game_dir).context("找不到实例的游戏目录")?;
    let path = pack_path(&game_dir, pack)?;
    let bytes = if path.is_dir() {
        read_file(&path.join(PROFILE_PROPERTIES))?
    } else {
        archive_profiles(&path)?
    };
    let Some(bytes) = bytes else {
        return Ok(Vec::new());
    };
    let text = decode_file(&bytes);
    let mut sources = BTreeMap::new();
    let mut order = Vec::new();
    for (_, property) in properties(&text)? {
        let Some((key, value)) = property else {
            continue;
        };
        let Some(name) = key
            .strip_prefix("profile.")
            .filter(|name| valid_profile_name(name))
        else {
            continue;
        };
        if !sources.contains_key(name) {
            order.push(name.to_owned());
            ensure!(order.len() <= PROFILE_LIMIT, "光影预设数量过多");
        }
        sources.insert(name.to_owned(), value);
    }
    Ok(order
        .into_iter()
        .filter_map(|name| {
            let mut profile = ShaderProfile {
                name: name.clone(),
                options: BTreeMap::new(),
                has_program_directives: false,
            };
            let mut budget = PROFILE_TOKEN_LIMIT;
            expand_profile(&name, &sources, &mut Vec::new(), &mut budget, &mut profile)?;
            (!profile.options.is_empty()).then_some(profile)
        })
        .collect())
}

fn archive_profiles(pack: &Path) -> Result<Option<Vec<u8>>> {
    let file = open_unredirected(OpenOptions::new().read(true), pack)?;
    let mut archive = ZipArchive::new(BufReader::new(file)).context("无法读取光影包")?;
    let property_path = archive
        .file_names()
        .find(|name| *name == PROFILE_PROPERTIES)
        .or_else(|| {
            archive.file_names().find(|name| {
                name.split_once('/').is_some_and(|(folder, tail)| {
                    !folder.is_empty()
                        && !matches!(folder, "." | "..")
                        && tail == PROFILE_PROPERTIES
                })
            })
        })
        .map(str::to_owned);
    let Some(path) = property_path else {
        return Ok(None);
    };
    let entry = archive.by_name(&path)?;
    ensure!(entry.is_file(), "光影预设文件无效");
    ensure!(
        entry.size() <= SETTINGS_LIMIT as u64 && entry.compressed_size() <= SETTINGS_LIMIT as u64,
        "光影预设文件过大"
    );
    read_limited(entry).map(Some)
}

fn expand_profile(
    name: &str,
    sources: &BTreeMap<String, String>,
    parents: &mut Vec<String>,
    budget: &mut usize,
    profile: &mut ShaderProfile,
) -> Option<()> {
    if parents.len() >= PROFILE_DEPTH || parents.iter().any(|parent| parent == name) {
        return None;
    }
    let value = sources.get(name)?;
    parents.push(name.to_owned());
    for token in value.split_ascii_whitespace() {
        *budget = budget.checked_sub(1)?;
        if let Some(dependency) = token.strip_prefix("profile.") {
            expand_profile(dependency, sources, parents, budget, profile)?;
        } else if token.starts_with("!program.") {
            profile.has_program_directives = true;
        } else {
            let (key, value) = if let Some(key) = token.strip_prefix('!') {
                (key, "false")
            } else {
                token.split_once(['=', ':']).unwrap_or((token, "true"))
            };
            if !key.is_empty() && !key.starts_with("program.") {
                profile.options.insert(key.to_owned(), value.to_owned());
            }
        }
    }
    parents.pop();
    Some(())
}

fn valid_profile_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && !name
            .chars()
            .any(|character| character.is_control() || character.is_whitespace())
}

fn select_engine(game_dir: &Path, support: ShaderSupport) -> Option<ShaderEngine> {
    let configured = |engine: ShaderEngine| {
        let path = engine.path(game_dir);
        config_directory(game_dir, &path, false).is_ok_and(|present| present)
            && fs::symlink_metadata(path)
                .is_ok_and(|metadata| metadata.is_file() && !is_redirected(&metadata))
    };
    ShaderEngine::ALL
        .into_iter()
        .find(|engine| support.includes(*engine) && configured(*engine))
        .or_else(|| {
            ShaderEngine::ALL
                .into_iter()
                .find(|engine| support.includes(*engine))
        })
        .or_else(|| {
            ShaderEngine::ALL
                .into_iter()
                .find(|engine| configured(*engine))
        })
}

fn config_directory(game_dir: &Path, path: &Path, create: bool) -> Result<bool> {
    if path.parent() == Some(game_dir) {
        return Ok(true);
    }
    check_directory(&game_dir.join("config"), create)
}

fn check_directory(path: &Path, create: bool) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            ensure!(
                metadata.is_dir() && !is_redirected(&metadata),
                "目录无效：{}",
                path.display()
            );
            Ok(true)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            if !create {
                return Ok(false);
            }
            match fs::create_dir(path) {
                Ok(()) => Ok(true),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    check_directory(path, false)
                }
                Err(error) => Err(error.into()),
            }
        }
        Err(error) => Err(error.into()),
    }
}

fn pack_path(game_dir: &Path, pack: &OsStr) -> Result<PathBuf> {
    let mut parts = Path::new(pack).components();
    ensure!(
        matches!(parts.next(), Some(Component::Normal(name)) if name == pack)
            && parts.next().is_none(),
        "无效的光影包名称"
    );
    let directory = game_dir.join(SHADERPACKS);
    ensure!(check_directory(&directory, false)?, "找不到光影包文件夹");
    let path = directory.join(pack);
    let metadata = fs::symlink_metadata(&path).context("找不到光影包")?;
    ensure!(!is_redirected(&metadata), "光影包路径已重定向");
    let valid = if metadata.is_dir() {
        check_directory(&path.join("shaders"), false)?
    } else {
        metadata.is_file()
            && path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
    };
    ensure!(valid, "无效的光影包");
    Ok(path)
}

fn settings_path(game_dir: &Path, pack: &OsStr) -> Result<PathBuf> {
    let path = pack_path(game_dir, pack)?;
    let mut name = pack.to_owned();
    name.push(".txt");
    Ok(path.with_file_name(name))
}

fn read_file(path: &Path) -> Result<Option<Vec<u8>>> {
    let file = match open_unredirected(OpenOptions::new().read(true), path) {
        Ok(file) => file,
        Err(error)
            if error
                .downcast_ref::<io::Error>()
                .is_some_and(|error| error.kind() == io::ErrorKind::NotFound) =>
        {
            return Ok(None);
        }
        Err(error) => return Err(error),
    };
    read_limited(file).map(Some)
}

fn read_limited(reader: impl Read) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader
        .take(SETTINGS_LIMIT as u64 + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= SETTINGS_LIMIT, "光影设置文件过大");
    Ok(bytes)
}

fn lock_settings(game_dir: &Path) -> Result<File> {
    let lock = open_unredirected(
        OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false),
        &game_dir.join(".lcl-shaders.lock"),
    )?;
    lock.try_lock().context("另一个启动器正在修改光影设置")?;
    Ok(lock)
}

fn atomic_write(path: &Path, original: Option<&[u8]>, updated: &[u8]) -> Result<()> {
    ensure!(updated.len() <= SETTINGS_LIMIT, "光影设置文件过大");
    if updated == original.unwrap_or_default() {
        return Ok(());
    }
    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
    let id = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
    let temp = path.with_file_name(format!(".lcl-shaders-{}-{id}.tmp", std::process::id()));
    let mut file = File::create_new(&temp)?;
    let temporary = TemporaryFile(temp);
    file.write_all(updated)?;
    file.sync_all()?;
    drop(file);

    ensure!(
        read_file(path)?.as_deref() == original,
        "光影设置已被其他程序修改，请重新打开后再保存"
    );
    if original.is_some() {
        fs::rename(&temporary.0, path)?;
    } else {
        game::publish_new_file(&temporary.0, path)?;
    }
    Ok(())
}

struct TemporaryFile(PathBuf);

impl Drop for TemporaryFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn decode_file(bytes: &[u8]) -> String {
    bytes.iter().copied().map(char::from).collect()
}

fn encode_file(text: &str) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(text.len());
    let mut utf16 = [0; 2];
    for character in text.chars() {
        if let Ok(byte) = u8::try_from(character as u32) {
            bytes.push(byte);
        } else {
            for unit in character.encode_utf16(&mut utf16) {
                bytes.extend_from_slice(format!("\\u{unit:04X}").as_bytes());
            }
        }
    }
    bytes
}

type PropertyLine<'a> = (&'a str, Option<(String, String)>);

fn properties(text: &str) -> Result<Vec<PropertyLine<'_>>> {
    let mut lines = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        let start = rest;
        let (line, end) = natural_line(rest);
        rest = end;
        let line = line.trim_start_matches(property_space);
        if line.is_empty() || line.starts_with(['#', '!']) {
            lines.push((&start[..start.len() - rest.len()], None));
            continue;
        }
        let mut logical = line.to_owned();
        while trailing_escape(&logical) {
            logical.pop();
            let (next, end) = natural_line(rest);
            rest = end;
            logical.push_str(next.trim_start_matches(property_space));
            if next.is_empty() && rest.is_empty() {
                break;
            }
        }
        lines.push((
            &start[..start.len() - rest.len()],
            Some(parse_property(&logical)?),
        ));
    }
    Ok(lines)
}

fn natural_line(text: &str) -> (&str, &str) {
    let Some(end) = text.find(['\r', '\n']) else {
        return (text, "");
    };
    let ending = if text[end..].starts_with("\r\n") {
        2
    } else {
        1
    };
    (&text[..end], &text[end + ending..])
}

fn property_space(character: char) -> bool {
    matches!(character, ' ' | '\t' | '\u{c}')
}

fn trailing_escape(text: &str) -> bool {
    text.bytes().rev().take_while(|byte| *byte == b'\\').count() % 2 == 1
}

fn parse_property(line: &str) -> Result<(String, String)> {
    let mut separator = line.len();
    let mut escaping = false;
    for (offset, character) in line.char_indices() {
        if !escaping && (matches!(character, '=' | ':') || property_space(character)) {
            separator = offset;
            break;
        }
        escaping = !escaping && character == '\\';
    }
    let rest = line[separator..].trim_start_matches(property_space);
    let value = rest
        .strip_prefix(['=', ':'])
        .unwrap_or(rest)
        .trim_start_matches(property_space);
    Ok((unescape(&line[..separator])?, unescape(value)?))
}

fn unescape(text: &str) -> Result<String> {
    let mut units = Vec::new();
    let mut characters = text.chars();
    while let Some(character) = characters.next() {
        let character = if character == '\\' {
            match characters.next() {
                Some('u') => {
                    let mut unit = 0;
                    for _ in 0..4 {
                        let digit = characters.next().and_then(|digit| digit.to_digit(16));
                        unit = (unit << 4)
                            | digit.context("无效的 Java Properties Unicode 转义")? as u16;
                    }
                    units.push(unit);
                    continue;
                }
                Some('t') => '\t',
                Some('r') => '\r',
                Some('n') => '\n',
                Some('f') => '\u{c}',
                Some(character) => character,
                None => break,
            }
        } else {
            character
        };
        units.extend_from_slice(character.encode_utf16(&mut [0; 2]));
    }
    Ok(String::from_utf16_lossy(&units))
}

fn edit_properties(text: &str, edits: &[(&str, &str)]) -> Result<String> {
    let lines = properties(text)?;
    let ending = if text.contains("\r\n") {
        "\r\n"
    } else if text.contains('\r') && !text.contains('\n') {
        "\r"
    } else {
        "\n"
    };
    let mut result = String::with_capacity(text.len());
    let mut edited = vec![false; edits.len()];
    for (raw, property) in lines {
        let index = property.and_then(|(key, _)| edits.iter().position(|(name, _)| *name == key));
        if let Some(index) = index {
            if !edited[index] {
                append_property(&mut result, edits[index], ending);
                edited[index] = true;
            }
        } else {
            result.push_str(raw);
        }
    }
    if edited.iter().all(|done| *done) {
        return Ok(result);
    }
    if !result.is_empty() {
        if !result.ends_with(['\r', '\n']) {
            result.push_str(ending);
        }
        let last_line = result
            .strip_suffix(ending)
            .unwrap_or(&result)
            .rsplit(['\r', '\n'])
            .next()
            .unwrap_or_default();
        if trailing_escape(last_line) {
            result.push_str(ending);
        }
    }
    for (edit, edited) in edits.iter().zip(edited) {
        if !edited {
            append_property(&mut result, *edit, ending);
        }
    }
    Ok(result)
}

fn append_property(output: &mut String, (key, value): (&str, &str), ending: &str) {
    escape_property(output, key, true);
    output.push('=');
    escape_property(output, value, false);
    output.push_str(ending);
}

fn escape_property(output: &mut String, text: &str, key: bool) {
    for (index, character) in text.chars().enumerate() {
        match character {
            '\t' => output.push_str("\\t"),
            '\r' => output.push_str("\\r"),
            '\n' => output.push_str("\\n"),
            '\u{c}' => output.push_str("\\f"),
            ' ' if key || index == 0 => output.push_str("\\ "),
            '\\' | '=' | ':' | '#' | '!' => {
                output.push('\\');
                output.push(character);
            }
            _ => output.push(character),
        }
    }
}
