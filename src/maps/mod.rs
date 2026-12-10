//! SafNet Maps: the `safnet://maps/` pages and the vendored MapLibre.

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
    Spike,
    SpikeJs,
    SpikeGeojson,
}

/// What a `safnet://maps/…` URI asks for; `None` for anything else.
pub fn parse(uri: &str) -> Option<MapsReq> {
    let path = uri.strip_prefix("safnet://maps/")?;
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

#[cfg(test)]
mod tests {
    use super::*;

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
