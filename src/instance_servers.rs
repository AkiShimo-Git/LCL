use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use anyhow::{Context, Result, bail, ensure};
use flate2::{Compression, read::MultiGzDecoder, write::GzEncoder};

use crate::startup::open_unredirected;

const MAX_BYTES: usize = 32 * 1024 * 1024;
const MAX_SERVERS: usize = 32_768;
const MAX_FIELDS: usize = MAX_SERVERS * 8;
const MAX_DEPTH: usize = 512;
const END: u8 = 0;
const STRING: u8 = 8;
const LIST: u8 = 9;
const COMPOUND: u8 = 10;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Server {
    pub index: usize,
    pub name: String,
    pub address: String,
}

pub enum ServerChange<'a> {
    Add {
        name: &'a str,
        address: &'a str,
    },
    Edit {
        index: usize,
        name: &'a str,
        address: &'a str,
    },
    Remove {
        index: usize,
    },
}

pub struct ServerList {
    path: PathBuf,
    original: Option<Vec<u8>>,
    compressed: bool,
    data: ServerData,
}

impl ServerList {
    pub fn load(game_dir: &Path) -> Result<Self> {
        let path = fs::canonicalize(game_dir)
            .context("找不到实例的游戏目录")?
            .join("servers.dat");
        let original = read_file(&path).context("读取服务器列表失败")?;
        let bytes = original.as_deref().unwrap_or(b"\x0a\x00\x00\x00");
        let compressed = bytes.starts_with(&[0x1f, 0x8b]);
        let data = if compressed {
            let decoded = read_limited(MultiGzDecoder::new(bytes))?;
            ServerData::decode(&decoded)
        } else {
            ServerData::decode(bytes)
        }
        .context("无法解析服务器列表")?;
        Ok(Self {
            path,
            original,
            compressed,
            data,
        })
    }

    pub fn servers(&self) -> Vec<Server> {
        self.data
            .servers
            .iter()
            .enumerate()
            .filter(|(_, fields)| !hidden(fields))
            .map(|(index, fields)| Server {
                index,
                name: string_field(fields, b"name"),
                address: string_field(fields, b"ip"),
            })
            .collect()
    }

    pub fn mutate(&mut self, change: ServerChange<'_>) -> Result<()> {
        let mut data = self.data.clone();
        match change {
            ServerChange::Add { name, address } => {
                ensure!(data.servers.len() < MAX_SERVERS, "服务器数量超过上限");
                let (name, address) = server_fields(name, address)?;
                data.servers.push(vec![name, address]);
            }
            ServerChange::Edit {
                index,
                name,
                address,
            } => {
                let (name, address) = server_fields(name, address)?;
                let fields = data
                    .servers
                    .get_mut(index)
                    .filter(|fields| !hidden(fields))
                    .context("找不到要编辑的服务器")?;
                replace_field(fields, name);
                replace_field(fields, address);
            }
            ServerChange::Remove { index } => {
                ensure!(
                    data.servers
                        .get(index)
                        .is_some_and(|fields| !hidden(fields)),
                    "找不到要删除的服务器"
                );
                data.servers.remove(index);
            }
        }
        ensure!(
            data.servers.iter().map(Vec::len).sum::<usize>() <= MAX_FIELDS,
            "NBT 服务器字段过多"
        );
        let bytes = data.encode();
        ensure!(bytes.len() <= MAX_BYTES, "服务器列表文件过大");
        let bytes = if self.compressed {
            let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
            encoder.write_all(&bytes)?;
            encoder.finish()?
        } else {
            bytes
        };
        ensure!(bytes.len() <= MAX_BYTES, "服务器列表文件过大");
        self.save(&bytes).context("保存服务器列表失败")?;
        self.data = data;
        self.original = Some(bytes);
        Ok(())
    }

    fn save(&self, bytes: &[u8]) -> Result<()> {
        let lock_path = self.path.with_file_name(".lcl-servers.lock");
        let lock = open_unredirected(
            OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false),
            &lock_path,
        )?;
        lock.try_lock().context("另一个启动器正在修改服务器列表")?;

        static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
        let id = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let path = self
            .path
            .with_file_name(format!(".lcl-servers-{}-{id}.tmp", std::process::id()));
        let mut file = File::create_new(&path)?;
        let temporary = TemporaryFile(path);
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);

        ensure!(
            read_file(&self.path)? == self.original,
            "服务器列表已被其他程序修改，请重新打开列表后再保存"
        );
        if self.original.is_some() {
            fs::rename(&temporary.0, &self.path)?;
        } else {
            crate::game::publish_new_file(&temporary.0, &self.path)?;
        }
        Ok(())
    }
}

struct TemporaryFile(PathBuf);

impl Drop for TemporaryFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn read_file(path: &Path) -> Result<Option<Vec<u8>>> {
    match open_unredirected(OpenOptions::new().read(true), path) {
        Ok(file) => read_limited(file).map(Some),
        Err(error)
            if error
                .downcast_ref::<io::Error>()
                .is_some_and(|error| error.kind() == io::ErrorKind::NotFound) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

fn read_limited(reader: impl Read) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader.take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= MAX_BYTES, "服务器列表文件过大");
    Ok(bytes)
}

#[derive(Clone)]
struct Field {
    kind: u8,
    name: Vec<u8>,
    payload: Vec<u8>,
}

impl Field {
    fn string(name: &[u8], text: &str) -> Result<Self> {
        let bytes = cesu8::to_java_cesu8(text);
        let len = u16::try_from(bytes.len()).context("服务器名称或地址过长")?;
        let mut payload = len.to_be_bytes().to_vec();
        payload.extend_from_slice(&bytes);
        Ok(Self {
            kind: STRING,
            name: name.to_vec(),
            payload,
        })
    }
}

fn server_fields(name: &str, address: &str) -> Result<(Field, Field)> {
    let name = name.trim();
    let address = address.trim();
    ensure!(!name.is_empty(), "请输入服务器名称");
    ensure!(!address.is_empty(), "请输入服务器地址");
    ensure!(
        !address
            .chars()
            .any(|character| character.is_whitespace() || character.is_control()),
        "服务器地址不能包含空格或控制字符"
    );
    Ok((
        Field::string(b"name", name)?,
        Field::string(b"ip", address)?,
    ))
}

fn replace_field(fields: &mut Vec<Field>, replacement: Field) {
    if let Some(field) = fields
        .iter_mut()
        .rfind(|field| field.name == replacement.name)
    {
        *field = replacement;
    } else {
        fields.push(replacement);
    }
}

fn string_field(fields: &[Field], name: &[u8]) -> String {
    fields
        .iter()
        .rfind(|field| field.name == name && field.kind == STRING)
        .and_then(|field| cesu8::from_java_cesu8(&field.payload[2..]).ok())
        .map(|text| text.into_owned())
        .unwrap_or_default()
}

fn hidden(fields: &[Field]) -> bool {
    fields
        .iter()
        .rfind(|field| field.name == b"hidden" && field.kind == 1)
        .is_some_and(|field| field.payload[0] != 0)
}

#[derive(Clone)]
struct ServerData {
    prefix: Vec<u8>,
    suffix: Vec<u8>,
    servers: Vec<Vec<Field>>,
}

impl ServerData {
    fn decode(bytes: &[u8]) -> Result<Self> {
        let mut reader = NbtReader { bytes };
        ensure!(reader.byte()? == COMPOUND, "NBT 根节点不是复合标签");
        reader.string()?;
        let mut data = None;
        loop {
            let start = bytes.len() - reader.bytes.len();
            let Some((kind, name)) = reader.header()? else {
                return Ok(data.unwrap_or_else(|| Self {
                    prefix: bytes[..start].to_vec(),
                    suffix: bytes[start..].to_vec(),
                    servers: Vec::new(),
                }));
            };
            if name == b"servers" {
                ensure!(data.is_none() && kind == LIST, "NBT 中的服务器列表类型无效");
                let (entry_kind, count) = reader.list()?;
                ensure!(
                    count == 0 || entry_kind == COMPOUND,
                    "NBT 中的服务器数据无效"
                );
                ensure!(count <= MAX_SERVERS, "服务器数量超过上限");
                let mut fields_left = MAX_FIELDS;
                let mut servers = Vec::new();
                for _ in 0..count {
                    servers.push(reader.fields(&mut fields_left)?);
                }
                data = Some(Self {
                    prefix: bytes[..start].to_vec(),
                    suffix: reader.bytes.to_vec(),
                    servers,
                });
            } else {
                reader.skip(kind, 1)?;
            }
        }
    }

    fn encode(&self) -> Vec<u8> {
        let mut bytes = self.prefix.clone();
        bytes.extend_from_slice(b"\x09\x00\x07servers\x0a");
        bytes.extend_from_slice(&(self.servers.len() as i32).to_be_bytes());
        for fields in &self.servers {
            for field in fields {
                bytes.push(field.kind);
                bytes.extend_from_slice(&(field.name.len() as u16).to_be_bytes());
                bytes.extend_from_slice(&field.name);
                bytes.extend_from_slice(&field.payload);
            }
            bytes.push(END);
        }
        bytes.extend_from_slice(&self.suffix);
        bytes
    }
}

struct NbtReader<'a> {
    bytes: &'a [u8],
}

impl<'a> NbtReader<'a> {
    fn take(&mut self, size: usize) -> Result<&'a [u8]> {
        let (value, rest) = self
            .bytes
            .split_at_checked(size)
            .context("NBT 文件意外结束")?;
        self.bytes = rest;
        Ok(value)
    }

    fn byte(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    fn count(&mut self) -> Result<i32> {
        Ok(i32::from_be_bytes(self.take(4)?.try_into()?))
    }

    fn string(&mut self) -> Result<&'a [u8]> {
        let size = u16::from_be_bytes(self.take(2)?.try_into()?);
        self.take(usize::from(size))
    }

    fn header(&mut self) -> Result<Option<(u8, &'a [u8])>> {
        let kind = self.byte()?;
        if kind == END {
            return Ok(None);
        }
        Ok(Some((kind, self.string()?)))
    }

    fn list(&mut self) -> Result<(u8, usize)> {
        let kind = self.byte()?;
        let count = self.count()?.max(0) as usize;
        ensure!(count == 0 || kind != END, "NBT 列表没有元素类型");
        Ok((kind, count))
    }

    fn fields(&mut self, fields_left: &mut usize) -> Result<Vec<Field>> {
        let mut fields = Vec::new();
        while let Some((kind, name)) = self.header()? {
            ensure!(*fields_left > 0, "NBT 服务器字段过多");
            *fields_left -= 1;
            let payload = self.bytes;
            self.skip(kind, 2)?;
            fields.push(Field {
                kind,
                name: name.to_vec(),
                payload: payload[..payload.len() - self.bytes.len()].to_vec(),
            });
        }
        Ok(fields)
    }

    fn skip(&mut self, kind: u8, depth: usize) -> Result<()> {
        ensure!(depth <= MAX_DEPTH, "NBT 标签嵌套过深");
        match kind {
            1..=6 => {
                self.take(scalar_size(kind).expect("numeric NBT type"))?;
            }
            7 | 11 | 12 => {
                let width = match kind {
                    7 => 1,
                    11 => 4,
                    _ => 8,
                };
                let count = usize::try_from(self.count()?).context("NBT 数组长度无效")?;
                self.skip_fixed(count, width)?;
            }
            STRING => {
                self.string()?;
            }
            LIST => {
                let (entry, count) = self.list()?;
                if let Some(width) = scalar_size(entry) {
                    self.skip_fixed(count, width)?;
                } else {
                    for _ in 0..count {
                        self.skip(entry, depth + 1)?;
                    }
                }
            }
            COMPOUND => {
                while let Some((tag, _)) = self.header()? {
                    self.skip(tag, depth + 1)?;
                }
            }
            _ => bail!("未知的 NBT 标签类型 {kind}"),
        }
        Ok(())
    }

    fn skip_fixed(&mut self, count: usize, width: usize) -> Result<()> {
        self.take(count.checked_mul(width).context("NBT 集合长度过大")?)?;
        Ok(())
    }
}

fn scalar_size(kind: u8) -> Option<usize> {
    match kind {
        1 => Some(1),
        2 => Some(2),
        3 | 5 => Some(4),
        4 | 6 => Some(8),
        _ => None,
    }
}
