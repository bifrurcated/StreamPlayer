//! Bounded, ordered HTTP range reads for large completed HD segments.
use super::*;
use reqwest::header::{
    ACCEPT_ENCODING, CONTENT_ENCODING, CONTENT_RANGE, ETAG, IF_RANGE, LAST_MODIFIED, RANGE,
};
use std::sync::atomic::AtomicUsize;

fn bounds(response: &Response) -> Option<(usize, usize, usize)> {
    let (range, total) = response
        .headers()
        .get(CONTENT_RANGE)?
        .to_str()
        .ok()?
        .strip_prefix("bytes ")?
        .split_once('/')?;
    let (first, last) = range.split_once('-')?;
    Some((first.parse().ok()?, last.parse().ok()?, total.parse().ok()?))
}

fn part(
    mut response: Response,
    expected: usize,
    shared: &Shared,
    received: &AtomicUsize,
) -> Result<Vec<u8>> {
    anyhow::ensure!(
        response
            .headers()
            .get(CONTENT_ENCODING)
            .is_none_or(|v| v.as_bytes().eq_ignore_ascii_case(b"identity")),
        "encoded range"
    );
    let mut bytes = Vec::with_capacity(expected);
    let mut block = [0; 32 * 1024];
    while !cancelled(&shared.stop) {
        let n = response.read(&mut block)?;
        if n == 0 {
            break;
        }
        anyhow::ensure!(bytes.len() + n <= expected, "invalid range length");
        bytes.extend_from_slice(&block[..n]);
        received.fetch_add(n, Ordering::Relaxed);
        shared.download_progress(n);
    }
    anyhow::ensure!(bytes.len() == expected, "incomplete range");
    Ok(bytes)
}

fn parts(
    client: &Client,
    resource: &Resource,
    shared: &Shared,
    lanes: usize,
    prefix: usize,
    response: Response,
    received: &AtomicUsize,
) -> Result<Vec<u8>> {
    let (first, last, total) = bounds(&response).context("missing content range")?;
    anyhow::ensure!(
        first == 0 && total > 0 && total <= MAX_SEGMENT && last == prefix.min(total) - 1,
        "invalid prefix"
    );
    let len = last + 1;
    if len == total {
        return part(response, total, shared, received);
    }
    anyhow::ensure!(!cancelled(&shared.stop), "closed");
    let validator = [ETAG, LAST_MODIFIED].into_iter().find_map(|name| {
        let value = response.headers().get(&name)?;
        (name != ETAG || value.as_bytes().starts_with(b"\"")).then(|| (name, value.clone()))
    });
    let tail_size = (total - len).div_ceil(lanes - 1);
    thread::scope(|scope| {
        let mut workers = Vec::new();
        for start in (len..total).step_by(tail_size) {
            let end = (start + tail_size).min(total) - 1;
            let validator = validator.as_ref();
            workers.push(scope.spawn(move || -> Result<Vec<u8>> {
                let mut request = client
                    .get(resource.url.clone())
                    .header(ACCEPT_ENCODING, "identity")
                    .header(RANGE, format!("bytes={start}-{end}"));
                if let Some((_, v)) = validator {
                    request = request.header(IF_RANGE, v.clone());
                }
                let response = http(request.send())?;
                anyhow::ensure!(
                    response.status() == StatusCode::PARTIAL_CONTENT
                        && bounds(&response) == Some((start, end, total))
                        && validator.is_none_or(|(name, v)| response
                            .headers()
                            .get(name)
                            .is_none_or(|tag| tag == v)),
                    "range changed"
                );
                part(response, end - start + 1, shared, received)
            }));
        }
        let mut bytes = part(response, len, shared, received)?;
        bytes.reserve_exact(total - len);
        for worker in workers {
            let part = worker
                .join()
                .map_err(|_| anyhow::anyhow!("range download interrupted"))??;
            bytes.extend_from_slice(&part);
        }
        Ok(bytes)
    })
}

pub(super) fn download(
    client: &Client,
    resource: &Resource,
    shared: &Shared,
    lanes: usize,
    prefix: usize,
) -> Result<Vec<u8>> {
    let start = Instant::now();
    let response = client
        .get(resource.url.clone())
        .header(ACCEPT_ENCODING, "identity")
        .header(RANGE, format!("bytes=0-{}", prefix - 1))
        .send()
        .map_err(reqwest::Error::without_url)?;
    if response.status() == StatusCode::OK {
        crate::diagnostics::log(json!({"event":"hls-range-fallback","status":200}));
        // Twitch can honor Range for one segment and ignore it for the next.
        // This response already contains the full segment and costs no extra request.
        let mut bytes = Vec::new();
        read_media_response(response, shared, &mut bytes)?;
        return Ok(bytes);
    }
    let status = response.status();
    let received = AtomicUsize::new(0);
    match status {
        StatusCode::PARTIAL_CONTENT => {
            if let Ok(bytes) = parts(client, resource, shared, lanes, prefix, response, &received) {
                crate::diagnostics::log(
                    json!({"event":"hls-media-ranges","bytes":bytes.len(),"elapsedMs":start.elapsed().as_millis() as u64}),
                );
                return Ok(bytes);
            }
        }
        StatusCode::BAD_REQUEST
        | StatusCode::FORBIDDEN
        | StatusCode::METHOD_NOT_ALLOWED
        | StatusCode::RANGE_NOT_SATISFIABLE => {}
        _ => {
            http(Ok(response))?;
        }
    }
    crate::diagnostics::log(json!({"event":"hls-range-fallback","status":status.as_u16()}));
    // Discard every partial byte before retrying with the ordinary transport.
    if let Some(active) = &mut shared.download.lock().unwrap().active {
        active.bytes = active
            .bytes
            .saturating_sub(received.load(Ordering::Relaxed));
    }
    if cancelled(&shared.stop) {
        return Ok(Vec::new());
    }
    shared.split_media.store(false, Ordering::Release);
    download_completed(client, resource, shared)
}
