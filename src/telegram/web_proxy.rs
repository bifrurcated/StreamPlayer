use super::{
    bridges,
    proxy::{read_target, Destinations},
};
use anyhow::{bail, Context, Result};
use eframe::egui;
use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    process::{Child, Command},
    sync::{oneshot, watch},
    task::JoinSet,
    time::{timeout, timeout_at, Instant},
};

#[derive(Clone, Debug)]
pub(crate) enum Status {
    Connecting { attempt: u8, progress: u8 },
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
        Self::spawn(saved, ctx, false, Destinations::Telegram)
    }

    pub(crate) fn for_twitch(ctx: &egui::Context) -> Result<std::sync::Arc<Self>> {
        use std::sync::{Arc, Mutex, Weak};
        static SHARED: Mutex<Weak<WebProxy>> = Mutex::new(Weak::new());
        let mut shared = SHARED.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(route) = shared
            .upgrade()
            .filter(|r| !matches!(r.status(), Status::Failed))
        {
            return Ok(route);
        }
        let route = Arc::new(Self::spawn(None, ctx.clone(), true, Destinations::Twitch)?);
        *shared = Arc::downgrade(&route);
        Ok(route)
    }

    fn spawn(
        saved: Option<String>,
        ctx: egui::Context,
        force_tor: bool,
        destinations: Destinations,
    ) -> Result<Self> {
        let (tx, status) = watch::channel(Status::Connecting {
            attempt: 1,
            progress: 0,
        });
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
                            result = connect(saved, &tx, &ctx, force_tor, destinations) => result,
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
                *tunnel = Some(Self::spawn(
                    None,
                    ctx.clone(),
                    true,
                    Destinations::Telegram,
                )?);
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
                        Status::Connecting { .. } => {}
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

const BOOTSTRAP_ATTEMPTS: u8 = 3;

pub(crate) fn progress_label(attempt: u8, progress: u8) -> String {
    let tor = format!("Tor · {progress}%");
    if attempt == 1 {
        tor
    } else {
        crate::i18n::format(
            "Переподключение · {0}",
            &[format!("{tor} ({attempt}/{BOOTSTRAP_ATTEMPTS})")],
        )
    }
}

fn report_progress(status: &watch::Sender<Status>, ctx: &egui::Context, attempt: u8, progress: u8) {
    crate::diagnostics::log(
        serde_json::json!({"event":"tor-bootstrap","attempt":attempt,"progress":progress}),
    );
    status.send_replace(Status::Connecting { attempt, progress });
    ctx.request_repaint();
}

async fn wait_for_circuit<R: tokio::io::AsyncBufRead + Unpin>(
    log: &mut tokio::io::Split<R>,
    destinations: Destinations,
    mut report: impl FnMut(u8),
    stall_limit: Duration,
    final_stall_limit: Duration,
) -> Result<SocketAddr> {
    let (start_probe, listener_at_95) = oneshot::channel::<SocketAddr>();
    let notices = async {
        let mut start_probe = Some(start_probe);
        let mut progress = 0;
        let mut listener = None;
        let mut deadline = Instant::now() + stall_limit;
        while let Some(bytes) = timeout_at(deadline, log.next_segment())
            .await
            .context("Tor bootstrap stopped progressing")??
        {
            let line = String::from_utf8_lossy(&bytes);
            if line.contains("listener connection (ready) on ") {
                if let Some(address) = line
                    .split_whitespace()
                    .last()
                    .and_then(|s| s.parse::<SocketAddr>().ok())
                    .filter(|s| s.ip().is_loopback())
                {
                    listener = Some(address);
                }
            }
            if let Some(pct) = line
                .split_once("Bootstrapped ")
                .and_then(|(_, s)| s.split_once('%'))
                .and_then(|(n, _)| n.parse::<u8>().ok())
                .filter(|&n| n > progress && n <= 100)
            {
                progress = pct;
                deadline = Instant::now()
                    + if pct >= 95 {
                        final_stall_limit
                    } else {
                        stall_limit
                    };
                report(pct);
            }
            if let Some(address) = listener {
                if progress == 100 {
                    return Ok(address);
                }
                if progress >= 95 {
                    if let Some(start) = start_probe.take() {
                        let _ = start.send(address);
                    }
                }
            }
        }
        bail!("Tor exited during bootstrap");
    };
    // Some circuits can already carry traffic while Tor still reports 95%.
    // Queue one real CONNECT. A listening local port alone is insufficient.
    let probe = async {
        let address = listener_at_95.await?;
        let mut socket = TcpStream::connect(address).await?;
        let host = match destinations {
            Destinations::Twitch => "gql.twitch.tv",
            Destinations::Telegram => "web.telegram.org",
        };
        socket
            .write_all(
                format!("CONNECT {host}:443 HTTP/1.1\r\nHost: {host}:443\r\n\r\n").as_bytes(),
            )
            .await?;
        let mut line = String::new();
        BufReader::new(socket.take(256))
            .read_line(&mut line)
            .await?;
        anyhow::ensure!(
            matches!(
                line.split_ascii_whitespace().next(),
                Some("HTTP/1.0" | "HTTP/1.1")
            ) && line.split_ascii_whitespace().nth(1) == Some("200"),
            "Tor tunnel unavailable"
        );
        Ok::<_, anyhow::Error>(address)
    };
    tokio::select! {
        result = notices => result,
        Ok(address) = probe => Ok(address),
    }
}

async fn start_tor(
    state: &Path,
    attempt: u8,
    destinations: Destinations,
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
    let ready = timeout(
        Duration::from_secs(150),
        wait_for_circuit(
            &mut log,
            destinations,
            |pct| report_progress(status, ctx, attempt, pct),
            Duration::from_secs(90),
            Duration::from_secs(25),
        ),
    )
    .await
    .context("Tor bootstrap timed out")
    .and_then(|result| result);
    match ready {
        Ok(address) => {
            // Drain notices for the process lifetime so a full pipe cannot stall Tor.
            tokio::spawn(async move { while let Ok(Some(_)) = log.next_segment().await {} });
            Ok((child, address))
        }
        Err(error) => {
            // Wait for the data directory lock to be released before the next attempt.
            let _ = child.kill().await;
            Err(error)
        }
    }
}

async fn bootstrap(
    state: &Path,
    destinations: Destinations,
    status: &watch::Sender<Status>,
    ctx: &egui::Context,
) -> Result<(Child, SocketAddr)> {
    let mut lines = bridges::discover().await.unwrap_or_default();
    for attempt in 1..=BOOTSTRAP_ATTEMPTS {
        report_progress(status, ctx, attempt, 0);
        if attempt > 1 {
            // Switch between a WebTunnel bridge and a direct Tor connection.
            // Discover fresh bridges if the previous attempt already tried direct Tor.
            lines = if lines.is_empty() {
                bridges::discover().await.unwrap_or_default()
            } else {
                Vec::new()
            };
        }
        match start_tor(state, attempt, destinations, &lines, status, ctx).await {
            Ok(route) => return Ok(route),
            Err(error)
                if attempt == BOOTSTRAP_ATTEMPTS
                    || error.chain().any(|cause| {
                        cause.downcast_ref::<std::io::Error>().is_some_and(|e| {
                            matches!(
                                e.kind(),
                                std::io::ErrorKind::NotFound | std::io::ErrorKind::PermissionDenied
                            )
                        })
                    }) =>
            {
                return Err(error)
            }
            Err(_) => {}
        }
    }
    unreachable!()
}

async fn tunnel(
    stream: TcpStream,
    tor: Option<SocketAddr>,
    destinations: Destinations,
) -> Result<()> {
    let mut browser = BufReader::new(stream);
    let Ok(Ok(Some(host))) = timeout(
        Duration::from_secs(10),
        read_target(&mut browser, destinations),
    )
    .await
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
    force_tor: bool,
    destinations: Destinations,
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
    if force_tor || !can_open_telegram(None).await {
        let state = crate::app_data::directory()
            .join("TelegramWebProxy")
            .join(local.port().to_string());
        let (process, address) = timeout(
            Duration::from_secs(240),
            bootstrap(&state, destinations, status, ctx),
        )
        .await
        .context("Tor bootstrap timed out")??;
        // Tor reported a working circuit. Let the actual page request use it
        // without imposing the shorter direct-route discovery timeout on it.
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
                sessions.spawn(tunnel(accepted?.0,upstream,destinations));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::duplex;

    #[tokio::test]
    async fn repeated_95_percent_notices_do_not_extend_the_bootstrap_deadline() {
        let (read, mut write) = duplex(1024);
        let writer = tokio::spawn(async move {
            loop {
                if write
                    .write_all(b"Bootstrapped 95% (circuit_create)\n")
                    .await
                    .is_err()
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        });
        let mut log = BufReader::new(read).split(b'\n');
        let mut progress = Vec::new();
        let retry = wait_for_circuit(
            &mut log,
            Destinations::Twitch,
            |p| progress.push(p),
            Duration::from_secs(2),
            Duration::from_millis(50),
        );
        assert!(timeout(Duration::from_secs(1), retry)
            .await
            .unwrap()
            .is_err());
        writer.abort();
        assert_eq!(progress, [95]);
    }

    #[tokio::test]
    async fn usable_tunnel_opens_at_95_percent_but_a_failed_connect_does_not() {
        for (reply, ready) in [
            ("200 Connection established", true),
            ("503 Unavailable", false),
        ] {
            let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let address = listener.local_addr().unwrap();
            let serve = tokio::spawn(async move {
                let (stream, _) = listener.accept().await.unwrap();
                let mut stream = BufReader::new(stream);
                let mut first = String::new();
                stream.read_line(&mut first).await.unwrap();
                assert_eq!(first.trim_end(), "CONNECT gql.twitch.tv:443 HTTP/1.1");
                stream
                    .get_mut()
                    .write_all(format!("HTTP/1.0 {reply}\r\n\r\n").as_bytes())
                    .await
                    .unwrap();
            });
            let (read, mut write) = duplex(1024);
            write.write_all(format!("Opened HTTP tunnel listener connection (ready) on {address}\nBootstrapped 95% (circuit_create)\n").as_bytes()).await.unwrap();
            let mut log = BufReader::new(read).split(b'\n');
            let limit = Duration::from_millis(300);
            let result =
                wait_for_circuit(&mut log, Destinations::Twitch, |_| {}, limit, limit).await;
            assert_eq!(result.ok(), ready.then_some(address));
            serve.await.unwrap();
        }
    }

    #[tokio::test]
    async fn a_new_attempt_waits_for_a_complete_circuit_and_the_local_listener() {
        let bytes = b"Bootstrapped 95% (circuit_create)\nOpened HTTP tunnel listener connection (ready) on 127.0.0.1:10023\nBootstrapped 100% (done)\n";
        let mut log = BufReader::new(&bytes[..]).split(b'\n');
        let mut progress = Vec::new();
        let limit = Duration::from_secs(1);
        let address = wait_for_circuit(
            &mut log,
            Destinations::Twitch,
            |p| progress.push(p),
            limit,
            limit,
        )
        .await
        .unwrap();
        assert_eq!(address, SocketAddr::from(([127, 0, 0, 1], 10023)));
        assert_eq!(progress, [95, 100]);
    }
}
