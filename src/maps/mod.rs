//! SafNet Maps: the `safnet://maps/` pages and the vendored MapLibre.

pub mod details;
pub mod glyphs;
pub mod net;
pub mod page;
pub mod place_page;
pub mod places;
pub mod regions;
pub mod tiles;

use percent_encoding::percent_decode_str;

use places::{OsmId, Place};

const MAPLIBRE_JS: &[u8] = include_bytes!("../../data/maps/maplibre-gl.js");
const MAPLIBRE_CSS: &[u8] = include_bytes!("../../data/maps/maplibre-gl.css");
const STYLE_JSON: &[u8] = include_bytes!("../../data/maps/style.json");
const MAPS_JS: &[u8] = include_bytes!("../../data/maps/maps.js");
const MAPS_CSS: &[u8] = include_bytes!("../../data/maps/maps.css");

/// The Maps page policy: scripts and data only from `safnet:`, MapLibre's
/// worker from a blob.
pub const CSP: &str = "default-src 'none'; style-src 'unsafe-inline' safnet:; script-src safnet:; worker-src blob:; child-src blob:; img-src safnet: data: blob:; connect-src safnet:";

/// The WebGL check page (debug builds only).
pub const SPIKE_HTML: &str = include_str!("spike.html");
pub const SPIKE_JS: &str = include_str!("spike.js");
pub const SPIKE_GEOJSON: &str = r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Polygon","coordinates":[[[-0.2,51.45],[0.0,51.45],[0.0,51.55],[-0.2,51.55],[-0.2,51.45]]]}}]}"#;

#[derive(Debug, PartialEq)]
pub enum MapsReq {
    Asset(&'static str),
    View(MapView),
    TileJson,
    Tile(TileReq),
    Glyphs {
        stack: String,
        range: String,
    },
    Spike,
    SpikeJs,
    SpikeGeojson,
    /// The Maps page selected a place.
    Select(Selection),
    /// A place page's action button.
    Act {
        what: ActKind,
        id: OsmId,
    },
    /// The place page `safnet://place?id=<id>`.
    Place(OsmId),
    /// Saving map regions for offline use.
    Region(RegionReq),
}

/// What the Maps page asks of saved regions.
#[derive(Debug, Clone, PartialEq)]
pub enum RegionReq {
    Estimate(regions::Bbox),
    Save { bbox: regions::Bbox, name: String },
    List,
    Remove(String),
}

/// Region names are cut to this many characters.
const MAX_NAME: usize = 80;

/// Whether a view may save or list regions: private ones never.
pub fn region_allowed(private: bool) -> bool {
    !private
}

/// The confirm line for saving a region.
pub fn estimate_text(e: regions::Estimate) -> String {
    let mb = ((e.bytes as f64 / 1_000_000.0).round() as u64).max(1);
    format!("Save about {mb} MB ({} map pieces)?", e.tiles)
}

/// `west,south,east,north` inside the map's ranges.
fn bbox(s: &str) -> Option<regions::Bbox> {
    let n: Vec<f64> = s
        .split(',')
        .map(|x| x.trim().parse::<f64>().ok().filter(|v| v.is_finite()))
        .collect::<Option<_>>()?;
    let [west, south, east, north] = n[..] else {
        return None;
    };
    let ok = west >= -180.0
        && east <= 180.0
        && west < east
        && south >= -85.06
        && north <= 85.06
        && south < north;
    ok.then_some(regions::Bbox {
        west,
        south,
        east,
        north,
    })
}

fn region_req(path: &str) -> Option<RegionReq> {
    if path == "list" {
        return Some(RegionReq::List);
    }
    if let Some(q) = path.strip_prefix("estimate?") {
        let q = query(q, &["bbox"])?;
        return bbox(q.get("bbox")?).map(RegionReq::Estimate);
    }
    if let Some(q) = path.strip_prefix("save?") {
        let q = query(q, &["bbox", "name"])?;
        return Some(RegionReq::Save {
            bbox: bbox(q.get("bbox")?)?,
            name: q.get("name")?.trim().chars().take(MAX_NAME).collect(),
        });
    }
    if let Some(q) = path.strip_prefix("remove?") {
        let q = query(q, &["id"])?;
        let id = q.get("id")?;
        return (!id.is_empty() && id.len() <= 64).then(|| RegionReq::Remove(id.clone()));
    }
    None
}

/// A place the person picked on the Maps page; `x`, `y` are the CSS px of
/// its drop in the page's viewport.
#[derive(Debug, Clone, PartialEq)]
pub struct Selection {
    pub place: Place,
    pub x: f64,
    pub y: f64,
}

/// What a place page's button asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActKind {
    Web,
    Copy,
    Show,
}

/// One place drop per place and kind of window: a private window's place
/// is never shared with a normal one.
pub type PlaceKey = (bool, OsmId);

pub fn place_key(private: bool, id: &OsmId) -> PlaceKey {
    (private, *id)
}

/// The address of `id`'s place page.
pub fn place_uri(id: &OsmId) -> String {
    format!("safnet://place?id={id}")
}

/// Names and addresses longer than this are cut.
const MAX_TEXT: usize = 200;

/// Where a map looks: `lon,lat,zoom`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MapView {
    pub lon: f64,
    pub lat: f64,
    pub zoom: f64,
}

impl MapView {
    /// `lon,lat,zoom` inside the map's ranges; anything else is None.
    pub fn parse(s: &str) -> Option<MapView> {
        let n: Vec<f64> = s
            .split(',')
            .map(|x| x.trim().parse::<f64>().ok().filter(|v| v.is_finite()))
            .collect::<Option<_>>()?;
        let [lon, lat, zoom] = n[..] else {
            return None;
        };
        let ok = lon.abs() <= 180.0 && lat.abs() <= 85.06 && (0.0..=22.0).contains(&zoom);
        ok.then_some(MapView { lon, lat, zoom })
    }
}

impl std::fmt::Display for MapView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:.6},{:.6},{:.2}", self.lon, self.lat, self.zoom)
    }
}

/// A map tile number: zoom 0 to 14, x and y inside that zoom's grid.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub struct TileReq {
    pub z: u8,
    pub x: u32,
    pub y: u32,
}

use regions::MAX_ZOOM;

fn number(s: &str) -> Option<u32> {
    if s.is_empty() || s.len() > 8 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

fn tile_req(path: &str) -> Option<TileReq> {
    let mut parts = path.strip_suffix(".pbf")?.split('/');
    let z = u8::try_from(number(parts.next()?)?).ok()?;
    let x = number(parts.next()?)?;
    let y = number(parts.next()?)?;
    if parts.next().is_some() || z > MAX_ZOOM || x >= 1 << z || y >= 1 << z {
        return None;
    }
    Some(TileReq { z, x, y })
}

fn glyph_req(path: &str) -> Option<MapsReq> {
    let (stack, range) = path.strip_suffix(".pbf")?.split_once('/')?;
    let stack = percent_decode_str(stack).decode_utf8().ok()?;
    let (start, end) = range.split_once('-')?;
    if !glyphs::STACKS.contains(&&*stack) || number(start).is_none() || number(end).is_none() {
        return None;
    }
    Some(MapsReq::Glyphs {
        stack: stack.into_owned(),
        range: range.to_string(),
    })
}

/// `k=v&…` with only the `known` keys, each at most once, form-decoded.
fn query(q: &str, known: &[&str]) -> Option<std::collections::HashMap<String, String>> {
    let mut out = std::collections::HashMap::new();
    for pair in q.split('&') {
        let (k, v) = pair.split_once('=')?;
        if !known.contains(&k) {
            return None;
        }
        let v = percent_decode_str(&v.replace('+', " "))
            .decode_utf8()
            .ok()?
            .into_owned();
        if out.insert(k.to_string(), v).is_some() {
            return None;
        }
    }
    Some(out)
}

/// Trimmed and cut to `MAX_TEXT` characters.
fn capped(s: &str) -> String {
    s.trim().chars().take(MAX_TEXT).collect()
}

fn select_req(q: &str) -> Option<Selection> {
    let q = query(q, &["id", "name", "lat", "lon", "addr", "x", "y"])?;
    let num = |k: &str| {
        q.get(k)?
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite())
    };
    let id = OsmId::parse(q.get("id")?)?;
    let name = capped(q.get("name")?);
    let (lat, lon) = (num("lat")?, num("lon")?);
    if name.is_empty() || lat.abs() > 90.0 || lon.abs() > 180.0 {
        return None;
    }
    let address = q.get("addr").map_or_else(String::new, |a| capped(a));
    Some(Selection {
        place: Place {
            id,
            name,
            lat,
            lon,
            address,
        },
        x: num("x")?,
        y: num("y")?,
    })
}

fn act_req(q: &str) -> Option<MapsReq> {
    let q = query(q, &["do", "id"])?;
    let what = match q.get("do")?.as_str() {
        "web" => ActKind::Web,
        "copy" => ActKind::Copy,
        "show" => ActKind::Show,
        _ => return None,
    };
    Some(MapsReq::Act {
        what,
        id: OsmId::parse(q.get("id")?)?,
    })
}

/// What a `safnet://maps/…` (or `safnet://place?…`) URI asks for; `None`
/// for anything else.
pub fn parse(uri: &str) -> Option<MapsReq> {
    if let Some(q) = uri.strip_prefix("safnet://place?") {
        let q = query(q, &["id"])?;
        return OsmId::parse(q.get("id")?).map(MapsReq::Place);
    }
    let path = uri.strip_prefix("safnet://maps/")?;
    if let Some(q) = path.strip_prefix("select?") {
        return select_req(q).map(MapsReq::Select);
    }
    if let Some(q) = path.strip_prefix("act?") {
        return act_req(q);
    }
    if let Some(r) = path.strip_prefix("region/") {
        return region_req(r).map(MapsReq::Region);
    }
    if path == "tiles.json" {
        return Some(MapsReq::TileJson);
    }
    if let Some(t) = path.strip_prefix("tiles/") {
        return tile_req(t).map(MapsReq::Tile);
    }
    if let Some(g) = path.strip_prefix("glyphs/") {
        return glyph_req(g);
    }
    if let Some(at) = path.strip_prefix("view?at=") {
        let at = percent_decode_str(at).decode_utf8().ok()?;
        return MapView::parse(&at).map(MapsReq::View);
    }
    if let Some(name) = [
        "maplibre-gl.js",
        "maplibre-gl.css",
        "style.json",
        "maps.js",
        "maps.css",
    ]
    .into_iter()
    .find(|n| *n == path)
    {
        return Some(MapsReq::Asset(name));
    }
    if !cfg!(debug_assertions) {
        return None;
    }
    match path {
        "spike" => Some(MapsReq::Spike),
        "spike.js" => Some(MapsReq::SpikeJs),
        "spike.geojson" => Some(MapsReq::SpikeGeojson),
        _ => None,
    }
}

/// A vendored file and its content type.
pub fn asset(name: &str) -> Option<(&'static [u8], &'static str)> {
    match name {
        "maplibre-gl.js" => Some((MAPLIBRE_JS, "text/javascript")),
        "maplibre-gl.css" => Some((MAPLIBRE_CSS, "text/css")),
        "style.json" => Some((STYLE_JSON, "application/json")),
        "maps.js" => Some((MAPS_JS, "text/javascript")),
        "maps.css" => Some((MAPS_CSS, "text/css")),
        _ => None,
    }
}

/// The things a Maps page asks Rust to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Endpoint {
    Select,
    Act,
    View,
    Region,
}

/// Whether the view showing `view_uri` may use `e`: only our own Maps results
/// page may select, view or save regions; only a place page may act.
pub fn endpoint_allowed(view_uri: Option<&str>, e: Endpoint) -> bool {
    let Some(uri) = view_uri else {
        return false;
    };
    match e {
        Endpoint::Act => uri.starts_with("safnet://place?"),
        Endpoint::Select | Endpoint::View | Endpoint::Region => {
            crate::search_page::parse_uri(uri).is_some_and(|r| r.tab == crate::search::Tab::Maps)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tile(uri: &str) -> Option<TileReq> {
        match parse(uri) {
            Some(MapsReq::Tile(t)) => Some(t),
            _ => None,
        }
    }

    #[test]
    fn tile_req_parses() {
        assert_eq!(
            tile("safnet://maps/tiles/14/8185/5448.pbf"),
            Some(TileReq {
                z: 14,
                x: 8185,
                y: 5448
            })
        );
        assert_eq!(
            tile("safnet://maps/tiles/0/0/0.pbf"),
            Some(TileReq { z: 0, x: 0, y: 0 })
        );
        assert_eq!(parse("safnet://maps/tiles.json"), Some(MapsReq::TileJson));
    }

    #[test]
    fn tile_req_rejects_out_of_range() {
        for bad in [
            "tiles/15/0/0.pbf",
            "tiles/14/16384/0.pbf",
            "tiles/14/0/16384.pbf",
            "tiles/0/1/0.pbf",
            "tiles/3/-1/0.pbf",
            "tiles/3/a/0.pbf",
            "tiles/3/1/0",
            "tiles/3/1/0.png",
            "tiles/../3/1/0.pbf",
            "tiles/3/../0.pbf",
            "tiles/%2e%2e/1/0.pbf",
            "tiles/3/%2e%2e/0.pbf",
            "tiles/3/1/0/0.pbf",
            "tiles/3/1.pbf",
            "tiles/3/1/0.pbf?x=1",
            "tiles/99999999999/0/0.pbf",
        ] {
            assert_eq!(parse(&format!("safnet://maps/{bad}")), None, "{bad}");
        }
    }

    #[test]
    fn glyph_req_decodes_stack() {
        assert_eq!(
            parse("safnet://maps/glyphs/Noto%20Sans%20Regular/0-255.pbf"),
            Some(MapsReq::Glyphs {
                stack: "Noto Sans Regular".into(),
                range: "0-255".into()
            })
        );
        for bad in [
            "glyphs/Noto%20Sans%20Regular/../0-255.pbf",
            "glyphs/Comic%20Sans/0-255.pbf",
            "glyphs/Noto%20Sans%20Regular/0-255",
            "glyphs/Noto%20Sans%20Regular/a-b.pbf",
            "glyphs/Noto%20Sans%20Regular/0-255/x.pbf",
        ] {
            assert_eq!(parse(&format!("safnet://maps/{bad}")), None, "{bad}");
        }
    }

    fn region(q: &str) -> Option<RegionReq> {
        match parse(&format!("safnet://maps/region/{q}")) {
            Some(MapsReq::Region(r)) => Some(r),
            _ => None,
        }
    }

    #[test]
    fn region_endpoints_parse() {
        let b = regions::Bbox {
            west: -2.7,
            south: 51.4,
            east: -2.5,
            north: 51.5,
        };
        assert_eq!(
            region("estimate?bbox=-2.7,51.4,-2.5,51.5"),
            Some(RegionReq::Estimate(b))
        );
        assert_eq!(region("list"), Some(RegionReq::List));
        assert_eq!(
            region("remove?id=r1-0"),
            Some(RegionReq::Remove("r1-0".into()))
        );
        for bad in [
            "estimate?bbox=2,51.4,-2,51.5",
            "estimate?bbox=NaN,1,2,3",
            "estimate?bbox=0,0,inf,3",
            "estimate?bbox=-181,0,2,3",
            "estimate?bbox=0,0,181,3",
            "estimate?bbox=0,-86,2,3",
            "estimate?bbox=0,0,2,86",
            "estimate?bbox=0,5,2,3",
            "estimate?bbox=0,0,2",
            "estimate",
            "save?bbox=0,0,2,3",
            "remove?id=",
            "remove",
            "list?x=1",
            "other",
        ] {
            assert_eq!(region(bad), None, "{bad}");
        }
        let long = "x".repeat(200);
        match region(&format!("save?bbox=0,0,2,3&name={long}")) {
            Some(RegionReq::Save { name, .. }) => assert_eq!(name.chars().count(), 80),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn private_view_cannot_save() {
        assert!(region_allowed(false));
        assert!(!region_allowed(true));
    }

    #[test]
    fn estimate_copy() {
        let t = |tiles, bytes| estimate_text(regions::Estimate { tiles, bytes });
        assert_eq!(t(240, 12_000_000), "Save about 12 MB (240 map pieces)?");
        assert_eq!(t(3, 48_000), "Save about 1 MB (3 map pieces)?");
    }

    #[test]
    fn endpoint_allowed_only_from_our_pages() {
        use Endpoint::*;
        let all = [Select, Act, View, Region];
        for e in all {
            assert!(!endpoint_allowed(None, e));
            assert!(!endpoint_allowed(Some("https://a.com"), e));
            assert!(!endpoint_allowed(Some("safnet://search?q=x"), e));
        }
        let maps = Some("safnet://search?q=x&tab=maps");
        for e in [Select, View, Region] {
            assert!(endpoint_allowed(maps, e));
        }
        assert!(!endpoint_allowed(maps, Act));
        let place = Some("safnet://place?id=N1");
        for e in all {
            assert_eq!(endpoint_allowed(place, e), e == Act);
        }
    }

    fn select(q: &str) -> Option<Selection> {
        match parse(&format!("safnet://maps/select?{q}")) {
            Some(MapsReq::Select(s)) => Some(s),
            _ => None,
        }
    }

    #[test]
    fn select_parses_and_validates() {
        let s =
            select("id=N12&name=Caf%C3%A9+Nero&lat=51.5&lon=-2.6&addr=1+Road%2C+Town&x=10.5&y=20")
                .unwrap();
        assert_eq!(s.place.id, OsmId::parse("N12").unwrap());
        assert_eq!(s.place.name, "Café Nero");
        assert_eq!((s.place.lat, s.place.lon), (51.5, -2.6));
        assert_eq!(s.place.address, "1 Road, Town");
        assert_eq!((s.x, s.y), (10.5, 20.0));
        // No address is fine.
        assert_eq!(
            select("id=W1&name=A&lat=1&lon=2&x=0&y=0")
                .unwrap()
                .place
                .address,
            ""
        );
        for bad in [
            "id=X1&name=A&lat=1&lon=2&x=0&y=0",
            "id=N&name=A&lat=1&lon=2&x=0&y=0",
            "id=N1&lat=1&lon=2&x=0&y=0",
            "id=N1&name=+&lat=1&lon=2&x=0&y=0",
            "id=N1&name=A&lat=NaN&lon=2&x=0&y=0",
            "id=N1&name=A&lat=1&lon=inf&x=0&y=0",
            "id=N1&name=A&lat=91&lon=2&x=0&y=0",
            "id=N1&name=A&lat=1&lon=2&x=NaN&y=0",
            "id=N1&name=A&lat=1&lon=2&x=0&y=-inf",
            "id=N1&name=A&lat=1&lon=2&x=0",
            "id=N1&name=A&lat=1&lon=2&x=0&y=0&z=1",
            "id=N1&id=N2&name=A&lat=1&lon=2&x=0&y=0",
        ] {
            assert_eq!(select(bad), None, "{bad}");
        }
        let long = "x".repeat(300);
        let s = select(&format!(
            "id=N1&name={long}&lat=1&lon=2&addr={long}&x=0&y=0"
        ))
        .unwrap();
        assert_eq!(s.place.name.chars().count(), 200);
        assert_eq!(s.place.address.chars().count(), 200);
    }

    #[test]
    fn act_and_place_parse() {
        let n1 = OsmId::parse("N1").unwrap();
        assert_eq!(
            parse("safnet://maps/act?do=web&id=N1"),
            Some(MapsReq::Act {
                what: ActKind::Web,
                id: n1
            })
        );
        assert_eq!(
            parse("safnet://maps/act?do=show&id=R7"),
            Some(MapsReq::Act {
                what: ActKind::Show,
                id: OsmId::parse("R7").unwrap()
            })
        );
        assert_eq!(parse("safnet://maps/act?do=rm&id=N1"), None);
        assert_eq!(parse("safnet://maps/act?do=copy"), None);
        assert_eq!(parse(&place_uri(&n1)), Some(MapsReq::Place(n1)));
        assert_eq!(place_uri(&n1), "safnet://place?id=N1");
        assert_eq!(parse("safnet://place?id=Q1"), None);
        assert_eq!(parse("safnet://place?id=N1&x=1"), None);
    }

    #[test]
    fn place_key_separates_private() {
        let n1 = OsmId::parse("N1").unwrap();
        assert_ne!(place_key(true, &n1), place_key(false, &n1));
        assert_eq!(place_key(true, &n1), place_key(true, &n1));
    }

    #[test]
    fn parses_assets() {
        assert_eq!(
            parse("safnet://maps/maplibre-gl.js"),
            Some(MapsReq::Asset("maplibre-gl.js"))
        );
        assert_eq!(
            parse("safnet://maps/maplibre-gl.css"),
            Some(MapsReq::Asset("maplibre-gl.css"))
        );
    }

    #[test]
    fn unknown_maps_path_is_none() {
        assert_eq!(parse("safnet://maps/../search"), None);
        assert_eq!(parse("safnet://maps/x.js"), None);
    }

    #[test]
    fn search_uri_is_not_maps() {
        assert_eq!(parse("safnet://search?q=a&tab=maps"), None);
    }

    #[test]
    fn assets_have_types() {
        assert_eq!(asset("maplibre-gl.js").unwrap().1, "text/javascript");
        assert_eq!(asset("maplibre-gl.css").unwrap().1, "text/css");
        assert!(asset("x.js").is_none());
    }

    fn style() -> serde_json::Value {
        let (bytes, _) = asset("style.json").expect("style.json asset");
        serde_json::from_slice(bytes).expect("style parses")
    }

    fn layer(id: &str) -> serde_json::Value {
        style()["layers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|l| l["id"] == id)
            .unwrap_or_else(|| panic!("no layer {id}"))
            .clone()
    }

    #[test]
    fn style_is_valid() {
        let st = style();
        assert_eq!(st["version"], 8);
        let layers = st["layers"].as_array().unwrap();
        let mut ids = std::collections::HashSet::new();
        let known = [
            "water",
            "waterway",
            "landcover",
            "landuse",
            "park",
            "building",
            "transportation",
            "transportation_name",
            "place",
            "water_name",
            "boundary",
        ];
        for l in layers {
            assert!(ids.insert(l["id"].as_str().unwrap().to_string()), "dup id");
            if let Some(src) = l.get("source") {
                assert!(st["sources"].get(src.as_str().unwrap()).is_some());
                assert!(known.contains(&l["source-layer"].as_str().unwrap()));
            } else {
                assert_eq!(l["type"], "background");
            }
        }
        assert_eq!(st["sources"]["openmaptiles"]["type"], "vector");
        assert_eq!(
            st["sources"]["openmaptiles"]["url"],
            "safnet://maps/tiles.json"
        );
        assert!(st.get("sprite").is_none());
    }

    /// A grey: channels within 2 of each other (the palette's paper tones
    /// such as `#fafaf8` are off by 2).
    fn grey(s: &str) -> bool {
        let near = |c: [i32; 3]| c.iter().max().unwrap() - c.iter().min().unwrap() <= 2;
        if let Some(h) = s.strip_prefix('#') {
            let ch = |i: usize, w: usize| {
                let v = i32::from_str_radix(h.get(i..i + w)?, 16).ok()?;
                Some(if w == 1 { v * 17 } else { v })
            };
            return match h.len() {
                3 => {
                    matches!((ch(0, 1), ch(1, 1), ch(2, 1)), (Some(r), Some(g), Some(b)) if near([r, g, b]))
                }
                6 => {
                    matches!((ch(0, 2), ch(2, 2), ch(4, 2)), (Some(r), Some(g), Some(b)) if near([r, g, b]))
                }
                _ => false,
            };
        }
        let inner = s.split_once('(').map(|x| x.1).unwrap_or("");
        let n: Vec<i32> = inner
            .trim_end_matches(')')
            .split(',')
            .take(3)
            .filter_map(|x| x.trim().parse().ok())
            .collect();
        n.len() == 3 && near([n[0], n[1], n[2]])
    }

    fn colours(v: &serde_json::Value, out: &mut Vec<String>) {
        match v {
            serde_json::Value::String(s) => {
                let t = s.trim();
                if t.starts_with('#') || t.starts_with("rgb") {
                    out.push(t.to_string());
                }
            }
            serde_json::Value::Array(a) => a.iter().for_each(|x| colours(x, out)),
            serde_json::Value::Object(o) => o.values().for_each(|x| colours(x, out)),
            _ => {}
        }
    }

    #[test]
    fn style_has_no_colour() {
        let mut found = Vec::new();
        colours(&style(), &mut found);
        assert!(found.len() > 10);
        for c in found {
            assert!(grey(&c), "not a grey: {c}");
        }
    }

    #[test]
    fn style_uses_palette() {
        let st = style();
        assert_eq!(layer("background")["paint"]["background-color"], "#fafaf8");
        assert_eq!(layer("water")["paint"]["fill-color"], "#e3e3e1");
        assert_eq!(layer("park")["paint"]["fill-pattern"], "safnet-dots");
        assert_eq!(layer("building")["paint"]["fill-color"], "#ececea");
        assert_eq!(layer("building")["paint"]["fill-outline-color"], "#d6d6d4");
        let main = layer("road-main");
        assert_eq!(main["paint"]["line-color"], "#111111");
        let f = main["filter"].to_string();
        for c in ["motorway", "trunk", "primary"] {
            assert!(f.contains(c));
        }
        assert!(!f.contains("secondary"));
        let minor = layer("road-minor");
        assert_eq!(minor["paint"]["line-color"], "#bdbdbb");
        let f = minor["filter"].to_string();
        for c in ["secondary", "tertiary", "minor", "service"] {
            assert!(f.contains(c));
        }
        assert!(!f.contains("motorway"));
        assert!(st["layers"].as_array().unwrap().len() > 15);
    }

    #[test]
    fn style_fonts_are_bundled() {
        let mut n = 0;
        for l in style()["layers"].as_array().unwrap() {
            if let Some(fonts) = l["layout"].get("text-font") {
                for f in fonts.as_array().unwrap() {
                    assert!(glyphs::STACKS.contains(&f.as_str().unwrap()));
                }
                n += 1;
            }
        }
        assert!(n >= 4);
    }

    #[test]
    fn map_view_parse() {
        let v = MapView::parse("-2.59,51.45,13").unwrap();
        assert_eq!((v.lon, v.lat, v.zoom), (-2.59, 51.45, 13.0));
        assert_eq!(v.to_string(), "-2.590000,51.450000,13.00");
        for ok in ["180,85.06,22", "-180,-85.06,0", " 1 , 2 , 3 "] {
            assert!(MapView::parse(ok).is_some(), "{ok}");
        }
        for bad in [
            "NaN",
            "NaN,1,1",
            "1,NaN,1",
            "inf,1,1",
            "1,2",
            "1,2,3,4",
            "180.1,0,1",
            "0,85.07,1",
            "0,-85.07,1",
            "0,0,22.1",
            "0,0,-1",
            "",
            "a,b,c",
        ] {
            assert_eq!(MapView::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn view_endpoint_parses() {
        assert_eq!(
            parse("safnet://maps/view?at=-2.59,51.45,13"),
            Some(MapsReq::View(MapView {
                lon: -2.59,
                lat: 51.45,
                zoom: 13.0
            }))
        );
        assert_eq!(
            parse("safnet://maps/view?at=-2.59%2C51.45%2C13"),
            Some(MapsReq::View(MapView {
                lon: -2.59,
                lat: 51.45,
                zoom: 13.0
            }))
        );
        for bad in ["view", "view?at=1,2", "view?at=1,2,3&x=1", "view?x=1,2,3"] {
            assert_eq!(parse(&format!("safnet://maps/{bad}")), None, "{bad}");
        }
        assert_eq!(
            parse("safnet://maps/maps.js"),
            Some(MapsReq::Asset("maps.js"))
        );
        assert_eq!(asset("maps.css").unwrap().1, "text/css");
    }

    #[test]
    fn style_is_served_and_parsed() {
        assert_eq!(
            parse("safnet://maps/style.json"),
            Some(MapsReq::Asset("style.json"))
        );
        assert_eq!(asset("style.json").unwrap().1, "application/json");
    }
}
