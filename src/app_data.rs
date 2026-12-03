use std::{
    fs, io,
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
};

const DIRECTORY: &str = "StreamPlayer";

pub fn local() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .map(|path| path.join(DIRECTORY))
}

pub fn directory() -> PathBuf {
    local().unwrap_or_else(|| std::env::temp_dir().join(DIRECTORY))
}

pub fn migrate() -> io::Result<()> {
    migrate_to(&directory())
}

fn migrate_to(destination: &Path) -> io::Result<()> {
    if destination.try_exists()? {
        return Ok(());
    }
    let old = destination.with_file_name("MediaPlayer");
    let metadata = match fs::symlink_metadata(&old) {
        Ok(metadata) => metadata,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    if !metadata.is_dir() || metadata.file_attributes() & 0x400 != 0 {
        return Ok(());
    }
    let known = [
        "playback.json",
        "playback-official.json",
        "account.dpapi",
        "Клипы",
        "WebGuest",
        "WebAccountA",
        "WebAccountB",
        "EdgeSessions",
        "cache/emotes-v1",
        "shaders",
    ];
    if known.iter().any(|name| old.join(name).exists()) {
        // Sibling rename preserves the whole profile, including on interrupted startup.
        match fs::rename(&old, destination) {
            Err(_) if destination.is_dir() && !old.try_exists()? => (),
            result => result?,
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upgrades_once_and_preserves_an_existing_destination() {
        let temp = std::env::temp_dir().join(format!(
            "stream-player-migration-{:032x}",
            rand::random::<u128>()
        ));
        let old = temp.join("MediaPlayer");
        let new = temp.join(DIRECTORY);
        fs::create_dir_all(old.join("Клипы")).unwrap();
        fs::write(old.join("Клипы/test.mp4"), b"clip").unwrap();
        fs::write(old.join("playback.json"), b"settings").unwrap();
        migrate_to(&new).unwrap();
        assert_eq!(fs::read(new.join("Клипы/test.mp4")).unwrap(), b"clip");
        assert!(!old.exists());
        fs::create_dir(&old).unwrap();
        fs::write(old.join("playback.json"), b"other").unwrap();
        migrate_to(&new).unwrap();
        assert_eq!(fs::read(new.join("playback.json")).unwrap(), b"settings");
        assert_eq!(fs::read(old.join("playback.json")).unwrap(), b"other");
        fs::remove_dir_all(temp).unwrap();
    }
}
