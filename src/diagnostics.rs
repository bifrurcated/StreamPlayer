use serde_json::Value;
use std::{
    fs::{File, OpenOptions},
    io::Write,
    sync::{Mutex, OnceLock},
    time::{SystemTime, UNIX_EPOCH},
};

/// Opt-in performance trace. Callers supply player state only, never URLs, chat or OAuth data.
pub(crate) fn log(mut event: Value) {
    static SINK: OnceLock<Option<Mutex<File>>> = OnceLock::new();
    let Some(sink) = SINK.get_or_init(|| {
        let path = std::env::var_os("STREAMDESK_PLAYBACK_LOG")?;
        OpenOptions::new()
            .append(true)
            .create(true)
            .open(path)
            .ok()
            .map(Mutex::new)
    }) else {
        return;
    };
    event["ts_ms"] = (SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64)
        .into();
    if let Ok(mut file) = sink.lock() {
        let _ = writeln!(file, "{event}");
    }
}
