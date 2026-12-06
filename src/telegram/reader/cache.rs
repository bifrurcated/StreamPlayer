use serde_json::Value;
use std::{
    fs, io,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

const MAX_BYTES: u64 = 64 * 1024 * 1024;
pub(super) const PAGE_LIMIT: u64 = 4 * 1024 * 1024;

pub(super) struct PageCache {
    path: PathBuf,
    ttl: Duration,
}

impl PageCache {
    pub(super) fn new(dir: &Path, channel: &str, cursor: u32) -> Self {
        // The prefix also avoids DOS device names for channels such as @con.
        Self {
            path: dir.join(format!("feed-{channel}-{cursor}.json")),
            ttl: Duration::from_secs(if cursor == 0 { 600 } else { 86400 }),
        }
    }

    pub(super) fn read(&self) -> Option<(Value, bool)> {
        let file = fs::File::open(&self.path).ok()?;
        let meta = file.metadata().ok()?;
        if meta.len() > PAGE_LIMIT * 2 {
            return None;
        }
        let fresh = meta
            .modified()
            .ok()?
            .elapsed()
            .is_ok_and(|age| age < self.ttl);
        Some((
            serde_json::from_reader(io::BufReader::new(file)).ok()?,
            fresh,
        ))
    }

    pub(super) fn write(&self, value: &Value) -> io::Result<()> {
        let dir = self.path.parent().unwrap();
        fs::create_dir_all(dir)?;
        let tmp = self
            .path
            .with_extension(format!("{}.tmp", rand::random::<u64>()));
        let result =
            fs::write(&tmp, serde_json::to_vec(value)?).and_then(|_| fs::rename(&tmp, &self.path));
        if result.is_err() {
            let _ = fs::remove_file(tmp);
        }
        result?;
        let mut entries = Vec::new();
        let mut total = 0;
        for entry in fs::read_dir(dir)?.flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|ext| ext == "json") {
                if let Ok(meta) = entry.metadata() {
                    total += meta.len();
                    entries.push((
                        meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                        path,
                        meta.len(),
                    ));
                }
            }
        }
        if total > MAX_BYTES {
            entries.sort_unstable();
            for (_, path, size) in entries {
                if fs::remove_file(path).is_ok() {
                    total -= size;
                }
                if total <= MAX_BYTES {
                    break;
                }
            }
        }
        Ok(())
    }
}
