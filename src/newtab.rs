//! The new tab page (safnet://newtab): bookmarks as glass beads, no network resources.

use crate::site::host_of;

const CSS: &str = include_str!("../data/newtab.css");
const EMPTY: &str = "Bookmarks you save with ☆ show up here.";

/// Text safe inside HTML elements and quoted attributes.
pub(crate) fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// The page for `bookmarks` (url, title), in the order given. Only web pages
/// are linked; the CSP lets the page load nothing but its inline style.
pub fn html(bookmarks: &[(String, String)]) -> String {
    let mut beads = String::new();
    for (url, title) in bookmarks
        .iter()
        .filter(|(u, _)| u.starts_with("https://") || u.starts_with("http://"))
    {
        let name = if title.trim().is_empty() {
            host_of(url).unwrap_or_else(|| url.clone())
        } else {
            title.trim().to_string()
        };
        let initial: String = name
            .chars()
            .next()
            .into_iter()
            .flat_map(char::to_uppercase)
            .collect();
        beads.push_str(&format!(
            "<a href=\"{}\" title=\"{}\"><span class=\"bead\">{}</span><span class=\"name\">{}</span></a>\n",
            escape(url),
            escape(&name),
            escape(&initial),
            escape(&name),
        ));
    }
    if beads.is_empty() {
        beads = format!("<p class=\"empty\">{EMPTY}</p>\n");
    }
    format!(
        "<!DOCTYPE html>\n<html><head><meta charset=\"utf-8\">\n\
         <meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; style-src 'unsafe-inline'\">\n\
         <title>New tab</title>\n<style>\n{CSS}</style></head>\n\
         <body><main>\n{beads}</main></body></html>\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b(url: &str, title: &str) -> (String, String) {
        (url.to_string(), title.to_string())
    }

    #[test]
    fn newtab_escapes_titles() {
        let page = html(&[b("https://a.org/?x=1&y=\"2\"", "<b>Bold</b> & co")]);
        assert!(page.contains("&lt;b&gt;Bold&lt;/b&gt; &amp; co"));
        assert!(!page.contains("<b>"));
        assert!(page.contains("href=\"https://a.org/?x=1&amp;y=&quot;2&quot;\""));
    }

    #[test]
    fn newtab_empty_says_how() {
        let page = html(&[]);
        assert!(page.contains("Bookmarks you save with ☆ show up here."));
        assert!(!page.contains("<a "));
    }

    #[test]
    fn newtab_links_web_pages_only_and_names_untitled_by_host() {
        let page = html(&[
            b("javascript:alert(1)", "evil"),
            b("https://news.org/a", ""),
        ]);
        assert!(!page.contains("javascript:"));
        assert!(!page.contains("evil"));
        assert!(page.contains("href=\"https://news.org/a\""));
        assert!(page.contains(">news.org<"));
    }

    #[test]
    fn newtab_loads_nothing_from_outside() {
        let page = html(&[b("https://a.org/", "A")]);
        assert!(page.contains("default-src 'none'"));
        assert!(!page.contains("src="));
        assert!(!page.contains("url("));
        assert!(!page.contains("@import"));
        assert!(page.contains("prefers-color-scheme: dark"));
    }
}
