use anyhow::{Error, Result};
use std::{
    io::{self, Read},
    net::{Ipv4Addr, SocketAddr},
    time::Duration,
};

const DELAYS: [Duration; 2] = [Duration::from_millis(500), Duration::from_secs(2)];

pub(crate) fn is_timeout(error: &Error) -> bool {
    error.chain().any(|cause| {
        cause
            .downcast_ref::<reqwest::Error>()
            .is_some_and(reqwest::Error::is_timeout)
            || cause
                .downcast_ref::<io::Error>()
                .is_some_and(|e| e.kind() == io::ErrorKind::TimedOut)
    })
}

pub(crate) fn public_ipv4_routes(
    http: &reqwest::blocking::Client,
    host: &str,
) -> Result<Vec<SocketAddr>> {
    let response = http
        .get("https://dns.google/resolve")
        .query(&[("name", host), ("type", "A")])
        .timeout(Duration::from_secs(2))
        .send()?
        .error_for_status()?;
    let mut bytes = Vec::new();
    response.take(8193).read_to_end(&mut bytes)?;
    anyhow::ensure!(bytes.len() <= 8192, "DNS response too large");
    let answer: serde_json::Value = serde_json::from_slice(&bytes)?;
    anyhow::ensure!(answer["Status"].as_u64() == Some(0), "DNS lookup failed");
    let addresses: Vec<_> = answer["Answer"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|record| record["type"].as_u64() == Some(1))
        .filter_map(|record| public_address(record["data"].as_str()?))
        .take(8)
        .collect();
    anyhow::ensure!(
        !addresses.is_empty(),
        "DNS lookup returned no usable addresses"
    );
    Ok(addresses)
}

fn public_address(value: &str) -> Option<SocketAddr> {
    let ip: Ipv4Addr = value.parse().ok()?;
    let [first, second, _, _] = ip.octets();
    (!ip.is_private()
        && !ip.is_loopback()
        && !ip.is_link_local()
        && !ip.is_documentation()
        && (1..224).contains(&first)
        && !(first == 100 && (64..128).contains(&second)))
    .then(|| SocketAddr::from((ip, 443)))
}

pub(crate) fn after_timeout(error: &Error, attempt: usize) -> Option<Duration> {
    DELAYS.get(attempt).copied().filter(|_| is_timeout(error))
}

/// Run on a worker thread. Only read-only operations can be replayed.
pub(crate) fn read<T>(mut operation: impl FnMut() -> Result<T>) -> Result<T> {
    let mut attempt = 0;
    loop {
        let error = match operation() {
            Ok(value) => return Ok(value),
            Err(error) => error,
        };
        let Some(delay) = after_timeout(&error, attempt) else {
            return Err(error);
        };
        attempt += 1;
        std::thread::sleep(delay);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alternative_dns_rejects_local_and_reserved_destinations() {
        for address in ["127.0.0.1", "10.0.0.1", "169.254.1.1", "100.64.0.1", "::1"] {
            assert!(public_address(address).is_none());
        }
        assert_eq!(public_address("54.192.138.39").unwrap().port(), 443);
    }

    #[test]
    fn read_reconnects_after_a_timed_out_http_request() {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;
        let server = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let url = format!("http://{}/chat", server.local_addr().unwrap());
        let worker = std::thread::spawn(move || {
            let (stalled, _) = server.accept().unwrap();
            let (mut next, _) = server.accept().unwrap();
            for socket in [&stalled, &next] {
                let mut headers = BufReader::new(socket).lines();
                assert_eq!(headers.next().unwrap().unwrap(), "GET /chat HTTP/1.1");
                for line in headers {
                    if line.unwrap().is_empty() {
                        break;
                    }
                }
            }
            next.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .unwrap();
        });
        let client = reqwest::blocking::Client::builder()
            .no_proxy()
            .build()
            .unwrap();
        let mut attempts = 0;
        let data = read(|| {
            attempts += 1;
            let timeout = if attempts == 1 {
                Duration::from_millis(200)
            } else {
                Duration::from_secs(3)
            };
            Ok(client
                .get(&url)
                .timeout(timeout)
                .send()?
                .error_for_status()?
                .text()?)
        })
        .unwrap();
        assert_eq!((data.as_str(), attempts), ("ok", 2));
        worker.join().unwrap();
    }

    #[test]
    fn retries_timeout_but_returns_permanent_errors_immediately() {
        let mut attempts = 0;
        let value = read(|| {
            attempts += 1;
            if attempts == 1 {
                return Err(
                    Error::new(io::Error::new(io::ErrorKind::TimedOut, "connect")).context("read"),
                );
            }
            Ok(7)
        })
        .unwrap();
        assert_eq!((value, attempts), (7, 2));
        let permanent = anyhow::anyhow!("HTTP 403");
        assert!(after_timeout(&permanent, 0).is_none());
        let timeout = Error::new(io::Error::from(io::ErrorKind::TimedOut));
        assert!(after_timeout(&timeout, DELAYS.len()).is_none());
    }
}
