use super::*;
use std::{net::SocketAddr, sync::mpsc::channel};

const MEDIA_TIMEOUT: Duration = Duration::from_secs(5);
const STARTUP_ROUTE_WAIT: Duration = Duration::from_secs(5);
const ROUTE_RETRY: Duration = Duration::from_secs(8);

#[derive(Default)]
pub(super) struct CdnRoute {
    direct: Option<Client>,
    active: Option<(String, Client)>,
    pending: Option<(String, Receiver<Result<Client>>)>,
    attempted: Option<(String, Instant)>,
    startup_checked: bool,
    slow: bool,
}

impl CdnRoute {
    pub(super) fn check_startup(
        &mut self,
        primary: &HlsClient,
        host: &str,
        playlist: &[Segment],
    ) -> bool {
        if self.startup_checked {
            return false;
        }
        let Some(sample) = completed_sample(host, playlist) else {
            return false;
        };
        self.startup_checked = true;
        self.slow = verify_speed(self.client(primary, host, playlist), sample).is_err();
        if self.slow {
            self.client(primary, host, playlist);
            // At startup there is no buffer to play while the slower route
            // downloads media. Give the validated alternative a head start.
            self.poll_probe(host, STARTUP_ROUTE_WAIT);
        }
        true
    }

    pub(super) fn client<'a>(
        &'a mut self,
        primary: &'a HlsClient,
        host: &str,
        playlist: &[Segment],
    ) -> &'a Client {
        if self
            .active
            .as_ref()
            .is_some_and(|(current, _)| current != host)
        {
            self.active = None;
        }
        self.poll_probe(host, Duration::ZERO);
        if self.active.is_none()
            && self.pending.is_none()
            && self.slow
            && !self
                .attempted
                .as_ref()
                .is_some_and(|(last, when)| last == host && when.elapsed() < ROUTE_RETRY)
        {
            if let Some(sample) = completed_sample(host, playlist) {
                let (sender, receiver) = sync_channel(1);
                let (primary, host, sample) = (primary.clone(), host.to_owned(), sample.clone());
                self.attempted = Some((host.clone(), Instant::now()));
                self.pending = Some((host.clone(), receiver));
                thread::spawn(move || {
                    let _ = sender.send(probe(&primary, &host, &sample));
                });
            }
        }
        if let Some((_, route)) = &self.active {
            return route;
        }
        if self.direct.is_none() {
            self.direct = transport_builder(None)
                .and_then(|builder| Ok(builder.timeout(MEDIA_TIMEOUT).build()?))
                .ok();
        }
        self.direct.as_ref().unwrap_or(primary)
    }

    fn poll_probe(&mut self, host: &str, wait: Duration) {
        let Some((candidate, receiver)) = &self.pending else {
            return;
        };
        let result = match receiver.recv_timeout(wait) {
            Err(RecvTimeoutError::Timeout) => return,
            result => result,
        };
        if candidate == host {
            self.active = result
                .ok()
                .and_then(Result::ok)
                .map(|route| (candidate.clone(), route));
            crate::diagnostics::log(json!({"event":"hls-cdn-route","ready":self.active.is_some()}));
        }
        self.pending = None;
    }

    pub(super) fn observe(&mut self, result: &Result<()>, elapsed: Duration, media_ms: i64) {
        if result.is_err() {
            self.active = None;
        }
        self.slow = result.is_err() || elapsed.as_millis() > media_ms.max(0) as u128 + 500;
    }
}

fn completed_sample<'a>(host: &str, playlist: &'a [Segment]) -> Option<&'a Segment> {
    playlist.iter().rev().find(|segment| {
        !segment.prefetch
            && segment.resource.range.is_none()
            && cdn_host(&segment.resource.url) == Some(host)
    })
}

pub(super) fn direct_host<'a>(primary: &HlsClient, url: &'a Url) -> Option<&'a str> {
    if primary.windows_lookup {
        cdn_host(url)
    } else {
        None
    }
}

fn cdn_host(url: &Url) -> Option<&str> {
    url.host_str().filter(|host| {
        url.scheme() == "https"
            && url.port_or_known_default() == Some(443)
            && host.ends_with(".cloudfront.hls.ttvnw.net")
    })
}

fn probe(primary: &HlsClient, host: &str, sample: &Segment) -> Result<Client> {
    let (send, results) = channel();
    let (http1_host, http1_sample, http1_send) = (host.to_owned(), sample.clone(), send.clone());
    // A new HTTP/1.1 connection can stay usable when the multiplexed one stalls.
    thread::spawn(move || {
        let _ = http1_send.send(probe_address(&http1_host, &http1_sample, None));
    });

    let (primary, host, sample) = (primary.clone(), host.to_owned(), sample.clone());
    thread::spawn(move || {
        let addresses = match crate::network_retry::public_ipv4_routes(&primary, &host) {
            Ok(addresses) => addresses,
            Err(error) => {
                let _ = send.send(Err(error));
                return;
            }
        };
        // A successful TCP connection alone cannot distinguish a slow edge.
        for address in addresses.into_iter().take(3) {
            let (host, sample, send) = (host.clone(), sample.clone(), send.clone());
            thread::spawn(move || {
                let _ = send.send(probe_address(&host, &sample, Some(address)));
            });
        }
    });

    let mut last_error = anyhow::anyhow!("No alternate CDN route available");
    for result in results {
        match result {
            Ok(client) => return Ok(client),
            Err(error) => last_error = error,
        }
    }
    Err(last_error)
}

fn probe_address(host: &str, sample: &Segment, address: Option<SocketAddr>) -> Result<Client> {
    let builder = transport_builder(None)?.timeout(MEDIA_TIMEOUT);
    let alternate = match address {
        Some(address) => builder.resolve(host, address),
        None => builder.http1_only(),
    }
    .build()?;
    // Keep the segment URL, TLS hostname and certificate verification when trying another address.
    verify_speed(&alternate, sample)?;
    Ok(alternate)
}

fn verify_speed(client: &Client, sample: &Segment) -> Result<()> {
    let budget = Duration::from_millis(sample.duration.clamp(800, 2200) as u64);
    let started = Instant::now();
    let response = http(
        client
            .get(sample.resource.url.clone())
            .timeout(budget)
            .send(),
    )?;
    let mut body = response.take(MAX_SEGMENT as u64 + 1);
    let mut block = [0; 32 * 1024];
    let mut bytes = 0;
    loop {
        let count = body.read(&mut block)?;
        if count == 0 {
            break;
        }
        bytes += count;
        anyhow::ensure!(started.elapsed() < budget, "slow CDN probe");
    }
    anyhow::ensure!(
        (1..=MAX_SEGMENT).contains(&bytes) && started.elapsed() < budget,
        "incomplete CDN probe"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alternative_resolution_is_limited_to_https_twitch_cloudfront() {
        let host = "edge.cloudfront.hls.ttvnw.net";
        let url = Url::parse(&format!("https://{host}/segment.mp4")).unwrap();
        assert_eq!(cdn_host(&url), Some(host));
        for url in [
            format!("http://{host}/segment.mp4"),
            format!("https://{host}:8443/segment.mp4"),
            format!("https://{host}.example/segment.mp4"),
        ] {
            assert_eq!(cdn_host(&Url::parse(&url).unwrap()), None);
        }
    }

    #[test]
    fn playback_uses_direct_transport_while_the_route_probe_is_pending() {
        let primary = http_client(None).unwrap();
        let host = "edge.cloudfront.hls.ttvnw.net";
        let (send, receive) = sync_channel(1);
        let mut route = CdnRoute {
            pending: Some((host.to_owned(), receive)),
            ..Default::default()
        };
        route.client(&primary, host, &[]);
        assert!(route.pending.is_some());
        assert!(route.direct.is_some());
        assert!(route.active.is_none());

        send.send(Ok(primary.http.clone())).unwrap();
        route.client(&primary, host, &[]);
        assert!(route.pending.is_none());
        assert_eq!(
            route.active.as_ref().map(|(name, _)| name.as_str()),
            Some(host)
        );
        route.client(&primary, "other.cloudfront.hls.ttvnw.net", &[]);
        assert!(route.active.is_none());
    }
}
