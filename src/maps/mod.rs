//! SafNet Maps: the `safnet://maps/` pages and the vendored MapLibre.

pub mod glyphs;
pub mod net;
pub mod tiles;

use percent_encoding::percent_decode_str;

const MAPLIBRE_JS: &[u8] = include_bytes!("../../data/maps/maplibre-gl.js");
const MAPLIBRE_CSS: &[u8] = include_bytes!("../../data/maps/maplibre-gl.css");

/// The Maps page policy: scripts and data only from `safnet:`, MapLibre's
/// worker from a blob.
pub const CSP: &str = "default-src 'none'; style-src 'unsafe-inline' safnet:; script-src safnet:; worker-src blob:; child-src blob:; img-src safnet: data: blob:; connect-src safnet:";

/// The WebGL check page (debug builds only).
pub const SPIKE_HTML: &str = include_str!("spike.html");
pub const SPIKE_JS: &str = include_str!("spike.js");
pub const SPIKE_GEOJSON: &str = r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Polygon","coordinates":[[[-0.2,51.45],[0.0,51.45],[0.0,51.55],[-0.2,51.55],[-0.2,51.45]]]}}]}"#;

#[derive(Debug, PartialEq, Eq)]
pub enum MapsReq {
    Asset(&'static str),
    TileJson,
    Tile(TileReq),
    Glyphs { stack: String, range: String },
    Spike,
    SpikeJs,
    SpikeGeojson,
}

/// A map tile number: zoom 0 to 14, x and y inside that zoom's grid.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub struct TileReq {
    pub z: u8,
    pub x: u32,
    pub y: u32,
}

const MAX_ZOOM: u8 = 14;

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

/// What a `safnet://maps/…` URI asks for; `None` for anything else.
pub fn parse(uri: &str) -> Option<MapsReq> {
    let path = uri.strip_prefix("safnet://maps/")?;
    if path == "tiles.json" {
        return Some(MapsReq::TileJson);
    }
    if let Some(t) = path.strip_prefix("tiles/") {
        return tile_req(t).map(MapsReq::Tile);
    }
    if let Some(g) = path.strip_prefix("glyphs/") {
        return glyph_req(g);
    }
    if let Some(name) = ["maplibre-gl.js", "maplibre-gl.css"]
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
}
