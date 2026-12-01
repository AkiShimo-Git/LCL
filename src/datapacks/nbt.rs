use std::{
    io::{Read, Write},
    ops::Range,
    path::Path,
};

use anyhow::{Context, Result, ensure};
use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use serde::{Deserialize, Serialize};

const LIMIT: u64 = 32 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub(super) struct Selection {
    pub enabled: bool,
    pub disabled: bool,
}

pub(super) struct Level {
    bytes: Vec<u8>,
    data: Compound,
    packs: Option<Compound>,
}

impl Level {
    pub fn read(path: &Path) -> Result<Self> {
        let mut bytes = Vec::new();
        GzDecoder::new(std::fs::File::open(path)?)
            .take(LIMIT + 1)
            .read_to_end(&mut bytes)?;
        ensure!(bytes.len() as u64 <= LIMIT, "存档配置过大");
        Self::from_bytes(bytes)
    }

    fn from_bytes(bytes: Vec<u8>) -> Result<Self> {
        let mut reader = Reader::new(&bytes, 0);
        ensure!(reader.byte()? == 10, "存档配置的 NBT 根格式无效");
        reader.string()?;
        let root = reader.compound()?;
        ensure!(reader.position == bytes.len(), "存档配置有多余内容");
        let data = root
            .tag("Data", 10)?
            .context("存档配置中没有 Data")?
            .compound(&bytes)?;
        let packs = data
            .tag("DataPacks", 10)?
            .map(|tag| tag.compound(&bytes))
            .transpose()?;
        Ok(Self { bytes, data, packs })
    }

    pub fn selection(&self, id: &str) -> Result<Selection> {
        let selected = |key| -> Result<bool> {
            let Some(packs) = &self.packs else {
                return Ok(false);
            };
            packs
                .tag(key, 9)?
                .map(|tag| {
                    let list = tag.strings(&self.bytes)?;
                    Ok(list.iter().any(|name| name == id))
                })
                .unwrap_or(Ok(false))
        };
        Ok(Selection {
            enabled: selected("Enabled")?,
            disabled: selected("Disabled")?,
        })
    }

    pub fn update(mut self, id: &str, selection: Selection) -> Result<Option<Vec<u8>>> {
        if self.selection(id)? == selection {
            return Ok(None);
        }
        let lists = [
            ("Enabled", selection.enabled),
            ("Disabled", selection.disabled),
        ];
        if let Some(packs) = &self.packs {
            let mut edits = Vec::new();
            let mut added = Vec::new();
            for (key, selected) in lists {
                if let Some(tag) = packs.tag(key, 9)? {
                    let names = tag.strings(&self.bytes)?;
                    if names.iter().any(|name| name == id) != selected {
                        edits.push((tag.payload.clone(), update_list(names, id, selected)?));
                    }
                } else {
                    let names = if key == "Enabled" {
                        vec!["vanilla".into()]
                    } else {
                        Vec::new()
                    };
                    write_named(&mut added, 9, key)?;
                    added.extend(update_list(names, id, selected)?);
                }
            }
            self.bytes.splice(packs.end..packs.end, added);
            edits.sort_by_key(|(span, _)| std::cmp::Reverse(span.start));
            for (span, content) in edits {
                self.bytes.splice(span, content);
            }
        } else {
            let mut added = Vec::new();
            write_named(&mut added, 10, "DataPacks")?;
            for (key, selected) in lists {
                let names = if key == "Enabled" {
                    vec!["vanilla".into()]
                } else {
                    Vec::new()
                };
                write_named(&mut added, 9, key)?;
                added.extend(update_list(names, id, selected)?);
            }
            added.push(0);
            self.bytes.splice(self.data.end..self.data.end, added);
        }
        let mut gzip = GzEncoder::new(Vec::new(), Compression::fast());
        gzip.write_all(&self.bytes)?;
        Ok(Some(gzip.finish()?))
    }
}

fn update_list(mut names: Vec<String>, id: &str, selected: bool) -> Result<Vec<u8>> {
    if selected {
        if !names.iter().any(|name| name == id) {
            names.push(id.to_owned());
        }
    } else {
        names.retain(|name| name != id);
    }
    let mut bytes = vec![8];
    bytes.extend(i32::try_from(names.len())?.to_be_bytes());
    for name in names {
        write_string(&mut bytes, &name)?;
    }
    Ok(bytes)
}

fn write_named(bytes: &mut Vec<u8>, kind: u8, key: &str) -> Result<()> {
    bytes.push(kind);
    write_string(bytes, key)
}

fn write_string(bytes: &mut Vec<u8>, text: &str) -> Result<()> {
    let encoded = cesu8::to_java_cesu8(text);
    bytes.extend(u16::try_from(encoded.len())?.to_be_bytes());
    bytes.extend_from_slice(&encoded);
    Ok(())
}

struct Tag {
    kind: u8,
    name: String,
    payload: Range<usize>,
}

impl Tag {
    fn compound(&self, bytes: &[u8]) -> Result<Compound> {
        Reader::new(bytes, self.payload.start).compound()
    }

    fn strings(&self, bytes: &[u8]) -> Result<Vec<String>> {
        let mut reader = Reader::new(bytes, self.payload.start);
        let kind = reader.byte()?;
        let length = reader.count()?;
        ensure!(kind == 8 || length == 0, "数据包启用列表格式无效");
        (0..length).map(|_| reader.string()).collect()
    }
}

struct Compound {
    tags: Vec<Tag>,
    end: usize,
}

impl Compound {
    fn tag(&self, name: &str, expected_kind: u8) -> Result<Option<&Tag>> {
        let mut matches = self.tags.iter().filter(|tag| tag.name == name);
        let tag = matches.next();
        ensure!(
            tag.is_none_or(|tag| tag.kind == expected_kind) && matches.next().is_none(),
            "存档配置字段 {name} 的类型无效或重复"
        );
        Ok(tag)
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    position: usize,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8], position: usize) -> Self {
        Self { bytes, position }
    }

    fn take(&mut self, amount: usize) -> Result<&'a [u8]> {
        let end = self.position.checked_add(amount).context("NBT 长度溢出")?;
        let bytes = self
            .bytes
            .get(self.position..end)
            .context("NBT 内容不完整")?;
        self.position = end;
        Ok(bytes)
    }

    fn byte(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    fn count(&mut self) -> Result<usize> {
        let count = i32::from_be_bytes(self.take(4)?.try_into()?);
        usize::try_from(count).context("NBT 长度小于零")
    }

    fn string(&mut self) -> Result<String> {
        let length = u16::from_be_bytes(self.take(2)?.try_into()?);
        Ok(cesu8::from_java_cesu8(self.take(length as usize)?)?.into_owned())
    }

    fn skip_string(&mut self) -> Result<()> {
        let length = u16::from_be_bytes(self.take(2)?.try_into()?);
        self.take(length as usize)?;
        Ok(())
    }

    fn compound(&mut self) -> Result<Compound> {
        let mut tags = Vec::new();
        loop {
            let kind = self.byte()?;
            if kind == 0 {
                return Ok(Compound {
                    tags,
                    end: self.position - 1,
                });
            }
            let name = self.string()?;
            let start = self.position;
            self.skip_payload(kind, 1)?;
            tags.push(Tag {
                kind,
                name,
                payload: start..self.position,
            });
        }
    }

    fn skip_payload(&mut self, kind: u8, depth: usize) -> Result<()> {
        ensure!(depth < 128, "NBT 嵌套层数过多");
        match kind {
            1 | 2 | 3 | 4 | 5 | 6 => {
                self.take([0, 1, 2, 4, 8, 4, 8][kind as usize])?;
            }
            7 | 11 | 12 => {
                let width = match kind {
                    7 => 1,
                    11 => 4,
                    _ => 8,
                };
                let size = self.count()?.checked_mul(width).context("NBT 长度溢出")?;
                self.take(size)?;
            }
            8 => self.skip_string()?,
            9 => {
                let element = self.byte()?;
                let length = self.count()?;
                ensure!(
                    length == 0 || (1..=12).contains(&element),
                    "NBT 列表类型无效"
                );
                ensure!(
                    length <= self.bytes.len() - self.position,
                    "NBT 列表长度无效"
                );
                for _ in 0..length {
                    self.skip_payload(element, depth + 1)?;
                }
            }
            10 => loop {
                let element = self.byte()?;
                if element == 0 {
                    break;
                }
                self.skip_string()?;
                self.skip_payload(element, depth + 1)?;
            },
            _ => anyhow::bail!("NBT 字段类型无效"),
        }
        Ok(())
    }
}
