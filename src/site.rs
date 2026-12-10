use std::net::IpAddr;

fn has_known_suffix(host: &str) -> bool {
    psl::suffix(host.as_bytes()).is_some_and(|s| s.is_known())
}

/// True for `localhost`, IP addresses and dotted names under a known public suffix.
pub(crate) fn is_known_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost")
        || host.parse::<IpAddr>().is_ok()
        || (host.contains('.') && has_known_suffix(&host.to_ascii_lowercase()))
}

/// The registrable domain of `host`; IPs, `localhost` and unknown suffixes return the host.
pub fn site_of(host: &str) -> String {
    let host = host.to_ascii_lowercase();
    if host.parse::<IpAddr>().is_ok() || !has_known_suffix(&host) {
        return host;
    }
    match psl::domain(host.as_bytes()) {
        Some(d) => String::from_utf8_lossy(d.as_bytes()).into_owned(),
        None => host,
    }
}

/// The lowercased host of an authority-style URL, without userinfo, port or a
/// trailing dot (`bad.com.` is `bad.com`).
pub fn host_of(url: &str) -> Option<String> {
    let rest = url.split_once("://")?.1;
    let authority = &rest[..rest.find(['/', '?', '#']).unwrap_or(rest.len())];
    let authority = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let host = if authority.starts_with('[') {
        &authority[..=authority.find(']')?]
    } else {
        authority.split(':').next()?
    };
    let host = host.strip_suffix('.').unwrap_or(host);
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

/// The site for text typed or pasted by the user: a bare host or a URL, with
/// Unicode names in their ASCII (punycode) form, as WebKit's URLs have them.
/// None for empty text, spaces inside, a name with no dot (except `localhost`),
/// a name IDNA refuses, or a public suffix itself (`co.uk`, `github.io`).
pub fn site_of_input(text: &str) -> Option<String> {
    let text = text.trim();
    if text.is_empty() || text.contains(char::is_whitespace) {
        return None;
    }
    let host = if text.contains("://") {
        host_of(text)?
    } else {
        host_of(&format!("x://{text}"))?
    };
    // The URL deny list refuses what a URL's host can't hold (controls, `%`, …).
    let host = idna::domain_to_ascii_cow(host.as_bytes(), idna::AsciiDenyList::URL).ok()?;
    // IDNA maps `。` (and kin) to `.`: drop every trailing dot, as `host_of` does one.
    let host = host.trim_end_matches('.');
    let named = host.contains('.') && psl::domain(host.as_bytes()).is_some();
    (host == "localhost" || host.parse::<IpAddr>().is_ok() || named).then(|| site_of(host))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_to_site() {
        let s = |t| site_of_input(t);
        assert_eq!(
            s("https://www.Example.com/path").as_deref(),
            Some("example.com")
        );
        assert_eq!(s(" m.example.co.uk ").as_deref(), Some("example.co.uk"));
        assert_eq!(s("example.com").as_deref(), Some("example.com"));
        assert_eq!(s("example.com/a?b=c").as_deref(), Some("example.com"));
        assert_eq!(s("localhost").as_deref(), Some("localhost"));
        assert_eq!(s(""), None);
        assert_eq!(s("hello world"), None);
        assert_eq!(s("foo"), None);
    }

    #[test]
    fn registrable_domains() {
        assert_eq!(site_of("mail.google.com"), "google.com");
        assert_eq!(site_of("a.b.co.uk"), "b.co.uk");
        assert_eq!(site_of("LOCALHOST"), "localhost");
        assert_eq!(site_of("10.0.0.1"), "10.0.0.1");
        assert_eq!(site_of("printer.lan"), "printer.lan");
    }

    #[test]
    fn hosts_of_urls() {
        assert_eq!(
            host_of("https://Mail.Google.com:443/x").as_deref(),
            Some("mail.google.com")
        );
        assert_eq!(host_of("https://u:p@a.org?x=1").as_deref(), Some("a.org"));
        assert_eq!(host_of("about:blank"), None);
        // A trailing dot names the same host.
        assert_eq!(host_of("http://bad.com./").as_deref(), Some("bad.com"));
        assert_eq!(
            host_of("https://www.bad.com.:443/").as_deref(),
            Some("www.bad.com")
        );
        assert_eq!(host_of("http://[::1]:80/").as_deref(), Some("[::1]"));
    }

    #[test]
    fn input_trailing_dot_suffixes_and_unicode() {
        let s = |t| site_of_input(t);
        assert_eq!(s("bad.com.").as_deref(), Some("bad.com"));
        for t in [
            "bad.com..",
            "bad.com\u{3002}",
            "bad.com\u{ff0e}",
            "https://bad.com../x",
        ] {
            assert_eq!(s(t).as_deref(), Some("bad.com"), "{t}");
        }
        assert_eq!(s("."), None);
        assert_eq!(s("localhost.."), Some("localhost".into()));
        // A public suffix is not a site.
        for no in ["co.uk", "github.io", "com", "uk."] {
            assert_eq!(s(no), None, "{no}");
        }
        assert_eq!(s("me.github.io").as_deref(), Some("me.github.io"));
        assert_eq!(s("printer.lan").as_deref(), Some("printer.lan"));
        assert_eq!(s("10.0.0.1").as_deref(), Some("10.0.0.1"));
        // Unicode names are kept as WebKit's URLs have them (punycode).
        assert_eq!(s("bücher.de").as_deref(), Some("xn--bcher-kva.de"));
        assert_eq!(
            s("https://www.Bücher.de/x").as_deref(),
            Some("xn--bcher-kva.de")
        );
        // A name IDNA refuses.
        assert_eq!(s("a\u{2}b.com"), None);
    }
}
