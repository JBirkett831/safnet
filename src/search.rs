//! Client for the local SafNet search service (SearXNG behind a user Unix socket).

use anyhow::{Context, Result, bail};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde_json::Value;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const QUERY: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Pages,
    Images,
    Videos,
    Shopping,
    Maps,
}

impl Tab {
    /// Unknown values fall back to Pages.
    pub fn from_param(s: &str) -> Tab {
        match s {
            "images" => Tab::Images,
            "videos" => Tab::Videos,
            "shopping" => Tab::Shopping,
            "maps" => Tab::Maps,
            _ => Tab::Pages,
        }
    }

    pub fn param(self) -> &'static str {
        match self {
            Tab::Pages => "pages",
            Tab::Images => "images",
            Tab::Videos => "videos",
            Tab::Shopping => "shopping",
            Tab::Maps => "maps",
        }
    }

    /// The SearXNG category, if this tab is backed by the service.
    pub fn category(self) -> Option<&'static str> {
        match self {
            Tab::Pages => Some("general"),
            Tab::Images => Some("images"),
            Tab::Videos => Some("videos"),
            Tab::Maps => Some("map"),
            Tab::Shopping => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    pub url: String,
    pub title: String,
    pub snippet: String,
    pub thumb: Option<String>,
    pub duration: Option<String>,
}

pub fn socket_path() -> PathBuf {
    gtk::glib::user_runtime_dir().join("safnet-search.sock")
}

pub fn request_line(q: &str, tab: Tab, page: u32) -> String {
    let q = utf8_percent_encode(q, QUERY);
    let cat = tab.category().unwrap_or("general");
    format!("GET /search?q={q}&format=json&categories={cat}&pageno={page} HTTP/1.0")
}

/// Blocking; call off the main thread.
pub fn query(socket: &Path, q: &str, tab: Tab, page: u32) -> Result<Vec<Hit>> {
    query_with_timeout(socket, q, tab, page, Duration::from_secs(10))
}

/// Blocking; call off the main thread. Like [`query`], but when the socket
/// isn't there (just installed: the package enables the socket but doesn't
/// start it in running sessions) it calls `start` and asks once more.
pub fn query_starting(
    socket: &Path,
    q: &str,
    tab: Tab,
    page: u32,
    start: impl FnOnce() -> Result<()>,
) -> Result<Vec<Hit>> {
    parse(&query_json_starting(socket, q, tab, page, start)?, tab)
}

/// Like [`query_starting`], but returns the reply's JSON body unparsed.
pub fn query_json_starting(
    socket: &Path,
    q: &str,
    tab: Tab,
    page: u32,
    start: impl FnOnce() -> Result<()>,
) -> Result<String> {
    let ask = || query_json(socket, q, tab, page, Duration::from_secs(10));
    match ask() {
        Err(e) if is_missing(&e) => {
            start().context("starting the search service")?;
            ask()
        }
        r => r,
    }
}

fn is_missing(e: &anyhow::Error) -> bool {
    e.downcast_ref::<std::io::Error>()
        .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound)
}

/// Runs `run` the first time only; later calls fail without running it.
pub fn start_once(tried: &AtomicBool, run: impl FnOnce() -> Result<()>) -> Result<()> {
    if tried.swap(true, Ordering::SeqCst) {
        bail!("already tried to start the search service");
    }
    run()
}

static START_TRIED: AtomicBool = AtomicBool::new(false);

/// Blocking. `systemctl --user start safnet-search.socket`, once per process.
pub fn start_service() -> Result<()> {
    start_once(&START_TRIED, || {
        let status = Command::new("systemctl")
            .args(["--user", "start", "safnet-search.socket"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .status()
            .context("running systemctl")?;
        if !status.success() {
            bail!("systemctl --user start safnet-search.socket: {status}");
        }
        Ok(())
    })
}

pub fn query_with_timeout(
    socket: &Path,
    q: &str,
    tab: Tab,
    page: u32,
    t: Duration,
) -> Result<Vec<Hit>> {
    parse(&query_json(socket, q, tab, page, t)?, tab)
}

fn query_json(socket: &Path, q: &str, tab: Tab, page: u32, t: Duration) -> Result<String> {
    if tab.category().is_none() {
        bail!("tab {} has no search backend", tab.param());
    }
    let mut s = UnixStream::connect(socket).context("search service not running")?;
    s.set_read_timeout(Some(t))?;
    s.set_write_timeout(Some(t))?;
    write!(
        s,
        "{}\r\nHost: localhost\r\nAccept: application/json\r\n\r\n",
        request_line(q, tab, page)
    )?;
    let mut buf = Vec::new();
    s.read_to_end(&mut buf).context("reading search reply")?;
    let text = String::from_utf8_lossy(&buf);
    let (head, body) = text.split_once("\r\n\r\n").context("malformed reply")?;
    let status = head.lines().next().unwrap_or("");
    if status.split_whitespace().nth(1) != Some("200") {
        bail!("search service replied: {status}");
    }
    Ok(body.to_string())
}

fn text(v: &Value, key: &str) -> Option<String> {
    v.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// A video's length: as sent, or seconds as m:ss (h:mm:ss from an hour).
fn length(v: &Value) -> Option<String> {
    if let Some(s) = text(v, "length") {
        return Some(s);
    }
    let secs = v
        .get("length")?
        .as_f64()
        .filter(|s| s.is_finite() && *s >= 0.0)? as u64;
    let (h, m, s) = (secs / 3600, secs / 60 % 60, secs % 60);
    Some(if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    })
}

pub fn parse(json: &str, tab: Tab) -> Result<Vec<Hit>> {
    let v: Value = serde_json::from_str(json).context("search reply is not JSON")?;
    let results = v
        .get("results")
        .and_then(Value::as_array)
        .context("no results array")?;
    // Every engine failing still comes back 200, with nothing found.
    let down = v
        .get("unresponsive_engines")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty());
    if results.is_empty() && down {
        bail!("no search engine answered");
    }
    Ok(results
        .iter()
        .map(|r| {
            let (thumb, duration) = match tab {
                Tab::Images => (
                    text(r, "thumbnail_src").or_else(|| text(r, "img_src")),
                    None,
                ),
                Tab::Videos => (text(r, "thumbnail"), length(r)),
                _ => (None, None),
            };
            Hit {
                url: text(r, "url").unwrap_or_default(),
                title: text(r, "title").unwrap_or_default(),
                snippet: text(r, "content").unwrap_or_default(),
                thumb,
                duration,
            }
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::os::unix::net::UnixListener;

    const GENERAL: &str = include_str!("../tests/fixtures/search-general.json");
    const IMAGES: &str = include_str!("../tests/fixtures/search-images.json");
    const VIDEOS: &str = include_str!("../tests/fixtures/search-videos.json");

    #[test]
    fn parse_general() {
        let h = parse(GENERAL, Tab::Pages).unwrap();
        assert_eq!(h.len(), 2);
        assert_eq!(h[0].url, "https://www.rust-lang.org/");
        assert_eq!(h[0].title, "Rust Programming Language");
        assert!(h[0].snippet.starts_with("A language empowering"));
        assert_eq!(h[0].thumb, None);
        assert_eq!(h[1].snippet, "");
    }

    #[test]
    fn parse_images() {
        let h = parse(IMAGES, Tab::Images).unwrap();
        assert_eq!(
            h[0].thumb.as_deref(),
            Some("https://example.org/cat-thumb.jpg")
        );
        assert_eq!(h[0].url, "https://example.org/cats");
        assert_eq!(
            h[1].thumb.as_deref(),
            Some("https://example.org/dog-full.jpg")
        );
    }

    #[test]
    fn parse_videos() {
        let h = parse(VIDEOS, Tab::Videos).unwrap();
        assert_eq!(
            h[0].thumb.as_deref(),
            Some("https://i.ytimg.com/vi/abc/hq.jpg")
        );
        assert_eq!(h[0].duration.as_deref(), Some("3:15"));
        assert_eq!(h[1].thumb, None);
        assert_eq!(h[1].duration, None);
    }

    #[test]
    fn all_engines_failing_is_error() {
        const DOWN: &str = include_str!("../tests/fixtures/search-unresponsive.json");
        assert!(parse(DOWN, Tab::Pages).is_err());
        // Some engines failing with results is fine; none failing and no results is "nothing found".
        let partial = r#"{"results":[{"url":"https://a.org","title":"A"}],"unresponsive_engines":[["brave","timeout"]]}"#;
        assert_eq!(parse(partial, Tab::Pages).unwrap().len(), 1);
        let empty = r#"{"results":[],"unresponsive_engines":[]}"#;
        assert!(parse(empty, Tab::Pages).unwrap().is_empty());
        assert!(parse(r#"{"results":[]}"#, Tab::Pages).unwrap().is_empty());
    }

    #[test]
    fn numeric_video_length() {
        let json = r#"{"results":[
            {"url":"https://a.org/1","length":195},
            {"url":"https://a.org/2","length":3725.4},
            {"url":"https://a.org/3","length":7},
            {"url":"https://a.org/4","length":-5},
            {"url":"https://a.org/5","length":"12:01"}]}"#;
        let d: Vec<_> = parse(json, Tab::Videos)
            .unwrap()
            .into_iter()
            .map(|h| h.duration)
            .collect();
        assert_eq!(
            d,
            [
                Some("3:15".into()),
                Some("1:02:05".into()),
                Some("0:07".into()),
                None,
                Some("12:01".into())
            ]
        );
    }

    #[test]
    fn garbage_is_error() {
        assert!(parse("<html>", Tab::Pages).is_err());
        assert!(parse("{}", Tab::Pages).is_err());
    }

    #[test]
    fn tab_params() {
        assert_eq!(Tab::from_param("images"), Tab::Images);
        assert_eq!(Tab::from_param("nope"), Tab::Pages);
        assert_eq!(Tab::Maps.param(), "maps");
        assert_eq!(Tab::Videos.category(), Some("videos"));
        assert_eq!(Tab::Shopping.category(), None);
        assert_eq!(Tab::Maps.category(), Some("map"));
    }

    #[test]
    fn encodes_query() {
        assert_eq!(
            request_line("a&b #c+ü", Tab::Images, 2),
            "GET /search?q=a%26b%20%23c%2B%C3%BC&format=json&categories=images&pageno=2 HTTP/1.0"
        );
    }

    fn serve(reply: Option<Vec<u8>>) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.sock");
        let l = UnixListener::bind(&path).unwrap();
        std::thread::spawn(move || {
            let (mut c, _) = l.accept().unwrap();
            match reply {
                Some(r) => {
                    let mut buf = [0u8; 1024];
                    let _ = c.read(&mut buf);
                    c.write_all(&r).unwrap();
                }
                None => std::thread::sleep(Duration::from_secs(3)),
            }
        });
        (dir, path)
    }

    #[test]
    fn query_over_socket() {
        let reply = format!("HTTP/1.0 200 OK\r\n\r\n{GENERAL}").into_bytes();
        let (_d, p) = serve(Some(reply));
        let h = query(&p, "rust", Tab::Pages, 1).unwrap();
        assert_eq!(h.len(), 2);
    }

    #[test]
    fn missing_socket_is_error() {
        assert!(query(Path::new("/nonexistent/x.sock"), "a", Tab::Pages, 1).is_err());
    }

    #[test]
    fn missing_socket_starts_service_and_retries() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.sock");
        let mut started = 0;
        let h = query_starting(&path, "rust", Tab::Pages, 1, || {
            started += 1;
            // What systemd does on `start safnet-search.socket`: the socket appears.
            let l = UnixListener::bind(&path).unwrap();
            let reply = format!("HTTP/1.0 200 OK\r\n\r\n{GENERAL}");
            std::thread::spawn(move || {
                let (mut c, _) = l.accept().unwrap();
                let mut buf = [0u8; 1024];
                let _ = c.read(&mut buf);
                c.write_all(reply.as_bytes()).unwrap();
            });
            Ok(())
        })
        .unwrap();
        assert_eq!(started, 1);
        assert_eq!(h.len(), 2);
    }

    #[test]
    fn failed_start_is_error() {
        let mut started = 0;
        let r = query_starting(Path::new("/nonexistent/x.sock"), "a", Tab::Pages, 1, || {
            started += 1;
            anyhow::bail!("systemctl failed")
        });
        assert!(r.is_err());
        assert_eq!(started, 1);
    }

    #[test]
    fn other_errors_do_not_start_service() {
        let (_d, p) = serve(Some(b"HTTP/1.0 500 Oops\r\n\r\n{}".to_vec()));
        let mut started = false;
        assert!(
            query_starting(&p, "a", Tab::Pages, 1, || {
                started = true;
                Ok(())
            })
            .is_err()
        );
        assert!(!started);
    }

    #[test]
    fn start_is_tried_once() {
        let tried = AtomicBool::new(false);
        let mut runs = 0;
        let mut run = || {
            runs += 1;
            Ok(())
        };
        assert!(start_once(&tried, &mut run).is_ok());
        assert!(start_once(&tried, &mut run).is_err());
        assert_eq!(runs, 1);
    }

    #[test]
    fn non_200_is_error() {
        let (_d, p) = serve(Some(b"HTTP/1.0 500 Oops\r\n\r\n{\"results\":[]}".to_vec()));
        assert!(query(&p, "a", Tab::Pages, 1).is_err());
    }

    #[test]
    fn timeout_is_error() {
        let (_d, p) = serve(None);
        let r = query_with_timeout(&p, "a", Tab::Pages, 1, Duration::from_millis(200));
        assert!(r.is_err());
    }
}
