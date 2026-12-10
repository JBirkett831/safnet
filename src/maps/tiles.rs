//! Map tiles and the TileJSON, fetched by Rust from OpenFreeMap; the page
//! only ever sees `safnet://maps/…` addresses.

use super::TileReq;
use anyhow::{Context, bail};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Mutex;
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

/// Where tiles come from: the TileJSON is kept for an hour in memory, and the
/// last good copy on disk for when OpenFreeMap can't be reached.
pub struct Source {
    saved: PathBuf,
    fetch: Fetch,
    cache: Mutex<Option<(Instant, String, String)>>,
}

impl Source {
    pub fn new(data_dir: PathBuf, fetch: Fetch) -> Source {
        Source {
            saved: data_dir.join("maps").join("tilejson.json"),
            fetch,
            cache: Mutex::new(None),
        }
    }

    /// The production source: `net::get`.
    pub fn online(data_dir: PathBuf) -> Source {
        Source::new(
            data_dir,
            Box::new(|url| super::net::get(url, MAX_TILE, TILE_TIMEOUT)),
        )
    }

    /// (page copy, upstream template).
    fn current(&self) -> anyhow::Result<(String, String)> {
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((at, page, up)) = cache.as_ref()
            && at.elapsed() < TILEJSON_AGE
        {
            return Ok((page.clone(), up.clone()));
        }
        let fresh = (self.fetch)(TILEJSON_URL)
            .and_then(|b| String::from_utf8(b).context("TileJSON isn't text"))
            .and_then(|raw| rewrite_tilejson(&raw).map(|r| (raw, r)));
        let (page, up) = match fresh {
            Ok((raw, rewritten)) => {
                if let Some(dir) = self.saved.parent() {
                    let _ = std::fs::create_dir_all(dir);
                }
                let _ = std::fs::write(&self.saved, raw);
                rewritten
            }
            Err(e) => {
                let raw = std::fs::read_to_string(&self.saved)
                    .map_err(|_| e)
                    .context("no TileJSON, and no saved copy")?;
                rewrite_tilejson(&raw)?
            }
        };
        *cache = Some((Instant::now(), page.clone(), up.clone()));
        Ok((page, up))
    }

    pub fn tilejson(&self) -> anyhow::Result<String> {
        self.current().map(|(page, _)| page)
    }

    /// Blocking; one tile (at most 4 MiB, 10 s).
    pub fn tile(&self, t: TileReq) -> anyhow::Result<Vec<u8>> {
        let (_, up) = self.current()?;
        let url = up
            .replace("{z}", &t.z.to_string())
            .replace("{x}", &t.x.to_string())
            .replace("{y}", &t.y.to_string());
        (self.fetch)(&url)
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
