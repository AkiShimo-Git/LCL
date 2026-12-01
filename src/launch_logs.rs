use std::{
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    time::SystemTime,
};

const LOG_LIMIT: u64 = 128 * 1024;
const REPORT_LIMIT: u64 = 64 * 1024;

pub(crate) fn read(game_log: &Path, game_dir: &Path, started_at: SystemTime) -> String {
    let mut output = String::new();
    if let Some(report) = newest_report(&game_dir.join("crash-reports"), started_at, |name| {
        name.starts_with("crash-") && name.ends_with(".txt")
    }) {
        append_excerpt(&mut output, &report, REPORT_LIMIT, true);
    }
    if let Some(report) = newest_report(game_dir, started_at, |name| {
        name.starts_with("hs_err_pid") && name.ends_with(".log")
    }) {
        append_excerpt(&mut output, &report, REPORT_LIMIT, true);
    }
    append_excerpt(&mut output, game_log, LOG_LIMIT, false);
    let latest = game_dir.join("logs").join("latest.log");
    if is_current_file(&latest, started_at).is_some() {
        append_excerpt(&mut output, &latest, LOG_LIMIT, false);
    }
    output
}

fn newest_report(
    directory: &Path,
    started_at: SystemTime,
    matches_name: impl Fn(&str) -> bool,
) -> Option<PathBuf> {
    std::fs::read_dir(directory)
        .ok()?
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_str().is_some_and(&matches_name))
        .filter_map(|entry| {
            let path = entry.path();
            Some((is_current_file(&path, started_at)?, path))
        })
        .max()
        .map(|(_, path)| path)
}

fn is_current_file(path: &Path, started_at: SystemTime) -> Option<SystemTime> {
    let metadata = std::fs::symlink_metadata(path).ok()?;
    let modified = metadata.modified().ok()?;
    (metadata.is_file() && modified >= started_at).then_some(modified)
}

fn append_excerpt(output: &mut String, path: &Path, limit: u64, prefer_start: bool) {
    if let Ok(bytes) = read_excerpt(path, limit, prefer_start) {
        output.push_str(&String::from_utf8_lossy(&bytes));
        output.push('\n');
    }
}

fn read_excerpt(path: &Path, limit: u64, prefer_start: bool) -> std::io::Result<Vec<u8>> {
    let mut file = std::fs::File::open(path)?;
    let size = file.metadata()?.len();
    let mut bytes = Vec::new();
    if prefer_start || size <= limit {
        file.take(limit).read_to_end(&mut bytes)?;
    } else {
        // Preserve JVM startup errors as well as the final crash output in long logs.
        let start = limit / 4;
        (&mut file).take(start).read_to_end(&mut bytes)?;
        bytes.push(b'\n');
        file.seek(SeekFrom::Start(size - (limit - start)))?;
        file.take(limit - start).read_to_end(&mut bytes)?;
    }
    Ok(bytes)
}
