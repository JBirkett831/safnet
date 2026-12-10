//! Map tiles and the TileJSON, fetched by Rust from OpenFreeMap; the page
//! only ever sees `safnet://maps/…` addresses.

use super::TileReq;
use super::regions::{Net, Regions};
use anyhow::{Context, bail};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const TILEJSON_URL: &str = "https://tiles.openfreemap.org/planet";
const UPSTREAM: &str = "https://tiles.openfreemap.org/";
const PAGE_TEMPLATE: &str = "safnet://maps/tiles/{z}/{x}/{y}.pbf";
const MAX_TILE: usize = 4 << 20;
const TILE_TIMEOUT: Duration = Duration::from_secs(10);
const TILEJSON_AGE: Duration = Duration::from_secs(3600);

pub type Fetch = Box<dyn Fn(&str) -> anyhow::Result<Vec<u8>> + Send + Sync>;

/// The TileJSON for the page (tile template pointing at `safnet:`) and the
/// upstream tile template, or an error unless every upstream template is on
/// OpenFreeMap and has `{z}/{x}/{y}`.
const PAGE_KEYS: [&str; 8] = [
    "tilejson",
    "tiles",
    "vector_layers",
    "bounds",
    "minzoom",
    "maxzoom",
    "center",
    "name",
];

pub fn rewrite_tilejson(json: &str) -> anyhow::Result<(String, String)> {
    let mut doc: Value = serde_json::from_str(json).context("TileJSON isn't JSON")?;
    let templates = doc["tiles"]
        .as_array()
        .filter(|t| !t.is_empty())
        .context("TileJSON has no tiles")?;
    for t in templates {
        let t = t.as_str().context("TileJSON tile template isn't text")?;
        if !t.starts_with(UPSTREAM) || !t.contains("{z}/{x}/{y}") {
            bail!("TileJSON points at {t}");
        }
    }
    let upstream = templates[0].as_str().unwrap_or_default().to_string();
    doc["tiles"] = json!([PAGE_TEMPLATE]);
    // Only what MapLibre needs: upstream `attribution` is HTML the page would show.
    if let Some(o) = doc.as_object_mut() {
        o.retain(|k, _| PAGE_KEYS.contains(&k.as_str()));
    }
    Ok((doc.to_string(), upstream))
}

/// A fallback TileJSON (saved copy) is only trusted this long, so the
/// network is retried soon.
const FALLBACK_AGE: Duration = Duration::from_secs(60);

/// Write `bytes` to `path` so a reader never sees half a file.
pub(super) fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    static N: AtomicU64 = AtomicU64::new(0);
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(format!(
        ".{}.{}.tmp",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let tmp = PathBuf::from(tmp);
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

struct Current {
    until: Instant,
    page: String,
    up: String,
    raw: String,
}

/// The network side: the TileJSON is kept for an hour in memory, and the
/// last good copy on disk for when OpenFreeMap can't be reached.
struct Inner {
    saved: PathBuf,
    fetch: Fetch,
    cache: Mutex<Option<Current>>,
}

impl Inner {
    /// (page copy, upstream template, raw). `fallback` supplies another saved
    /// copy when this one is missing. The lock is never held over the network.
    fn current(
        &self,
        fallback: impl FnOnce() -> Option<String>,
    ) -> anyhow::Result<(String, String, String)> {
        {
            let cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(c) = cache.as_ref()
                && Instant::now() < c.until
            {
                return Ok((c.page.clone(), c.up.clone(), c.raw.clone()));
            }
        }
        let fresh = (self.fetch)(TILEJSON_URL)
            .and_then(|b| String::from_utf8(b).context("TileJSON isn't text"))
            .and_then(|raw| rewrite_tilejson(&raw).map(|r| (raw, r)));
        let (raw, (page, up), age) = match fresh {
            Ok((raw, rewritten)) => {
                let _ = write_atomic(&self.saved, raw.as_bytes());
                (raw, rewritten, TILEJSON_AGE)
            }
            Err(e) => {
                let raw = std::fs::read_to_string(&self.saved)
                    .ok()
                    .or_else(fallback)
                    .ok_or(e)
                    .context("no TileJSON, and no saved copy")?;
                let r = rewrite_tilejson(&raw)?;
                (raw, r, FALLBACK_AGE)
            }
        };
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        *cache = Some(Current {
            until: Instant::now() + age,
            page: page.clone(),
            up: up.clone(),
            raw: raw.clone(),
        });
        Ok((page, up, raw))
    }

    fn network_tile(&self, t: TileReq) -> anyhow::Result<Vec<u8>> {
        let (_, up, _) = self.current(|| None)?;
        let url = up
            .replace("{z}", &t.z.to_string())
            .replace("{x}", &t.x.to_string())
            .replace("{y}", &t.y.to_string());
        (self.fetch)(&url)
    }
}

impl Net for Inner {
    fn tilejson_raw(&self) -> anyhow::Result<String> {
        self.current(|| None).map(|(_, _, raw)| raw)
    }
    fn tile(&self, t: TileReq) -> anyhow::Result<Vec<u8>> {
        self.network_tile(t)
    }
}

/// Where tiles come from: saved regions first, then OpenFreeMap.
pub struct Source {
    inner: Arc<Inner>,
    regions: Arc<Regions>,
}

impl Source {
    pub fn new(data_dir: PathBuf, fetch: Fetch) -> Source {
        let inner = Arc::new(Inner {
            saved: data_dir.join("maps").join("tilejson.json"),
            fetch,
            cache: Mutex::new(None),
        });
        let regions = Arc::new(Regions::new(
            data_dir.join("maps").join("regions"),
            inner.clone(),
        ));
        Source { inner, regions }
    }

    /// The production source: `net::get`.
    pub fn online(data_dir: PathBuf) -> Source {
        Source::new(
            data_dir,
            Box::new(|url| super::net::get(url, MAX_TILE, TILE_TIMEOUT)),
        )
    }

    /// The saved regions (Task 12's endpoints call `start`/`list`/`remove`).
    pub fn regions(&self) -> &Arc<Regions> {
        &self.regions
    }

    pub fn tilejson(&self) -> anyhow::Result<String> {
        self.inner
            .current(|| self.regions.tilejson_copy())
            .map(|(page, _, _)| page)
    }

    /// Blocking; one tile (at most 4 MiB, 10 s). A saved tile needs no network.
    pub fn tile(&self, t: TileReq) -> anyhow::Result<Vec<u8>> {
        if let Some(bytes) = self.regions.tile(t) {
            return Ok(bytes);
        }
        self.inner.current(|| self.regions.tilejson_copy())?;
        self.inner.network_tile(t)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = include_str!("../../tests/fixtures/openfreemap-planet.json");

    fn page_tiles(json: &str) -> Value {
        serde_json::from_str::<Value>(json).unwrap()["tiles"].clone()
    }

    #[test]
    fn rewrite_tilejson_points_at_safnet() {
        let (page, up) = rewrite_tilejson(FIXTURE).unwrap();
        assert_eq!(page_tiles(&page), json!([PAGE_TEMPLATE]));
        assert_eq!(page_tiles(FIXTURE), json!([up]));
        assert!(up.starts_with(UPSTREAM));
        assert!(!page.contains("tiles.openfreemap.org"));
    }

    #[test]
    fn page_tilejson_keeps_only_known_keys() {
        let (page, _) = rewrite_tilejson(FIXTURE).unwrap();
        let page: Value = serde_json::from_str(&page).unwrap();
        let mut keys: Vec<&str> = page
            .as_object()
            .unwrap()
            .keys()
            .map(|k| k.as_str())
            .collect();
        keys.sort();
        assert_eq!(
            keys,
            [
                "bounds",
                "center",
                "maxzoom",
                "minzoom",
                "name",
                "tilejson",
                "tiles",
                "vector_layers"
            ]
        );
    }

    #[test]
    fn tilejson_rejects_other_hosts() {
        for t in [
            "https://evil.example/{z}/{x}/{y}.pbf",
            "http://tiles.openfreemap.org/{z}/{x}/{y}.pbf",
            "https://tiles.openfreemap.org.evil.example/{z}/{x}/{y}.pbf",
            "https://tiles.openfreemap.org/no-template",
        ] {
            let j = json!({ "tiles": [t] }).to_string();
            assert!(rewrite_tilejson(&j).is_err(), "{t}");
        }
        assert!(rewrite_tilejson(r#"{"tiles":[]}"#).is_err());
        assert!(rewrite_tilejson("{}").is_err());
    }

    fn failing() -> Fetch {
        Box::new(|_| bail!("offline"))
    }

    #[test]
    fn tilejson_falls_back_to_saved_copy() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("maps")).unwrap();
        std::fs::write(tmp.path().join("maps/tilejson.json"), FIXTURE).unwrap();
        let src = Source::new(tmp.path().to_path_buf(), failing());
        let page = src.tilejson().unwrap();
        assert_eq!(page_tiles(&page), json!([PAGE_TEMPLATE]));
    }

    #[test]
    fn concurrent_atomic_writes_never_leave_half_a_file() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("f.json");
        let body = vec![b'x'; 200_000];
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| {
                    for _ in 0..20 {
                        write_atomic(&path, &body).unwrap();
                        assert_eq!(std::fs::read(&path).unwrap().len(), body.len());
                    }
                });
            }
        });
        assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 1);
    }

    #[test]
    fn tilejson_without_any_copy_is_an_error() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(
            Source::new(tmp.path().to_path_buf(), failing())
                .tilejson()
                .is_err()
        );
    }

    #[test]
    fn tilejson_is_saved_and_cached_and_tiles_use_upstream() {
        let tmp = tempfile::tempdir().unwrap();
        let seen = std::sync::Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        let src = Source::new(
            tmp.path().to_path_buf(),
            Box::new(move |url| {
                log.lock().unwrap().push(url.to_string());
                Ok(if url == TILEJSON_URL {
                    FIXTURE.as_bytes().to_vec()
                } else {
                    b"tile".to_vec()
                })
            }),
        );
        src.tilejson().unwrap();
        assert_eq!(
            src.tile(TileReq {
                z: 14,
                x: 8185,
                y: 5448
            })
            .unwrap(),
            b"tile"
        );
        let seen = seen.lock().unwrap();
        // The TileJSON was fetched once, then the tile from the upstream template.
        assert_eq!(seen.len(), 2);
        assert!(seen[1].starts_with(UPSTREAM) && seen[1].ends_with("/14/8185/5448.pbf"));
        assert!(tmp.path().join("maps/tilejson.json").exists());
    }
}
