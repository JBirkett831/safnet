//! The search results page (safnet://search): drop-styled, no scripts, and no
//! resources except thumbnails the browser itself serves.

use crate::blocking::blocked_target;
use crate::maps::MapView;
use crate::newtab::escape;
use crate::search::{Hit, Tab};
use crate::site::{host_of, site_of_input};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use std::collections::HashSet;

const CSS: &str = include_str!("../data/search.css");
const CSP: &str = "default-src 'none'; style-src 'unsafe-inline'; img-src safnet:";
const TABS: [(Tab, &str); 4] = [
    (Tab::Pages, "Pages"),
    (Tab::Images, "Images"),
    (Tab::Videos, "Videos"),
    (Tab::Maps, "Maps"),
];
const ENCODE: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');

#[derive(Clone, Debug, PartialEq)]
pub struct SearchReq {
    pub q: String,
    pub tab: Tab,
    pub page: u32,
    /// Where the Maps tab's map looks.
    pub at: Option<MapView>,
}

fn enc(s: &str) -> String {
    utf8_percent_encode(s, ENCODE).to_string()
}

fn dec(s: &str) -> String {
    percent_decode_str(&s.replace('+', " "))
        .decode_utf8_lossy()
        .into_owned()
}

/// Parses `safnet://search?q=…&tab=…&p=…`; anything else is None.
pub fn parse_uri(uri: &str) -> Option<SearchReq> {
    let rest = uri.strip_prefix("safnet://search")?;
    let query = match rest.chars().next() {
        None | Some('/') => "",
        Some('?') => &rest[1..],
        _ => return None,
    };
    let query = query.split('#').next().unwrap_or("");
    let mut req = SearchReq {
        q: String::new(),
        tab: Tab::Pages,
        page: 1,
        at: None,
    };
    for pair in query.split('&') {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        match k {
            "q" => req.q = dec(v),
            "tab" => req.tab = Tab::from_param(&dec(v)),
            "p" => {
                req.page = dec(v)
                    .trim()
                    .parse::<u32>()
                    .ok()
                    .filter(|p| *p >= 1)
                    .unwrap_or(1)
            }
            "at" => req.at = MapView::parse(&dec(v)),
            _ => {}
        }
    }
    Some(req)
}

/// The inverse of [`parse_uri`]; leaves out `tab=pages` and `p=1`.
pub fn uri(q: &str, tab: Tab, page: u32) -> String {
    let mut out = format!("safnet://search?q={}", enc(q));
    if tab != Tab::Pages {
        out.push_str("&tab=");
        out.push_str(tab.param());
    }
    if page > 1 {
        out.push_str(&format!("&p={page}"));
    }
    out
}

/// The Maps tab looking at `at`.
pub fn uri_at(q: &str, at: MapView) -> String {
    format!("{}&at={at}", uri(q, Tab::Maps, 1))
}

/// The query of a search address, for the address bar.
pub fn query_of(url: &str) -> Option<String> {
    parse_uri(url).map(|r| r.q).filter(|q| !q.is_empty())
}

pub fn thumb_uri(url: &str) -> String {
    format!("safnet://thumb?url={}", enc(url))
}

fn is_web(url: &str) -> bool {
    let l = url.get(..8).unwrap_or(url).to_ascii_lowercase();
    l.starts_with("https://") || l.starts_with("http://")
}

/// The page title for `q`, escaped.
pub(crate) fn title(q: &str) -> String {
    if q.trim().is_empty() {
        "SafNet search".to_string()
    } else {
        format!("{} — SafNet search", escape(q))
    }
}

/// The tab row's links, keeping the query.
pub(crate) fn tabs(req: &SearchReq) -> String {
    let mut tabs = String::new();
    for (tab, label) in TABS {
        let cur = if tab == req.tab {
            " aria-current=\"page\""
        } else {
            ""
        };
        tabs.push_str(&format!(
            "<a href=\"{}\"{cur}>{label}</a>\n",
            escape(&uri(&req.q, tab, 1))
        ));
    }
    tabs
}

/// `None` hits means an empty query. The Maps tab is
/// [`crate::maps::page::html`].
pub fn html(
    req: &SearchReq,
    hits: Option<&anyhow::Result<Vec<Hit>>>,
    blocked: &HashSet<String>,
) -> String {
    let q = escape(&req.q);
    let title = title(&req.q);
    let tabs = tabs(req);
    let body = match hits {
        None => String::new(),
        Some(Err(_)) => format!(
            "<p class=\"note\">SafNet search isn't answering right now.</p>\n\
             <p><a class=\"alt\" href=\"https://duckduckgo.com/?q={}\">Search DuckDuckGo instead</a></p>\n",
            enc(&req.q)
        ),
        Some(Ok(all)) => results(req, all, blocked),
    };
    format!(
        "<!DOCTYPE html>\n<html><head><meta charset=\"utf-8\">\n\
         <meta http-equiv=\"Content-Security-Policy\" content=\"{CSP}\">\n\
         <meta name=\"referrer\" content=\"no-referrer\">\n\
         <title>{title}</title>\n<style>\n{CSS}</style></head>\n\
         <body><main>\n\
         <form action=\"safnet://search\"><input type=\"search\" name=\"q\" value=\"{q}\">\
         <input type=\"hidden\" name=\"tab\" value=\"{}\"></form>\n\
         <nav>\n{tabs}</nav>\n{body}</main></body></html>\n",
        req.tab.param()
    )
}

fn results(req: &SearchReq, all: &[Hit], blocked: &HashSet<String>) -> String {
    // Blocked sites in their ASCII (punycode) form, as `blocked_target` compares.
    let blocked: HashSet<String> = blocked
        .iter()
        .map(|b| site_of_input(b).unwrap_or_else(|| b.clone()))
        .collect();
    let shown: Vec<&Hit> = all
        .iter()
        .filter(|h| is_web(&h.url) && blocked_target(&h.url, &blocked).is_none())
        .filter(|h| req.tab != Tab::Images || h.thumb.as_deref().is_some_and(is_web))
        .collect();
    let mut out = String::new();
    if shown.is_empty() {
        out.push_str(&format!(
            "<p class=\"note\">Nothing found for {}.</p>\n",
            escape(&req.q)
        ));
    }
    match req.tab {
        Tab::Images => {
            out.push_str("<div class=\"grid\">\n");
            for (n, h) in shown.iter().enumerate() {
                let src = thumb_uri(h.thumb.as_deref().unwrap_or_default());
                let (src, name, url) = (escape(&src), escape(&h.title), escape(&h.url));
                out.push_str(&format!(
                    "<a class=\"thumb\" href=\"#i{n}\"><img src=\"{src}\" alt=\"{name}\"></a>\n\
                     <div class=\"lightbox\" id=\"i{n}\"><a class=\"close\" href=\"#\">Close</a>\
                     <img src=\"{src}\" alt=\"{name}\"><a class=\"src\" href=\"{url}\">{name}</a></div>\n"
                ));
            }
            out.push_str("</div>\n");
        }
        tab => {
            for h in &shown {
                let site = escape(&host_of(&h.url).unwrap_or_default());
                let (url, name) = (escape(&h.url), escape(&h.title));
                let mut thumb = String::new();
                let mut dur = String::new();
                if tab == Tab::Videos {
                    if let Some(t) = h.thumb.as_deref().filter(|t| is_web(t)) {
                        thumb = format!("<img src=\"{}\" alt=\"\">", escape(&thumb_uri(t)));
                    }
                    if let Some(d) = &h.duration {
                        dur = format!(" <span class=\"dur\">{}</span>", escape(d));
                    }
                }
                out.push_str(&format!(
                    "<article>{thumb}<div><a class=\"title\" href=\"{url}\">{name}</a>\
                     <div class=\"site\">{site}{dur}</div><p>{}</p></div></article>\n",
                    escape(&h.snippet)
                ));
            }
        }
    }
    if !shown.is_empty() {
        out.push_str(&format!(
            "<p><a class=\"more\" href=\"{}\">More results</a></p>\n",
            escape(&uri(&req.q, req.tab, req.page.saturating_add(1)))
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(url: &str) -> Hit {
        Hit {
            url: url.into(),
            title: "T".into(),
            snippet: "S".into(),
            thumb: Some("https://img.example/t.jpg".into()),
            duration: Some("1:02".into()),
        }
    }
    fn req(q: &str, tab: Tab, page: u32) -> SearchReq {
        SearchReq {
            q: q.into(),
            tab,
            page,
            at: None,
        }
    }
    fn page(r: &SearchReq, h: Vec<Hit>, blocked: &[&str]) -> String {
        let b = blocked.iter().map(|s| s.to_string()).collect();
        html(r, Some(&Ok(h)), &b)
    }
    const NONE: &[&str] = &[];

    #[test]
    fn uri_round_trips() {
        for q in [
            "rust",
            "a b",
            "c++ & d=e",
            "naïve café",
            "100%",
            "a+b",
            "x#y?z",
            "",
        ] {
            for tab in [Tab::Pages, Tab::Images, Tab::Videos, Tab::Maps] {
                for p in [1, 3] {
                    assert_eq!(parse_uri(&uri(q, tab, p)), Some(req(q, tab, p)), "{q}");
                }
            }
        }
        assert_eq!(uri("a", Tab::Pages, 1), "safnet://search?q=a");
        assert_eq!(parse_uri("safnet://search?q=a+b").unwrap().q, "a b");
        assert_eq!(
            parse_uri("safnet://search").unwrap(),
            req("", Tab::Pages, 1)
        );
        assert_eq!(parse_uri("safnet://search?p=0").unwrap().page, 1);
        assert_eq!(parse_uri("safnet://searchx"), None);
        assert_eq!(parse_uri("https://search"), None);
        assert_eq!(
            query_of("safnet://search?q=hi%20there").as_deref(),
            Some("hi there")
        );
        assert_eq!(query_of("https://x.com"), None);
    }

    #[test]
    fn escapes_query_everywhere() {
        let r = req("<b>\"x", Tab::Pages, 1);
        let out = page(&r, vec![], NONE);
        assert!(!out.contains("<b>"));
        assert!(!out.contains("\"x"));
        let err = html(&r, Some(&Err(anyhow::anyhow!("x"))), &HashSet::new());
        assert!(!err.contains("<b>"));
    }

    #[test]
    fn drops_non_web_links() {
        let out = page(
            &req("q", Tab::Pages, 1),
            vec![
                hit("javascript:alert(1)"),
                hit("data:text/html,x"),
                hit("https://ok.com/"),
            ],
            NONE,
        );
        assert!(!out.contains("javascript:") && !out.contains("data:text"));
        assert!(out.contains("https://ok.com/"));
    }

    #[test]
    fn drops_blocked_subdomain() {
        let out = page(
            &req("q", Tab::Pages, 1),
            vec![hit("https://m.bad.com/x"), hit("https://good.com")],
            &["bad.com"],
        );
        assert!(!out.contains("bad.com"));
        assert!(out.contains("https://good.com"));
    }

    #[test]
    fn drops_blocked_unicode_hosts() {
        let out = page(
            &req("q", Tab::Pages, 1),
            vec![hit("https://bücher.de/x"), hit("https://good.com")],
            &["xn--bcher-kva.de"],
        );
        assert!(!out.contains("bücher.de"), "{out}");
        assert!(out.contains("https://good.com"));
        let out = page(
            &req("q", Tab::Pages, 1),
            vec![
                hit("https://www.xn--bcher-kva.de/x"),
                hit("https://good.com"),
            ],
            &["bücher.de"],
        );
        assert!(!out.contains("xn--bcher-kva.de"), "{out}");
        assert!(out.contains("https://good.com"));
    }

    #[test]
    fn keys_scroll_and_no_referrer() {
        let out = page(&req("q", Tab::Pages, 1), vec![hit("https://a.com")], NONE);
        assert!(!out.contains("autofocus"));
        assert!(out.contains("<meta name=\"referrer\" content=\"no-referrer\">"));
    }

    #[test]
    fn no_outside_resources() {
        for tab in [Tab::Images, Tab::Videos] {
            let out = page(&req("q", tab, 1), vec![hit("https://a.com/p")], NONE);
            let srcs: Vec<_> = out.match_indices("src=\"").collect();
            assert!(!srcs.is_empty());
            for (i, _) in srcs {
                assert!(out[i + 5..].starts_with("safnet://thumb?"));
            }
            assert!(!out.contains("<script"));
        }
        let out = page(&req("q", Tab::Pages, 1), vec![], NONE);
        assert!(out.contains(
            "content=\"default-src 'none'; style-src 'unsafe-inline'; img-src safnet:\""
        ));
    }

    #[test]
    fn tabs_link_same_query() {
        let out = page(&req("a b", Tab::Videos, 1), vec![], NONE);
        for (tab, label) in TABS {
            let cur = if tab == Tab::Videos {
                " aria-current=\"page\""
            } else {
                ""
            };
            assert!(out.contains(&format!(
                "<a href=\"{}\"{cur}>{label}</a>",
                escape(&uri("a b", tab, 1))
            )));
        }
        assert_eq!(out.matches("aria-current=\"page\"").count(), 1);
    }

    #[test]
    fn error_shows_note() {
        let out = html(
            &req("a b", Tab::Pages, 1),
            Some(&Err(anyhow::anyhow!("x"))),
            &HashSet::new(),
        );
        assert!(out.contains("SafNet search isn't answering right now."));
        assert!(out.contains("<a class=\"alt\" href=\"https://duckduckgo.com/?q=a%20b\">Search DuckDuckGo instead</a>"));
    }

    #[test]
    fn empty_shows_nothing_found() {
        let out = page(&req("zz", Tab::Pages, 1), vec![], NONE);
        assert!(out.contains("Nothing found for zz."));
        assert!(!out.contains("More results"));
    }

    #[test]
    fn more_results_link() {
        let out = page(&req("a", Tab::Pages, 2), vec![hit("https://a.com")], NONE);
        assert!(out.contains(&format!(
            "href=\"{}\">More results</a>",
            escape(&uri("a", Tab::Pages, 3))
        )));
    }

    #[test]
    fn page_max_does_not_panic() {
        let out = page(
            &req("a", Tab::Pages, u32::MAX),
            vec![hit("https://a.com")],
            NONE,
        );
        assert!(out.contains("More results"));
    }

    #[test]
    fn image_without_thumb_skipped() {
        let mut h = hit("https://nothumb.com/p");
        h.thumb = None;
        let out = page(&req("a", Tab::Images, 1), vec![h], NONE);
        assert!(!out.contains("nothumb.com") && !out.contains("thumb?url=https%3A%2F%2Fnothumb"));
        assert!(out.contains("Nothing found for a."));
    }

    #[test]
    fn all_filtered_no_more_link() {
        let out = page(
            &req("a", Tab::Pages, 1),
            vec![hit("https://bad.com")],
            &["bad.com"],
        );
        assert!(out.contains("Nothing found for a.") && !out.contains("More results"));
    }

    #[test]
    fn no_shopping_tab() {
        let out = html(&req("a", Tab::Pages, 1), None, &HashSet::new());
        assert!(!out.contains("Shopping"), "{out}");
        assert!(!out.contains("Coming soon"));
        // Old links to the Shopping tab open Pages.
        assert_eq!(
            parse_uri("safnet://search?q=a&tab=shopping").unwrap(),
            req("a", Tab::Pages, 1)
        );
    }

    #[test]
    fn uri_at_round_trips() {
        let at = MapView {
            lon: -2.59,
            lat: 51.45,
            zoom: 13.5,
        };
        assert_eq!(
            uri_at("cafe bristol", at),
            "safnet://search?q=cafe%20bristol&tab=maps&at=-2.590000,51.450000,13.50"
        );
        for q in ["", "a&b=c", "naïve café"] {
            let r = parse_uri(&uri_at(q, at)).unwrap();
            assert_eq!(
                (r.q.as_str(), r.tab, r.page, r.at),
                (q, Tab::Maps, 1, Some(at))
            );
        }
        assert_eq!(
            parse_uri("safnet://search?q=a&tab=maps&at=-2.59%2C51.45%2C13.5")
                .unwrap()
                .at,
            Some(at)
        );
        assert_eq!(
            parse_uri("safnet://search?q=a&tab=maps&at=1,2").unwrap().at,
            None
        );
        assert_eq!(parse_uri("safnet://search?q=a&tab=maps").unwrap().at, None);
    }

    #[test]
    fn title() {
        let out = html(&req("<a>", Tab::Pages, 1), None, &HashSet::new());
        assert!(out.contains("<title>&lt;a&gt; — SafNet search</title>"));
        let out = html(&req("", Tab::Pages, 1), None, &HashSet::new());
        assert!(out.contains("<title>SafNet search</title>"));
    }
}
