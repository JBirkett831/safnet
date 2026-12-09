//! Ad and tracker blocking from EasyList and EasyPrivacy.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use adblock::Engine;
use adblock::content_blocking::{CbRule, CbType};
use adblock::lists::{FilterSet, ParseOptions};
use adblock::request::Request;
use anyhow::{Context, anyhow, bail};

use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

use crate::site::{host_of, site_of};

/// The bundled EasyList, used until a valid download replaces it.
pub const EASYLIST: &str = include_str!("../data/lists/easylist.txt");
/// The bundled EasyPrivacy, used until a valid download replaces it.
pub const EASYPRIVACY: &str = include_str!("../data/lists/easyprivacy.txt");

/// WebKit rejects content-blocker lists with more rules than this.
const WEBKIT_MAX_RULES: usize = 150_000;
const WEEK_SECS: u64 = 7 * 24 * 60 * 60;
const MIN_LIST_LINES: usize = 1000;

/// Converts ABP filter lists into WebKit content-blocker JSON; rules that don't convert are skipped.
pub fn to_webkit_json(lists: &[&str]) -> anyhow::Result<String> {
    to_webkit_json_capped(lists, WEBKIT_MAX_RULES)
}

/// Like [`to_webkit_json`], keeping at most `cap` rules. Exceptions (`ignore-previous-rules`)
/// always survive, in order and last; only blocking rules are dropped to fit.
pub fn to_webkit_json_capped(lists: &[&str], cap: usize) -> anyhow::Result<String> {
    let mut set = FilterSet::new(true);
    for list in lists {
        set.add_filter_list(list.to_string(), ParseOptions::default());
    }
    let (rules, _) = set
        .into_content_blocking()
        .map_err(|()| anyhow!("content-blocking conversion failed"))?;
    let (mut blocking, exceptions): (Vec<CbRule>, Vec<CbRule>) = rules
        .into_iter()
        .partition(|r| r.action.typ != CbType::IgnorePreviousRules);
    let room = cap.saturating_sub(exceptions.len());
    if blocking.len() > room {
        eprintln!(
            "safnet: dropping {} blocking rules to fit WebKit's {cap}-rule limit",
            blocking.len() - room
        );
        blocking.truncate(room);
    }
    blocking.extend(exceptions);
    Ok(serde_json::to_string(&blocking)?)
}

/// Blocks hyperlink-auditing pings (and beacons, which WebKit types the same way).
pub const PING_RULE: &str =
    r#"{"trigger":{"url-filter":".*","resource-type":["ping"]},"action":{"type":"block"}}"#;

/// The WebKit filter: the lists' rules plus [`PING_RULE`], within WebKit's rule limit.
pub fn webkit_filter(lists: &[&str]) -> anyhow::Result<String> {
    webkit_filter_with(lists, &[])
}

/// Like [`webkit_filter`], plus one block rule per `blocked` site (sorted, deduped) after
/// everything else. The lists give up rules first, so the site blocks always fit.
pub fn webkit_filter_with(lists: &[&str], blocked: &[String]) -> anyhow::Result<String> {
    webkit_filter_with_capped(lists, blocked, WEBKIT_MAX_RULES)
}

fn webkit_filter_with_capped(
    lists: &[&str],
    blocked: &[String],
    cap: usize,
) -> anyhow::Result<String> {
    let sites: BTreeSet<&str> = blocked.iter().map(String::as_str).collect();
    let room = cap.saturating_sub(1 + 2 * sites.len());
    let mut rules: Vec<serde_json::Value> =
        serde_json::from_str(&to_webkit_json_capped(lists, room)?)?;
    rules.push(serde_json::from_str(PING_RULE)?);
    rules.extend(sites.into_iter().flat_map(site_block_rules));
    Ok(serde_json::to_string(&rules)?)
}

/// Two rules (WebKit has no alternation, so one ends at a delimiter, one at the end) that
/// block every load from `site` and its subdomains, whatever the resource type, with
/// or without a trailing dot on the host (`bad.com.` is `bad.com`).
pub fn site_block_rules(site: &str) -> [serde_json::Value; 2] {
    let mut escaped = String::new();
    for c in site.chars() {
        if "\\.+*?()[]{}|^$".contains(c) {
            escaped.push('\\');
        }
        escaped.push(c);
    }
    let prefix = format!("^[a-z][a-z0-9+.-]*://([^/?#@]*@)?([^/:@]*\\.)?{escaped}");
    [format!("{prefix}\\.?[:/?#]"), format!("{prefix}\\.?$")].map(|filter| {
        serde_json::json!({
            "trigger": {"url-filter": filter},
            "action": {"type": "block"},
        })
    })
}

/// The blocked site `uri` belongs to, if it is a web (http/https/ws/wss) address.
pub fn blocked_target(uri: &str, blocked: &HashSet<String>) -> Option<String> {
    let (scheme, _) = uri.split_once("://")?;
    if !["http", "https", "ws", "wss"]
        .iter()
        .any(|s| scheme.eq_ignore_ascii_case(s))
    {
        return None;
    }
    // Unicode names in their ASCII (punycode) form, as the list holds them.
    let host = host_of(uri)?;
    let host = idna::domain_to_ascii_cow(host.as_bytes(), idna::AsciiDenyList::URL)
        .map(|h| h.into_owned())
        .unwrap_or(host);
    let site = site_of(&host);
    blocked.contains(&site).then_some(site)
}

/// Appends [`PING_RULE`] last, so no list exception can undo it.
pub fn with_ping_block(json: &str) -> anyhow::Result<String> {
    let mut rules: Vec<serde_json::Value> = serde_json::from_str(json)?;
    rules.push(serde_json::from_str(PING_RULE)?);
    Ok(serde_json::to_string(&rules)?)
}

/// Decides whether a resource load would be blocked.
pub struct Matcher(Engine);

impl Matcher {
    pub fn new(lists: &[&str]) -> Matcher {
        let mut set = FilterSet::new(false);
        for list in lists {
            set.add_filter_list(list.to_string(), ParseOptions::default());
        }
        Matcher(Engine::new_with_filter_set(set))
    }

    /// `kind` is "script", "image", "stylesheet", "sub_frame" or "other".
    pub fn blocked(&self, resource_url: &str, page_url: &str, kind: &str) -> bool {
        Request::new(resource_url, page_url, kind, "GET")
            .is_ok_and(|req| self.0.check_network_request(&req).should_block())
    }
}

/// Hosts of the blocked `(url, kind)` resources with their counts, most first.
pub fn blocked_hosts(
    m: &Matcher,
    page_url: &str,
    resources: &[(String, String)],
) -> Vec<(String, usize)> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    for (url, kind) in resources {
        if m.blocked(url, page_url, kind)
            && let Some(host) = host_of(url)
        {
            *counts.entry(host).or_default() += 1;
        }
    }
    let mut hosts: Vec<_> = counts.into_iter().collect();
    hosts.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    hosts
}

/// The filter lists: downloaded copies in `dir` when valid, else the bundled ones.
pub struct Lists {
    pub dir: PathBuf,
}

const LIST_NAMES: [(&str, &str); 2] = [("easylist", EASYLIST), ("easyprivacy", EASYPRIVACY)];

/// Where each list is downloaded from.
pub const LIST_URLS: [(&str, &str); 2] = [
    ("easylist", "https://easylist.to/easylist/easylist.txt"),
    (
        "easyprivacy",
        "https://easylist.to/easylist/easyprivacy.txt",
    ),
];

/// What a refresh got: some list (so recompile), every list (so it's done for the week).
#[derive(Debug, PartialEq, Eq)]
pub struct Refreshed {
    pub some: bool,
    pub all: bool,
}

/// A list's text without a leading byte order mark.
fn without_bom(body: &str) -> &str {
    body.strip_prefix('\u{feff}').unwrap_or(body)
}

fn is_valid_list(body: &str) -> bool {
    let body = without_bom(body);
    body.starts_with("[Adblock Plus") && body.lines().count() >= MIN_LIST_LINES
}

impl Lists {
    /// EasyList then EasyPrivacy.
    pub fn current(&self) -> Vec<String> {
        LIST_NAMES
            .iter()
            .map(|(name, bundled)| {
                fs::read_to_string(self.path(name))
                    .ok()
                    .filter(|body| is_valid_list(body))
                    .unwrap_or_else(|| bundled.to_string())
            })
            .collect()
    }

    /// True when the last refresh (unix seconds) was a week or more ago, or never.
    pub fn due(&self, last: Option<u64>, now: u64) -> bool {
        last.is_none_or(|last| now.saturating_sub(last) >= WEEK_SECS)
    }

    /// Stores a downloaded list (`name` is "easylist" or "easyprivacy") if it looks valid.
    pub fn accept_download(&self, name: &str, body: &str) -> anyhow::Result<()> {
        if !LIST_NAMES.iter().any(|(n, _)| *n == name) {
            bail!("unknown list {name}");
        }
        if !is_valid_list(body) {
            bail!("downloaded {name} is not a valid filter list");
        }
        fs::create_dir_all(&self.dir)?;
        let tmp = self.dir.join(format!("{name}.txt.tmp"));
        fs::write(&tmp, without_bom(body))?;
        fs::rename(&tmp, self.path(name))?;
        Ok(())
    }

    /// Downloads each list with `fetch` (a failed one doesn't stop the other) and
    /// keeps the valid ones.
    pub fn refresh(&self, fetch: impl Fn(&str) -> anyhow::Result<String>) -> Refreshed {
        let mut got = 0;
        for (name, url) in LIST_URLS {
            match fetch(url).and_then(|body| self.accept_download(name, &body)) {
                Ok(()) => got += 1,
                Err(e) => eprintln!("safnet: refreshing {name}: {e}"),
            }
        }
        Refreshed {
            some: got > 0,
            all: got == LIST_URLS.len(),
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(format!("{name}.txt"))
    }
}

/// TLS for our own fetches: rustls with the platform's verifier.
// rustls deprecates ring's provider only for lacking post-quantum key exchange;
// ring is chosen to avoid aws-lc (cmake + C toolchain) and OpenSSL.
#[expect(deprecated)]
pub fn tls_config() -> TlsConfig {
    TlsConfig::builder()
        .provider(TlsProvider::Rustls)
        .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .root_certs(RootCerts::PlatformVerifier)
        .build()
}

/// Downloads a filter list.
pub fn fetch(url: &str) -> anyhow::Result<String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(30)))
        .tls_config(tls_config())
        .build()
        .into();
    agent
        .get(url)
        .call()
        .with_context(|| format!("fetching {url}"))?
        .body_mut()
        .read_to_string()
        .with_context(|| format!("reading {url}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule_regexes(site: &str) -> Vec<regex::Regex> {
        site_block_rules(site)
            .iter()
            .map(|r| regex::Regex::new(r["trigger"]["url-filter"].as_str().unwrap()).unwrap())
            .collect()
    }

    #[test]
    fn block_rules_use_only_webkit_regex() {
        for site in ["example.com", "a-b.co.uk", "[::1]", "x.y+z.net"] {
            for r in site_block_rules(site) {
                let f = r["trigger"]["url-filter"].as_str().unwrap();
                for bad in ["|", "{", "\\d", "(?"] {
                    assert!(!f.contains(bad), "{f} contains {bad}");
                }
            }
        }
    }

    #[test]
    fn block_rule_matches_site_and_subdomains() {
        let res = rule_regexes("example.com");
        let matches = |u: &str| res.iter().any(|re| re.is_match(u));
        for yes in [
            "https://example.com/",
            "http://cdn.example.com:8080/x",
            "wss://a.b.example.com",
            "https://evil.net@example.com/",
            "https://user:pw@example.com/",
            // A trailing dot names the same host.
            "http://example.com./",
            "https://www.example.com.:443/",
            "https://example.com.",
            "https://example.com.?q",
        ] {
            assert!(matches(yes), "{yes}");
        }
        for no in [
            "https://notexample.com/",
            "https://example.com.evil.net/",
            "https://evil.net/?u=example.com",
            "https://exampleXcom/",
            "https://example.com@evil.net/",
            "https://example.com..evil.net/",
            "https://example.com.x/",
        ] {
            assert!(!matches(no), "{no}");
        }
    }

    fn rules(json: &str) -> Vec<serde_json::Value> {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn block_rules_come_last() {
        let list = valid_list("a");
        let sites = ["b.com", "a.com", "a.com"].map(String::from);
        let got = rules(&webkit_filter_with(&[&list], &sites).unwrap());
        let n = got.len();
        let ping: serde_json::Value = serde_json::from_str(PING_RULE).unwrap();
        assert_eq!(got[n - 5], ping);
        assert_eq!(got[n - 4..n - 2], site_block_rules("a.com"));
        assert_eq!(got[n - 2..], site_block_rules("b.com"));
    }

    #[test]
    fn many_blocks_fit_the_cap() {
        let list = valid_list("c");
        let sites: Vec<String> = (0..500).map(|i| format!("s{i}.com")).collect();
        let got = rules(&webkit_filter_with_capped(&[&list], &sites, 1100).unwrap());
        assert_eq!(got.len(), 1100);
        let tail: Vec<_> = got[got.len() - 1000..].to_vec();
        for s in &sites {
            assert!(site_block_rules(s).iter().all(|r| tail.contains(r)), "{s}");
        }
    }

    #[test]
    fn blocked_target_decides() {
        let set: HashSet<String> = ["example.com".to_string()].into();
        assert_eq!(
            blocked_target("https://x.example.com/a", &set).as_deref(),
            Some("example.com")
        );
        for dot in ["http://example.com./", "https://www.example.com.:443/"] {
            assert_eq!(
                blocked_target(dot, &set).as_deref(),
                Some("example.com"),
                "{dot}"
            );
        }
        let idn: HashSet<String> = ["xn--bcher-kva.de".to_string()].into();
        assert_eq!(
            blocked_target("https://www.Bücher.de/x", &idn).as_deref(),
            Some("xn--bcher-kva.de")
        );
        for no in [
            "about:blank",
            "safnet://newtab",
            "https://ok.org",
            "ftp://example.com/",
        ] {
            assert_eq!(blocked_target(no, &set), None, "{no}");
        }
    }

    fn valid_list(marker: &str) -> String {
        let mut s = String::from("[Adblock Plus 2.0]\n");
        for i in 0..1000 {
            s.push_str(&format!("||{marker}{i}.example^\n"));
        }
        s
    }

    #[test]
    fn ping_rule_goes_last() {
        let json = to_webkit_json(&["||ads.example^\n@@||ads.example^$document\n"]).unwrap();
        let rules: serde_json::Value =
            serde_json::from_str(&with_ping_block(&json).unwrap()).unwrap();
        let rules = rules.as_array().unwrap();
        assert!(rules.len() >= 2);
        let last = rules.last().unwrap();
        assert_eq!(last["trigger"]["resource-type"][0], "ping");
        assert_eq!(last["action"]["type"], "block");
        let alone: serde_json::Value =
            serde_json::from_str(&with_ping_block("[]").unwrap()).unwrap();
        let ping: serde_json::Value = serde_json::from_str(PING_RULE).unwrap();
        assert_eq!(alone, serde_json::json!([ping]));
        assert!(with_ping_block("nonsense").is_err());
    }

    #[test]
    fn converts_a_few_rules() {
        let json = to_webkit_json(&["||ads.example^\n##.banner\n"]).unwrap();
        let rules: serde_json::Value = serde_json::from_str(&json).unwrap();
        let rules = rules.as_array().unwrap();
        assert!(rules.iter().any(|r| {
            r["trigger"]["url-filter"]
                .as_str()
                .is_some_and(|f| f.contains(r"ads\.example"))
        }));
        assert!(rules.iter().any(|r| {
            r["action"]["type"] == "css-display-none"
                && r["action"]["selector"]
                    .as_str()
                    .is_some_and(|s| s.contains(".banner"))
        }));
    }

    #[test]
    fn matcher_blocks_trackers() {
        let m = Matcher::new(&["||tracker.example^"]);
        assert!(m.blocked(
            "https://tracker.example/t.js",
            "https://news.org/",
            "script"
        ));
        assert!(!m.blocked("https://news.org/app.js", "https://news.org/", "script"));
    }

    #[test]
    fn blocked_hosts_counts() {
        let m = Matcher::new(&["||tracker.example^\n||ads.example^"]);
        let res = [
            ("https://ads.example/a.png", "image"),
            ("https://tracker.example/t.js", "script"),
            ("https://tracker.example/u.js", "script"),
            ("https://news.org/app.js", "script"),
        ]
        .map(|(u, k)| (u.to_string(), k.to_string()));
        assert_eq!(
            blocked_hosts(&m, "https://news.org/", &res),
            vec![
                ("tracker.example".to_string(), 2),
                ("ads.example".to_string(), 1)
            ]
        );
    }

    #[test]
    fn bad_download_keeps_old() {
        let dir = tempfile::tempdir().unwrap();
        let lists = Lists {
            dir: dir.path().to_path_buf(),
        };
        let good = valid_list("good");
        lists.accept_download("easylist", &good).unwrap();
        assert_eq!(lists.current()[0], good);
        assert!(lists.accept_download("easylist", "<html>oops").is_err());
        assert_eq!(lists.current()[0], good);
        assert_eq!(lists.current()[1], EASYPRIVACY);
    }

    #[test]
    fn due_after_a_week() {
        let lists = Lists {
            dir: PathBuf::from("/nonexistent"),
        };
        let n = 1_000_000_000;
        let day = 24 * 60 * 60;
        assert!(lists.due(None, n));
        assert!(!lists.due(Some(n), n + 6 * day));
        assert!(lists.due(Some(n), n + 7 * day));
    }

    #[test]
    fn cap_keeps_exceptions() {
        let list = "||a.example^\n||b.example^\n||c.example^\n@@||ok.example^\n";
        let json = to_webkit_json_capped(&[list], 3).unwrap();
        let rules: Vec<serde_json::Value> = serde_json::from_str(&json).unwrap();
        assert_eq!(rules.len(), 3);
        let kinds: Vec<_> = rules
            .iter()
            .map(|r| r["action"]["type"].as_str().unwrap())
            .collect();
        assert_eq!(
            kinds,
            ["block", "ignore-previous-rules", "ignore-previous-rules"]
        );
        assert!(
            rules[1]["trigger"]["url-filter"]
                .as_str()
                .unwrap()
                .contains(r"ok\.example")
        );
        let last = &rules[2]["trigger"];
        assert_eq!(last["url-filter"], ".*");
        assert_eq!(last["resource-type"], serde_json::json!(["document"]));
        assert_eq!(last["load-type"], serde_json::json!(["first-party"]));
    }

    #[test]
    fn ping_rule_fits_under_the_cap() {
        let list = "||a.example^\n||b.example^\n||c.example^\n||d.example^\n";
        let rules: Vec<serde_json::Value> =
            serde_json::from_str(&webkit_filter_with_capped(&[list], &[], 3).unwrap()).unwrap();
        assert_eq!(rules.len(), 3);
        assert_eq!(rules[2]["trigger"]["resource-type"][0], "ping");
    }

    #[test]
    fn bom_prefixed_download_accepted_without_the_bom() {
        let dir = tempfile::tempdir().unwrap();
        let lists = Lists {
            dir: dir.path().to_path_buf(),
        };
        let good = valid_list("bom");
        lists
            .accept_download("easyprivacy", &format!("\u{feff}{good}"))
            .unwrap();
        assert_eq!(lists.current()[1], good);
    }

    #[test]
    fn each_list_refreshes_on_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let lists = Lists {
            dir: dir.path().to_path_buf(),
        };
        let good = valid_list("p");
        let got = lists.refresh(|url| {
            if url.contains("easyprivacy") {
                Ok(good.clone())
            } else {
                Err(anyhow!("offline"))
            }
        });
        assert_eq!(
            got,
            Refreshed {
                some: true,
                all: false
            }
        );
        assert_eq!(lists.current()[0], EASYLIST);
        assert_eq!(lists.current()[1], good);
    }

    #[test]
    fn bundled_lists_convert() {
        let json = to_webkit_json(&[EASYLIST, EASYPRIVACY]).unwrap();
        let rules: Vec<serde_json::Value> = serde_json::from_str(&json).unwrap();
        assert!(rules.len() > 10_000, "only {} rules", rules.len());
    }
}
