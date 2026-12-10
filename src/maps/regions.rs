//! Saved map regions: tiles for a box of the map, kept on disk so the map
//! still draws offline. One download per region, on its own thread.
//!
//! OpenFreeMap terms (https://openfreemap.org/tos/, read 2026-12-10): bulk
//! collection is banned except "offline downloads", which must be at most
//! 3,000 tiles and 50 MB each, with at most 4 parallel requests and a
//! unique User-Agent; larger areas are several separate user-started
//! downloads. So: `MAX_TILES` is 3,000 (not the plan's 4,000), downloads are
//! strictly sequential (1 request in flight) and stop at `MAX_BYTES`. No
//! rate limit is published; 8 requests/s is kept as a polite ceiling.

use super::TileReq;
use super::tiles::write_atomic;
use anyhow::{Context, bail};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const MAX_ZOOM: u8 = 14;
pub const MAX_TILES: usize = 3_000;
/// 50 MB over `MAX_TILES`, so an estimate within the tile cap is within the
/// byte cap too.
pub const EST_BYTES_PER_TILE: u64 = 16_000;
pub const MAX_BYTES: u64 = 50_000_000;
/// Give up after this many tiles in a row fail (offline, or the network went).
const MAX_FAILS_IN_A_ROW: u32 = 10;
pub const MAX_RATE_PER_S: u32 = 8;
/// Longest region name kept.
pub const MAX_NAME: usize = 80;
/// Tiles between progress saves to region.json while downloading.
const SAVE_EVERY: usize = 100;
/// Only one region downloads at a time, whichever `Regions` started it.
static DOWNLOAD: Mutex<()> = Mutex::new(());
const MAX_LAT: f64 = 85.0511;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bbox {
    pub west: f64,
    pub south: f64,
    pub east: f64,
    pub north: f64,
}

impl Bbox {
    fn valid(&self) -> bool {
        [self.west, self.south, self.east, self.north]
            .iter()
            .all(|v| v.is_finite())
            && self.west < self.east
            && self.south < self.north
            && self.west >= -180.0
            && self.east <= 180.0
    }
}

/// Inclusive tile ranges (x0..=x1, y0..=y1) at zoom `z`.
fn range(b: &Bbox, z: u8) -> (u32, u32, u32, u32) {
    let n = (1u64 << z) as f64;
    let last = n - 1.0;
    let x = |lon: f64| ((lon + 180.0) / 360.0 * n).floor().clamp(0.0, last) as u32;
    let y = |lat: f64| {
        let r = lat.clamp(-MAX_LAT, MAX_LAT).to_radians();
        let v = (1.0 - (r.tan() + 1.0 / r.cos()).ln() / std::f64::consts::PI) / 2.0 * n;
        v.floor().clamp(0.0, last) as u32
    };
    (x(b.west), x(b.east), y(b.north), y(b.south))
}

/// Every tile covering `b` at zooms 0..=`max_zoom` (nothing for a box that
/// isn't west < east, south < north).
pub fn tiles_for(b: &Bbox, max_zoom: u8) -> impl Iterator<Item = TileReq> {
    let b = *b;
    let top = if b.valid() { max_zoom.min(MAX_ZOOM) } else { 0 };
    (0..=top).filter(move |_| b.valid()).flat_map(move |z| {
        let (x0, x1, y0, y1) = range(&b, z);
        (x0..=x1).flat_map(move |x| (y0..=y1).map(move |y| TileReq { z, x, y }))
    })
}

#[derive(Debug, PartialEq, Eq)]
pub struct Estimate {
    pub tiles: usize,
    pub bytes: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub struct TooBig {
    pub tiles: usize,
}

impl std::fmt::Display for TooBig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} map pieces is too many", self.tiles)
    }
}
impl std::error::Error for TooBig {}

fn count(b: &Bbox) -> usize {
    if !b.valid() {
        return 0;
    }
    (0..=MAX_ZOOM)
        .map(|z| {
            let (x0, x1, y0, y1) = range(b, z);
            (x1 - x0 + 1) as usize * (y1 - y0 + 1) as usize
        })
        .fold(0usize, |a, n| a.saturating_add(n))
}

pub fn estimate(b: &Bbox) -> Result<Estimate, TooBig> {
    let tiles = count(b);
    if tiles > MAX_TILES {
        return Err(TooBig { tiles });
    }
    Ok(Estimate {
        tiles,
        bytes: tiles as u64 * EST_BYTES_PER_TILE,
    })
}

#[derive(Debug, Clone, PartialEq)]
pub struct Region {
    pub id: String,
    pub name: String,
    pub bbox: Bbox,
    pub tiles: usize,
    pub done: usize,
    pub bytes: u64,
}

/// The network side of a download.
pub trait Net: Send + Sync {
    fn tilejson_raw(&self) -> anyhow::Result<String>;
    fn tile(&self, t: TileReq) -> anyhow::Result<Vec<u8>>;
}

struct Job {
    cancel: AtomicBool,
    done: AtomicUsize,
    bytes: AtomicU64,
    /// Held while writing a tile, so `remove` never races a write.
    writing: Mutex<()>,
}

pub struct Regions {
    root: PathBuf,
    net: Arc<dyn Net>,
    jobs: Arc<Mutex<HashMap<String, Arc<Job>>>>,
    gap_ms: AtomicU64,
    counter: AtomicU64,
}

fn safe_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
        && !id.starts_with('-')
}

fn region_json(r: &Region) -> String {
    json!({
        "id": r.id, "name": r.name, "tiles": r.tiles, "done": r.done, "bytes": r.bytes,
        "bbox": [r.bbox.west, r.bbox.south, r.bbox.east, r.bbox.north],
    })
    .to_string()
}

fn read_region(dir: &Path) -> Option<Region> {
    let v: Value = serde_json::from_slice(&std::fs::read(dir.join("region.json")).ok()?).ok()?;
    let id = v["id"].as_str()?.to_string();
    if !safe_id(&id) || dir.file_name()?.to_str()? != id {
        return None;
    }
    let bb = v["bbox"].as_array()?;
    let f = |i: usize| bb.get(i).and_then(Value::as_f64);
    Some(Region {
        id,
        name: v["name"].as_str()?.to_string(),
        bbox: Bbox {
            west: f(0)?,
            south: f(1)?,
            east: f(2)?,
            north: f(3)?,
        },
        tiles: v["tiles"].as_u64()? as usize,
        done: v["done"].as_u64()? as usize,
        bytes: v["bytes"].as_u64()?,
    })
}

impl Regions {
    pub fn new(root: PathBuf, net: Arc<dyn Net>) -> Regions {
        Regions {
            root,
            net,
            jobs: Arc::new(Mutex::new(HashMap::new())),
            gap_ms: AtomicU64::new(1000 / MAX_RATE_PER_S as u64),
            counter: AtomicU64::new(0),
        }
    }

    #[cfg(test)]
    fn no_pause(&self) {
        self.gap_ms.store(0, Ordering::Relaxed);
    }

    fn jobs(&self) -> std::sync::MutexGuard<'_, HashMap<String, Arc<Job>>> {
        self.jobs.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Saved regions, with live progress for any still downloading.
    pub fn list(&self) -> Vec<Region> {
        let Ok(rd) = std::fs::read_dir(&self.root) else {
            return Vec::new();
        };
        let jobs = self.jobs();
        let mut out: Vec<Region> = rd
            .flatten()
            .filter_map(|e| read_region(&e.path()))
            .map(|mut r| {
                if let Some(j) = jobs.get(&r.id) {
                    r.done = j.done.load(Ordering::Relaxed);
                    r.bytes = j.bytes.load(Ordering::Relaxed);
                }
                r
            })
            .collect();
        out.sort_by(|a, b| a.id.cmp(&b.id));
        out
    }

    /// Whether `id` still has a download going.
    pub fn is_running(&self, id: &str) -> bool {
        self.jobs().contains_key(id)
    }

    /// Start saving `b` as `name`; returns the new region's id at once.
    pub fn start(&self, name: &str, b: Bbox) -> anyhow::Result<String> {
        let est = estimate(&b)?;
        if est.tiles == 0 {
            bail!("empty area");
        }
        let raw = self.net.tilejson_raw().context("can't reach the map")?;
        let name: String = name.trim().chars().take(MAX_NAME).collect();
        let name = if name.is_empty() {
            "Saved region".to_string()
        } else {
            name
        };
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let id = format!(
            "r{nanos:x}-{}",
            self.counter.fetch_add(1, Ordering::Relaxed)
        );
        let dir = self.root.join(&id);
        let region = Region {
            id: id.clone(),
            name,
            bbox: b,
            tiles: est.tiles,
            done: 0,
            bytes: 0,
        };
        let written = write_atomic(&dir.join("tilejson.json"), raw.as_bytes())
            .and_then(|_| write_atomic(&dir.join("region.json"), region_json(&region).as_bytes()));
        if let Err(e) = written {
            let _ = std::fs::remove_dir_all(&dir);
            return Err(e.into());
        }
        let job = Arc::new(Job {
            cancel: AtomicBool::new(false),
            done: AtomicUsize::new(0),
            bytes: AtomicU64::new(0),
            writing: Mutex::new(()),
        });
        self.jobs().insert(id.clone(), job.clone());
        let net = self.net.clone();
        let id_for_thread = id.clone();
        let gap = Duration::from_millis(self.gap_ms.load(Ordering::Relaxed));
        let jobs = self.jobs.clone();
        std::thread::spawn(move || {
            download(&dir, region, &job, &*net, gap);
            let mut jobs = jobs.lock().unwrap_or_else(|e| e.into_inner());
            if jobs
                .get(&id_for_thread)
                .is_some_and(|j| Arc::ptr_eq(j, &job))
            {
                jobs.remove(&id_for_thread);
            }
        });
        Ok(id)
    }

    /// Delete a region; a running download is stopped first.
    pub fn remove(&self, id: &str) -> anyhow::Result<()> {
        if !safe_id(id) {
            bail!("not a region id");
        }
        let job = self.jobs().remove(id);
        if let Some(job) = job {
            job.cancel.store(true, Ordering::SeqCst);
            // Wait out a tile being written, then nothing more is written.
            drop(job.writing.lock().unwrap_or_else(|e| e.into_inner()));
        }
        let dir = self.root.join(id);
        if dir.is_dir() {
            std::fs::remove_dir_all(&dir)?;
        }
        Ok(())
    }

    /// A saved tile, if any region has it.
    pub fn tile(&self, t: TileReq) -> Option<Vec<u8>> {
        let rel = format!("{}/{}/{}.pbf", t.z, t.x, t.y);
        std::fs::read_dir(&self.root)
            .ok()?
            .flatten()
            .find_map(|e| std::fs::read(e.path().join(&rel)).ok())
    }

    /// The TileJSON copy kept in some region, for when nothing else is saved.
    pub fn tilejson_copy(&self) -> Option<String> {
        std::fs::read_dir(&self.root)
            .ok()?
            .flatten()
            .find_map(|e| std::fs::read_to_string(e.path().join("tilejson.json")).ok())
    }
}

fn download(dir: &Path, mut region: Region, job: &Job, net: &dyn Net, gap: Duration) {
    // A region started while another downloads waits here (listed as running).
    let _turn = DOWNLOAD.lock().unwrap_or_else(|e| e.into_inner());
    if job.cancel.load(Ordering::SeqCst) {
        return;
    }
    let mut last: Option<Instant> = None;
    let mut fails = 0;
    for t in tiles_for(&region.bbox, MAX_ZOOM) {
        if job.cancel.load(Ordering::SeqCst) {
            return;
        }
        if let Some(at) = last {
            let wait = gap.saturating_sub(at.elapsed());
            if !wait.is_zero() {
                std::thread::sleep(wait);
            }
        }
        last = Some(Instant::now());
        // A tile that won't come is skipped; the region is still useful.
        let Ok(bytes) = net.tile(t) else {
            fails += 1;
            if fails >= MAX_FAILS_IN_A_ROW {
                break;
            }
            continue;
        };
        fails = 0;
        let _w = job.writing.lock().unwrap_or_else(|e| e.into_inner());
        if job.cancel.load(Ordering::SeqCst) {
            return;
        }
        if job.bytes.load(Ordering::Relaxed) + bytes.len() as u64 > MAX_BYTES {
            break;
        }
        let path = dir.join(format!("{}/{}/{}.pbf", t.z, t.x, t.y));
        if write_atomic(&path, &bytes).is_err() {
            continue;
        }
        job.bytes.fetch_add(bytes.len() as u64, Ordering::Relaxed);
        let done = job.done.fetch_add(1, Ordering::Relaxed) + 1;
        if done.is_multiple_of(SAVE_EVERY) {
            region.done = done;
            region.bytes = job.bytes.load(Ordering::Relaxed);
            let _ = write_atomic(&dir.join("region.json"), region_json(&region).as_bytes());
        }
    }
    let _w = job.writing.lock().unwrap_or_else(|e| e.into_inner());
    if job.cancel.load(Ordering::SeqCst) {
        return;
    }
    region.done = job.done.load(Ordering::Relaxed);
    region.bytes = job.bytes.load(Ordering::Relaxed);
    let _ = write_atomic(&dir.join("region.json"), region_json(&region).as_bytes());
}

#[cfg(test)]
mod tests {
    use super::super::tiles::{Fetch, Source, TILEJSON_URL};
    use super::*;
    use std::sync::mpsc;

    const FIXTURE: &str = include_str!("../../tests/fixtures/openfreemap-planet.json");

    const WORLD: Bbox = Bbox {
        west: -180.0,
        south: -90.0,
        east: 180.0,
        north: 90.0,
    };

    /// A 10 km box near 51.45 N, 0 E.
    fn city() -> Bbox {
        Bbox {
            west: -0.07,
            south: 51.405,
            east: 0.07,
            north: 51.495,
        }
    }

    fn fake() -> Fetch {
        Box::new(|url| {
            Ok(if url == TILEJSON_URL {
                FIXTURE.as_bytes().to_vec()
            } else {
                url.as_bytes().to_vec()
            })
        })
    }

    fn wait_done(src: &Source, id: &str) -> Region {
        for _ in 0..500 {
            let r = src.regions().list().into_iter().find(|r| r.id == id);
            if let Some(r) = r
                && r.done > 0
                && std::fs::read_to_string(src.regions().root.join(id).join("region.json"))
                    .is_ok_and(|s| s.contains(&format!("\"done\":{}", r.done)))
            {
                return r;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("download never finished");
    }

    fn source(fetch: Fetch) -> (tempfile::TempDir, Source) {
        let tmp = tempfile::tempdir().unwrap();
        let src = Source::new(tmp.path().to_path_buf(), fetch);
        src.regions().no_pause();
        (tmp, src)
    }

    #[test]
    fn tiles_for_counts() {
        assert_eq!(tiles_for(&WORLD, 2).count(), 1 + 4 + 16);
    }

    #[test]
    fn tiles_for_small_city() {
        let b = city();
        let n = (1u32 << 14) as f64;
        let x = |lon: f64| ((lon + 180.0) / 360.0 * n).floor() as u32;
        let y = |lat: f64| {
            let r = lat.to_radians();
            ((1.0 - (r.tan() + 1.0 / r.cos()).ln() / std::f64::consts::PI) / 2.0 * n).floor() as u32
        };
        let z14 = ((x(b.east) - x(b.west) + 1) * (y(b.south) - y(b.north) + 1)) as usize;
        let at14 = tiles_for(&b, 14).filter(|t| t.z == 14).count();
        assert_eq!(at14, z14);
        assert!(z14 > 20 && z14 < 200, "{z14}");
        assert_eq!(estimate(&b).unwrap().tiles, tiles_for(&b, 14).count());
        assert!(tiles_for(&b, 14).all(|t| t.x < 1 << t.z && t.y < 1 << t.z));
    }

    #[test]
    fn estimate_refuses_too_big() {
        assert!(estimate(&WORLD).is_err());
        let ok = estimate(&city()).unwrap();
        assert_eq!(ok.bytes, ok.tiles as u64 * EST_BYTES_PER_TILE);
        assert!(ok.tiles <= MAX_TILES);
        let bad = Bbox {
            west: 1.0,
            south: 0.0,
            east: 0.0,
            north: 1.0,
        };
        assert_eq!(tiles_for(&bad, 14).count(), 0);
    }

    #[test]
    fn region_downloads_and_lists() {
        let (_t, src) = source(fake());
        let id = src.regions().start("London", city()).unwrap();
        let r = wait_done(&src, &id);
        assert_eq!(r.name, "London");
        assert_eq!(r.done, r.tiles);
        let sum: u64 = tiles_for(&city(), 14)
            .map(|t| src.regions().tile(t).unwrap().len() as u64)
            .sum();
        assert_eq!(r.bytes, sum);
        assert!(src.regions().tilejson_copy().is_some());
    }

    #[test]
    fn saved_tile_served_without_network() {
        let tmp = tempfile::tempdir().unwrap();
        let online = Source::new(tmp.path().to_path_buf(), fake());
        online.regions().no_pause();
        let id = online.regions().start("x", city()).unwrap();
        wait_done(&online, &id);
        // Only the region's own TileJSON copy is left.
        std::fs::remove_file(tmp.path().join("maps/tilejson.json")).unwrap();
        let offline = Source::new(tmp.path().to_path_buf(), Box::new(|_| bail!("offline")));
        let t = tiles_for(&city(), 14).last().unwrap();
        assert!(offline.tile(t).unwrap().starts_with(b"https://"));
        // The TileJSON still comes from the saved copy.
        assert!(offline.tilejson().is_ok());
        // A tile nobody saved needs the network.
        assert!(offline.tile(TileReq { z: 3, x: 0, y: 7 }).is_err());
    }

    #[test]
    fn remove_deletes_files() {
        let (_t, src) = source(fake());
        let id = src.regions().start("x", city()).unwrap();
        wait_done(&src, &id);
        src.regions().remove(&id).unwrap();
        assert!(!src.regions().root.join(&id).exists());
        assert!(src.regions().list().is_empty());
    }

    #[test]
    fn remove_stops_a_running_download() {
        let (gate_tx, gate_rx) = mpsc::channel::<()>();
        let gate_rx = Mutex::new(gate_rx);
        let calls = Arc::new(AtomicUsize::new(0));
        let c = calls.clone();
        let (_t, src) = source(Box::new(move |url| {
            if url == TILEJSON_URL {
                return Ok(FIXTURE.as_bytes().to_vec());
            }
            c.fetch_add(1, Ordering::SeqCst);
            let _ = gate_rx.lock().unwrap().recv();
            Ok(b"t".to_vec())
        }));
        let id = src.regions().start("x", city()).unwrap();
        while calls.load(Ordering::SeqCst) == 0 {
            std::thread::sleep(Duration::from_millis(5));
        }
        src.regions().remove(&id).unwrap();
        for _ in 0..50 {
            let _ = gate_tx.send(());
        }
        std::thread::sleep(Duration::from_millis(150));
        assert!(!src.regions().root.join(&id).exists());
        assert!(calls.load(Ordering::SeqCst) <= 2, "kept downloading");
    }

    #[test]
    fn region_ids_are_safe() {
        let (_t, src) = source(fake());
        for bad in ["../x", "", "a/b", "A", "..", "-x", "a.b"] {
            assert!(src.regions().remove(bad).is_err(), "{bad}");
        }
        let id = src.regions().start("x", city()).unwrap();
        assert!(safe_id(&id), "{id}");
        wait_done(&src, &id);
        let id2 = src.regions().start("y", city()).unwrap();
        assert_ne!(id, id2);
        wait_done(&src, &id2);
    }

    #[test]
    fn failed_tiles_are_skipped_not_fatal() {
        let failed = Arc::new(AtomicBool::new(false));
        let f = failed.clone();
        let (_t, src) = source(Box::new(move |url| {
            if url == TILEJSON_URL {
                Ok(FIXTURE.as_bytes().to_vec())
            } else if !f.swap(true, Ordering::SeqCst) {
                bail!("boom")
            } else {
                Ok(b"t".to_vec())
            }
        }));
        let id = src.regions().start("x", city()).unwrap();
        let r = wait_done(&src, &id);
        assert_eq!(r.done, r.tiles - 1);
    }

    #[test]
    fn download_gives_up_after_ten_failures_in_a_row() {
        let calls = Arc::new(AtomicUsize::new(0));
        let c = calls.clone();
        let (_t, src) = source(Box::new(move |url| {
            if url == TILEJSON_URL {
                Ok(FIXTURE.as_bytes().to_vec())
            } else {
                c.fetch_add(1, Ordering::SeqCst);
                bail!("offline")
            }
        }));
        let id = src.regions().start("x", city()).unwrap();
        for _ in 0..500 {
            if src.regions().jobs().is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(src.regions().jobs().is_empty(), "job entry left behind");
        assert_eq!(calls.load(Ordering::SeqCst), 10);
        let r = src
            .regions()
            .list()
            .into_iter()
            .find(|r| r.id == id)
            .unwrap();
        assert_eq!(r.done, 0);
        assert!(r.tiles > 10);
    }

    #[test]
    fn start_refuses_too_big_and_offline() {
        let (_t, src) = source(fake());
        assert!(src.regions().start("w", WORLD).is_err());
        let (_t2, off) = source(Box::new(|_| bail!("offline")));
        assert!(off.regions().start("x", city()).is_err());
        assert!(off.regions().list().is_empty());
    }

    #[test]
    fn regions_download_one_at_a_time() {
        let now = Arc::new(AtomicUsize::new(0));
        let worst = Arc::new(AtomicUsize::new(0));
        let (n, w) = (now.clone(), worst.clone());
        let (_t, src) = source(Box::new(move |url| {
            if url == TILEJSON_URL {
                return Ok(FIXTURE.as_bytes().to_vec());
            }
            let c = n.fetch_add(1, Ordering::SeqCst) + 1;
            w.fetch_max(c, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(1));
            n.fetch_sub(1, Ordering::SeqCst);
            Ok(b"t".to_vec())
        }));
        let a = src.regions().start("a", city()).unwrap();
        let b = src.regions().start("b", city()).unwrap();
        assert!(src.regions().is_running(&b));
        wait_done(&src, &a);
        wait_done(&src, &b);
        assert_eq!(worst.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn removed_waiting_region_never_downloads() {
        let gate = Arc::new(Mutex::new(()));
        let g = gate.clone();
        let calls = Arc::new(AtomicUsize::new(0));
        let c = calls.clone();
        let (_t, src) = source(Box::new(move |url| {
            if url == TILEJSON_URL {
                return Ok(FIXTURE.as_bytes().to_vec());
            }
            c.fetch_add(1, Ordering::SeqCst);
            drop(g.lock().unwrap());
            Ok(b"t".to_vec())
        }));
        let hold = gate.lock().unwrap();
        let a = src.regions().start("a", city()).unwrap();
        while calls.load(Ordering::SeqCst) == 0 {
            std::thread::sleep(Duration::from_millis(5));
        }
        let b = src.regions().start("b", city()).unwrap();
        src.regions().remove(&b).unwrap();
        drop(hold);
        wait_done(&src, &a);
        std::thread::sleep(Duration::from_millis(100));
        assert!(!src.regions().root.join(&b).exists());
        assert!(!src.regions().is_running(&b));
    }

    #[test]
    fn progress_is_saved_while_downloading() {
        let (gate_tx, gate_rx) = mpsc::channel::<()>();
        let gate_rx = Mutex::new(gate_rx);
        let (_t, src) = source(Box::new(move |url| {
            if url == TILEJSON_URL {
                return Ok(FIXTURE.as_bytes().to_vec());
            }
            let _ = gate_rx.lock().unwrap().recv();
            Ok(b"t".to_vec())
        }));
        let big = Bbox {
            west: -0.2,
            south: 51.3,
            east: 0.2,
            north: 51.6,
        };
        let id = src.regions().start("x", big).unwrap();
        for _ in 0..SAVE_EVERY + 1 {
            gate_tx.send(()).unwrap();
        }
        let path = src.regions().root.join(&id).join("region.json");
        let mut saved = 0;
        for _ in 0..500 {
            saved = read_region(path.parent().unwrap()).map_or(0, |r| r.done);
            if saved == SAVE_EVERY {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(saved, SAVE_EVERY);
        src.regions().remove(&id).unwrap();
        for _ in 0..50 {
            let _ = gate_tx.send(());
        }
    }
}
