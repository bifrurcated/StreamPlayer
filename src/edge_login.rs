use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Write,
    os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
};
use windows_sys::Win32::{
    Foundation::{ERROR_INVALID_PARAMETER, FILETIME, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::Threading::{
        GetProcessTimes, OpenProcess, WaitForSingleObject, PROCESS_QUERY_LIMITED_INFORMATION,
        PROCESS_SYNCHRONIZE,
    },
};

/// A reference to a profile created by Stream Player. Never accept a filesystem
/// path from the account file or fall back to the viewer's regular browser profile.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub(crate) struct EdgeProfile(u128);

impl TryFrom<String> for EdgeProfile {
    type Error = &'static str;
    fn try_from(id: String) -> std::result::Result<Self, Self::Error> {
        if id.len() == 32
            && id
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            Ok(Self(u128::from_str_radix(&id, 16).map_err(|_| {
                crate::i18n::text("Некорректный идентификатор профиля Stream Player")
            })?))
        } else {
            Err(crate::i18n::text(
                "Некорректный идентификатор профиля Stream Player",
            ))
        }
    }
}

impl From<EdgeProfile> for String {
    fn from(profile: EdgeProfile) -> Self {
        format!("{:032x}", profile.0)
    }
}

const TAG: &str = ".twitch-desk";
const OWNER: &str = "owner";

fn profile_root() -> Result<PathBuf> {
    let app = crate::app_data::local()
        .context(crate::i18n::text("Нет папки локальных данных Windows"))?;
    let root = app.join("EdgeSessions");
    for folder in [&app, &root] {
        match fs::create_dir(folder) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => {
                return Err(error).context(crate::i18n::text(
                    "Не удалось создать папку профилей Stream Player",
                ))
            }
        }
        check_directory(folder)?;
    }
    Ok(root)
}

fn check_directory(path: &Path) -> Result<()> {
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    let metadata = fs::symlink_metadata(path)
        .context(crate::i18n::text("Папка профиля Stream Player недоступна"))?;
    ensure!(
        metadata.is_dir() && metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
        "{}",
        crate::i18n::text("Для входа нужна отдельная папка профиля Stream Player")
    );
    Ok(())
}

impl EdgeProfile {
    pub fn create() -> Result<Self> {
        let root = profile_root()?;
        let profile = Self(rand::random());
        let id = String::from(profile);
        let folder = root.join(&id);
        fs::create_dir(&folder)?;
        let markers = folder.join(TAG);
        let initialize = || -> Result<()> {
            fs::create_dir(&markers)?;
            fs::File::create_new(markers.join(OWNER))?.write_all(id.as_bytes())?;
            fs::File::create_new(root.join(format!(".{id}.lease")))?;
            Ok(())
        };
        if let Err(error) = initialize() {
            let _ = fs::remove_file(markers.join(OWNER));
            let _ = fs::remove_dir(&markers);
            let _ = fs::remove_dir(&folder);
            return Err(error);
        }
        Ok(profile)
    }

    pub fn path(&self) -> Result<PathBuf> {
        let id = String::from(*self);
        let path = profile_root()?.join(&id);
        check_directory(&path)?;
        check_directory(&path.join(TAG))?;
        let marker = path.join(TAG).join(OWNER);
        let meta = fs::symlink_metadata(&marker)?;
        ensure!(
            meta.is_file()
                && meta.file_attributes() & 0x400 == 0
                && meta.len() == 32
                && fs::read(marker)? == id.as_bytes(),
            "{}",
            crate::i18n::text("Профиль не принадлежит Stream Player")
        );
        Ok(path)
    }

    pub fn record_webview(&self, pid: u32) -> Result<()> {
        let h =
            process_handle(pid)?.context(crate::i18n::text("Процесс WebView2 уже завершился"))?;
        let created = creation_time(h.as_raw_handle())?;
        let name = format!("wv-{pid}-{created:016x}");
        fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.path()?.join(TAG).join(name))?;
        Ok(())
    }

    fn has_live_owner(&self) -> Result<bool> {
        for item in fs::read_dir(self.path()?.join(TAG))? {
            let item = item?;
            let name = item.file_name();
            let Some((kind, identity)) = name.to_str().and_then(|s| s.split_once('-')) else {
                continue;
            };
            if !matches!(kind, "pid" | "chrome" | "wv") {
                continue;
            }
            let (pid, time) = identity
                .split_once('-')
                .context(crate::i18n::text("Повреждена отметка процесса профиля"))?;
            if live_process(pid.parse()?, u64::from_str_radix(time, 16)?)? {
                return Ok(true);
            }
            let _ = fs::remove_file(item.path());
        }
        Ok(false)
    }

    fn lease_path(&self) -> Result<PathBuf> {
        Ok(profile_root()?.join(format!(".{}.lease", String::from(*self))))
    }

    pub fn webview_lease(&self) -> Result<fs::File> {
        let lease = fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(self.lease_path()?)?;
        ensure!(
            !self.path()?.join(TAG).join("retired").exists(),
            "{}",
            crate::i18n::text("Сеанс Twitch уже завершён")
        );
        Ok(lease)
    }

    pub fn retire(&self) -> Result<()> {
        let flag = self.path()?.join(TAG).join("retired");
        fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(flag)?;
        self.try_cleanup()
    }

    pub fn collect_retired() -> Result<()> {
        for item in fs::read_dir(profile_root()?)? {
            let item = item?;
            let Ok(profile) = Self::try_from(item.file_name().to_string_lossy().into_owned())
            else {
                continue;
            };
            if item.path().join(TAG).join("retired").is_file() {
                profile.try_cleanup()?;
            }
        }
        Ok(())
    }

    fn try_cleanup(&self) -> Result<()> {
        let path = self.path()?;
        let lock = self.lease_path()?;
        let lease = match fs::OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0)
            .open(&lock)
        {
            Ok(file) => file,
            Err(error) if error.raw_os_error() == Some(32) => return Ok(()), // ERROR_SHARING_VIOLATION
            Err(error) => return Err(error.into()),
        };
        if path.join(TAG).join("starting").exists() || self.has_live_owner()? {
            return Ok(());
        }
        ensure!(
            path.join(TAG).join("retired").is_file(),
            "{}",
            crate::i18n::text("Аккаунт всё ещё активен")
        );
        ensure!(
            path.canonicalize()?.parent() == Some(profile_root()?.canonicalize()?.as_path()),
            "{}",
            crate::i18n::text("Путь профиля изменился")
        );
        fs::remove_dir_all(path).context(crate::i18n::text(
            "Не удалось удалить данные отдельного профиля Stream Player",
        ))?;
        drop(lease);
        let _ = fs::remove_file(lock);
        Ok(())
    }
}

fn creation_time(handle: HANDLE) -> Result<u64> {
    let mut times: [FILETIME; 4] = unsafe { std::mem::zeroed() };
    let [created, exited, kernel, user] = &mut times;
    if unsafe { GetProcessTimes(handle, created, exited, kernel, user) } == 0 {
        return Err(std::io::Error::last_os_error()).context(crate::i18n::text(
            "Не удалось проверить время запуска браузера",
        ));
    }
    Ok((u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
}

fn process_handle(pid: u32) -> Result<Option<OwnedHandle>> {
    let handle = unsafe {
        OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
            0,
            pid,
        )
    };
    if handle.is_null() {
        let error = std::io::Error::last_os_error();
        if error.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) {
            return Ok(None);
        }
        return Err(error).context(crate::i18n::text("Не удалось проверить процесс браузера"));
    }
    Ok(Some(unsafe { OwnedHandle::from_raw_handle(handle) }))
}

fn live_process(pid: u32, expected_created: u64) -> Result<bool> {
    let Some(handle) = process_handle(pid)? else {
        return Ok(false);
    };
    match unsafe { WaitForSingleObject(handle.as_raw_handle(), 0) } {
        WAIT_OBJECT_0 => return Ok(false),
        WAIT_TIMEOUT => {}
        _ => {
            return Err(std::io::Error::last_os_error()).context(crate::i18n::text(
                "Не удалось проверить состояние процесса браузера",
            ))
        }
    }
    // These identities were recorded from a live handle. A process with the same
    // PID and creation time still owns the directory even if its installation
    // path changed (update/uninstall) since the launch.
    Ok(creation_time(handle.as_raw_handle())? == expected_created)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn account_files_only_name_our_profiles() {
        let id = "0123456789abcdef0123456789abcdef";
        let profile = EdgeProfile::try_from(id.to_owned()).unwrap();
        let json = serde_json::to_string(&profile).unwrap();
        assert_eq!(serde_json::from_str::<EdgeProfile>(&json).unwrap(), profile);
        for invalid in [
            r"C:\Users\profile",
            "../User Data",
            "Default",
            "A123456789abcdef0123456789abcdef",
        ] {
            assert!(
                serde_json::from_value::<EdgeProfile>(serde_json::Value::from(invalid)).is_err()
            );
        }
    }

    fn create_fixture() -> EdgeProfile {
        let root = profile_root().unwrap();
        let profile = EdgeProfile(rand::random());
        let id = String::from(profile);
        let folder = root.join(&id);
        fs::create_dir(&folder).unwrap();
        fs::create_dir(folder.join(TAG)).unwrap();
        fs::File::create_new(folder.join(TAG).join(OWNER))
            .unwrap()
            .write_all(id.as_bytes())
            .unwrap();
        fs::File::create_new(root.join(format!(".{id}.lease"))).unwrap();
        profile
    }

    #[test]
    #[ignore = "requires a fresh LOCALAPPDATA under target"]
    fn cleanup_defers_for_leases_and_preserves_unrelated_profiles() {
        let root = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap())
            .canonicalize()
            .unwrap();
        assert_eq!(
            root.parent().unwrap(),
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("target")
                .canonicalize()
                .unwrap()
        );
        assert!(root
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("profile-test-"));
        assert!(root.read_dir().unwrap().next().is_none());
        let keep = create_fixture();
        let remove = create_fixture();
        let folder = remove.path().unwrap();
        let lease = remove.webview_lease().unwrap();
        remove.retire().unwrap();
        assert!(folder.exists());
        drop(lease);
        let pid = std::process::id();
        let handle = process_handle(pid).unwrap().unwrap();
        let started = creation_time(handle.as_raw_handle()).unwrap();
        for prefix in ["chrome", "pid", "wv"] {
            let marker = folder
                .join(TAG)
                .join(format!("{prefix}-{pid}-{started:016x}"));
            fs::File::create_new(&marker).unwrap();
            EdgeProfile::collect_retired().unwrap();
            assert!(folder.exists(), "{prefix} owner is still running");
            fs::remove_file(marker).unwrap();
        }
        EdgeProfile::collect_retired().unwrap();
        assert!(!folder.exists());
        let keep_folder = keep.path().unwrap();
        let marker = keep_folder.join(TAG).join(OWNER);
        fs::write(&marker, String::from(remove)).unwrap();
        assert!(keep.retire().is_err());
        assert!(keep_folder.exists());
        fs::write(marker, String::from(keep)).unwrap();
        keep.retire().unwrap();
        assert!(!keep_folder.exists());
    }
}
