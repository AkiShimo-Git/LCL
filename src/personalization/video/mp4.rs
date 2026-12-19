use anyhow::{Context, Result, ensure};
use std::io::{Read, Seek, SeekFrom};

// Only the movie index is buffered. Media data can be large and precede the index.
const MAX_INDEX: u64 = 8 * 1024 * 1024;

pub(super) fn native(file: &mut (impl Read + Seek), size: u64) -> Result<bool> {
    file.rewind()?;
    let mut movie = None;
    let mut media = None;
    let mut simple = true;
    let mut offset = 0;
    for _ in 0..4096 {
        if offset == size {
            break;
        }
        let (kind, header, len) = box_header(file, size - offset)?;
        if offset == 0 {
            ensure!(
                kind == *b"ftyp" && len >= 8 && len % 4 == 0,
                "无效的 MP4 文件头"
            );
            let mut brand = [0; 4];
            file.read_exact(&mut brand)?;
            ensure!(
                matches!(
                    &brand,
                    b"isom"
                        | b"mp41"
                        | b"mp42"
                        | b"avc1"
                        | b"dash"
                        | b"MSNV"
                        | b"M4V "
                        | b"hvc1"
                        | b"hev1"
                        | b"av01"
                        | [b'i', b's', b'o', b'1'..=b'9']
                ),
                "文件不是 MP4 视频"
            );
        }
        offset += header;
        match &kind {
            b"moov" => {
                ensure!(movie.is_none() && len <= MAX_INDEX, "MP4 索引重复或过大");
                let mut index = vec![0; len as usize];
                file.read_exact(&mut index)?;
                movie = Some(index);
            }
            b"mdat" if len != 0 => {
                simple &= media.is_none();
                media = Some(offset..offset + len);
            }
            b"moof" => simple = false,
            _ => (),
        }
        offset += len;
        file.seek(SeekFrom::Start(offset))?;
    }
    ensure!(offset == size, "MP4 文件结构过于复杂");
    let media = media.context("MP4 缺少视频数据")?;
    let mut movie = movie.as_deref().context("MP4 缺少影片索引")?;
    let mut video = false;
    child(movie, b"mvhd")?;
    while !movie.is_empty() {
        let (kind, track) = next_box(&mut movie)?;
        if kind != *b"trak" {
            continue;
        }
        let mdia = child(track, b"mdia")?;
        let handler = child(mdia, b"hdlr")?
            .get(8..12)
            .context("MP4 轨道类型缺失")?;
        let minf = child(mdia, b"minf")?;
        let dref = child(child(minf, b"dinf")?, b"dref")?;
        ensure!(
            number(dref, 4)? == 1 && child(&dref[8..], b"url ")?.get(..4) == Some(&[0, 0, 0, 1]),
            "不支持引用外部文件的 MP4"
        );
        let table = child(minf, b"stbl")?;
        let descriptions = child(table, b"stsd")?;
        simple &= number(descriptions, 4)? == 1;
        let (codec, entry) = next_box(&mut &descriptions[8..])?;
        match handler {
            b"vide" => {
                simple &= !video && codec == *b"avc1" && compatible_avc(entry)?;
                video = true;
                if simple {
                    simple = samples_in_media(table, &media)?;
                }
            }
            b"soun" => simple &= codec == *b"mp4a",
            _ => simple = false,
        }
    }
    ensure!(video, "MP4 中没有视频轨道");
    Ok(simple)
}

fn compatible_avc(entry: &[u8]) -> Result<bool> {
    // VisualSampleEntry has 78 fixed bytes, followed by the AVC configuration.
    let config = child(entry.get(78..).context("MP4 视频描述不完整")?, b"avcC")?;
    let width = u16::from_be_bytes(entry[24..26].try_into()?);
    let height = u16::from_be_bytes(entry[26..28].try_into()?);
    ensure!(width > 0 && height > 0, "视频尺寸无效");
    ensure!(config.len() >= 7 && config[0] == 1, "H.264 配置不完整");
    let mut data = &config[6..];
    // Require actual SPS and PPS records, not just a codec tag.
    let mut count = config[5] & 31;
    for nal_type in [7, 8] {
        ensure!(count != 0, "H.264 缺少参数集");
        for _ in 0..count {
            let mut len = [0; 2];
            data.read_exact(&mut len)?;
            let (nal, rest) = data
                .split_at_checked(u16::from_be_bytes(len) as usize)
                .context("H.264 参数集不完整")?;
            ensure!(
                nal.len() >= 2 && nal[0] & 31 == nal_type,
                "H.264 参数集无效"
            );
            data = rest;
        }
        if nal_type == 7 {
            count = *data.first().context("H.264 缺少 PPS")?;
            data = &data[1..];
        }
    }
    Ok(matches!(config[1], 66 | 77 | 100) && config[3] <= 52 && width.max(height) <= 4096)
}

fn samples_in_media(table: &[u8], media: &std::ops::Range<u64>) -> Result<bool> {
    // Unusual tables (compact sizes or 64-bit offsets) go through the decoder.
    let (Ok(sizes), Ok(offsets)) = (child(table, b"stsz"), child(table, b"stco")) else {
        return Ok(false);
    };
    let count = number(sizes, 8)?;
    let fixed = number(sizes, 4)?;
    let chunks = number(offsets, 4)?;
    ensure!(
        count > 0
            && chunks > 0
            && chunks <= count
            && chunks <= (offsets.len() - 8) as u64 / 4
            && (fixed != 0 || count <= (sizes.len() - 12) as u64 / 4),
        "MP4 视频帧索引不完整"
    );
    let first = number(offsets, 8)?;
    let len = if fixed == 0 {
        number(sizes, 12)?
    } else {
        fixed
    };
    ensure!(
        len > 0 && media.contains(&first) && first + len <= media.end,
        "MP4 视频帧超出数据范围"
    );
    ensure!(
        number(child(table, b"stts")?, 4)? > 0 && number(child(table, b"stsc")?, 4)? > 0,
        "MP4 视频索引为空"
    );
    Ok(true)
}

fn number(bytes: &[u8], offset: usize) -> Result<u64> {
    let value = bytes.get(offset..offset + 4).context("MP4 索引不完整")?;
    Ok(u32::from_be_bytes(value.try_into()?) as u64)
}

// Check each box against its parent before seeking, allocating or taking a slice.
fn box_header(reader: &mut impl Read, available: u64) -> Result<([u8; 4], u64, u64)> {
    let mut bytes = [0; 8];
    reader
        .read_exact(&mut bytes)
        .context("MP4 文件结构不完整")?;
    let kind = bytes[4..].try_into()?;
    let (size, header) = match number(&bytes, 0)? {
        0 => (available, 8),
        1 => {
            reader.read_exact(&mut bytes)?;
            (u64::from_be_bytes(bytes), 16)
        }
        size => (size, 8),
    };
    ensure!(header <= size && size <= available, "MP4 数据块大小无效");
    Ok((kind, header, size - header))
}

fn next_box<'a>(data: &mut &'a [u8]) -> Result<([u8; 4], &'a [u8])> {
    let available = data.len() as u64;
    let (kind, _, size) = box_header(data, available)?;
    let (payload, rest) = data.split_at(size as usize);
    *data = rest;
    Ok((kind, payload))
}

fn child<'a>(mut data: &'a [u8], name: &[u8; 4]) -> Result<&'a [u8]> {
    while !data.is_empty() {
        let (kind, payload) = next_box(&mut data)?;
        if &kind == name {
            return Ok(payload);
        }
    }
    anyhow::bail!("MP4 结构缺失：{}", String::from_utf8_lossy(name))
}
