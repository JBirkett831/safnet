use crate::site::is_known_host;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};

/// Everything but the RFC 3986 unreserved characters.
const QUERY: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');

pub enum Search {
    /// SafNet's own search page (the default).
    SafNet,
    DuckDuckGo,
    Startpage,
    Brave,
    /// A URL template where `%s` is replaced by the encoded query.
    Custom(String),
}

impl Search {
    /// From the `search` pref ("safnet" | "ddg" | "startpage" | "brave" |
    /// "custom:<url with %s>"); no pref is SafNet search, anything else DuckDuckGo.
    pub fn from_pref(pref: Option<&str>) -> Search {
        match pref {
            None | Some("safnet") => Search::SafNet,
            Some("startpage") => Search::Startpage,
            Some("brave") => Search::Brave,
            Some(p) => match p.strip_prefix("custom:") {
                Some(url) if url.contains("%s") => Search::Custom(url.to_string()),
                _ => Search::DuckDuckGo,
            },
        }
    }

    pub fn url_for(&self, query: &str) -> String {
        let q = utf8_percent_encode(query, QUERY).to_string();
        match self {
            Search::SafNet => crate::search_page::uri(query, crate::search::Tab::Pages, 1),
            Search::DuckDuckGo => format!("https://duckduckgo.com/?q={q}"),
            Search::Startpage => format!("https://www.startpage.com/sp/search?query={q}"),
            Search::Brave => format!("https://search.brave.com/search?q={q}"),
            Search::Custom(template) => template.replace("%s", &q),
        }
    }
}

/// True when `input` starts with a URL scheme we load as typed.
fn has_scheme(input: &str) -> bool {
    let Some((scheme, rest)) = input.split_once(':') else {
        return false;
    };
    let valid = scheme
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    valid
        && (rest.starts_with("//")
            || matches!(
                scheme.to_ascii_lowercase().as_str(),
                "about" | "data" | "file" | "safnet"
            ))
}

/// An IPv6 address as typed (`::1`, `[::1]`, `[2001:db8::1]:8080`) and the
/// rest of the input: its `http://` URL, with the brackets a URL needs.
fn ipv6_url(authority: &str, rest: &str) -> Option<String> {
    let (addr, port) = match authority.strip_prefix('[') {
        Some(inner) => {
            let (addr, after) = inner.split_once(']')?;
            let port = match after.strip_prefix(':') {
                Some(p) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => after,
                None if after.is_empty() => "",
                _ => return None,
            };
            (addr, port)
        }
        None => (authority, ""),
    };
    addr.parse::<std::net::Ipv6Addr>().ok()?;
    Some(format!("http://[{addr}]{port}{}", rest.replace(' ', "%20")))
}

pub fn resolve(input: &str, search: &Search) -> String {
    let input = input.trim();
    if has_scheme(input) {
        return input.to_string();
    }
    let end = input.find(['/', '?', '#']).unwrap_or(input.len());
    let authority = &input[..end];
    if let Some(url) = ipv6_url(authority, &input[end..]) {
        return url;
    }
    if !authority.is_empty() && !authority.contains(char::is_whitespace) {
        // Drop a trailing :port to judge the host itself.
        let host = match authority.rsplit_once(':') {
            Some((h, port)) if port.bytes().all(|b| b.is_ascii_digit()) => h,
            _ => authority,
        };
        if is_known_host(host) {
            let local =
                host.eq_ignore_ascii_case("localhost") || host.parse::<std::net::IpAddr>().is_ok();
            let scheme = if local { "http" } else { "https" };
            return format!("{scheme}://{}", input.replace(' ', "%20"));
        }
    }
    search.url_for(input)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_and_hosts_load_directly() {
        let s = Search::DuckDuckGo;
        assert_eq!(resolve("https://a.org/x", &s), "https://a.org/x");
        assert_eq!(resolve("example.com", &s), "https://example.com");
        assert_eq!(resolve("localhost:8080", &s), "http://localhost:8080");
        assert_eq!(resolve("192.168.1.1", &s), "http://192.168.1.1");
        assert_eq!(resolve("about:blank", &s), "about:blank");
        assert_eq!(resolve("safnet://newtab", &s), "safnet://newtab");
        assert_eq!(
            resolve("  example.com/a b ", &s),
            "https://example.com/a%20b"
        );
        assert_eq!(resolve("example.com:8443", &s), "https://example.com:8443");
    }

    #[test]
    fn ipv6_addresses_load_directly() {
        let s = Search::DuckDuckGo;
        assert_eq!(resolve("[::1]", &s), "http://[::1]");
        assert_eq!(resolve("::1", &s), "http://[::1]");
        assert_eq!(resolve("[::1]/a b", &s), "http://[::1]/a%20b");
        assert_eq!(
            resolve("[2001:db8::1]:8080", &s),
            "http://[2001:db8::1]:8080"
        );
        assert_eq!(resolve("2001:db8::1/x?y", &s), "http://[2001:db8::1]/x?y");
        assert_eq!(resolve("http://[::1]:80/", &s), "http://[::1]:80/");
        // Not addresses: searched.
        for q in ["[::1", "[::1]:", "[::1]:x", "[nope]", "::g", "[1.2.3.4]"] {
            assert!(resolve(q, &s).starts_with("https://duckduckgo.com/"), "{q}");
        }
    }

    #[test]
    fn search_from_pref() {
        let url = |p: Option<&str>| Search::from_pref(p).url_for("q");
        assert_eq!(url(None), "safnet://search?q=q");
        assert_eq!(url(Some("safnet")), "safnet://search?q=q");
        assert_eq!(url(Some("ddg")), "https://duckduckgo.com/?q=q");
        assert_eq!(url(Some("brave")), "https://search.brave.com/search?q=q");
        assert_eq!(
            url(Some("startpage")),
            "https://www.startpage.com/sp/search?query=q"
        );
        assert_eq!(url(Some("custom:https://x.y/?s=%s")), "https://x.y/?s=q");
        // a custom URL without %s can't search: fall back
        assert_eq!(
            url(Some("custom:https://x.y/")),
            "https://duckduckgo.com/?q=q"
        );
        assert_eq!(url(Some("bing")), "https://duckduckgo.com/?q=q");
    }

    #[test]
    fn everything_else_searches() {
        let s = Search::DuckDuckGo;
        assert_eq!(
            resolve("rust gtk", &s),
            "https://duckduckgo.com/?q=rust%20gtk"
        );
        assert_eq!(
            resolve("notes.txt", &s),
            "https://duckduckgo.com/?q=notes.txt"
        ); // .txt is no TLD
        assert_eq!(
            resolve("foo.bar baz", &s),
            "https://duckduckgo.com/?q=foo.bar%20baz"
        );
        assert_eq!(resolve("com", &s), "https://duckduckgo.com/?q=com");
        assert_eq!(
            Search::Custom("https://x.y/?s=%s".into()).url_for("a&b"),
            "https://x.y/?s=a%26b"
        );
        assert_eq!(
            Search::Brave.url_for("q"),
            "https://search.brave.com/search?q=q"
        );
        assert_eq!(
            Search::Startpage.url_for("q"),
            "https://www.startpage.com/sp/search?query=q"
        );
    }
}
