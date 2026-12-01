use std::{collections::HashMap, sync::LazyLock};

use super::ResourceKind;

const TITLES: &str = include_str!("../../assets/modrinth-zh-cn.tsv");
const MAX_CANDIDATES: usize = 100;

struct Entry {
    kind: ResourceKind,
    id: &'static str,
    title: &'static str,
    names: Vec<String>,
}

static ENTRIES: LazyLock<Vec<Entry>> = LazyLock::new(|| {
    TITLES
        .lines()
        .filter(|line| !line.starts_with('#') && !line.is_empty())
        .filter_map(|line| {
            let mut fields = line.split('\t');
            let kind = match fields.next()? {
                "mod" => ResourceKind::Mod,
                "modpack" => ResourceKind::Modpack,
                "datapack" => ResourceKind::DataPack,
                "resourcepack" => ResourceKind::ResourcePack,
                "shader" => ResourceKind::Shader,
                _ => return None,
            };
            let id = fields.next()?;
            let title = fields.next()?;
            let names = std::iter::once(title)
                .chain(fields.next().unwrap_or_default().split('|'))
                .map(normalize)
                .filter(|name| !name.is_empty())
                .collect();
            Some(Entry {
                kind,
                id,
                title,
                names,
            })
        })
        .collect()
});

static BY_ID: LazyLock<HashMap<&'static str, &'static str>> = LazyLock::new(|| {
    ENTRIES
        .iter()
        .map(|entry| (entry.id, entry.title))
        .collect()
});

pub(super) fn title(id: &str) -> Option<&'static str> {
    BY_ID.get(id).copied()
}

pub(super) fn mcmod_entry(kind: ResourceKind, id: &str) -> Option<u32> {
    if kind != ResourceKind::Mod {
        return None;
    }

    // Exact associations follow PCL by 龙腾猫跃 (https://github.com/Hex-Dragon/PCL2).
    Some(match id {
        "AANobbMI" => 2785,  // Sodium
        "gvQqBUqZ" => 2292,  // Lithium
        "hEOCdOgW" => 1766,  // Phosphor
        "PtjYWJkn" => 3701,  // Sodium Extra
        "Bh37bMuy" => 4905,  // Reese's Sodium Options
        "4ZqxOvjD" => 5608,  // Rubidium
        "sk9rgfiA" => 12028, // Embeddium
        "Orvt0mRa" => 3413,  // Indium
        "YL57xq9U" => 3697,  // Iris
        "GchcoXML" => 5741,  // Oculus
        "u6dRKJwZ" => 459,   // JEI
        "nfn13YXA" => 1674,  // REI
        "fRiHVvU7" => 6630,  // EMI
        "mOgUt4GM" => 1675,  // Mod Menu
        "P7dR8mSH" => 3124,  // Fabric API
        "Ha28R6CL" => 2126,  // Fabric Language Kotlin
        "9s6osm5g" => 2346,  // Cloth Config
        "lhGA9TYQ" => 3434,  // Architectury API
        "8BmcQJ2H" => 3232,  // GeckoLib
        "nvQzSEkH" => 3482,  // Jade
        "EsAfCjCV" => 744,   // AppleSkin
        "uXXizFIs" => 3888,  // FerriteCore
        "nmDcB62a" => 8714,  // ModernFix
        "5ZwdcRci" => 7948,  // ImmediatelyFast
        "NNAgCjsB" => 3629,  // EntityCulling
        "LQ3K71Q1" => 3074,  // Dynamic FPS
        _ => return None,
    })
}

pub(super) fn matching_ids(kind: ResourceKind, query: &str) -> Vec<&'static str> {
    if !query
        .chars()
        .any(|c| matches!(c, '\u{3400}'..='\u{9fff}' | '\u{20000}'..='\u{323af}'))
    {
        return Vec::new();
    }
    let query_compact = normalize(query);
    let words: Vec<_> = query
        .split_whitespace()
        .map(normalize)
        .filter(|word| !word.is_empty())
        .collect();
    let mut matches: Vec<_> = ENTRIES
        .iter()
        .filter(|entry| entry.kind == kind)
        .filter_map(|entry| score(entry, &query_compact, &words).map(|rank| (rank, entry)))
        .collect();
    matches.sort_by_key(|(rank, _)| *rank);
    matches
        .into_iter()
        .take(MAX_CANDIDATES)
        .map(|(_, entry)| entry.id)
        .collect()
}

fn normalize(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn score(entry: &Entry, query: &str, words: &[String]) -> Option<u8> {
    let rank = entry
        .names
        .iter()
        .filter_map(|name| {
            if name == query {
                Some(0)
            } else if name.starts_with(query) {
                Some(1)
            } else if name.contains(query) {
                Some(2)
            } else {
                None
            }
        })
        .min();
    rank.or_else(|| {
        words
            .iter()
            .all(|word| entry.names.iter().any(|name| name.contains(word.as_str())))
            .then_some(3)
    })
}
