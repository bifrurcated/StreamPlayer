use super::{decode, Picture};
use anyhow::Result;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};
use url::Url;

// One bucket per leading hex digit. A write only needs to scan its own bucket.
const BUCKET_BYTES: u64 = 8 * 1024 * 1024;
const BUCKET_ENTRIES: usize = 256;
const TOUCH_INTERVAL: Duration = Duration::from_secs(3600);
pub(crate) const EMOTE_HOSTS: &[&str] = &[
    "cdn.7tv.app",
    "ipv4-1.eu.cdn.7tv.app",
    "cdn.betterttv.net",
    "cdn.frankerfacez.com",
    "static-cdn.jtvnw.net",
];

pub(super) fn truncated_webp(bytes: &[u8]) -> bool {
    if let Some(header) = bytes.get(..12) {
        if &header[..4] == b"RIFF" && &header[8..] == b"WEBP" {
            let expected = u64::from(u32::from_le_bytes(header[4..8].try_into().unwrap())) + 8;
            return (bytes.len() as u64) < expected;
        }
    }
    false
}

#[derive(Clone)]
pub(crate) struct EmoteCache {
    root: Option<PathBuf>,
}

impl EmoteCache {
    pub(crate) fn for_user() -> Self {
        Self {
            root: crate::app_data::local().map(|path| path.join("cache").join("emotes-v1")),
        }
    }

    pub(crate) fn is_emote_url(address: &str) -> bool {
        let Ok(url) = Url::parse(address) else {
            return false;
        };
        if url.scheme() != "https"
            || !url.username().is_empty()
            || url.password().is_some()
            || url.port().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return false;
        }
        match url.host_str() {
            Some(
                "cdn.7tv.app"
                | "ipv4-1.eu.cdn.7tv.app"
                | "cdn.betterttv.net"
                | "cdn.frankerfacez.com",
            ) => url.path().starts_with("/emote/"),
            Some("static-cdn.jtvnw.net") => {
                url.path().starts_with("/emoticons/v2/") || url.path().starts_with("/emoticons/v1/")
            }
            _ => false,
        }
    }

    pub(crate) fn clear(&self) -> io::Result<u64> {
        use std::os::windows::fs::MetadataExt;
        let Some(root) = &self.root else { return Ok(0) };
        // The application directory, cache and bucket must all be real directories.
        for path in root.ancestors().take(3) {
            match fs::symlink_metadata(path) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
                Ok(m) if m.is_dir() && m.file_attributes() & 0x400 == 0 => (),
                Ok(_) => return Err(io::ErrorKind::InvalidInput.into()),
                Err(e) => return Err(e),
            }
        }
        let mut freed = 0;
        for digit in "0123456789abcdef".chars() {
            let bucket = root.join(digit.to_string());
            match fs::symlink_metadata(&bucket) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Ok(m) if m.is_dir() && m.file_attributes() & 0x400 == 0 => (),
                Ok(_) => continue,
                Err(e) => return Err(e),
            }
            let _lock = lock_bucket(&bucket)?;
            for entry in fs::read_dir(&bucket)? {
                let entry = entry?;
                let name = entry.file_name();
                if !name
                    .to_str()
                    .is_some_and(|n| n == "pending.tmp" || is_cache_key(n))
                {
                    continue;
                }
                let metadata = fs::symlink_metadata(entry.path())?;
                if metadata.is_file() && metadata.file_attributes() & 0x400 == 0 {
                    fs::remove_file(entry.path())?;
                    freed += metadata.len();
                }
            }
        }
        Ok(freed)
    }

    fn path(&self, address: &str) -> Option<PathBuf> {
        if !Self::is_emote_url(address) && !crate::telegram::thumbnail_url(address) {
            return None;
        }
        let root = self.root.as_ref()?;
        let url = Url::parse(address).ok()?;
        let hash = format!("{:x}", Sha256::digest(url.as_str().as_bytes()));
        Some(root.join(&hash[..1]).join(hash))
    }

    pub(crate) fn raw_image(
        &self,
        url: &str,
        fetch: impl FnOnce() -> Result<Vec<u8>>,
    ) -> Result<(&'static str, Vec<u8>)> {
        anyhow::ensure!(
            Self::is_emote_url(url) || crate::telegram::thumbnail_url(url),
            "{}",
            crate::i18n::text("Недопустимый адрес смайлика")
        );
        let mime = |bytes: &[u8]| -> Result<&'static str> {
            // Animated AVIF uses the AV1 image sequence brand instead of ftypavif.
            if bytes.get(4..12).is_some_and(|header| header == b"ftypavis") {
                return Ok("image/avif");
            }
            match image::guess_format(bytes)? {
                image::ImageFormat::Png => Ok("image/png"),
                image::ImageFormat::Gif => Ok("image/gif"),
                image::ImageFormat::WebP if !truncated_webp(bytes) => Ok("image/webp"),
                image::ImageFormat::Jpeg => Ok("image/jpeg"),
                image::ImageFormat::Avif => Ok("image/avif"),
                _ => anyhow::bail!("{}", crate::i18n::text("Неподдерживаемый формат смайлика")),
            }
        };
        let path = self.path(url);
        if let Some(ref path) = path {
            if let Ok(bytes) = read_cached(path) {
                if let Ok(mime) = mime(&bytes) {
                    return Ok((mime, bytes));
                }
            }
        }
        let bytes = fetch()?;
        let content_type = mime(&bytes)?;
        if let Some(path) = path {
            let _ = store(&path, &bytes);
        }
        Ok((content_type, bytes))
    }

    pub(super) fn load(
        &self,
        url: &str,
        fetch: impl FnOnce() -> Result<Vec<u8>>,
    ) -> Result<Picture> {
        let path = self.path(url);
        if let Some(ref path) = path {
            if let Ok(image) = read_picture(path) {
                return Ok(image);
            }
        }
        let bytes = fetch()?;
        let image = decode(&bytes)?;
        if let Some(path) = path {
            // An unavailable or full cache must not prevent rendering.
            let _ = store(&path, &bytes);
        }
        Ok(image)
    }
}

fn read_picture(path: &Path) -> Result<Picture> {
    decode(&read_cached(path)?)
}

fn read_cached(path: &Path) -> Result<Vec<u8>> {
    let file = File::open(path)?;
    let metadata = file.metadata()?;
    anyhow::ensure!(metadata.len() <= BUCKET_BYTES);
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(BUCKET_BYTES + 1).read_to_end(&mut bytes)?;
    anyhow::ensure!(bytes.len() as u64 <= BUCKET_BYTES);
    if metadata.modified()?.elapsed().unwrap_or_default() >= TOUCH_INTERVAL {
        if let Ok(file) = OpenOptions::new().write(true).open(path) {
            let _ = file.set_modified(SystemTime::now());
        }
    }
    Ok(bytes)
}

fn lock_bucket(bucket: &Path) -> io::Result<File> {
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(bucket.join("write.lock"))?;
    lock.lock()?;
    Ok(lock)
}

fn is_cache_key(name: &str) -> bool {
    name.len() == 64
        && name
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

fn store(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if bytes.len() as u64 > BUCKET_BYTES {
        return Ok(());
    }
    let bucket = path.parent().expect("cache path has a bucket");
    fs::create_dir_all(bucket)?;
    let _lock = lock_bucket(bucket)?;
    let pending = bucket.join("pending.tmp");
    // A crash may have left an incomplete write. Holding the OS lock makes this
    // temporary name unique across all running instances.
    match fs::remove_file(&pending) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    make_room(
        bucket,
        path,
        bytes.len() as u64,
        BUCKET_BYTES,
        BUCKET_ENTRIES,
    )?;
    let mut file = File::create_new(&pending)?;
    let result = file.write_all(bytes);
    drop(file);
    if let Err(error) = result.and_then(|()| fs::rename(&pending, path)) {
        let _ = fs::remove_file(&pending);
        return Err(error);
    }
    Ok(())
}

fn make_room(
    bucket: &Path,
    target: &Path,
    incoming: u64,
    byte_limit: u64,
    count_limit: usize,
) -> io::Result<()> {
    let mut entries = Vec::new();
    let mut total = incoming;
    for entry in fs::read_dir(bucket)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if !is_cache_key(name) {
            continue;
        }
        let path = entry.path();
        if path == target || !entry.file_type()?.is_file() {
            continue;
        }
        let metadata = entry.metadata()?;
        total = total.saturating_add(metadata.len());
        entries.push((metadata.modified()?, path, metadata.len()));
    }
    let mut count = entries.len() + 1;
    if total > byte_limit || count > count_limit {
        entries.sort_unstable();
        for (_, path, len) in entries {
            fs::remove_file(path)?;
            total -= len;
            count -= 1;
            if total <= byte_limit && count <= count_limit {
                break;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{codecs::gif::GifEncoder, Delay, Frame, Rgba, RgbaImage};

    const TWITCH: &str = "https://static-cdn.jtvnw.net/emoticons/v2/25/default/dark/2.0";
    const SEVEN: &str = "https://cdn.7tv.app/emote/01FNEXWQJG000FZADBM40VPG4E/1x.webp";

    struct Temp(PathBuf);

    impl Temp {
        fn new() -> Self {
            let path = std::env::temp_dir()
                .join(format!("desk-emote-cache-{:032x}", rand::random::<u128>()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }

        fn cache(&self) -> EmoteCache {
            EmoteCache {
                root: Some(self.0.clone()),
            }
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn clearing_removes_only_cache_entries_and_allows_new_downloads() {
        let temp = Temp::new();
        let cache = EmoteCache {
            root: Some(temp.0.join("cache/emotes-v1")),
        };
        let path = cache.path(SEVEN).unwrap();
        assert_eq!(cache.clear().unwrap(), 0);
        store(&path, b"image").unwrap();
        let other = path.with_file_name("keep.txt");
        fs::write(&other, b"keep").unwrap();
        assert_eq!(cache.clear().unwrap(), 5);
        assert!(!path.exists());
        assert!(other.exists());
        assert_eq!(cache.clear().unwrap(), 0);
        store(&path, b"again").unwrap();
        assert_eq!(fs::read(path).unwrap(), b"again");
    }

    fn animation() -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut encoder = GifEncoder::new(&mut bytes);
        for value in [64, 224] {
            let pixels = RgbaImage::from_pixel(2, 2, Rgba([value, 0, 0, 255]));
            encoder
                .encode_frame(Frame::from_parts(
                    pixels,
                    0,
                    0,
                    Delay::from_numer_denom_ms(100, 1),
                ))
                .unwrap();
        }
        drop(encoder);
        bytes
    }

    #[test]
    fn both_cdns_restore_encoded_animation_after_restart() {
        let root = Temp::new();
        let encoded = animation();
        for url in [SEVEN, TWITCH] {
            root.cache().load(url, || Ok(encoded.clone())).unwrap();
            let image = root
                .cache()
                .load(url, || panic!("unexpected second download"))
                .unwrap();
            assert_eq!(image.frames.len(), 2);
            assert_eq!(image.period, 200);
            assert_eq!(fs::read(root.cache().path(url).unwrap()).unwrap(), encoded);
        }
    }

    #[test]
    fn preserves_the_mime_type_of_an_animated_avif_in_the_disk_cache() {
        let root = Temp::new();
        let bytes = b"\0\0\0\x18ftypavis\0\0\0\0avifavis".to_vec();
        let (mime, stored) = root.cache().raw_image(SEVEN, || Ok(bytes.clone())).unwrap();
        assert_eq!(mime, "image/avif");
        assert_eq!(stored, bytes);
        let (mime, restored) = root
            .cache()
            .raw_image(SEVEN, || panic!("unexpected download"))
            .unwrap();
        assert_eq!(mime, "image/avif");
        assert_eq!(restored, bytes);
    }

    #[test]
    fn replaces_a_truncated_webp_cache_entry_with_a_complete_image() {
        let root = Temp::new();
        let cache = root.cache();
        let path = cache.path(SEVEN).unwrap();
        store(&path, b"RIFF\x20\0\0\0WEBPVP8X").unwrap();
        let gif = animation();
        let (mime, bytes) = cache.raw_image(SEVEN, || Ok(gif.clone())).unwrap();
        assert_eq!(mime, "image/gif");
        assert_eq!(bytes, gif);
        assert_eq!(fs::read(path).unwrap(), gif);
    }

    #[test]
    fn skips_unrelated_images_and_urls_with_credentials() {
        let root = Temp::new();
        let cache = root.cache();
        for url in [
            "https://cdn.7tv.app/emote/abc/1x.webp?token=secret",
            "https://cdn.7tv.app/emote/abc/1x.webp#token",
            "https://user:secret@cdn.7tv.app/emote/abc/1x.webp",
            "https://cdn.7tv.app:8080/emote/abc/1x.webp",
            "https://cdn.7tv.app.example/emote/abc/1x.webp",
            "https://static-cdn.jtvnw.net/badges/v1/abc/1",
            "http://cdn.7tv.app/emote/abc/1x.webp",
        ] {
            assert!(cache.path(url).is_none());
            cache.load(url, || Ok(animation())).unwrap();
        }
        assert_eq!(fs::read_dir(&root.0).unwrap().count(), 0);
    }

    #[test]
    fn redownloads_after_corruption_and_ignores_invalid_responses_and_disk_errors() {
        let root = Temp::new();
        let cache = root.cache();
        let path = cache.path(SEVEN).unwrap();
        assert!(cache.load(SEVEN, || Ok(b"offline".to_vec())).is_err());
        assert!(!path.exists());
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"incomplete").unwrap();
        let bytes = animation();
        let image = cache.load(SEVEN, || Ok(bytes.clone())).unwrap();
        assert_eq!(image.frames.len(), 2);
        assert_eq!(fs::read(path).unwrap(), bytes);

        let invalid_root = root.0.join("file-instead-of-directory");
        fs::write(&invalid_root, []).unwrap();
        let cache = EmoteCache {
            root: Some(invalid_root),
        };
        assert_eq!(cache.load(TWITCH, || Ok(bytes)).unwrap().frames.len(), 2);
    }

    #[test]
    fn eviction_obeys_byte_and_entry_limits_and_keeps_unrelated_files() {
        for (bytes, count) in [(6, 32), (1024, 2)] {
            let root = Temp::new();
            let cache_file = |name: &str| root.0.join(name.repeat(64));
            let older = cache_file("a");
            fs::write(&older, [0; 3]).unwrap();
            File::options()
                .write(true)
                .open(&older)
                .unwrap()
                .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(100))
                .unwrap();
            let newer = cache_file("b");
            fs::write(&newer, [0; 3]).unwrap();
            let unrelated = root.0.join("unrelated.txt");
            fs::write(&unrelated, [0; 20]).unwrap();
            make_room(&root.0, &cache_file("c"), 3, bytes, count).unwrap();
            assert!(!older.exists());
            assert!(newer.exists());
            assert!(unrelated.exists());
        }
    }
}
