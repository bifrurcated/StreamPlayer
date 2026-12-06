use anyhow::{ensure, Context, Result};
use eframe::egui;
use reqwest::{blocking::Client, redirect::Policy};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{Read, Write},
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc, Arc,
    },
    time::Duration,
};

const REPO: &str = "bifrurcated/StreamPlayer";
const MAX_PACKAGE: u64 = 250 * 1024 * 1024;
const VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(test)]
mod tests {
    use super::*;
    fn example() -> GithubRelease {
        GithubRelease {
            tag_name: "v0.5.11".into(),
            draft: false,
            prerelease: false,
            assets: vec![Asset {
                name: "StreamPlayer-0.5.11-windows-x64.zip".into(),
                size: 3,
                digest: Some(format!("sha256:{:x}", Sha256::digest(b"zip"))),
            }],
        }
    }
    #[test]
    fn accepts_only_newer_stable_portable_packages_with_a_digest() {
        assert!(example().newer("0.5.9").unwrap().is_some());
        for installed in ["0.5.11", "0.10.0", "1.0.0"] {
            assert!(example().newer(installed).unwrap().is_none());
        }
        let mut rel = example();
        rel.prerelease = true;
        assert!(rel.newer("0.5.9").is_err());
        let mut rel = example();
        rel.assets[0].digest = None;
        assert!(rel.newer("0.5.9").is_err());
        let mut rel = example();
        rel.tag_name = "v0.6.0/other".into();
        assert!(rel.newer("0.5.9").is_err());
    }
    #[test]
    fn checks_both_download_size_and_bytes_before_unpacking() {
        let release = example().newer("0.5.9").unwrap().unwrap();
        for data in [b"zip".as_slice(), b"zi", b"big", b"zip!"] {
            let result = copy_verified(data, std::io::sink(), &release, &AtomicU64::new(0));
            assert_eq!(result.is_ok(), data == b"zip");
        }
    }
}

#[derive(Deserialize)]
struct GithubRelease {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    size: u64,
    digest: Option<String>,
}

struct Release {
    version: String,
    size: u64,
    digest: String,
}

fn version(raw: &str) -> Result<[u32; 3]> {
    let mut parts = raw.split('.');
    let mut out = [0; 3];
    for part in &mut out {
        let n = parts.next().context("Invalid version")?;
        *part = n.parse()?;
        ensure!(part.to_string() == n, "Invalid version");
    }
    ensure!(parts.next().is_none(), "Invalid version");
    Ok(out)
}

impl GithubRelease {
    fn newer(self, installed: &str) -> Result<Option<Release>> {
        ensure!(!self.draft && !self.prerelease, "Expected a stable release");
        let tag = self
            .tag_name
            .strip_prefix('v')
            .context("Invalid release tag")?;
        if version(tag)? <= version(installed)? {
            return Ok(None);
        }
        let name = format!("StreamPlayer-{tag}-windows-x64.zip");
        let asset = self
            .assets
            .into_iter()
            .find(|a| a.name == name)
            .context("Missing portable ZIP")?;
        ensure!((1..=MAX_PACKAGE).contains(&asset.size), "Invalid ZIP size");
        let digest = asset
            .digest
            .as_deref()
            .and_then(|s| s.strip_prefix("sha256:"))
            .context("Missing SHA-256")?;
        ensure!(
            digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit()),
            "Invalid SHA-256"
        );
        Ok(Some(Release {
            version: tag.to_owned(),
            size: asset.size,
            digest: digest.to_ascii_lowercase(),
        }))
    }
}

fn client() -> Result<Client> {
    Ok(Client::builder()
        .https_only(true)
        .user_agent(concat!("StreamPlayer/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(10))
        .redirect(Policy::custom(|r| {
            if r.previous().len() < 5
                && matches!(
                    r.url().host_str(),
                    Some(
                        "github.com"
                            | "release-assets.githubusercontent.com"
                            | "objects.githubusercontent.com"
                    )
                )
                && r.url().scheme() == "https"
            {
                r.follow()
            } else {
                r.error("Unexpected update redirect")
            }
        }))
        .build()?)
}

fn latest() -> Result<Option<Release>> {
    let response = client()?
        .get(format!(
            "https://api.github.com/repos/{REPO}/releases/latest"
        ))
        .timeout(Duration::from_secs(25))
        .send()?
        .error_for_status()?;
    let release: GithubRelease = serde_json::from_reader(response.take(1024 * 1024))?;
    release.newer(VERSION)
}

fn copy_verified(
    mut input: impl Read,
    mut output: impl Write,
    release: &Release,
    done: &AtomicU64,
) -> Result<()> {
    let mut hash = Sha256::new();
    let mut total = 0;
    let mut buffer = [0; 64 * 1024];
    loop {
        let n = input.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        total += n as u64;
        ensure!(total <= release.size, "ZIP exceeds expected size");
        output.write_all(&buffer[..n])?;
        hash.update(&buffer[..n]);
        done.store(total, Ordering::Relaxed);
    }
    ensure!(
        total == release.size && format!("{:x}", hash.finalize()) == release.digest,
        "ZIP failed SHA-256 or size verification"
    );
    Ok(())
}

struct Prepared {
    directory: PathBuf,
    version: String,
    applying: bool,
}

impl Drop for Prepared {
    fn drop(&mut self) {
        if !self.applying {
            let _ = fs::remove_dir_all(&self.directory);
        }
    }
}

impl Prepared {
    fn command(&self, phase: &str) -> Result<Command> {
        let system = std::env::var_os("SystemRoot").context("Missing Windows directory")?;
        let mut cmd =
            Command::new(Path::new(&system).join("System32/WindowsPowerShell/v1.0/powershell.exe"));
        cmd.args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
        ])
        .arg(self.directory.join("update.ps1"))
        .arg(phase)
        .arg(&self.version)
        .arg(std::process::id().to_string())
        .arg(crate::app_data::directory().join("update-error.txt"))
        .creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW)
        .stdin(Stdio::null());
        Ok(cmd)
    }
    fn download(release: Release, done: Arc<AtomicU64>) -> Result<Self> {
        let exe = std::env::current_exe()?;
        ensure!(
            exe.file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case("stream-player.exe")),
            "Expected stream-player.exe"
        );
        let dir = exe
            .parent()
            .context("Missing installation directory")?
            .join(format!(".sp-update-{:016x}", rand::random::<u64>()));
        fs::create_dir(&dir)?;
        let stage = Self {
            directory: dir,
            version: release.version.clone(),
            applying: false,
        };
        let tag = &release.version;
        let response = client()?.get(format!("https://github.com/{REPO}/releases/download/v{tag}/StreamPlayer-{tag}-windows-x64.zip"))
            .timeout(Duration::from_secs(600)).send()?.error_for_status()?;
        copy_verified(
            response,
            File::create(stage.directory.join("package.zip"))?,
            &release,
            &done,
        )?;
        fs::write(
            stage.directory.join("update.ps1"),
            include_bytes!("../packaging/install-update.ps1"),
        )?;
        let result = stage.command("Prepare")?.output()?;
        ensure!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr).trim()
        );
        Ok(stage)
    }
    fn install(&mut self) -> Result<()> {
        self.command("Install")?.spawn()?;
        self.applying = true;
        Ok(())
    }
}

enum View {
    Idle,
    Checking,
    Current,
    Available(Release),
    Downloading(Arc<AtomicU64>, u64),
    Ready(Prepared),
    Error(String),
}

pub(crate) struct Updater {
    view: View,
    pending: Option<mpsc::Receiver<Result<View>>>,
}

impl Updater {
    pub fn new(auto: bool, ctx: &egui::Context) -> Self {
        let mut updater = Self {
            view: View::Idle,
            pending: None,
        };
        if !crate::OFFICIAL_ONLY {
            let error = crate::app_data::directory().join("update-error.txt");
            if let Ok(message) = fs::read_to_string(&error) {
                updater.view = View::Error(message);
                let _ = fs::remove_file(error);
            } else if auto {
                updater.check(ctx);
            }
        }
        updater
    }
    fn start(&mut self, ctx: &egui::Context, work: impl FnOnce() -> Result<View> + Send + 'static) {
        let (tx, rx) = mpsc::channel();
        self.pending = Some(rx);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(work());
            ctx.request_repaint();
        });
    }
    fn check(&mut self, ctx: &egui::Context) {
        self.view = View::Checking;
        self.start(ctx, || Ok(latest()?.map_or(View::Current, View::Available)));
    }
    pub fn poll(&mut self) {
        if let Some(rx) = &self.pending {
            self.view = match rx.try_recv() {
                Ok(Ok(view)) => view,
                Ok(Err(e)) => View::Error(format!("{e:#}")),
                Err(mpsc::TryRecvError::Empty) => return,
                Err(e) => View::Error(e.to_string()),
            };
            self.pending = None;
        }
    }
    pub fn available(&self) -> bool {
        matches!(self.view, View::Available(_) | View::Ready(_))
    }
    pub fn show(&mut self, ui: &mut egui::Ui) {
        use crate::i18n::text;
        match &mut self.view {
            View::Checking => {
                ui.spinner();
            }
            View::Downloading(done, total) => {
                ui.add(
                    egui::ProgressBar::new(done.load(Ordering::Relaxed) as f32 / *total as f32)
                        .show_percentage(),
                );
            }
            View::Ready(stage) => {
                if ui.button(text("Установить и перезапустить")).clicked() {
                    match stage.install() {
                        Ok(()) => ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close),
                        Err(e) => self.view = View::Error(e.to_string()),
                    }
                }
            }
            View::Available(release) => {
                if ui
                    .button(format!(
                        "{} · v{}",
                        text("Скачать обновление"),
                        release.version
                    ))
                    .clicked()
                {
                    let View::Available(release) = std::mem::replace(&mut self.view, View::Idle)
                    else {
                        unreachable!()
                    };
                    let done = Arc::new(AtomicU64::new(0));
                    self.view = View::Downloading(done.clone(), release.size);
                    self.start(ui.ctx(), move || {
                        Prepared::download(release, done).map(View::Ready)
                    });
                }
            }
            other => {
                match other {
                    View::Current => {
                        ui.label(text("Установлена последняя версия"));
                    }
                    View::Error(message) => {
                        ui.label(format!("{} · {message}", text("Ошибка обновления")));
                    }
                    _ => (),
                }
                if ui.button(text("Проверить обновления")).clicked() {
                    self.check(ui.ctx());
                }
            }
        }
    }
}
