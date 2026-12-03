use super::{cancelled, stop_aware_send, Feed, Shared};
use anyhow::{ensure, Context, Result};
use std::collections::VecDeque;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, Receiver};
use std::sync::{Arc, Mutex, Once};
use std::thread;
use std::time::Duration;

const HISTORY_MS: i64 = 30 * 60 * 1000;
const BYTE_LIMIT: usize = 2 * 1024 * 1024 * 1024;
static NEXT_FOLDER: AtomicU64 = AtomicU64::new(0);
#[cfg(windows)]
static CLEAN_OLD_SESSIONS: Once = Once::new();

fn session_lock(folder: &Path, create: bool) -> std::io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.read(true).write(true).create_new(create);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(0);
    }
    options.open(folder.join("session.lock"))
}

fn remove_session(folder: &Path, lease: fs::File) {
    if let Ok(entries) = fs::read_dir(folder) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|ext| ext == "segment")
                && path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .is_some_and(|s| s.parse::<u64>().is_ok())
            {
                let _ = fs::remove_file(path);
            }
        }
    }
    drop(lease);
    let _ = fs::remove_file(folder.join("session.lock"));
    let _ = fs::remove_dir(folder);
}

#[cfg(windows)]
fn clean_stale(base: &Path) {
    use std::os::windows::fs::MetadataExt;
    let Ok(entries) = fs::read_dir(base) else {
        return;
    };
    for entry in entries.flatten() {
        let folder = entry.path();
        let Ok(metadata) = fs::symlink_metadata(&folder) else {
            continue;
        };
        if !entry.file_name().to_string_lossy().starts_with("session-")
            || !metadata.is_dir()
            || metadata.file_attributes() & 0x400 != 0
        {
            continue;
        }
        // An active writer keeps a share-deny handle to its marker; the OS
        // releases it even if the process was terminated during an HTTP read.
        if let Ok(lease) = session_lock(&folder, false) {
            remove_session(&folder, lease)
        }
    }
}

#[derive(Clone)]
pub(super) struct Record {
    pub id: u64,
    pub start: i64,
    pub duration: i64,
    pub init: Arc<Vec<u8>>,
    pub discontinuity: bool,
}

struct Entry {
    record: Record,
    size: usize,
}
struct Index {
    entries: VecDeque<Entry>,
    bytes: usize,
}

pub(super) struct Archive {
    folder: PathBuf,
    index: Mutex<Index>,
    lease: Mutex<Option<fs::File>>,
}

pub struct Clip {
    init: Arc<Vec<u8>>,
    segments: Vec<fs::File>,
}

impl Clip {
    pub fn save(mut self, folder: &Path, name: &str) -> Result<PathBuf> {
        fs::create_dir_all(folder).context(crate::i18n::text("Не удалось создать папку клипов"))?;
        let extension = if self.init.is_empty() { "ts" } else { "mp4" };
        let file = folder.join(format!("{name}.{extension}"));
        let temp = file.with_extension(format!("{}.part", rand::random::<u64>()));
        let mut output = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)
            .context(crate::i18n::text("Не удалось создать временный файл клипа"))?;
        let result = (|| -> Result<()> {
            output.write_all(&self.init)?;
            for segment in &mut self.segments {
                io::copy(segment, &mut output)?;
            }
            output.flush()?;
            drop(output);
            fs::rename(&temp, &file)?;
            Ok(())
        })();
        if let Err(error) = result {
            let _ = fs::remove_file(&temp);
            return Err(error).context(crate::i18n::text("Не удалось сохранить клип"));
        }
        Ok(file)
    }
}

impl Archive {
    pub fn new() -> Result<Self> {
        let base = std::env::temp_dir().join("TwitchDesk-dvr");
        fs::create_dir_all(&base)?;
        let folder = base.join(format!(
            "session-{}-{}-{}",
            std::process::id(),
            super::now_ms(),
            NEXT_FOLDER.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&folder).context(crate::i18n::text(
            "Не удалось создать временную папку перемотки",
        ))?;
        let lease = match session_lock(&folder, true) {
            Ok(file) => file,
            Err(error) => {
                let _ = fs::remove_dir(&folder);
                return Err(error.into());
            }
        };
        #[cfg(windows)]
        CLEAN_OLD_SESSIONS.call_once(|| {
            thread::spawn(move || clean_stale(&base));
        });
        Ok(Self {
            folder,
            lease: Mutex::new(Some(lease)),
            index: Mutex::new(Index {
                entries: VecDeque::new(),
                bytes: 0,
            }),
        })
    }

    fn path(&self, id: u64) -> PathBuf {
        self.folder.join(format!("{id}.segment"))
    }

    pub fn writer(&self, rx: Receiver<(Record, Vec<u8>)>, stop: &AtomicBool) {
        self.write_segments(rx, stop, HISTORY_MS, BYTE_LIMIT)
    }

    fn write_segments(
        &self,
        rx: Receiver<(Record, Vec<u8>)>,
        stop: &AtomicBool,
        duration_limit: i64,
        byte_limit: usize,
    ) {
        while !cancelled(stop) {
            let (record, data) = match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(item) => item,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                Err(_) => break,
            };
            let size = data.len();
            if size > byte_limit {
                continue;
            }
            let cutoff = record.start + record.duration - duration_limit;
            let mut removed = Vec::new();
            {
                let mut index = self.index.lock().unwrap();
                while index
                    .entries
                    .front()
                    .is_some_and(|e| e.record.start < cutoff || index.bytes + size > byte_limit)
                {
                    let oldest = index.entries.pop_front().unwrap();
                    index.bytes -= oldest.size;
                    removed.push(oldest.record.id);
                }
            }
            for id in removed {
                let _ = fs::remove_file(self.path(id));
            }
            if fs::write(self.path(record.id), data).is_ok() {
                let mut index = self.index.lock().unwrap();
                index.bytes += size;
                index.entries.push_back(Entry { record, size });
            } else {
                let _ = fs::remove_file(self.path(record.id));
            }
        }
    }

    pub fn clip(&self, position: Option<i64>) -> Result<Clip> {
        let index = self.index.lock().unwrap();
        let mut entries = index.entries.iter().rev();
        let last = entries
            .find(|entry| position.is_none_or(|t| entry.record.start < t))
            .context(crate::i18n::text(
                "Сначала дождитесь появления локальной истории",
            ))?;
        let last = &last.record;
        ensure!(
            position.is_none_or(|t| t <= last.start + last.duration + 150),
            "{}",
            crate::i18n::text("Этот момент отсутствует в локальной истории")
        );
        let cutoff = last.start + last.duration - 30_000;
        let mut current = last;
        let mut segments = vec![fs::File::open(self.path(last.id))?];
        for entry in entries {
            let previous = &entry.record;
            if current.start <= cutoff
                || current.discontinuity
                || previous.id.checked_add(1) != Some(current.id)
                || (previous.start + previous.duration - current.start).abs() > 150
                || previous.init != last.init
            {
                break;
            }
            segments.push(fs::File::open(self.path(previous.id))?);
            current = previous;
        }
        segments.reverse();
        Ok(Clip {
            init: last.init.clone(),
            segments,
        })
    }

    fn close(&self) {
        if let Some(lease) = self.lease.lock().unwrap().take() {
            remove_session(&self.folder, lease);
        }
    }

    pub fn ranges(&self) -> Vec<(i64, i64)> {
        let index = self.index.lock().unwrap();
        let mut result: Vec<(i64, i64)> = Vec::new();
        let mut previous: Option<&Record> = None;
        for e in &index.entries {
            let r = &e.record;
            let end = r.start + r.duration;
            if let Some(last) = result.last_mut() {
                if previous
                    .is_some_and(|prev| prev.id.checked_add(1) == Some(r.id) && prev.init == r.init)
                    && !r.discontinuity
                    && (last.1 - r.start).abs() <= 150
                {
                    last.1 = end;
                    previous = Some(r);
                    continue;
                }
            }
            result.push((r.start, end));
            previous = Some(r);
        }
        result
    }

    pub fn next_start(&self, time: i64) -> Option<i64> {
        self.index
            .lock()
            .unwrap()
            .entries
            .iter()
            .map(|entry| entry.record.start)
            .find(|&start| start > time)
    }

    pub fn rewind(&self, requested: i64, shared: Arc<Shared>) -> Result<(i64, Feed)> {
        let entry = self
            .index
            .lock()
            .unwrap()
            .entries
            .iter()
            .rev()
            .find(|e| requested >= e.record.start && requested < e.record.start + e.record.duration)
            .map(|e| e.record.clone())
            .context(crate::i18n::text(
                "Этот момент отсутствует в локальной истории",
            ))?;
        let start = entry.start;
        let (tx, rx) = sync_channel(16);
        let cancel = Arc::new(AtomicBool::new(false));
        let feed = Feed::new(rx, cancel.clone(), shared.stop.clone());
        thread::spawn(move || {
            let mut id = entry.id;
            let mut expected_time = start;
            let mut previous_init: Option<Arc<Vec<u8>>> = None;
            while !cancelled(&shared.stop) && !cancelled(&cancel) {
                let archive = shared.archive.as_ref().expect("rewind requires an archive");
                let next = {
                    let index = archive.index.lock().unwrap();
                    index
                        .entries
                        .iter()
                        .find(|e| e.record.id >= id)
                        .map(|e| e.record.clone())
                };
                let Some(record) = next else {
                    if shared.archive_finished.load(Ordering::Acquire) {
                        break;
                    }
                    thread::sleep(Duration::from_millis(40));
                    continue;
                };
                // A cache hole is an explicit end of this interval. Never silently play a different timestamp.
                if record.id != id
                    || (record.start - expected_time).abs() > 150
                    || previous_init
                        .as_ref()
                        .is_some_and(|init| record.discontinuity || *init != record.init)
                {
                    break;
                }
                expected_time = record.start + record.duration;
                let Ok(data) = fs::read(archive.path(id)) else {
                    break;
                };
                let new_init = previous_init
                    .as_ref()
                    .is_none_or(|old| !Arc::ptr_eq(old, &record.init));
                if (new_init || record.discontinuity)
                    && !record.init.is_empty()
                    && !stop_aware_send(&tx, record.init.as_ref().clone(), &cancel, &shared.stop)
                {
                    break;
                }
                previous_init = Some(record.init);
                for chunk in data.chunks(32 * 1024) {
                    if !stop_aware_send(&tx, chunk.to_vec(), &cancel, &shared.stop) {
                        return;
                    }
                }
                id += 1;
            }
        });
        Ok((start, feed))
    }
}

impl Drop for Archive {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn clip_keeps_only_its_contiguous_range_and_survives_session_close() {
        let archive = Archive::new().unwrap();
        let (tx, rx) = sync_channel(4);
        let init = Arc::new(b"init".to_vec());
        for (id, start, discontinuity) in [
            (1, 0, false),
            (2, 1000, true),
            (3, 2000, false),
            (5, 7000, false),
        ] {
            tx.send((
                Record {
                    id,
                    start,
                    duration: 1000,
                    init: init.clone(),
                    discontinuity,
                },
                vec![id as u8],
            ))
            .unwrap();
        }
        drop(tx);
        archive.writer(rx, &AtomicBool::new(false));
        assert_eq!(archive.ranges(), [(0, 1000), (1000, 3000), (7000, 8000)]);
        assert!(archive.clip(Some(4500)).is_err());
        let clip = archive.clip(Some(2800)).unwrap();
        let latest = archive.clip(None).unwrap();
        let folder = archive.folder.with_extension("test-clips");
        drop(archive);
        let file = clip.save(&folder, "rewound").unwrap();
        assert_eq!(file.extension().unwrap(), "mp4");
        assert_eq!(fs::read(file).unwrap(), b"init\x02\x03");
        assert_eq!(
            fs::read(latest.save(&folder, "live").unwrap()).unwrap(),
            b"init\x05"
        );
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn file_eviction_enforces_both_caps() {
        let archive = Archive::new().unwrap();
        let write = |id, start| {
            let (tx, rx) = sync_channel(1);
            tx.send((
                Record {
                    id,
                    start,
                    duration: 1000,
                    init: Arc::default(),
                    discontinuity: false,
                },
                vec![0x42; 2],
            ))
            .unwrap();
            drop(tx);
            archive.write_segments(rx, &AtomicBool::new(false), 3000, 4);
        };
        write(1, 0);
        write(2, 1000);
        write(3, 2000);
        assert!(!archive.path(1).exists());
        assert_eq!(archive.ranges(), vec![(1000, 3000)]);
        write(4, 10000);
        assert!(!archive.path(2).exists());
        assert!(!archive.path(3).exists());
        assert_eq!(archive.ranges(), vec![(10000, 11000)]);
    }

    #[test]
    fn stale_cleanup_respects_an_active_lease() {
        let root = Archive::new().unwrap();
        let stale = root.folder.join("session-stale");
        let active = root.folder.join("session-active");
        for folder in [&active, &stale] {
            fs::create_dir(folder).unwrap();
            fs::write(folder.join("1.segment"), b"media").unwrap();
        }
        drop(session_lock(&stale, true).unwrap());
        let active_lease = session_lock(&active, true).unwrap();
        clean_stale(&root.folder);
        assert!(!stale.exists());
        assert!(active.join("1.segment").exists());
        drop(active_lease);
        clean_stale(&root.folder);
        assert!(!active.exists());
    }
}
