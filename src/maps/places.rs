//! Place search results from the local SafNet search (`categories=map`).

use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::collections::HashSet;
use std::fmt;

/// An OpenStreetMap object: `N123`, `W1`, `R99`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct OsmId {
    pub kind: char,
    pub id: u64,
}

impl fmt::Display for OsmId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}", self.kind, self.id)
    }
}

impl OsmId {
    pub fn parse(s: &str) -> Option<OsmId> {
        let rest = s.strip_prefix(['N', 'W', 'R'])?;
        let kind = s.chars().next()?;
        digits(rest).map(|id| OsmId { kind, id })
    }

    fn from_kind(kind: &str, id: u64) -> Option<OsmId> {
        let kind = match kind {
            "node" => 'N',
            "way" => 'W',
            "relation" => 'R',
            _ => return None,
        };
        Some(OsmId { kind, id })
    }
}

fn digits(s: &str) -> Option<u64> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

#[derive(Debug, Clone, PartialEq)]
pub struct Place {
    pub id: OsmId,
    pub name: String,
    pub lat: f64,
    pub lon: f64,
    pub address: String,
}

/// The id from `osm: {type, id}`, else from an
/// `https://[www.]openstreetmap.org/<node|way|relation>/<digits>` url.
fn osm_id(r: &Value) -> Option<OsmId> {
    if let Some(osm) = r.get("osm").filter(|o| o.is_object()) {
        return OsmId::from_kind(osm.get("type")?.as_str()?, osm.get("id")?.as_u64()?);
    }
    let path = r.get("url")?.as_str()?;
    let path = path
        .strip_prefix("https://openstreetmap.org/")
        .or_else(|| path.strip_prefix("https://www.openstreetmap.org/"))?;
    let (kind, id) = path.split_once('/')?;
    OsmId::from_kind(kind, digits(id)?)
}

/// A coordinate sent as a number or a numeric string.
fn coord(v: &Value, key: &str, limit: f64) -> Option<f64> {
    let v = v.get(key)?;
    let n = match v {
        Value::Number(n) => n.as_f64()?,
        Value::String(s) => s.trim().parse().ok()?,
        _ => return None,
    };
    (n.is_finite() && n.abs() <= limit).then_some(n)
}

fn address(r: &Value) -> String {
    let Some(a) = r.get("address").filter(|a| a.is_object()) else {
        return String::new();
    };
    let part = |k: &str| {
        a.get(k)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };
    join_address(
        part("house_number"),
        part("road"),
        part("locality"),
        part("postcode"),
        part("country"),
    )
}

/// "<house_number> <road>, <locality>, <postcode>, <country>", leaving out
/// missing parts and their commas.
pub(crate) fn join_address(
    house: Option<&str>,
    road: Option<&str>,
    locality: Option<&str>,
    postcode: Option<&str>,
    country: Option<&str>,
) -> String {
    let street = [house, road]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ");
    [
        Some(street.as_str()).filter(|s| !s.is_empty()),
        locality,
        postcode,
        country,
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(", ")
}

pub fn parse(json: &str) -> Result<Vec<Place>> {
    let v: Value = serde_json::from_str(json).context("search reply is not JSON")?;
    let results = v
        .get("results")
        .and_then(Value::as_array)
        .context("no results array")?;
    let down = v
        .get("unresponsive_engines")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty());
    if results.is_empty() && down {
        bail!("no search engine answered");
    }
    let mut seen = HashSet::new();
    Ok(results
        .iter()
        .filter_map(|r| {
            let id = osm_id(r)?;
            let lat = coord(r, "latitude", 90.0)?;
            let lon = coord(r, "longitude", 180.0)?;
            let title = r
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim();
            let mut name = title.to_string();
            let mut address = address(r);
            // The openstreetmap engine sends the whole display name as the
            // title and no address parts.
            if address.is_empty()
                && let Some((first, rest)) = title.split_once(", ")
            {
                name = first.trim().to_string();
                address = rest.trim().to_string();
            }
            if name.is_empty() {
                return None;
            }
            seen.insert(id).then_some(Place {
                id,
                name,
                lat,
                lon,
                address,
            })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAP: &str = include_str!("../../tests/fixtures/search-map.json");
    const DOWN: &str = include_str!("../../tests/fixtures/search-unresponsive.json");

    fn fixture() -> Value {
        serde_json::from_str(MAP).unwrap()
    }

    #[test]
    fn parse_map_fixture() {
        let places = parse(MAP).unwrap();
        let v = fixture();
        let r = &v["results"][0];
        assert!(r.get("osm").is_none(), "first result comes from the url");
        let p = &places[0];
        let path = r["url"].as_str().unwrap().rsplit('/').next().unwrap();
        assert_eq!(p.id, OsmId::parse(&format!("N{path}")).unwrap());
        assert_eq!(p.name, "Weather");
        assert_eq!(
            p.lat,
            r["latitude"].as_str().unwrap().parse::<f64>().unwrap()
        );
        assert_eq!(
            p.lon,
            r["longitude"].as_str().unwrap().parse::<f64>().unwrap()
        );
        assert_eq!(
            p.address,
            "De la Conquista, San Antonio, Asuncion, Asunción, Distrito Capital, Región Oriental, 001008, Paraguay"
        );
        // Second result: address parts, house_number null.
        assert_eq!(
            places[1].address,
            "Chemin des Moutardières, Saint-Jean-de-Monts, 85160, France"
        );
        // A photon result takes its id from `osm`.
        let o = &v["results"][4]["osm"];
        let want = OsmId::from_kind(o["type"].as_str().unwrap(), o["id"].as_u64().unwrap());
        let got = places.iter().find(|p| p.name == "Weather Machine").unwrap();
        assert_eq!(Some(got.id), want);
        assert_eq!(got.lat, 45.5190133);
        assert_eq!(
            got.address,
            "Southwest Morrison Street, Portland, 97204, United States"
        );
        assert_eq!(places.len(), 5);
    }

    #[test]
    fn address_joins_house_number_and_skips_missing() {
        let j = r#"{"results":[
          {"url":"https://openstreetmap.org/node/1","title":"A","latitude":1,"longitude":2,
           "address":{"house_number":"12","road":"Main St","locality":null,"postcode":"X1","country":"UK"}},
          {"url":"https://openstreetmap.org/node/2","title":"B","latitude":1,"longitude":2,"address":null},
          {"url":"https://openstreetmap.org/node/3","title":"C","latitude":1,"longitude":2}]}"#;
        let p = parse(j).unwrap();
        assert_eq!(p[0].address, "12 Main St, X1, UK");
        assert_eq!(p[1].address, "");
        assert_eq!(p[2].address, "");
    }

    #[test]
    fn drops_places_without_coords_or_osm_id() {
        let j = r#"{"results":[
          {"url":"https://openstreetmap.org/node/1","title":"ok","latitude":1,"longitude":2},
          {"url":"https://openstreetmap.org/node/2","title":"no lat","longitude":2},
          {"url":"https://openstreetmap.org/node/3","title":"no lon","latitude":1},
          {"url":"https://openstreetmap.org/node/4","title":"text lat","latitude":"x","longitude":2},
          {"url":"https://example.com/node/5","title":"wrong host","latitude":1,"longitude":2},
          {"url":"http://openstreetmap.org/node/6","title":"http","latitude":1,"longitude":2},
          {"url":"https://openstreetmap.org/node/7/history","title":"deep","latitude":1,"longitude":2},
          {"url":"https://openstreetmap.org/note/8","title":"kind","latitude":1,"longitude":2},
          {"title":"no url","latitude":1,"longitude":2},
          {"url":"https://openstreetmap.org/node/9","osm":{"type":"foo","id":9},"title":"bad osm","latitude":1,"longitude":2}]}"#;
        let p = parse(j).unwrap();
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].name, "ok");
    }

    #[test]
    fn drops_non_finite_or_out_of_range_coords() {
        let j = r#"{"results":[
          {"url":"https://openstreetmap.org/node/1","title":"t","latitude":90,"longitude":-180},
          {"url":"https://openstreetmap.org/node/2","title":"t","latitude":90.1,"longitude":0},
          {"url":"https://openstreetmap.org/node/3","title":"t","latitude":-90.1,"longitude":0},
          {"url":"https://openstreetmap.org/node/4","title":"t","latitude":0,"longitude":180.1},
          {"url":"https://openstreetmap.org/node/5","title":"t","latitude":"NaN","longitude":0},
          {"url":"https://openstreetmap.org/node/6","title":"t","latitude":"inf","longitude":0},
          {"url":"https://openstreetmap.org/node/7","title":"t","latitude":0,"longitude":-181}]}"#;
        let p = parse(j).unwrap();
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].id.to_string(), "N1");
    }

    #[test]
    fn drops_places_without_a_name() {
        let j = r#"{"results":[
          {"url":"https://openstreetmap.org/node/1","latitude":1,"longitude":2},
          {"url":"https://openstreetmap.org/node/2","title":"  ","latitude":1,"longitude":2},
          {"url":"https://openstreetmap.org/node/3","title":"Named","latitude":1,"longitude":2}]}"#;
        let p = parse(j).unwrap();
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].name, "Named");
    }

    #[test]
    fn dedups_by_osm_id() {
        let j = r#"{"results":[
          {"url":"https://openstreetmap.org/node/1","title":"first","latitude":1,"longitude":2,"engine":"openstreetmap"},
          {"url":"https://openstreetmap.org/node/1","osm":{"type":"node","id":1},"title":"second","latitude":1,"longitude":2,"engine":"photon"},
          {"url":"https://openstreetmap.org/way/1","title":"way","latitude":1,"longitude":2}]}"#;
        let p = parse(j).unwrap();
        assert_eq!(p.len(), 2);
        assert_eq!(p[0].name, "first");
        assert_eq!(p[1].id.to_string(), "W1");
    }

    #[test]
    fn osm_id_round_trips() {
        for s in ["N123", "W1", "R99"] {
            assert_eq!(OsmId::parse(s).unwrap().to_string(), s);
        }
        for s in ["X1", "N", "N-1", "N1x", "", "n1", "N+1", "N 1"] {
            assert_eq!(OsmId::parse(s), None, "{s}");
        }
    }

    #[test]
    fn all_engines_failing_is_error() {
        assert!(parse(DOWN).is_err());
        assert!(parse(r#"{"results":[]}"#).unwrap().is_empty());
        assert!(parse("{}").is_err());
    }
}
