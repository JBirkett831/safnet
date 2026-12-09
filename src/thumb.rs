//! Thumbnails for the search page (safnet://thumb?url=…), fetched by the
//! browser itself: web addresses only, images only, small, no cookies and no
//! Referer, so the results page loads nothing from outside.

use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use percent_encoding::percent_decode_str;

/// The most a thumbnail may weigh.
const MAX_BYTES: u64 = 2 * 1024 * 1024;
const MAX_REDIRECTS: u32 = 3;

/// The thumbnail address in a `safnet://thumb?url=…` request, if it is one.
pub fn parse_uri(uri: &str) -> Option<String> {
    let query = uri.strip_prefix("safnet://thumb?")?;
    let query = query.split('#').next().unwrap_or("");
    query.split('&').find_map(|pair| {
        let v = pair.strip_prefix("url=")?;
        Some(percent_decode_str(v).decode_utf8_lossy().into_owned())
    })
}

/// `url` if it is a web (http/https) address.
pub fn check_url(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    let web = scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https");
    (web && !rest.is_empty()).then(|| url.to_string())
}

/// The media type of a `Content-Type` value, lowercased, without parameters.
fn media_type(content_type: &str) -> String {
    content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase()
}

/// Whether a reply with `content_type` and `len` (if given) is a thumbnail to show.
pub fn accept(content_type: &str, len: Option<u64>) -> bool {
    media_type(content_type).starts_with("image/") && len.is_none_or(|l| l <= MAX_BYTES)
}

/// Where a redirect from `base` to `location` goes, if it's a web address.
pub fn resolve(base: &str, location: &str) -> Option<String> {
    let (scheme, rest) = base.split_once("://")?;
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, path) = rest.split_at(end);
    let path = &path[..path.find(['?', '#']).unwrap_or(path.len())];
    let has_scheme = location
        .find(':')
        .is_some_and(|i| !location[..i].contains(['/', '?', '#']));
    let url = if let Some(net) = location.strip_prefix("//") {
        format!("{scheme}://{net}")
    } else if location.starts_with('/') {
        format!("{scheme}://{authority}{location}")
    } else if has_scheme {
        location.to_string()
    } else {
        let dir = &path[..path.rfind('/').map_or(0, |i| i + 1)];
        let dir = if dir.is_empty() { "/" } else { dir };
        format!("{scheme}://{authority}{dir}{location}")
    };
    check_url(&url)
}

/// Blocking; call off the main thread. The image's bytes and content type.
/// Redirects (at most 3) are followed only to web addresses `allowed` accepts;
/// the whole fetch has 8 s.
pub fn fetch(url: &str, allowed: impl Fn(&str) -> bool) -> anyhow::Result<(Vec<u8>, String)> {
    let deadline = Instant::now() + Duration::from_secs(8);
    // ureq keeps no cookies (no `cookies` feature) and sends no Referer. It
    // doesn't follow redirects itself: it would follow one to `file:` (as an
    // http request to this machine) or to a blocked site.
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .max_redirects(0)
        .user_agent("SafNet")
        .tls_config(crate::blocking::tls_config())
        .build()
        .into();
    let mut url = check_url(url).with_context(|| format!("not a web address: {url}"))?;
    let mut redirects = 0;
    let mut reply = loop {
        if !allowed(&url) {
            bail!("not allowed: {url}");
        }
        let left = deadline.saturating_duration_since(Instant::now());
        let reply = agent
            .get(&url)
            .config()
            .timeout_global(Some(left))
            .build()
            .call()
            .with_context(|| format!("fetching {url}"))?;
        if !reply.status().is_redirection() {
            break reply;
        }
        redirects += 1;
        if redirects > MAX_REDIRECTS {
            bail!("too many redirects from {url}");
        }
        let location = reply
            .headers()
            .get("location")
            .and_then(|v| v.to_str().ok())
            .with_context(|| format!("redirect without a place from {url}"))?;
        url = resolve(&url, location)
            .with_context(|| format!("redirect to {location:?} from {url}"))?;
    };
    if !reply.status().is_success() {
        bail!("{url} replied {}", reply.status());
    }
    let content_type = reply
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let len = reply
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse().ok());
    if !accept(&content_type, len) {
        bail!("not a thumbnail: {content_type:?}, {len:?} bytes");
    }
    let bytes = reply
        .body_mut()
        .with_config()
        .limit(MAX_BYTES)
        .read_to_vec()
        .with_context(|| format!("reading {url}"))?;
    Ok((bytes, media_type(&content_type)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    /// Serves each of `replies` to one connection in turn, on 127.0.0.1;
    /// the base address, and the requests it got.
    fn serve(replies: Vec<Vec<u8>>) -> (String, std::sync::mpsc::Receiver<String>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for reply in replies {
                let Ok((mut c, _)) = l.accept() else { return };
                let mut buf = [0u8; 4096];
                let n = c.read(&mut buf).unwrap_or(0);
                let _ = tx.send(String::from_utf8_lossy(&buf[..n]).into_owned());
                let _ = c.write_all(&reply);
            }
        });
        (base, rx)
    }

    fn reply(head: &str, body: &[u8]) -> Vec<u8> {
        let mut r = format!(
            "HTTP/1.1 {head}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes();
        r.extend_from_slice(body);
        r
    }

    #[test]
    fn thumb_rejects_non_web() {
        for u in [
            "file:///etc/passwd",
            "safnet://newtab",
            "data:image/png;base64,AAAA",
            "ftp://a.org/x.png",
            "javascript:alert(1)",
            "",
            "a.org/x.png",
        ] {
            assert_eq!(check_url(u), None, "{u}");
        }
        for u in ["https://a.org/x.png", "HTTP://a.org/x.png"] {
            assert_eq!(check_url(u).as_deref(), Some(u));
        }
    }

    #[test]
    fn thumb_uri_round_trip() {
        let u = "https://i.ytimg.com/vi/abc/hq.jpg?x=1&y=2";
        let t = crate::search_page::thumb_uri(u);
        assert_eq!(parse_uri(&t).as_deref(), Some(u));
        assert_eq!(parse_uri("safnet://thumb"), None);
        assert_eq!(parse_uri("safnet://search?url=https%3A%2F%2Fa.org"), None);
    }

    #[test]
    fn thumb_rejects_non_image() {
        assert!(accept("image/jpeg", Some(1000)));
        assert!(accept("IMAGE/PNG; charset=binary", None));
        for t in ["text/html", "application/octet-stream", "", "imagex/png"] {
            assert!(!accept(t, Some(10)), "{t}");
        }
    }

    #[test]
    fn thumb_rejects_huge() {
        assert!(accept("image/webp", Some(2 * 1024 * 1024)));
        assert!(!accept("image/webp", Some(2 * 1024 * 1024 + 1)));
        // A reply that says nothing of its size but runs over is stopped too.
        let big = vec![0u8; 2 * 1024 * 1024 + 10];
        let mut r =
            b"HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nConnection: close\r\n\r\n".to_vec();
        r.extend_from_slice(&big);
        let (base, _) = serve(vec![r]);
        assert!(fetch(&format!("{base}/big.png"), |_| true).is_err());
    }

    #[test]
    fn thumb_fetches_an_image_quietly() {
        let (base, rx) = serve(vec![reply(
            "200 OK\r\nContent-Type: image/png; x=y",
            b"PNGDATA",
        )]);
        let (bytes, ty) = fetch(&format!("{base}/a.png"), |_| true).unwrap();
        assert_eq!(bytes, b"PNGDATA");
        assert_eq!(ty, "image/png");
        let sent = rx.recv().unwrap().to_ascii_lowercase();
        assert!(sent.contains("user-agent: safnet\r\n"), "{sent}");
        assert!(!sent.contains("referer"), "{sent}");
        assert!(!sent.contains("cookie"), "{sent}");
    }

    #[test]
    fn thumb_rejects_non_image_reply() {
        let (base, _) = serve(vec![reply("200 OK\r\nContent-Type: text/html", b"<p>")]);
        assert!(fetch(&format!("{base}/a.png"), |_| true).is_err());
    }

    #[test]
    fn thumb_rejects_redirect_to_file() {
        let (base, rx) = serve(vec![reply(
            "302 Found\r\nLocation: file:///etc/passwd",
            b"",
        )]);
        let e = fetch(&format!("{base}/a.png"), |_| true).unwrap_err();
        assert!(format!("{e:#}").contains("redirect to"), "{e:#}");
        // Only the one request went out.
        assert_eq!(rx.try_iter().count(), 1);
    }

    #[test]
    fn thumb_follows_three_redirects_only() {
        let hop = |to: &str| reply(&format!("302 Found\r\nLocation: {to}"), b"");
        let img = reply("200 OK\r\nContent-Type: image/gif", b"GIF");
        let (base, _) = serve(vec![hop("/2"), hop("/3"), hop("/4"), img.clone()]);
        assert_eq!(fetch(&format!("{base}/1"), |_| true).unwrap().0, b"GIF");
        let (base, _) = serve(vec![hop("/2"), hop("/3"), hop("/4"), hop("/5"), img]);
        assert!(fetch(&format!("{base}/1"), |_| true).is_err());
    }

    #[test]
    fn thumb_does_not_follow_redirects_to_blocked_sites() {
        let (base, rx) = serve(vec![
            reply("302 Found\r\nLocation: http://bad.example/x.png", b""),
            reply("200 OK\r\nContent-Type: image/png", b"X"),
        ]);
        let ok = |u: &str| !u.contains("bad.example");
        assert!(fetch(&format!("{base}/a.png"), ok).is_err());
        assert!(fetch("http://bad.example/x.png", ok).is_err());
        assert_eq!(rx.try_iter().count(), 1);
    }

    #[test]
    fn redirect_targets() {
        let b = "https://a.org/p/q.png?x=1";
        assert_eq!(resolve(b, "/r.png").as_deref(), Some("https://a.org/r.png"));
        assert_eq!(
            resolve(b, "r.png").as_deref(),
            Some("https://a.org/p/r.png")
        );
        assert_eq!(resolve(b, "//c.net/s").as_deref(), Some("https://c.net/s"));
        assert_eq!(
            resolve(b, "http://d.io/t").as_deref(),
            Some("http://d.io/t")
        );
        assert_eq!(
            resolve("https://a.org", "r").as_deref(),
            Some("https://a.org/r")
        );
        for bad in [
            "file:///etc/passwd",
            "file:/etc/passwd",
            "data:image/png,x",
            "javascript:x",
        ] {
            assert_eq!(resolve(b, bad), None, "{bad}");
        }
    }

    #[test]
    fn thumb_rejects_non_web_fetch() {
        assert!(fetch("file:///etc/passwd", |_| true).is_err());
    }
}
