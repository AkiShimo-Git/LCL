use std::{
    io::Write,
    sync::atomic::{AtomicU64, Ordering},
};

use flate2::{Compression, write::GzEncoder};

use super::*;

static NEXT_FIXTURE: AtomicU64 = AtomicU64::new(0);
const PACK: &str = "试验包.zip";
const PACK_ID: &str = "file/试验包.zip";

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Result<Self> {
        let nonce = NEXT_FIXTURE.fetch_add(1, Ordering::Relaxed);
        let directory =
            std::env::temp_dir().join(format!("lcl-pack-{}-{nonce}", std::process::id()));
        fs::create_dir(&directory)?;
        let fixture = Self(directory);
        fs::create_dir(fixture.0.join("saves"))?;
        fs::create_dir(fixture.0.join("datapacks"))?;
        Ok(fixture)
    }

    fn world(&self, name: &str, initially_disabled: bool) -> Result<PathBuf> {
        let disabled: &[&str] = if initially_disabled {
            &[PACK_ID, "file/other.zip"]
        } else {
            &["file/other.zip"]
        };
        self.world_with_packs(name, Some(disabled))
    }

    fn world_with_packs(&self, name: &str, disabled: Option<&[&str]>) -> Result<PathBuf> {
        let world = self.0.join("saves").join(name);
        fs::create_dir(&world)?;
        fs::create_dir(world.join("datapacks"))?;
        let mut nbt = vec![10, 0, 0];
        write_name(&mut nbt, 10, "Data");
        write_name(&mut nbt, 3, "DataVersion");
        nbt.extend(5000i32.to_be_bytes());
        if let Some(disabled) = disabled {
            write_name(&mut nbt, 10, "DataPacks");
            write_list(&mut nbt, "Enabled", &["vanilla", "file/another.zip"]);
            write_list(&mut nbt, "Disabled", disabled);
            nbt.push(0);
        }
        nbt.extend([0, 0]);
        let mut output = GzEncoder::new(File::create(world.join(LEVEL))?, Compression::fast());
        output.write_all(&nbt)?;
        output.finish()?;
        Ok(world)
    }

    fn source(&self) -> PathBuf {
        self.0.join("datapacks").join(PACK)
    }

    fn set(&self, worlds: &[&str]) -> Result<()> {
        set_assigned_worlds(
            &self.0,
            OsStr::new(PACK),
            &worlds.iter().map(OsString::from).collect::<Vec<_>>(),
        )
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn write_name(bytes: &mut Vec<u8>, kind: u8, name: &str) {
    bytes.push(kind);
    append_string(bytes, name);
}

fn append_string(bytes: &mut Vec<u8>, value: &str) {
    let encoding = cesu8::to_java_cesu8(value);
    bytes.extend(u16::try_from(encoding.len()).unwrap().to_be_bytes());
    bytes.extend_from_slice(&encoding);
}

fn write_list(bytes: &mut Vec<u8>, name: &str, values: &[&str]) {
    write_name(bytes, 9, name);
    bytes.push(8);
    bytes.extend(i32::try_from(values.len()).unwrap().to_be_bytes());
    for value in values {
        append_string(bytes, value);
    }
}

#[test]
fn opt_in_syncs_only_chosen_save_and_restores_previous_nbt_on_removal() -> Result<()> {
    let fixture = Fixture::new()?;
    let chosen = fixture.world("选中", true)?;
    let unchosen = fixture.world("未选中", false)?;
    fs::write(fixture.source(), b"original")?;
    fixture.set(&["选中"])?;
    assert_eq!(assigned_worlds(&fixture.0, OsStr::new(PACK))?, ["选中"]);
    let installed = chosen.join("datapacks").join(PACK);
    assert_eq!(fs::read(&installed)?, b"original");
    assert!(!unchosen.join("datapacks").join(PACK).exists());
    let level = Level::read(&chosen.join(LEVEL))?;
    assert_eq!(
        level.selection(PACK_ID)?,
        Selection {
            enabled: true,
            disabled: false
        }
    );
    assert!(level.selection("file/another.zip")?.enabled);
    assert!(level.selection("file/other.zip")?.disabled);

    fs::write(fixture.source(), b"update")?;
    sync(&fixture.0)?;
    assert_eq!(fs::read(&installed)?, b"update");
    fs::remove_file(fixture.source())?;
    sync(&fixture.0)?;
    assert!(!installed.exists());
    assert_eq!(assigned_worlds(&fixture.0, OsStr::new(PACK))?, ["选中"]);
    let level = Level::read(&chosen.join(LEVEL))?;
    assert_eq!(
        level.selection(PACK_ID)?,
        Selection {
            enabled: false,
            disabled: true
        }
    );
    assert!(level.selection("file/another.zip")?.enabled);

    fs::write(fixture.source(), b"restored")?;
    sync(&fixture.0)?;
    assert_eq!(fs::read(&installed)?, b"restored");
    fixture.set(&[])?;
    assert!(!installed.exists());
    assert!(assigned_worlds(&fixture.0, OsStr::new(PACK))?.is_empty());
    assert!(
        Level::read(&chosen.join(LEVEL))?
            .selection(PACK_ID)?
            .disabled
    );
    Ok(())
}

#[test]
fn leaves_manual_same_name_and_subsequently_edited_copies_untouched() -> Result<()> {
    let fixture = Fixture::new()?;
    let chosen = fixture.world("world", false)?;
    let installed = chosen.join("datapacks").join(PACK);
    fs::write(&installed, b"manual")?;
    fs::write(fixture.source(), b"original")?;
    assert!(fixture.set(&["world"]).is_err());
    assert!(assigned_worlds(&fixture.0, OsStr::new(PACK))?.is_empty());
    assert_eq!(fs::read(&installed)?, b"manual");
    assert_eq!(
        Level::read(&chosen.join(LEVEL))?.selection(PACK_ID)?,
        Selection::default()
    );

    fs::remove_file(&installed)?;
    fixture.set(&["world"])?;
    fs::write(&installed, b"locally edited")?;
    fixture.set(&[])?;
    assert_eq!(fs::read(&installed)?, b"locally edited");
    assert!(
        Level::read(&chosen.join(LEVEL))?
            .selection(PACK_ID)?
            .enabled
    );
    Ok(())
}

#[test]
fn removing_a_world_copy_only_unassigns_that_world() -> Result<()> {
    let fixture = Fixture::new()?;
    let removed = fixture.world("removed", true)?;
    let retained = fixture.world("retained", false)?;
    fs::write(fixture.source(), b"original")?;
    fixture.set(&["removed", "retained"])?;

    remove_from_world(&fixture.0, OsStr::new("removed"), OsStr::new(PACK))?;
    assert_eq!(assigned_worlds(&fixture.0, OsStr::new(PACK))?, ["retained"]);
    sync(&fixture.0)?;

    assert!(!removed.join("datapacks").join(PACK).exists());
    let level = Level::read(&removed.join(LEVEL))?;
    assert_eq!(level.selection(PACK_ID)?, Selection::default());
    assert!(level.selection("file/other.zip")?.disabled);
    assert_eq!(fs::read(fixture.source())?, b"original");
    assert_eq!(
        fs::read(retained.join("datapacks").join(PACK))?,
        b"original"
    );
    assert!(
        Level::read(&retained.join(LEVEL))?
            .selection(PACK_ID)?
            .enabled
    );
    Ok(())
}

#[test]
fn removes_an_unpacked_local_world_pack() -> Result<()> {
    let fixture = Fixture::new()?;
    let world = fixture.world_with_packs("world", Some(&["file/unpacked"]))?;
    let pack = world.join("datapacks").join("unpacked");
    fs::create_dir(&pack)?;
    fs::write(pack.join("pack.mcmeta"), b"metadata")?;

    remove_from_world(&fixture.0, OsStr::new("world"), OsStr::new("unpacked"))?;

    assert!(!pack.exists());
    let level = Level::read(&world.join(LEVEL))?;
    assert_eq!(level.selection("file/unpacked")?, Selection::default());
    assert!(level.selection("vanilla")?.enabled);
    assert!(!fixture.0.join(INDEX).exists());
    Ok(())
}

#[test]
fn copies_and_removes_unpacked_packs() -> Result<()> {
    let fixture = Fixture::new()?;
    let chosen = fixture.world("world", false)?;
    let source = fixture.0.join("datapacks").join("unpacked");
    fs::create_dir_all(source.join("data").join("example"))?;
    fs::write(source.join("pack.mcmeta"), b"metadata")?;
    fs::write(source.join("data").join("example").join("file"), b"content")?;
    let pack = OsStr::new("unpacked");
    set_assigned_worlds(&fixture.0, pack, &[OsString::from("world")])?;
    let installed = chosen.join("datapacks").join("unpacked");
    let nested = installed.join("data").join("example").join("file");
    assert_eq!(fs::read(&nested)?, b"content");
    fs::write(source.join("data").join("example").join("file"), b"new")?;
    sync(&fixture.0)?;
    assert_eq!(fs::read(&nested)?, b"new");
    set_assigned_worlds(&fixture.0, pack, &[])?;
    assert!(!installed.exists());
    Ok(())
}

#[test]
fn creates_missing_data_packs_compound_without_changing_other_tags() -> Result<()> {
    use flate2::read::GzDecoder;

    let fixture = Fixture::new()?;
    let world = fixture.world_with_packs("old-world", None)?;
    let level_path = world.join(LEVEL);
    let read_raw = || -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        GzDecoder::new(File::open(&level_path)?).read_to_end(&mut bytes)?;
        Ok(bytes)
    };
    let old_bytes = read_raw()?;
    fs::write(fixture.source(), b"original")?;
    fixture.set(&["old-world"])?;
    let level = Level::read(&level_path)?;
    assert!(level.selection("vanilla")?.enabled);
    assert!(level.selection(PACK_ID)?.enabled);
    let new_bytes = read_raw()?;
    assert!(new_bytes.starts_with(&old_bytes[..old_bytes.len() - 2]));
    Ok(())
}

#[cfg(windows)]
#[test]
fn files_and_saves_use_disk_casing_on_windows() -> Result<()> {
    let fixture = Fixture::new()?;
    let world = fixture.world("ActualWorld", false)?;
    let name = "ActualPack.zip";
    fs::write(fixture.0.join("datapacks").join(name), b"original")?;
    let alias = OsStr::new("actualpack.zip");
    set_assigned_worlds(
        &fixture.0,
        alias,
        &[OsString::from("actualworld"), OsString::from("ActualWorld")],
    )?;
    assert_eq!(assigned_worlds(&fixture.0, alias)?, ["ActualWorld"]);
    assert_eq!(
        assigned_worlds(&fixture.0, OsStr::new(name))?,
        ["ActualWorld"]
    );
    let index = load(&fixture.0)?;
    assert_eq!(index.len(), 1);
    assert!(index.contains_key(name));
    let level = Level::read(&world.join(LEVEL))?;
    assert!(level.selection("file/ActualPack.zip")?.enabled);
    assert!(!level.selection("file/actualpack.zip")?.enabled);
    set_assigned_worlds(&fixture.0, alias, &[])?;
    assert!(!world.join("datapacks").join(name).exists());
    Ok(())
}
