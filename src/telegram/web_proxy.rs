use super::{bridges, proxy::read_target};
use anyhow::{bail, Context, Result};
use eframe::egui;
use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    process::{Child, Command},
    sync::{oneshot, watch},
    task::JoinSet,
    time::timeout,
};

#[derive(Clone, Debug)]
pub(crate) enum Status {
    Connecting(u8),
    Ready(String),
    Failed,
}

// Dropping the view cancels discovery, the listener, and every open tunnel.
pub(crate) struct WebProxy {
    status: watch::Receiver<Status>,
    _cancel: oneshot::Sender<()>,
}

impl WebProxy {
    pub fn start(saved: Option<String>, ctx: egui::Context) -> Result<Self> {
        Self::spawn(saved, ctx, false)
    }

    fn spawn(saved: Option<String>, ctx: egui::Context, public_feed: bool) -> Result<Self> {
        let (tx, status) = watch::channel(Status::Connecting(0));
        let (cancel, stopped) = oneshot::channel();
        std::thread::Builder::new()
            .name("telegram-web-proxy".into())
            .spawn(move || {
                let result = (|| -> Result<()> {
                    let runtime = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()?;
                    runtime.block_on(async {
                        tokio::select! {
                            _ = stopped => Ok(()),
                            result = connect(saved, &tx, &ctx, public_feed) => result,
                        }
                    })
                })();
                if let Err(_error) = result {
                    #[cfg(test)]
                    eprintln!("Telegram Web proxy: {_error:#}");
                    tx.send_replace(Status::Failed);
                    ctx.request_repaint();
                }
            })?;
        Ok(Self {
            status,
            _cancel: cancel,
        })
    }

    pub fn status(&self) -> Status {
        self.status.borrow().clone()
    }

    // A feed worker may outlive its view. Only the view owns the tunnel. When
    // it closes, the watch channel wakes the worker and cancels bootstrapping.
    pub(super) fn for_feed(
        owner: &std::sync::Weak<std::sync::Mutex<Option<Self>>>,
        ctx: &egui::Context,
    ) -> Result<String> {
        let mut status = {
            let owner = owner.upgrade().context("reader closed")?;
            let mut tunnel = owner.lock().unwrap_or_else(|p| p.into_inner());
            if tunnel
                .as_ref()
                .is_none_or(|p| matches!(p.status(), Status::Failed))
            {
                *tunnel = Some(Self::spawn(None, ctx.clone(), true)?);
            }
            tunnel.as_ref().unwrap().status.clone()
        };
        tokio::runtime::Builder::new_current_thread()
            .build()?
            .block_on(async {
                loop {
                    match status.borrow_and_update().clone() {
                        Status::Failed => bail!("Telegram transport unavailable"),
                        Status::Ready(address) => return Ok(address),
                        Status::Connecting(_) => {}
                    }
                    status.changed().await.context("reader closed")?;
                }
            })
    }
}

async fn can_open_telegram(proxy: Option<&str>) -> bool {
    let mut builder = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(7));
    if let Some(proxy) = proxy {
        let remote_dns = proxy
            .strip_prefix("socks5://")
            .map(|h| format!("socks5h://{h}"));
        let Ok(route) = reqwest::Proxy::all(remote_dns.as_deref().unwrap_or(proxy)) else {
            return false;
        };
        builder = builder.proxy(route);
    }
    let Ok(client) = builder.build() else {
        return false;
    };
    client
        .get("https://web.telegram.org/k/")
        .send()
        .await
        .is_ok_and(|r| r.status().is_success())
}

fn runtime_dir() -> Result<PathBuf> {
    let exe = std::env::current_exe()?;
    let dir = exe.parent().context("missing application directory")?;
    #[cfg(test)]
    let dir = dir
        .ancestors()
        .find(|dir| dir.join("telegram-runtime/tor.exe").is_file())
        .unwrap_or(dir);
    Ok(dir.join("telegram-runtime"))
}

async fn start_tor(
    state: &Path,
    bridges: &[String],
    status: &watch::Sender<Status>,
    ctx: &egui::Context,
) -> Result<(Child, SocketAddr)> {
    let runtime = runtime_dir()?;
    std::fs::create_dir_all(state)?;
    let mut config = String::from(
        "ClientOnly 1\nSocksPort 0\nHTTPTunnelPort auto\nAvoidDiskWrites 1\nLog notice stdout\n",
    );
    if !bridges.is_empty() {
        config.push_str("UseBridges 1\nClientTransportPlugin webtunnel exec ./lyrebird.exe\n");
        for line in bridges {
            config.push_str(&format!("Bridge {line}\n"));
        }
    }
    let mut child = Command::new(runtime.join("tor.exe"))
        .current_dir(&runtime)
        .args(["-f", "-", "--DataDirectory"])
        .arg(state)
        .args([
            "--__OwningControllerProcess",
            &std::process::id().to_string(),
        ])
        .creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW)
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context("could not start the bundled Tor runtime")?;
    let mut stdin = child.stdin.take().context("missing tor stdin")?;
    stdin.write_all(config.as_bytes()).await?;
    drop(stdin);
    // The Windows runtime can include local-code-page paths in notices.
    let mut log = BufReader::new(child.stdout.take().context("missing tor stdout")?).split(b'\n');
    let mut listener = None;
    while let Some(bytes) = log.next_segment().await? {
        let line = String::from_utf8_lossy(&bytes);
        if let Some(pct) = line
            .split_once("Bootstrapped ")
            .and_then(|(_, s)| s.split_once('%'))
            .and_then(|(n, _)| n.parse::<u8>().ok())
        {
            status.send_replace(Status::Connecting(pct));
            ctx.request_repaint();
        }
        if line.contains("listener connection (ready) on ") {
            if let Some(address) = line
                .split_whitespace()
                .last()
                .and_then(|s| s.parse::<SocketAddr>().ok())
            {
                if address.ip().is_loopback() {
                    listener = Some(address);
                }
            }
        }
        if line.contains("Bootstrapped 100%") {
            let address = listener.context("missing tor listener")?;
            // Continue draining notices until the child exits, even with a busy connection.
            tokio::spawn(async move { while let Ok(Some(_)) = log.next_segment().await {} });
            return Ok((child, address));
        }
    }
    bail!("Tor exited during bootstrap");
}

async fn tunnel(stream: TcpStream, tor: Option<SocketAddr>) -> Result<()> {
    let mut browser = BufReader::new(stream);
    let Ok(Ok(Some(host))) = timeout(Duration::from_secs(10), read_target(&mut browser)).await
    else {
        browser
            .write_all(b"HTTP/1.1 403 Forbidden\r\nConnection: close\r\n\r\n")
            .await?;
        return Ok(());
    };
    let connection = async {
        if let Some(address) = tor {
            let mut socket = TcpStream::connect(address).await?;
            socket
                .write_all(
                    format!("CONNECT {host}:443 HTTP/1.1\r\nHost: {host}:443\r\n\r\n").as_bytes(),
                )
                .await?;
            Ok(socket)
        } else {
            TcpStream::connect((host.as_str(), 443)).await
        }
    };
    let Ok(Ok(mut upstream)) = timeout(Duration::from_secs(15), connection).await else {
        browser
            .write_all(b"HTTP/1.1 502 Bad Gateway\r\nConnection: close\r\n\r\n")
            .await?;
        return Ok(());
    };
    if tor.is_none() {
        browser
            .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
            .await?;
    }
    tokio::io::copy_bidirectional(&mut browser, &mut upstream).await?;
    Ok(())
}

async fn connect(
    saved: Option<String>,
    status: &watch::Sender<Status>,
    ctx: &egui::Context,
    public_feed: bool,
) -> Result<()> {
    if let Some(proxy) = saved {
        if can_open_telegram(Some(&proxy)).await {
            status.send_replace(Status::Ready(proxy));
            ctx.request_repaint();
            return Ok(());
        }
    }
    let ports = (29204..29220)
        .chain([0])
        .map(|p| SocketAddr::from(([127, 0, 0, 1], p)))
        .collect::<Vec<_>>();
    let listener = TcpListener::bind(ports.as_slice()).await?;
    let local = listener.local_addr()?;
    let mut child = None;
    let mut upstream = None;
    if public_feed || !can_open_telegram(None).await {
        let state = crate::app_data::directory()
            .join("TelegramWebProxy")
            .join(local.port().to_string());
        let lines = bridges::discover().await.unwrap_or_default();
        let (process, address) = timeout(
            Duration::from_secs(240),
            start_tor(&state, &lines, status, ctx),
        )
        .await
        .context("Tor bootstrap timed out")??;
        // The reader validates its own t.me response. Telegram Web and public
        // channel history can be reachable independently.
        if !public_feed {
            anyhow::ensure!(
                can_open_telegram(Some(&format!("http://{address}"))).await,
                "Telegram did not respond through Tor"
            );
        }
        upstream = Some(address);
        child = Some(process);
    }
    status.send_replace(Status::Ready(format!("http://{local}")));
    ctx.request_repaint();
    let mut sessions = JoinSet::new();
    loop {
        tokio::select! {
            _ = async { if let Some(process)=child.as_mut() { let _ = process.wait().await; } else { std::future::pending::<()>().await; } } => bail!("Telegram transport exited"),
            Some(_) = sessions.join_next(), if !sessions.is_empty() => {},
            accepted = listener.accept(), if sessions.len() < 64 => {
                sessions.spawn(tunnel(accepted?.0,upstream));
            }
        }
    }
}
