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

/// The lowercased host of an authority-style URL, without userinfo or port.
pub fn host_of(url: &str) -> Option<String> {
    let rest = url.split_once("://")?.1;
    let authority = &rest[..rest.find(['/', '?', '#']).unwrap_or(rest.len())];
    let authority = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let host = if authority.starts_with('[') {
        &authority[..=authority.find(']')?]
    } else {
        authority.split(':').next()?
    };
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

/// The site for text typed or pasted by the user: a bare host or a URL.
/// None for empty text, spaces inside, or a name with no dot (except `localhost`).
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
    (host == "localhost" || host.contains('.')).then(|| site_of(&host))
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
    }
}
