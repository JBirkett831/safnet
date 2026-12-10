//! Place details from OpenStreetMap (Nominatim lookup).

use super::places::{OsmId, join_address};
use anyhow::{Context, Result};
use serde_json::Value;
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Details {
    pub name: String,
    pub kind: Option<String>,
    pub address: Option<String>,
    pub hours: Option<String>,
    pub phone: Option<String>,
    pub website: Option<String>,
}

pub fn lookup_url(id: &OsmId) -> String {
    format!(
        "https://nominatim.openstreetmap.org/lookup?osm_ids={id}&format=jsonv2&addressdetails=1&extratags=1"
    )
}

fn text(v: &Value, key: &str) -> Option<String> {
    let s = v.get(key)?.as_str()?.trim();
    (!s.is_empty()).then(|| s.to_string())
}

/// `fast_food` -> `Fast food`.
fn humanise(s: &str) -> String {
    let s = s.replace('_', " ");
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => s,
    }
}

/// Only web addresses: `http(s)://...` as is, a bare host gets `https://`,
/// any other scheme is dropped.
fn web_url(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.is_empty() || s.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let lower = s.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return (!s.split_once("://")?.1.is_empty()).then(|| s.to_string());
    }
    if s.contains("://") || s.starts_with("//") {
        return None;
    }
    // "javascript:alert(1)", "mailto:x" are schemes; "example.com:8080" is a port.
    if let Some((_, rest)) = s.split_once(':')
        && !rest.starts_with(|c: char| c.is_ascii_digit())
    {
        return None;
    }
    Some(format!("https://{s}"))
}

pub fn parse(json: &str) -> Result<Details> {
    let v: Value = serde_json::from_str(json).context("lookup reply is not JSON")?;
    let r = v
        .as_array()
        .and_then(|a| a.first())
        .context("lookup found nothing")?;
    let name = text(r, "name").context("lookup result has no name")?;
    let kind = text(r, "type").map(|t| humanise(&t));
    let address = r.get("address").filter(|a| a.is_object()).and_then(|a| {
        let locality = ["city", "town", "village", "hamlet", "suburb"]
            .iter()
            .find_map(|k| text(a, k));
        let joined = join_address(
            text(a, "house_number").as_deref(),
            text(a, "road").as_deref(),
            locality.as_deref(),
            text(a, "postcode").as_deref(),
            text(a, "country").as_deref(),
        );
        (!joined.is_empty()).then_some(joined)
    });
    let extra = r.get("extratags").filter(|e| e.is_object());
    let tag = |keys: &[&str]| extra.and_then(|e| keys.iter().find_map(|k| text(e, k)));
    Ok(Details {
        name,
        kind,
        address,
        hours: tag(&["opening_hours"]),
        phone: tag(&["phone", "contact:phone"]),
        website: tag(&["website", "contact:website"]).and_then(|w| web_url(&w)),
    })
}

/// Keeps successive lookups at least a second apart (Nominatim policy).
#[derive(Default)]
pub struct Spacer(Mutex<Option<Instant>>);

const GAP: Duration = Duration::from_secs(1);

impl Spacer {
    pub fn wait(&self) {
        self.wait_with(Instant::now, std::thread::sleep);
    }

    fn wait_with(&self, now: impl Fn() -> Instant, sleep: impl Fn(Duration)) {
        let mut last = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(t) = *last {
            let since = now().saturating_duration_since(t);
            if since < GAP {
                sleep(GAP - since);
            }
        }
        *last = Some(now());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    const LOOKUP: &str = include_str!("../../tests/fixtures/nominatim-lookup.json");

    #[test]
    fn parse_lookup_fixture() {
        let d = parse(LOOKUP).unwrap();
        assert_eq!(d.name, "Trading Post Coffee Roasters");
        assert_eq!(d.kind.as_deref(), Some("Cafe"));
        assert_eq!(
            d.address.as_deref(),
            Some("36 Ship Street, Brighton, BN1 1AB, United Kingdom")
        );
        assert!(
            d.hours
                .as_deref()
                .unwrap()
                .starts_with("Mo-Su 07:30-19:00 open \"shop\"")
        );
        assert_eq!(d.phone.as_deref(), Some("+44 1273 911811"));
        assert!(
            d.website
                .as_deref()
                .unwrap()
                .starts_with("https://www.tradingpostcoffee")
        );
        assert_eq!(humanise("fast_food"), "Fast food");
    }

    #[test]
    fn lookup_url_is_exact() {
        let id = OsmId::parse("N13168815614").unwrap();
        assert_eq!(
            lookup_url(&id),
            "https://nominatim.openstreetmap.org/lookup?osm_ids=N13168815614&format=jsonv2&addressdetails=1&extratags=1"
        );
    }

    #[test]
    fn contact_tags_and_locality_fallback() {
        let j = r#"[{"name":"X","type":"pub","address":{"village":"Ditchling","country":"UK"},
            "extratags":{"contact:phone":"1","contact:website":"example.com"}}]"#;
        let d = parse(j).unwrap();
        assert_eq!(d.address.as_deref(), Some("Ditchling, UK"));
        assert_eq!(d.phone.as_deref(), Some("1"));
        assert_eq!(d.website.as_deref(), Some("https://example.com"));
    }

    #[test]
    fn website_must_be_web() {
        assert_eq!(web_url("javascript:alert(1)"), None);
        assert_eq!(web_url("ftp://x"), None);
        assert_eq!(web_url("mailto:a@b.c"), None);
        assert_eq!(web_url("example.com"), Some("https://example.com".into()));
        assert_eq!(
            web_url("example.com:8080/a"),
            Some("https://example.com:8080/a".into())
        );
        assert_eq!(web_url("http://a.b"), Some("http://a.b".into()));
        assert_eq!(web_url("https://"), None);
        let j = r#"[{"name":"X","extratags":{"website":"javascript:alert(1)"}}]"#;
        assert_eq!(parse(j).unwrap().website, None);
    }

    #[test]
    fn empty_or_nameless_is_an_error() {
        assert!(parse("[]").is_err());
        assert!(parse(r#"[{"type":"cafe"}]"#).is_err());
        assert!(parse("nope").is_err());
    }

    #[test]
    fn lookups_are_spaced() {
        let base = Instant::now();
        let offset = Cell::new(Duration::ZERO);
        let slept = Cell::new(Duration::ZERO);
        let now = || base + offset.get();
        let sleep = |d: Duration| {
            slept.set(slept.get() + d);
            offset.set(offset.get() + d);
        };
        let s = Spacer::default();
        s.wait_with(now, sleep);
        assert_eq!(
            slept.get(),
            Duration::ZERO,
            "first lookup goes straight out"
        );
        let first = offset.get();
        offset.set(first + Duration::from_millis(300));
        s.wait_with(now, sleep);
        assert_eq!(slept.get(), Duration::from_millis(700));
        assert!(offset.get() - first >= GAP);
    }
}
