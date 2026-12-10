use super::*;
use std::net::{Ipv4Addr, SocketAddr};

const MEDIA_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Default)]
pub(super) struct CdnRoute {
    direct: Option<Client>,
    active: Option<(String, Client)>,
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
        self.slow = verify_speed(primary, sample).is_err();
        if self.slow {
            self.client(primary, host, playlist);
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
        if self.active.is_none()
            && self.slow
            && !self.attempted.as_ref().is_some_and(|(last, when)| {
                last == host && when.elapsed() < Duration::from_secs(60)
            })
        {
            if let Some(sample) = completed_sample(host, playlist) {
                self.attempted = Some((host.to_owned(), Instant::now()));
                self.active = probe(primary, host, sample)
                    .ok()
                    .map(|route| (host.to_owned(), route));
                crate::diagnostics::log(
                    json!({"event":"hls-cdn-route","ready":self.active.is_some()}),
                );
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

fn public_address(value: &Value) -> Option<SocketAddr> {
    let ip: Ipv4Addr = value.as_str()?.parse().ok()?;
    let [first, second, _, _] = ip.octets();
    (!ip.is_private()
        && !ip.is_loopback()
        && !ip.is_link_local()
        && !ip.is_documentation()
        && (1..224).contains(&first)
        && !(first == 100 && (64..128).contains(&second)))
    .then(|| SocketAddr::from((ip, 443)))
}

fn probe(primary: &HlsClient, host: &str, sample: &Segment) -> Result<Client> {
    let response = http(
        primary
            .get("https://dns.google/resolve")
            .query(&[("name", host), ("type", "A")])
            .timeout(Duration::from_secs(2))
            .send(),
    )?;
    let answer: Value = serde_json::from_slice(&read_limited(response, 8192)?)?;
    anyhow::ensure!(answer["Status"].as_u64() == Some(0), "DNS lookup failed");
    let addresses: Vec<_> = answer["Answer"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|record| record["type"].as_u64() == Some(1))
        .filter_map(|record| public_address(&record["data"]))
        .take(8)
        .collect();
    anyhow::ensure!(
        !addresses.is_empty(),
        "DNS lookup returned no usable addresses"
    );
    let alternate = transport_builder(None)?
        .timeout(MEDIA_TIMEOUT)
        .resolve_to_addrs(host, &addresses)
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
        for address in ["127.0.0.1", "10.0.0.1", "169.254.1.1", "100.64.0.1", "::1"] {
            assert!(public_address(&json!(address)).is_none());
        }
        assert_eq!(public_address(&json!("54.192.138.39")).unwrap().port(), 443);
    }
}
