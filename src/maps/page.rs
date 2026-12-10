//! The Maps tab of safnet://search: the Paper map, place drops and the list.

use super::MapView;
use super::places::Place;
use crate::newtab::escape;
use crate::search_page::{SearchReq, tabs, title};
use serde_json::{Value, json};

/// The map data's credit, shown as plain text.
const CREDIT: &str = "OpenFreeMap © OpenMapTiles Data from OpenStreetMap";

/// The drop shading the page's place drops fill with (mockup `dropBody`).
const DEFS: &str = "<svg class=\"defs\" width=\"0\" height=\"0\" aria-hidden=\"true\"><defs>\
<radialGradient id=\"dropBody\" cx=\"38%\" cy=\"32%\" r=\"75%\">\
<stop offset=\"0\" stop-color=\"#ffffff\" stop-opacity=\".95\"/>\
<stop offset=\".55\" stop-color=\"#eeeeee\" stop-opacity=\".75\"/>\
<stop offset=\".85\" stop-color=\"#9a9a9a\" stop-opacity=\".85\"/>\
<stop offset=\"1\" stop-color=\"#222222\" stop-opacity=\".95\"/>\
</radialGradient></defs></svg>";

/// The save button and the saved-regions panel (normal pages only).
const SAVE: &str = "<div class=\"save\"><button type=\"button\" id=\"save\">Save this region</button>\
<div id=\"confirm\" hidden><span id=\"confirm-text\"></span>\
<button type=\"button\" id=\"confirm-yes\">Save</button>\
<button type=\"button\" id=\"confirm-no\">Cancel</button></div>\
<section id=\"saved\" hidden><h2>Saved regions</h2><ul id=\"regions\"></ul></section></div>\n";

/// JSON that is safe inside `<script type="application/json">`: it can't
/// close the element, and stays valid JavaScript.
pub fn script_json(v: &Value) -> String {
    let mut out = String::new();
    for c in v.to_string().chars() {
        match c {
            '<' => out.push_str("\\u003c"),
            '>' => out.push_str("\\u003e"),
            '&' => out.push_str("\\u0026"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            c => out.push(c),
        }
    }
    out
}

fn view_json(v: MapView) -> Value {
    json!({"lon": v.lon, "lat": v.lat, "zoom": v.zoom})
}

/// Where the map starts: the address's view, else the places, else the last
/// view, else the whole world.
fn start_view(req: &SearchReq, places: &[Place], last: Option<MapView>) -> Value {
    if let Some(at) = req.at {
        return view_json(at);
    }
    if let Some(first) = places.first() {
        let mut b = [first.lon, first.lat, first.lon, first.lat];
        for p in places {
            b = [
                b[0].min(p.lon),
                b[1].min(p.lat),
                b[2].max(p.lon),
                b[3].max(p.lat),
            ];
        }
        return json!({ "fit": b });
    }
    last.map_or_else(|| json!({"lon": 0.0, "lat": 20.0, "zoom": 1.5}), view_json)
}

fn list(places: &[Place]) -> String {
    let mut out = String::from("<ol id=\"places\">\n");
    for p in places {
        let addr = if p.address.is_empty() {
            String::new()
        } else {
            format!("<span>{}</span>", escape(&p.address))
        };
        out.push_str(&format!(
            "<li><button data-id=\"{}\"><b>{}</b>{addr}</button></li>\n",
            p.id,
            escape(&p.name)
        ));
    }
    out.push_str("</ol>\n");
    out
}

/// The Maps tab. `places` is None for an empty query; `private` pages save
/// nothing (no last view, no regions).
pub fn html(
    req: &SearchReq,
    places: Option<&anyhow::Result<Vec<Place>>>,
    private: bool,
    last: Option<MapView>,
) -> String {
    let found: &[Place] = match places {
        Some(Ok(p)) => p,
        _ => &[],
    };
    let side = match places {
        None => String::new(),
        Some(Err(_)) => "<p class=\"note\">SafNet search isn't answering right now.</p>\n".into(),
        Some(Ok(p)) if p.is_empty() => format!(
            "<p class=\"note\">Nothing found for {}.</p>\n",
            escape(&req.q)
        ),
        Some(Ok(p)) => list(p),
    };
    let side = if side.is_empty() {
        side
    } else {
        format!("<aside>\n{side}</aside>\n")
    };
    let rows: Vec<Value> = found
        .iter()
        .map(|p| {
            json!({"id": p.id.to_string(), "name": p.name, "lon": p.lon, "lat": p.lat, "address": p.address})
        })
        .collect();
    format!(
        "<!DOCTYPE html>\n<html><head><meta charset=\"utf-8\">\n\
         <meta http-equiv=\"Content-Security-Policy\" content=\"{csp}\">\n\
         <meta name=\"referrer\" content=\"no-referrer\">\n\
         <title>{title}</title>\n\
         <link rel=\"stylesheet\" href=\"safnet://maps/maplibre-gl.css\">\n\
         <link rel=\"stylesheet\" href=\"safnet://maps/maps.css\">\n\
         </head>\n<body{private}>\n<header>\n\
         <form action=\"safnet://search\"><input type=\"search\" name=\"q\" value=\"{q}\" \
         placeholder=\"Search places\"><input type=\"hidden\" name=\"tab\" value=\"maps\"></form>\n\
         <nav>\n{tabs}</nav>\n<p class=\"credit\">{CREDIT}</p>\n</header>\n\
         <div class=\"stage\"><div id=\"map\"></div>\n{side}{save}</div>\n{DEFS}\n\
         <script type=\"application/json\" id=\"safnet-view\">{view}</script>\n\
         <script type=\"application/json\" id=\"safnet-places\">{rows}</script>\n\
         <script src=\"safnet://maps/maplibre-gl.js\"></script>\n\
         <script src=\"safnet://maps/maps.js\"></script>\n\
         </body></html>\n",
        csp = super::CSP,
        title = title(&req.q),
        private = if private { " data-private=\"1\"" } else { "" },
        save = if private { "" } else { SAVE },
        q = escape(&req.q),
        tabs = tabs(req),
        view = script_json(&start_view(req, found, last)),
        rows = script_json(&Value::Array(rows)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::maps::places::OsmId;
    use crate::search::Tab;
    use std::collections::HashSet;

    fn req(q: &str) -> SearchReq {
        SearchReq {
            q: q.into(),
            tab: Tab::Maps,
            page: 1,
            at: None,
        }
    }

    fn place(id: u64, name: &str, lon: f64, lat: f64) -> Place {
        Place {
            id: OsmId { kind: 'N', id },
            name: name.into(),
            lat,
            lon,
            address: format!("{id} High St, Bristol"),
        }
    }

    fn page(r: &SearchReq, places: Vec<Place>) -> String {
        html(r, Some(&Ok(places)), false, None)
    }

    /// The JSON in `<script type="application/json" id="{id}">`.
    fn block(out: &str, id: &str) -> Value {
        let open = format!("<script type=\"application/json\" id=\"{id}\">");
        let start = out.find(&open).unwrap_or_else(|| panic!("no {id}")) + open.len();
        let end = start + out[start..].find("</script>").unwrap();
        serde_json::from_str(&out[start..end]).unwrap()
    }

    #[test]
    fn maps_tab_has_map_and_list() {
        let out = page(
            &req("cafe"),
            vec![
                place(1, "Corner Café", -2.6, 51.45),
                place(2, "Bean & Leaf", -2.58, 51.46),
            ],
        );
        assert!(out.contains("<div id=\"map\">"));
        assert!(out.contains("<ol id=\"places\">"));
        assert_eq!(out.matches("<button data-id=").count(), 2);
        assert!(out.contains(
            "<button data-id=\"N1\"><b>Corner Café</b><span>1 High St, Bristol</span></button>"
        ));
        assert!(out.contains("<b>Bean &amp; Leaf</b>"));
        assert!(out.contains("<script src=\"safnet://maps/maplibre-gl.js\"></script>"));
        assert!(out.contains("<script src=\"safnet://maps/maps.js\"></script>"));
        assert!(out.contains(&format!(
            "<meta http-equiv=\"Content-Security-Policy\" content=\"{}\">",
            super::super::CSP
        )));
        assert!(out.contains("placeholder=\"Search places\""));
        assert!(out.contains(
            "<p class=\"credit\">OpenFreeMap © OpenMapTiles Data from OpenStreetMap</p>"
        ));
        assert!(out.contains("<input type=\"hidden\" name=\"tab\" value=\"maps\">"));
        assert!(out.contains("<a href=\"safnet://search?q=cafe\">Pages</a>"));
        assert_eq!(out.matches("aria-current=\"page\"").count(), 1);
        let places = block(&out, "safnet-places");
        assert_eq!(places[0]["id"], "N1");
        assert_eq!(places[1]["lon"], -2.58);
        // Every script comes from safnet:, none is inline.
        for (i, _) in out.match_indices("<script") {
            let tag = &out[i..i + out[i..].find('>').unwrap()];
            assert!(
                tag.contains("src=\"safnet://maps/") || tag.contains("type=\"application/json\""),
                "{tag}"
            );
        }
    }

    #[test]
    fn other_tabs_keep_their_csp() {
        let r = SearchReq {
            tab: Tab::Pages,
            ..req("cafe")
        };
        let out = crate::search_page::html(&r, Some(&Ok(vec![])), &HashSet::new());
        assert!(out.contains(
            "content=\"default-src 'none'; style-src 'unsafe-inline'; img-src safnet:\""
        ));
        assert!(!out.contains("<script"));
    }

    #[test]
    fn places_json_cannot_close_script() {
        let evil = "</script><script>alert(1)</script>\u{2028}&";
        let out = page(&req("x"), vec![place(1, evil, 0.0, 0.0)]);
        assert!(!out.contains("</script><script>alert"));
        let open = "id=\"safnet-places\">";
        let raw = &out[out.find(open).unwrap()..];
        assert!(!raw[..raw.find("</script>").unwrap()].contains('\u{2028}'));
        assert_eq!(block(&out, "safnet-places")[0]["name"], evil);
        let j = script_json(&json!({"a": "<>&\u{2028}\u{2029}"}));
        let esc: String = ["003c", "003e", "0026", "2028", "2029"]
            .iter()
            .map(|h| format!("{}u{h}", '\\'))
            .collect();
        assert_eq!(j, format!("{{\"a\":\"{esc}\"}}"));
    }

    #[test]
    fn start_view() {
        let at = MapView {
            lon: 1.0,
            lat: 2.0,
            zoom: 3.0,
        };
        let last = MapView {
            lon: 4.0,
            lat: 5.0,
            zoom: 6.0,
        };
        let two = || vec![place(1, "a", -2.6, 51.47), place(2, "b", -2.58, 51.45)];
        let view = |r: &SearchReq, p: Option<Vec<Place>>, last| {
            let p = p.map(Ok);
            block(&html(r, p.as_ref(), false, last), "safnet-view")
        };
        let with_at = SearchReq {
            at: Some(at),
            ..req("a")
        };
        assert_eq!(
            view(&with_at, Some(two()), Some(last)),
            json!({"lon": 1.0, "lat": 2.0, "zoom": 3.0})
        );
        assert_eq!(
            view(&req("a"), Some(two()), Some(last)),
            json!({"fit": [-2.6, 51.45, -2.58, 51.47]})
        );
        assert_eq!(
            view(&req("a"), Some(vec![]), Some(last)),
            json!({"lon": 4.0, "lat": 5.0, "zoom": 6.0})
        );
        assert_eq!(
            view(&req(""), None, Some(last)),
            json!({"lon": 4.0, "lat": 5.0, "zoom": 6.0})
        );
        assert_eq!(
            view(&req(""), None, None),
            json!({"lon": 0.0, "lat": 20.0, "zoom": 1.5})
        );
    }

    #[test]
    fn nothing_found_and_error_notes() {
        let out = page(&req("<zz>"), vec![]);
        assert!(out.contains("Nothing found for &lt;zz&gt;."));
        assert!(out.contains("<div id=\"map\">"));
        let err = Err(anyhow::anyhow!("down"));
        let out = html(&req("a"), Some(&err), false, None);
        assert!(out.contains("SafNet search isn't answering right now."));
        assert!(!out.contains("Nothing found"));
        let out = html(&req(""), None, false, None);
        assert!(!out.contains("Nothing found") && !out.contains("answering"));
        assert!(out.contains("<div id=\"map\">"));
        assert!(!out.contains("Coming soon."));
    }

    #[test]
    fn page_has_save_button_unless_private() {
        let normal = html(&req("a"), None, false, None);
        assert!(normal.contains("Save this region"));
        assert!(normal.contains("Saved regions"));
        let private = html(&req("a"), None, true, None);
        assert!(!private.contains("Save this region"));
        assert!(!private.contains("Saved regions"));
    }

    #[test]
    fn private_page_saves_nothing() {
        let private = html(&req("a"), None, true, None);
        assert!(private.contains("<body data-private=\"1\">"));
        let normal = html(&req("a"), None, false, None);
        assert!(normal.contains("<body>"));
        assert!(!normal.contains("data-private"));
        let js = include_str!("../../data/maps/maps.js");
        assert!(js.contains("dataset.private"));
    }

    #[test]
    fn maps_js_never_uses_inner_html() {
        let js = include_str!("../../data/maps/maps.js");
        assert!(js.contains("safnetMaps"));
        for bad in ["innerHTML", "outerHTML", "insertAdjacentHTML", "eval("] {
            assert!(!js.contains(bad), "{bad}");
        }
    }
}
