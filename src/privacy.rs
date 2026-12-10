use std::collections::HashSet;

use crate::site::{host_of, site_of};

/// Whether third-party cookies are refused or allowed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThirdParty {
    Refuse,
    Allow,
}

/// Domains (as WebKit names them, possibly with a leading `.`) whose site isn't kept.
pub fn to_forget(data_domains: &[String], kept: &HashSet<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    data_domains
        .iter()
        .filter(|d| !kept.contains(&site_of(d.strip_prefix('.').unwrap_or(d))))
        .filter(|d| seen.insert(d.as_str()))
        .cloned()
        .collect()
}

/// The site of the host named in a sign-in script message `{"host":"…"}`.
pub fn signin_site(message: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(message).ok()?;
    let host = v.get("host")?.as_str()?;
    (!host.is_empty()).then(|| site_of(host))
}

/// The site a sign-in message names, when it is the site of the tab's top page
/// `top_url` (a frame of another site can't make itself kept).
pub fn top_signin_site(message: &str, top_url: &str) -> Option<String> {
    let site = signin_site(message)?;
    let top = host_of(top_url).map(|h| site_of(&h))?;
    (site == top).then_some(site)
}

/// The `(url, kind)` items of a resources script message; malformed input gives nothing.
pub fn resources(message: &str) -> Vec<(String, String)> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(message) else {
        return Vec::new();
    };
    let Some(items) = v.get("items").and_then(|i| i.as_array()) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let pair = item.as_array()?;
            let url = pair.first()?.as_str()?;
            let kind = pair.get(1).and_then(|k| k.as_str()).unwrap_or("other");
            if !is_http(url) || host_of(url).is_none() {
                return None;
            }
            let kind = match kind {
                "script" | "image" | "stylesheet" | "sub_frame" => kind,
                _ => "other",
            };
            Some((url.to_string(), kind.to_string()))
        })
        .collect()
}

fn is_http(url: &str) -> bool {
    let lower = url.get(..8).unwrap_or(url).to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

/// Third-party cookies are allowed only while the current tab's site is allowed.
pub fn cookie_policy(current_site: &str, allowed: &HashSet<String>) -> ThirdParty {
    if allowed.contains(current_site) {
        ThirdParty::Allow
    } else {
        ThirdParty::Refuse
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(items: &[&str]) -> HashSet<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn forget_everything_not_kept() {
        let domains: Vec<String> = [
            ".google.com",
            "mail.google.com",
            "ads.tracker.net",
            "bank.co.uk",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let kept = set(&["google.com", "bank.co.uk"]);
        assert_eq!(to_forget(&domains, &kept), vec!["ads.tracker.net"]);
    }

    #[test]
    fn forget_keeps_names_and_drops_duplicates() {
        let domains: Vec<String> = [".ads.net", "ads.net", ".ads.net"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(
            to_forget(&domains, &HashSet::new()),
            vec![".ads.net", "ads.net"]
        );
    }

    #[test]
    fn signin_message_gives_site() {
        assert_eq!(
            signin_site(r#"{"host":"accounts.google.com"}"#).as_deref(),
            Some("google.com")
        );
        assert_eq!(signin_site("garbage"), None);
        assert_eq!(signin_site(r#"{"host":""}"#), None);
        assert_eq!(signin_site(r#"{"other":"x"}"#), None);
    }

    #[test]
    fn signin_counts_only_for_the_top_site() {
        let msg = r#"{"host":"accounts.google.com"}"#;
        assert_eq!(
            top_signin_site(msg, "https://mail.google.com/x").as_deref(),
            Some("google.com")
        );
        // a frame of another site reports its own host: not kept
        assert_eq!(top_signin_site(msg, "https://news.com/"), None);
        assert_eq!(top_signin_site(msg, ""), None);
        assert_eq!(top_signin_site("garbage", "https://google.com/"), None);
    }

    #[test]
    fn resources_parse() {
        let msg = r#"{"page":"https://a.com/","items":[
            ["https://cdn.x.com/a.js","script"],
            ["https://x.com/p.png","image"],
            ["https://x.com/f","weird"],
            ["data:image/png;base64,AAA","image"],
            ["blob:https://a.com/1","other"]]}"#;
        assert_eq!(
            resources(msg),
            vec![
                ("https://cdn.x.com/a.js".to_string(), "script".to_string()),
                ("https://x.com/p.png".to_string(), "image".to_string()),
                ("https://x.com/f".to_string(), "other".to_string()),
            ]
        );
        assert!(resources("not json").is_empty());
        assert!(resources(r#"{"page":"x"}"#).is_empty());
    }

    #[test]
    fn allowed_site_allows_third_party() {
        let allowed = set(&["bank.co.uk"]);
        assert_eq!(cookie_policy("bank.co.uk", &allowed), ThirdParty::Allow);
        assert_eq!(cookie_policy("news.com", &allowed), ThirdParty::Refuse);
        assert_eq!(cookie_policy("", &allowed), ThirdParty::Refuse);
    }

    #[test]
    fn scripts_ship_with_their_handler_names() {
        assert!(include_str!("../data/signin.js").contains("safnetSignin"));
        // Only a password the person typed in counts (no script-filled field).
        assert!(include_str!("../data/signin.js").contains("typed.has(f)"));
        assert!(include_str!("../data/resources.js").contains("safnetResources"));
    }
}
