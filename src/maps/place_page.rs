//! The place drop page: one centred column, CSS only.

use super::details::Details;
use super::places::Place;
use crate::newtab::escape;

/// The view is the biggest square inside the drop: the column fills it and
/// scrolls when the text is long, so nothing is cut off.
pub const CSP: &str = "default-src 'none'; style-src 'unsafe-inline'";

const CSS: &str = "html,body{margin:0;height:100%}\
body{box-sizing:border-box;padding:6px;background:#fafaf8;color:#111;font:14px system-ui,sans-serif;display:flex;align-items:center;justify-content:center;text-align:center}\
main{width:100%;max-width:320px;max-height:100%;overflow-y:auto;display:flex;flex-direction:column;align-items:center;gap:6px}\
main>*{flex-shrink:0}\
h1{font-size:17px;font-weight:600;margin:0;overflow-wrap:anywhere}\
.kind{font-size:12px;color:#777}\
p{margin:0;overflow-wrap:anywhere}\
.row{font-size:13px}\
.acts{display:flex;flex-wrap:wrap;justify-content:center;gap:6px;margin-top:8px}\
a{color:#111;text-decoration:none;border:1px solid #111;border-radius:999px;padding:5px 12px;font-size:13px}\
a:hover{background:#111;color:#fafaf8}";

fn act(what: &str, id: &str, label: &str) -> String {
    format!(
        "<a href=\"safnet://maps/act?do={what}&amp;id={}\">{label}</a>",
        escape(id)
    )
}

pub fn html(seed: &Place, details: Option<&Details>) -> String {
    let name = details
        .map(|d| d.name.as_str())
        .filter(|n| !n.is_empty())
        .unwrap_or(&seed.name);
    let address = details
        .and_then(|d| d.address.as_deref())
        .or(Some(seed.address.as_str()))
        .filter(|a| !a.is_empty());
    let kind = details.and_then(|d| d.kind.as_deref());
    let hours = details.and_then(|d| d.hours.as_deref());
    let phone = details.and_then(|d| d.phone.as_deref());
    let website = details.and_then(|d| d.website.as_deref());
    let id = seed.id.to_string();

    let mut body = format!("<h1>{}</h1>", escape(name));
    let mut row = |class: &str, v: Option<&str>| {
        if let Some(v) = v {
            body.push_str(&format!("<p class=\"{class}\">{}</p>", escape(v)));
        }
    };
    row("kind", kind);
    row("row", address);
    row("row", hours);
    row("row", phone);
    row("row", website);
    body.push_str("<div class=\"acts\">");
    if website.is_some() {
        body.push_str(&act("web", &id, "Open website"));
    }
    if address.is_some() {
        body.push_str(&act("copy", &id, "Copy address"));
    }
    body.push_str(&act("show", &id, "Show on map"));
    body.push_str("</div>");

    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\">\
<meta http-equiv=\"Content-Security-Policy\" content=\"{CSP}\">\
<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
<title>{}</title><style>{CSS}</style></head><body><main>{body}</main></body></html>",
        escape(name)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::maps::places::OsmId;

    fn seed() -> Place {
        Place {
            id: OsmId::parse("N1").unwrap(),
            name: "Seed Name".into(),
            lat: 1.0,
            lon: 2.0,
            address: "1 Road, Town".into(),
        }
    }

    fn full() -> Details {
        Details {
            name: "Full".into(),
            kind: Some("Cafe".into()),
            address: Some("2 Lane".into()),
            hours: Some("Mo 09:00-17:00".into()),
            phone: Some("123".into()),
            website: Some("https://example.com".into()),
        }
    }

    #[test]
    fn missing_fields_left_out() {
        let mut s = seed();
        s.address.clear();
        let d = Details {
            name: "Bare".into(),
            ..Default::default()
        };
        let h = html(&s, Some(&d));
        assert!(!h.contains("Open website"));
        assert!(!h.contains("Copy address"));
        assert!(!h.contains("class=\"row\""));
        assert!(h.contains("Show on map"));
    }

    #[test]
    fn place_page_escapes_everything() {
        let x = "<i>x</i>\"'&";
        let mut s = seed();
        s.name = x.into();
        s.address = x.into();
        let d = Details {
            name: x.into(),
            kind: Some(x.into()),
            address: Some(x.into()),
            hours: Some(x.into()),
            phone: Some(x.into()),
            website: Some(format!("https://e.com/{x}")),
        };
        for h in [html(&s, Some(&d)), html(&s, None)] {
            assert!(!h.contains("<i>"), "{h}");
            assert!(h.contains("&lt;i&gt;x&lt;/i&gt;&quot;&#39;&amp;"));
        }
    }

    #[test]
    fn place_page_actions() {
        let h = html(&seed(), Some(&full()));
        for (what, label) in [
            ("web", "Open website"),
            ("copy", "Copy address"),
            ("show", "Show on map"),
        ] {
            assert!(
                h.contains(&format!(
                    "<a href=\"safnet://maps/act?do={what}&amp;id=N1\">{label}</a>"
                )),
                "{h}"
            );
        }
        assert!(h.contains("<title>Full</title>"));
        assert!(h.contains("content=\"default-src 'none'; style-src 'unsafe-inline'\""));
        assert!(!h.contains("<script"));
        assert!(!html(&seed(), None).contains("Open website"));
    }

    #[test]
    fn long_text_scrolls_instead_of_clipping() {
        assert!(CSS.contains("main{width:100%;max-width:320px;max-height:100%;overflow-y:auto;"));
        assert!(CSS.contains("main>*{flex-shrink:0}"));
    }

    #[test]
    fn details_failure_still_renders_seed() {
        let h = html(&seed(), None);
        assert!(h.contains("<h1>Seed Name</h1>"));
        assert!(h.contains("1 Road, Town"));
        assert!(h.contains("Copy address"));
    }
}
