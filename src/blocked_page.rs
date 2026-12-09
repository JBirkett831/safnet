//! The page shown instead of a blocked site (safnet://blocked), with an Unblock button.

use percent_encoding::{NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};

use crate::newtab::escape;
use crate::site::site_of_input;

const CSS: &str = "\
:root { color-scheme: light dark; }
html, body { margin: 0; height: 100%; }
body { background: #f8f8f6; color: #444; font: 13px system-ui, sans-serif;
  display: flex; align-items: center; justify-content: center; }
main { text-align: center; padding: 24px; }
h1 { font-size: 20px; font-weight: 600; margin: 0 0 8px; overflow-wrap: anywhere; }
p { margin: 0 0 20px; opacity: 0.7; }
a { display: inline-block; padding: 8px 18px; border-radius: 14px; color: inherit;
  text-decoration: none; background: radial-gradient(circle at 35% 30%, #ffffff 0%, #f1f1ef 45%, #d9d9d6 100%);
  box-shadow: inset 0 0 0 1px rgba(255, 255, 255, 0.9), 0 1px 4px rgba(0, 0, 0, 0.14); }
a:hover, a:focus-visible { box-shadow: inset 0 0 0 1px rgba(255, 255, 255, 0.9), 0 2px 8px rgba(0, 0, 0, 0.2); outline: none; }
@media (prefers-color-scheme: dark) {
  body { background: #1e1e20; color: #eee; }
  a { background: radial-gradient(circle at 35% 30%, #5a5a5e 0%, #3a3a3d 50%, #2a2a2c 100%);
    box-shadow: inset 0 0 0 1px rgba(255, 255, 255, 0.12), 0 1px 4px rgba(0, 0, 0, 0.5); }
}
";

/// The page for a blocked `site`; the CSP lets it load nothing but its inline style.
pub fn html(site: &str) -> String {
    let name = escape(site);
    let link = escape(&format!(
        "safnet://unblock?site={}",
        utf8_percent_encode(site, NON_ALPHANUMERIC)
    ));
    format!(
        "<!DOCTYPE html>\n<html><head><meta charset=\"utf-8\">\n\
         <meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; style-src 'unsafe-inline'\">\n\
         <title>Blocked</title>\n<style>\n{CSS}</style></head>\n\
         <body><main>\n<h1>SafNet stopped {name}</h1>\n<p>You blocked this site.</p>\n\
         <a href=\"{link}\">Unblock</a>\n</main></body></html>\n"
    )
}

/// The blocked page's address for `site`.
pub fn url(site: &str) -> String {
    format!(
        "safnet://blocked?site={}",
        utf8_percent_encode(site, NON_ALPHANUMERIC)
    )
}

/// The site a blocked page (`safnet://blocked?site=…`) is about.
pub fn page_site(uri: &str) -> Option<String> {
    let site = uri.strip_prefix("safnet://blocked?site=")?;
    site_of_input(&percent_decode_str(site).decode_utf8().ok()?)
}

/// The site to unblock, only for a `safnet://unblock?site=…` navigation that came
/// from the blocked page itself (`from`), so no web page can unblock a site.
pub fn unblock_target(uri: &str, from: Option<&str>) -> Option<String> {
    if !from?.starts_with("safnet://blocked") {
        return None;
    }
    let site = uri.strip_prefix("safnet://unblock?site=")?;
    site_of_input(&percent_decode_str(site).decode_utf8().ok()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_and_links() {
        let page = html("<b>");
        assert!(!page.contains("<b>"));
        assert!(page.contains("&lt;b&gt;"));
        assert!(page.contains("safnet://unblock?site="));
        assert!(page.contains("SafNet stopped"));
        assert!(page.contains("You blocked this site."));
        assert!(page.contains("default-src 'none'"));
    }

    #[test]
    fn only_the_blocked_page_unblocks() {
        let uri = "safnet://unblock?site=x.com";
        assert_eq!(
            unblock_target(uri, Some("safnet://blocked?site=x.com")).as_deref(),
            Some("x.com")
        );
        assert_eq!(unblock_target(uri, Some("https://evil.net/")), None);
        assert_eq!(unblock_target(uri, None), None);
        assert_eq!(
            unblock_target("https://x.com/", Some("safnet://blocked")),
            None
        );
    }

    #[test]
    fn page_url_round_trips() {
        let u = url("example.co.uk");
        assert_eq!(u, "safnet://blocked?site=example%2Eco%2Euk");
        assert_eq!(page_site(&u).as_deref(), Some("example.co.uk"));
        assert_eq!(page_site("safnet://blocked?site=").as_deref(), None);
        assert_eq!(page_site("safnet://newtab"), None);
        assert_eq!(page_site("https://x.com/?site=x.com"), None);
    }

    #[test]
    fn unblock_link_round_trips() {
        let page = html("example.co.uk");
        assert!(page.contains("safnet://unblock?site=example%2Eco%2Euk"));
        assert_eq!(
            unblock_target(
                "safnet://unblock?site=example%2Eco%2Euk",
                Some("safnet://blocked")
            )
            .as_deref(),
            Some("example.co.uk")
        );
    }
}
