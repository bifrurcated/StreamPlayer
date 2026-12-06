//! Tor Project's Connection Assist endpoint over its published meek HTTPS reflector.
//! The inner TLS connection authenticates bridges.torproject.org. The reflector
//! only carries configuration traffic, never a Telegram session.
use anyhow::{bail, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD_NO_PAD, Engine};
use reqwest::{redirect::Policy, Client, Response};
use std::{net::SocketAddr, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    time::timeout,
};

const HOST: &str = "bridges.torproject.org";
// From Tor Browser's extensions.torlauncher.bridgedb_targets preference.
const REFLECTOR: &str = "https://1723079976.rsc.cdn77.org/";

async fn body(response: Response) -> Result<Vec<u8>> {
    let mut response = response.error_for_status()?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(
            bytes.len() + chunk.len() <= 128 * 1024,
            "oversized bridge response"
        );
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

// Accept only the documented WebTunnel fields. The result is written as one
// Bridge directive to tor's stdin, so reject every control character up front.
fn bridge_line(line: &str) -> bool {
    if line.len() > 2048 || !line.bytes().all(|b| b == b' ' || b.is_ascii_graphic()) {
        return false;
    }
    let mut words = line.split_ascii_whitespace();
    let valid = words.next() == Some("webtunnel")
        && words
            .next()
            .is_some_and(|s| s.parse::<SocketAddr>().is_ok())
        && words
            .next()
            .is_some_and(|s| s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit()));
    if !valid {
        return false;
    }
    let mut url_found = false;
    for word in words {
        if let Some(raw) = word.strip_prefix("url=") {
            if url_found
                || !url::Url::parse(raw).is_ok_and(|u| {
                    u.scheme() == "https"
                        && u.domain().is_some()
                        && u.username().is_empty()
                        && u.password().is_none()
                })
            {
                return false;
            }
            url_found = true;
        } else if !word
            .strip_prefix("ver=")
            .is_some_and(|v| !v.is_empty() && v.bytes().all(|b| b == b'.' || b.is_ascii_digit()))
        {
            return false;
        }
    }
    url_found
}

async fn settings(client: Client, port: u16) -> Result<Vec<String>> {
    let response = client
        .post(format!("https://{HOST}:{port}/moat/circumvention/settings"))
        .header("Host", HOST)
        .json(&serde_json::json!({"transports":["webtunnel"]}))
        .send()
        .await?;
    let doc: serde_json::Value = serde_json::from_slice(&body(response).await?)?;
    let lines: Vec<_> = doc["settings"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|entry| entry["bridges"]["type"] == "webtunnel")
        .flat_map(|entry| {
            entry["bridges"]["bridge_strings"]
                .as_array()
                .into_iter()
                .flatten()
        })
        .filter_map(|s| s.as_str())
        .filter(|s| bridge_line(s))
        .take(8)
        .map(str::to_owned)
        .collect();
    ensure!(
        !lines.is_empty(),
        "no WebTunnel bridges in Connection Assist"
    );
    Ok(lines)
}

async fn reflected_settings() -> Result<Vec<String>> {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let local = listener.local_addr()?;
    let inner = Client::builder()
        .http1_only()
        .no_proxy()
        .redirect(Policy::none())
        .resolve(HOST, local)
        .build()?;
    let outer = Client::builder()
        .http1_only()
        .no_proxy()
        .redirect(Policy::none())
        .build()?;
    let transfer = async {
        let (mut stream, _) = listener.accept().await?;
        let session = STANDARD_NO_PAD.encode(rand::random::<[u8; 16]>());
        let mut buf = [0; 16 * 1024];
        loop {
            let n = match timeout(Duration::from_millis(150), stream.read(&mut buf)).await {
                Ok(Ok(0)) => bail!("connection closed during bridge discovery"),
                Ok(result) => result?,
                Err(_) => 0,
            };
            let response = outer
                .post(REFLECTOR)
                .header("X-Session-Id", &session)
                .header("Content-Type", "application/octet-stream")
                .body(buf[..n].to_vec())
                .send()
                .await?;
            stream.write_all(&body(response).await?).await?;
        }
    };
    tokio::select! { result = settings(inner,local.port()) => result, result = transfer => result }
}

pub(super) async fn discover() -> Result<Vec<String>> {
    let direct = Client::builder()
        .no_proxy()
        .redirect(Policy::none())
        .build()?;
    let mut direct = std::pin::pin!(settings(direct, 443));
    let mut reflector = std::pin::pin!(reflected_settings());
    timeout(Duration::from_secs(18), async {
        tokio::select! {
            first = &mut direct => match first { Ok(v) => Ok(v), Err(_) => reflector.await },
            first = &mut reflector => match first { Ok(v) => Ok(v), Err(_) => direct.await },
        }
    })
    .await
    .context("bridge discovery timed out")?
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    #[ignore = "requires the Tor Project Connection Assist service"]
    async fn discovers_bridges_via_the_https_reflector() {
        assert!(!timeout(Duration::from_secs(15), reflected_settings())
            .await
            .unwrap()
            .unwrap()
            .is_empty());
    }
    #[test]
    fn validates_transport_configuration_before_passing_it_to_tor() {
        let valid="webtunnel [2001:db8::1]:443 0123456789abcdef0123456789abcdef01234567 url=https://example.org/path ver=0.0.1";
        assert!(bridge_line(valid));
        for bad in [
            valid.replace("https:", "http:"),
            valid.replace("url=", "cmd="),
            format!("{valid}\nSocksPort 0"),
            format!("{valid} extra"),
            valid.replace("db8", "bogus"),
        ] {
            assert!(!bridge_line(&bad));
        }
    }
}
