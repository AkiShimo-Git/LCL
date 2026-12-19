use super::*;
use std::{fs, io::Cursor, time::SystemTime};

fn atom(kind: &[u8; 4], bytes: &[u8]) -> Vec<u8> {
    let size = (bytes.len() as u32 + 8).to_be_bytes();
    [size.as_slice(), kind, bytes].concat()
}

fn movie(codec: &[u8; 4]) -> Vec<u8> {
    let ftyp = atom(b"ftyp", b"isom\0\0\0\0mp42");
    let offset = (ftyp.len() + 8) as u32;
    let mdat = atom(b"mdat", &[0, 0, 0, 2, 0x65, 0x88]);
    let mut entry = vec![0; 78];
    entry[7] = 1;
    entry[24..28].copy_from_slice(&[0, 16, 0, 16]);
    entry.extend(atom(
        b"avcC",
        &[
            1, 100, 0, 31, 255, 225, 0, 4, 103, 100, 0, 31, 1, 0, 2, 104, 1,
        ],
    ));
    let one = [0, 0, 0, 0, 0, 0, 0, 1];
    let table = atom(
        b"stbl",
        &[
            atom(b"stsd", &[one.to_vec(), atom(codec, &entry)].concat()),
            atom(b"stsz", &[0, 0, 0, 0, 0, 0, 0, 6, 0, 0, 0, 1]),
            atom(b"stco", &[&one[..], &offset.to_be_bytes()].concat()),
            atom(b"stts", &[one, one].concat()),
            atom(
                b"stsc",
                &[one.to_vec(), one.to_vec(), 1u32.to_be_bytes().to_vec()].concat(),
            ),
        ]
        .concat(),
    );
    let dref = atom(
        b"dref",
        &[one.to_vec(), atom(b"url ", &[0, 0, 0, 1])].concat(),
    );
    let minf = atom(b"minf", &[atom(b"dinf", &dref), table].concat());
    let handler = atom(b"hdlr", b"\0\0\0\0\0\0\0\0vide");
    let track = atom(b"trak", &atom(b"mdia", &[handler, minf].concat()));
    let movie = atom(b"moov", &[atom(b"mvhd", &[0; 100]), track].concat());
    [ftyp, mdat, movie].concat()
}

fn native(bytes: &[u8]) -> Result<bool> {
    mp4::native(&mut Cursor::new(bytes), bytes.len() as u64)
}

#[test]
fn inspects_video_track_not_embedded_strings() {
    let mut bytes = movie(b"hvc1");
    bytes.extend(atom(b"free", b"avc1"));
    assert!(!native(&bytes).unwrap());
    let mut bytes = movie(b"avc1");
    assert!(native(&bytes).unwrap());
    let config = bytes.windows(4).position(|w| w == b"avcC").unwrap();
    bytes[config + 5] = 110;
    assert!(!native(&bytes).unwrap());
}

#[test]
fn rejects_truncation_external_references_and_wrong_brand() {
    let mut bytes = movie(b"avc1");
    for len in 0..bytes.len() {
        assert!(native(&bytes[..len]).is_err());
    }
    let url = bytes.windows(4).position(|w| w == b"url ").unwrap();
    bytes[url + 7] = 0;
    assert!(native(&bytes).is_err());
    bytes[url + 7] = 1;
    bytes[8..12].copy_from_slice(b"qt  ");
    assert!(native(&bytes).is_err());
}

#[test]
fn rejects_bad_offsets_and_oversized_extended_boxes() {
    let mut bytes = movie(b"avc1");
    let offset = bytes.windows(4).position(|w| w == b"stco").unwrap() + 12;
    bytes[offset..offset + 4].fill(255);
    assert!(native(&bytes).is_err());
    bytes[..4].copy_from_slice(&1u32.to_be_bytes());
    bytes[8..16].fill(255);
    assert!(native(&bytes).is_err());
}

#[test]
fn publishes_by_content_and_never_replaces_a_collision() -> Result<()> {
    let id = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)?
        .as_nanos();
    let data = std::env::temp_dir().join(format!("lcl-video-{}-{id}", std::process::id()));
    fs::create_dir(&data)?;
    let bytes = movie(b"avc1");
    let source = data.join("input.Mp4");
    fs::write(&source, &bytes)?;
    let name = import_video(&data, &source)?;
    assert_eq!(name, format!("{:x}.mp4", Sha1::digest(&bytes)));
    assert_eq!(name, import_video(&data, &source)?);
    let directory = data.join("appearance");
    let saved = directory.join(name);
    assert_eq!(fs::read(&saved)?, bytes);
    fs::write(&saved, b"damaged")?;
    assert!(import_video(&data, &source).is_err());
    assert_eq!(fs::read(&saved)?, b"damaged");
    assert_eq!(fs::read_dir(&directory)?.count(), 1);
    for ext in ["avi", "bin"] {
        let renamed = source.with_extension(ext);
        fs::write(&renamed, &bytes)?;
        assert!(import_video(&data, &renamed).is_err());
        fs::remove_file(renamed)?;
    }
    fs::write(&source, b"RIFF\x40\0\0\0AVI LIST")?;
    assert!(import_video(&data, &source).is_err());
    fs::remove_file(source)?;
    fs::remove_file(saved)?;
    fs::remove_dir(directory)?;
    fs::remove_dir(data)?;
    Ok(())
}

#[test]
fn transcode_only_uses_file_descriptors_and_one_silent_video_stream() {
    for format in ["mov", "avi"] {
        let cmd = command(Path::new("ffmpeg"), format);
        let args: Vec<_> = cmd.get_args().map(|s| s.to_str().unwrap()).collect();
        for pair in [
            ["-protocol_whitelist", "fd"],
            ["-f", format],
            ["-i", "fd:"],
            ["-map", "0:V:0"],
            ["-c:v", "libx264"],
            ["-pix_fmt", "yuv420p"],
        ] {
            assert!(args.windows(2).any(|w| w == pair));
        }
        assert!(args.contains(&"-an"));
        assert!(args.ends_with(&["-f", "mp4", "fd:"]));
    }
}
