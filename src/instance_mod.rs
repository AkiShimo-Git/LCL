use crate::startup::{is_redirected, open_unredirected};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::Value;
use std::{
    fs::{self, OpenOptions},
    io::{BufReader, Cursor, Read, Seek},
    path::Path,
};
use zip::ZipArchive;

const ARCHIVE_LIMIT: u64 = 128 * 1024 * 1024;
const METADATA_LIMIT: u64 = 256 * 1024;
const ICON_LIMIT: u64 = 1024 * 1024;
const ICON_INPUT_EDGE_LIMIT: u32 = 1024;
const ICON_EDGE: u32 = 128;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ModMetadata {
    pub(crate) name: Option<String>,
    pub(crate) icon: Option<String>,
    pub(crate) version: Option<String>,
}

#[derive(Default)]
struct Descriptor {
    name: Option<String>,
    id: Option<String>,
    icons: Vec<String>,
    version: Option<String>,
}

pub(crate) fn read_metadata(path: &Path) -> Option<ModMetadata> {
    let extension = path.extension()?;
    let disabled = ["disabled", "old"]
        .iter()
        .any(|suffix| extension.eq_ignore_ascii_case(suffix));
    let extension = if disabled {
        Path::new(path.file_stem()?).extension()
    } else {
        Some(extension)
    };
    if extension.is_some_and(|extension| {
        !["jar", "litemod", "zip"]
            .iter()
            .any(|supported| extension.eq_ignore_ascii_case(supported))
    }) {
        return None;
    }
    let file = open_unredirected(OpenOptions::new().read(true), path).ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.len() > ARCHIVE_LIMIT {
        return None;
    }
    let mut archive = ZipArchive::new(BufReader::new(file)).ok()?;
    archive_metadata(&mut archive)
}

pub(crate) fn read_pack_metadata(path: &Path) -> Option<ModMetadata> {
    let metadata = fs::symlink_metadata(path).ok()?;
    if is_redirected(&metadata) {
        return None;
    }
    if metadata.is_dir() {
        return pack_metadata(|name, limit| read_pack_file(&path.join(name), limit));
    }
    if !metadata.is_file()
        || !path.extension()?.eq_ignore_ascii_case("zip")
        || metadata.len() > ARCHIVE_LIMIT
    {
        return None;
    }
    let file = open_unredirected(OpenOptions::new().read(true), path).ok()?;
    if file.metadata().ok()?.len() > ARCHIVE_LIMIT {
        return None;
    }
    let mut archive = ZipArchive::new(BufReader::new(file)).ok()?;
    pack_metadata(|name, limit| read_entry(&mut archive, name, limit))
}

fn pack_metadata(mut read: impl FnMut(&str, u64) -> Option<Vec<u8>>) -> Option<ModMetadata> {
    let metadata: Option<Value> = read("pack.mcmeta", METADATA_LIMIT).and_then(|bytes| {
        let text = std::str::from_utf8(&bytes).ok()?;
        serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()
    });
    let name = metadata.as_ref().and_then(|value| {
        label(value["pack"]["name"].as_str()).or_else(|| label(value["name"].as_str()))
    });
    let version = metadata.as_ref().and_then(|value| {
        version_label(value["pack"]["version"].as_str())
            .or_else(|| version_label(value["version"].as_str()))
    });
    let icon = read("pack.png", ICON_LIMIT).and_then(|bytes| icon_data_url(&bytes));
    (name.is_some() || icon.is_some() || version.is_some()).then_some(ModMetadata {
        name,
        icon,
        version,
    })
}

fn read_pack_file(path: &Path, limit: u64) -> Option<Vec<u8>> {
    let file = open_unredirected(OpenOptions::new().read(true), path).ok()?;
    let size = file.metadata().ok()?.len();
    read_limited(file, size, limit)
}

fn archive_metadata(archive: &mut ZipArchive<impl Read + Seek>) -> Option<ModMetadata> {
    let mut metadata = ModMetadata::default();
    let mut fallback_id = None;
    let descriptors = [
        ("fabric.mod.json", fabric as fn(&str) -> Option<Descriptor>),
        ("quilt.mod.json", quilt),
        ("META-INF/neoforge.mods.toml", forge),
        ("META-INF/mods.toml", forge),
        ("mcmod.info", legacy_forge),
    ];
    for (path, parse) in descriptors {
        let Some(bytes) = read_entry(archive, path, METADATA_LIMIT) else {
            continue;
        };
        let Some(descriptor) = std::str::from_utf8(&bytes)
            .ok()
            .and_then(|text| parse(text.trim_start_matches('\u{feff}')))
        else {
            continue;
        };
        metadata.name = metadata.name.or(descriptor.name);
        fallback_id = fallback_id.or(descriptor.id);
        if metadata.version.is_none() {
            metadata.version = match descriptor.version.as_deref() {
                Some("${file.jarVersion}") => {
                    read_entry(archive, "META-INF/MANIFEST.MF", METADATA_LIMIT)
                        .and_then(|bytes| manifest_version(&bytes))
                }
                version => version_label(version),
            };
        }
        if metadata.icon.is_none() {
            metadata.icon = descriptor.icons.iter().take(4).find_map(|path| {
                let path = icon_path(path)?;
                let bytes = read_entry(archive, path, ICON_LIMIT)?;
                icon_data_url(&bytes)
            });
        }
        if metadata.name.is_some() && metadata.icon.is_some() && metadata.version.is_some() {
            break;
        }
    }
    metadata.name = metadata.name.or(fallback_id);
    (metadata.name.is_some() || metadata.icon.is_some() || metadata.version.is_some())
        .then_some(metadata)
}

fn manifest_version(bytes: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(bytes).ok()?;
    let mut value: Option<String> = None;
    for line in text.lines().take_while(|line| !line.is_empty()) {
        if let Some(version) = value.as_mut() {
            if let Some(continuation) = line.strip_prefix(' ') {
                version.push_str(continuation);
            } else {
                break;
            }
        } else if let Some((key, rest)) = line.split_once(": ")
            && key.eq_ignore_ascii_case("Implementation-Version")
        {
            value = Some(rest.to_owned());
        }
    }
    version_label(value.as_deref())
}

fn read_entry(
    archive: &mut ZipArchive<impl Read + Seek>,
    path: &str,
    limit: u64,
) -> Option<Vec<u8>> {
    let entry = archive.by_name(path).ok()?;
    if !entry.is_file() || entry.compressed_size() > limit {
        return None;
    }
    let size = entry.size();
    read_limited(entry, size, limit)
}

fn read_limited(reader: impl Read, size: u64, limit: u64) -> Option<Vec<u8>> {
    if size > limit {
        return None;
    }
    let mut bytes = Vec::with_capacity(size as usize);
    reader.take(limit + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= limit).then_some(bytes)
}

fn fabric(text: &str) -> Option<Descriptor> {
    let value: Value = serde_json::from_str(text).ok()?;
    Some(Descriptor {
        name: label(value["name"].as_str()),
        id: label(value["id"].as_str()),
        icons: json_icons(&value["icon"]),
        version: label(value["version"].as_str()),
    })
}

fn quilt(text: &str) -> Option<Descriptor> {
    let value: Value = serde_json::from_str(text).ok()?;
    let loader = value.get("quilt_loader")?;
    let metadata = &loader["metadata"];
    Some(Descriptor {
        name: label(metadata["name"].as_str()),
        id: label(loader["id"].as_str()),
        icons: json_icons(&metadata["icon"]),
        version: label(loader["version"].as_str()),
    })
}

fn forge(text: &str) -> Option<Descriptor> {
    let value: toml::Value = toml::from_str(text).ok()?;
    let descriptor = value.get("mods")?.as_array()?.iter().find_map(|entry| {
        let name = label(entry.get("displayName").and_then(toml::Value::as_str));
        let id = label(entry.get("modId").and_then(toml::Value::as_str));
        (name.is_some() || id.is_some()).then(|| Descriptor {
            name,
            id,
            icons: entry
                .get("logoFile")
                .or_else(|| value.get("logoFile"))
                .and_then(toml::Value::as_str)
                .into_iter()
                .map(str::to_owned)
                .collect(),
            version: label(entry.get("version").and_then(toml::Value::as_str)),
        })
    })?;
    Some(descriptor)
}

fn legacy_forge(text: &str) -> Option<Descriptor> {
    let value: Value = serde_json::from_str(text).ok()?;
    let records = value.as_array().or_else(|| value["modList"].as_array());
    let mut entries = records
        .map(Vec::as_slice)
        .unwrap_or_else(|| std::slice::from_ref(&value))
        .iter();
    entries.find_map(|entry| {
        let name = label(entry["name"].as_str());
        let id = label(entry["modid"].as_str().or_else(|| entry["modId"].as_str()));
        (name.is_some() || id.is_some()).then(|| Descriptor {
            name,
            id,
            icons: json_icons(&entry["logoFile"]),
            version: label(entry["version"].as_str()),
        })
    })
}

fn label(value: Option<&str>) -> Option<String> {
    let value = value?.trim();
    (!value.is_empty() && value.len() <= 512 && !value.chars().any(char::is_control))
        .then(|| value.to_owned())
}

pub(crate) fn version_label(value: Option<&str>) -> Option<String> {
    label(value).filter(|value| !value.contains("${") && !value.contains("@VERSION@"))
}

fn json_icons(value: &Value) -> Vec<String> {
    if let Some(path) = value.as_str() {
        return vec![path.to_owned()];
    }
    let Some(paths) = value.as_object() else {
        return Vec::new();
    };
    let mut paths = paths
        .iter()
        .filter_map(|(size, path)| Some((size.parse::<u32>().ok()?, path.as_str()?)))
        .collect::<Vec<_>>();
    paths.sort_by_key(|(size, _)| (*size < ICON_EDGE, size.abs_diff(ICON_EDGE)));
    paths.into_iter().map(|(_, path)| path.to_owned()).collect()
}

fn icon_path(path: &str) -> Option<&str> {
    let path = path.trim().trim_start_matches('/').trim_start_matches("./");
    (path.len() <= 512
        && !path.contains(['\\', ':'])
        && !path.chars().any(char::is_control)
        && !path.split('/').any(|part| matches!(part, "" | "." | ".."))
        && Path::new(path)
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("png")))
    .then_some(path)
}

fn icon_data_url(bytes: &[u8]) -> Option<String> {
    let png = icon_png(bytes)?;
    Some(format!("data:image/png;base64,{}", STANDARD.encode(png)))
}

fn icon_png(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    decoder.set_limits(png::Limits {
        bytes: 4 * 1024 * 1024,
    });
    let mut reader = decoder.read_info().ok()?;
    let edge = reader.info().width.max(reader.info().height);
    if edge > ICON_INPUT_EDGE_LIMIT {
        return None;
    }
    let mut pixels = vec![0; reader.output_buffer_size()?];
    let frame = reader.next_frame(&mut pixels).ok()?;
    let edge = frame.width.max(frame.height).max(ICON_EDGE);
    let width = (frame.width * ICON_EDGE / edge).max(1);
    let height = (frame.height * ICON_EDGE / edge).max(1);
    let channels = frame.color_type.samples();
    let mut resized = Vec::new();
    let pixels = if width == frame.width && height == frame.height {
        &pixels[..frame.buffer_size()]
    } else {
        resized.reserve(width as usize * height as usize * channels);
        for y in 0..height {
            let row = (y * frame.height / height) as usize * frame.line_size;
            for x in 0..width {
                let start = row + (x * frame.width / width) as usize * channels;
                resized.extend_from_slice(&pixels[start..start + channels]);
            }
        }
        resized.as_slice()
    };
    let mut output = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut output, width, height);
        encoder.set_color(frame.color_type);
        encoder.set_depth(frame.bit_depth);
        encoder.set_compression(png::Compression::Fast);
        encoder.write_header().ok()?.write_image_data(pixels).ok()?;
    }
    Some(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_version_comes_from_explicit_metadata() {
        let read =
            |data: &[u8]| pack_metadata(|name, _| (name == "pack.mcmeta").then(|| data.to_vec()));
        assert_eq!(
            read(br#"{"pack":{"name":"Example","version":"2.1.0","pack_format":34}}"#)
                .and_then(|metadata| metadata.version)
                .as_deref(),
            Some("2.1.0")
        );
        assert_eq!(
            read(br#"{"pack":{"name":"Example","pack_format":34}}"#)
                .and_then(|metadata| metadata.version),
            None
        );
    }

    #[test]
    fn forge_jar_version_comes_from_the_main_manifest_section() {
        let archive = Cursor::new(Vec::new());
        let mut writer = zip::ZipWriter::new(archive);
        let options = zip::write::SimpleFileOptions::default();
        use std::io::Write;

        writer.start_file("META-INF/mods.toml", options).unwrap();
        writer
            .write_all(b"[[mods]]\nmodId = 'example'\nversion = '${file.jarVersion}'\n")
            .unwrap();
        writer.start_file("META-INF/MANIFEST.MF", options).unwrap();
        writer
            .write_all(b"Manifest-Version: 1.0\r\nImplementation-Version: 1.2\r\n .3\r\n\r\nName: package/\r\nImplementation-Version: 9.9\r\n")
            .unwrap();
        let mut archive = ZipArchive::new(writer.finish().unwrap()).unwrap();

        assert_eq!(
            archive_metadata(&mut archive)
                .and_then(|metadata| metadata.version)
                .as_deref(),
            Some("1.2.3")
        );
    }
}
