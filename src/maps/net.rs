//! The one place Maps fetches from the outside: https, a short list of hosts,
//! no redirects, no cookies, no `Referer`.

use anyhow::{Context, bail};
use std::io::Read;
use std::time::Duration;

pub const ALLOWED_HOSTS: [&str; 2] = ["tiles.openfreemap.org", "nominatim.openstreetmap.org"];
pub const USER_AGENT: &str = "SafNet (+https://github.com/JBirkett831/safnet)";

/// The host of an `https://` address, if it has the plain `host/…` shape.
fn host_of(url: &str) -> Option<&str> {
    let rest = url.strip_prefix("https://")?;
    let host = rest.split(['/', '?', '#']).next()?;
    // No user info, port or odd characters: the host must be exactly a name.
    host.bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
        .then_some(host)
}

/// Blocking; call off the main thread. The reply body (gzip decoded, at most
/// `max_bytes`) from an allowed host. A redirect is an error.
pub fn get(url: &str, max_bytes: usize, timeout: Duration) -> anyhow::Result<Vec<u8>> {
    match host_of(url) {
        Some(host) if ALLOWED_HOSTS.contains(&host) => {}
        _ => bail!("not an allowed address: {url}"),
    }
    // ureq keeps no cookies (no `cookies` feature) and sends no Referer.
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .max_redirects(0)
        .http_status_as_error(false)
        .user_agent(USER_AGENT)
        .timeout_global(Some(timeout))
        .tls_config(crate::blocking::tls_config())
        .build()
        .into();
    let mut reply = agent
        .get(url)
        .call()
        .with_context(|| format!("fetching {url}"))?;
    if !reply.status().is_success() {
        bail!("{url} replied {}", reply.status());
    }
    let mut bytes = Vec::new();
    reply
        .body_mut()
        .as_reader()
        .take(max_bytes as u64 + 1)
        .read_to_end(&mut bytes)
        .with_context(|| format!("reading {url}"))?;
    if bytes.len() > max_bytes {
        bail!("{url} is bigger than {max_bytes} bytes");
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn net_refuses_other_hosts() {
        let t = Duration::from_secs(1);
        for url in [
            "https://example.com/x",
            "http://tiles.openfreemap.org/planet",
            "https://tiles.openfreemap.org.evil.example/x",
            "https://tiles.openfreemap.org@evil.example/x",
            "https://tiles.openfreemap.org:444/x",
            "file:///etc/passwd",
        ] {
            let e = get(url, 10, t).unwrap_err().to_string();
            assert!(e.contains("not an allowed address"), "{url}: {e}");
        }
    }

    #[test]
    fn allowed_hosts_are_recognised() {
        assert_eq!(
            host_of("https://tiles.openfreemap.org/planet"),
            Some("tiles.openfreemap.org")
        );
        assert_eq!(
            host_of("https://nominatim.openstreetmap.org"),
            Some("nominatim.openstreetmap.org")
        );
    }
}
