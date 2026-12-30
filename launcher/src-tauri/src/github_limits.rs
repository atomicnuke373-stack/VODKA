//! Mod downloads, mod checks and launcher updates share the same public
//! GitHub API allowance. Remember a reported limit in memory. Never request
//! credentials or poll the rate endpoint to find out whether it has expired.
use reqwest::{StatusCode, blocking::Response, header::HeaderMap};
use std::{
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

static RETRY_AT: AtomicU64 = AtomicU64::new(0);

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn retry_at(status: StatusCode, headers: &HeaderMap, now: u64) -> Option<u64> {
    let numeric = |key: &str| headers.get(key)?.to_str().ok()?.parse::<u64>().ok();
    let exhausted = numeric("x-ratelimit-remaining") == Some(0);
    let reset = exhausted
        .then(|| numeric("x-ratelimit-reset"))
        .flatten()
        .filter(|time| *time > now && *time <= now.saturating_add(86_400));
    let denied = matches!(
        status,
        StatusCode::FORBIDDEN | StatusCode::TOO_MANY_REQUESTS
    );
    let after = numeric("retry-after")
        .filter(|_| denied)
        .map(|sec| now.saturating_add(sec.clamp(1, 86_400)));
    reset.max(after).or_else(|| {
        (status == StatusCode::TOO_MANY_REQUESTS || (denied && exhausted))
            .then(|| now.saturating_add(60))
    })
}

fn message(at: u64, now: u64) -> Option<String> {
    if at <= now {
        return None;
    }
    let seconds = at - now;
    Some(format!(
        "GitHub has limited requests. Try again in {}m {}s ({:02}:{:02}:{:02} UTC).",
        seconds / 60,
        seconds % 60,
        at / 3600 % 24,
        at / 60 % 60,
        at % 60
    ))
}

pub(crate) fn before() -> Result<(), String> {
    match message(RETRY_AT.load(Ordering::Relaxed), now()) {
        Some(why) => Err(why),
        None => Ok(()),
    }
}

pub(crate) fn observe(response: &Response) -> Result<(), String> {
    if response.url().host_str() != Some("api.github.com") {
        return Ok(());
    }
    if let Some(at) = retry_at(response.status(), response.headers(), now()) {
        RETRY_AT.fetch_max(at, Ordering::Relaxed);
        // The last permitted response is valid, including a redirect to the
        // release download. Only a rejection should fail this operation.
        if matches!(
            response.status(),
            StatusCode::FORBIDDEN | StatusCode::TOO_MANY_REQUESTS
        ) {
            return before();
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reset_time_is_only_used_for_an_exhausted_allowance() {
        let mut h = HeaderMap::new();
        h.insert("x-ratelimit-reset", "7205".parse().unwrap());
        assert_eq!(retry_at(StatusCode::FORBIDDEN, &h, 7190), None);
        h.insert("x-ratelimit-remaining", "0".parse().unwrap());
        for status in [StatusCode::OK, StatusCode::FOUND, StatusCode::FORBIDDEN] {
            assert_eq!(retry_at(status, &h, 7190), Some(7205));
        }
        assert!(
            message(7205, 7190)
                .unwrap()
                .contains("0m 15s (02:00:05 UTC)")
        );
        assert!(message(7205, 7205).is_none());
        assert!(retry_at(StatusCode::OK, &h, 7210).is_none());
    }

    #[test]
    fn respect_server_backoff_and_ignore_invalid_timestamps() {
        let mut h = HeaderMap::new();
        h.insert("retry-after", "120".parse().unwrap());
        assert_eq!(retry_at(StatusCode::TOO_MANY_REQUESTS, &h, 7), Some(127));
        assert_eq!(retry_at(StatusCode::OK, &h, 7), None);
        h.insert("x-ratelimit-remaining", "0".parse().unwrap());
        h.insert("x-ratelimit-reset", "9999999999".parse().unwrap());
        assert_eq!(retry_at(StatusCode::FORBIDDEN, &h, 7), Some(127));
        h.insert("x-ratelimit-reset", "178".parse().unwrap());
        assert_eq!(retry_at(StatusCode::FORBIDDEN, &h, 7), Some(178));
    }
}
