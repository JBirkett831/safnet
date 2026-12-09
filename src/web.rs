//! WebKit glue: network sessions, web views with their settings, filter and scripts.

use std::path::Path;
use std::rc::Rc;

use gtk::{gdk, gio, glib};

use webkit6::prelude::*;
use webkit6::{
    CookieAcceptPolicy, CookiePersistentStorage, NavigationPolicyDecision, NetworkSession,
    PolicyDecision, PolicyDecisionType, ResponsePolicyDecision, Settings, UserContentFilter,
    UserContentInjectedFrames, UserContentManager, UserScript, UserScriptInjectionTime, WebContext,
    WebView,
};

use crate::newtab;
use crate::store::Store;

use crate::privacy::ThirdParty;

/// Identifier of the compiled EasyList + EasyPrivacy filter in the filter store.
pub const FILTER_ID: &str = "safnet-lists";
/// Our scripts run in their own JS world, so pages can't call our message handlers.
const WORLD: &str = "safnet";
const SIGNIN_JS: &str = include_str!("../data/signin.js");
const RESOURCES_JS: &str = include_str!("../data/resources.js");
const SCROLL_JS: &str = include_str!("../data/scroll.js");

pub struct Sessions {
    pub normal: NetworkSession,
    pub private: NetworkSession,
}

impl Sessions {
    /// The normal session keeps data under `data_dir`; the private one keeps nothing.
    pub fn new(data_dir: &Path, cache_dir: &Path) -> Sessions {
        let normal = NetworkSession::new(data_dir.join("web").to_str(), cache_dir.to_str());
        if let (Some(cookies), Some(path)) = (
            normal.cookie_manager(),
            data_dir.join("cookies.sqlite").to_str(),
        ) {
            cookies.set_persistent_storage(path, CookiePersistentStorage::Sqlite);
        }
        let private = NetworkSession::new_ephemeral();
        for session in [&normal, &private] {
            set_third_party(session, ThirdParty::Refuse);
            session.set_itp_enabled(true);
            if let Some(data) = session.website_data_manager() {
                data.set_favicons_enabled(true);
            }
        }
        Sessions { normal, private }
    }

    pub fn get(&self, private: bool) -> &NetworkSession {
        if private { &self.private } else { &self.normal }
    }
}

/// Serves safnet://newtab (the new tab page, with `store`'s bookmarks) to every
/// view: all of them use the default web context, whichever session they're in.
pub fn register_newtab(store: Rc<Store>) {
    let Some(context) = WebContext::default() else {
        return;
    };
    // Web pages can't show or frame our pages.
    if let Some(security) = context.security_manager() {
        security.register_uri_scheme_as_display_isolated("safnet");
    }
    context.register_uri_scheme("safnet", move |req| {
        let uri = req.uri().map(|u| u.to_string()).unwrap_or_default();
        if uri.trim_end_matches('/') == "safnet://newtab" {
            let page = glib::Bytes::from_owned(newtab::html(&store.bookmarks()).into_bytes());
            let len = page.len() as i64;
            let stream = gio::MemoryInputStream::from_bytes(&page);
            req.finish(&stream, len, Some("text/html"));
        } else {
            let mut e = glib::Error::new(gio::IOErrorEnum::NotFound, "No such SafNet page");
            req.finish_error(&mut e);
        }
    });
}

/// WebKit's cookie policy is per session.
pub fn set_third_party(session: &NetworkSession, policy: ThirdParty) {
    if let Some(cookies) = session.cookie_manager() {
        cookies.set_accept_policy(match policy {
            ThirdParty::Refuse => CookieAcceptPolicy::NoThirdParty,
            ThirdParty::Allow => CookieAcceptPolicy::Always,
        });
    }
}

/// WebKit features (by identifier) we turn off: speculative fetches of pages not visited.
const FEATURES_OFF: [&str; 2] = ["LinkPrefetch", "SpeculationRulesPrefetch"];

fn settings() -> Settings {
    let s = Settings::new();
    // DNS prefetching is always off in WebKitGTK 2.54 and its setter, like the
    // hyperlink-auditing one, is a deprecated no-op; `ping=` is blocked by
    // `blocking::PING_RULE` in the content filter instead.
    s.set_enable_developer_extras(false);
    s.set_enable_back_forward_navigation_gestures(true);
    // WebRTC on; WebKit hands out mDNS ICE candidates, so local IPs aren't exposed.
    s.set_enable_webrtc(true);
    if let Some(features) = Settings::all_features() {
        for feature in (0..features.length()).filter_map(|i| features.get(i)) {
            if feature
                .identifier()
                .is_some_and(|id| FEATURES_OFF.contains(&id.as_str()))
            {
                s.set_feature_enabled(&feature, false);
            }
        }
    }
    s
}

/// A web view in the right session, with the filter (if compiled yet) and our scripts.
/// `related` is the opener for views a page asks for (target=_blank, window.open).
pub fn new_view(
    sessions: &Sessions,
    private: bool,
    filter: Option<&UserContentFilter>,
    related: Option<&WebView>,
) -> WebView {
    let content = UserContentManager::new();
    if let Some(filter) = filter {
        content.add_filter(filter);
    }
    for (source, frames) in [
        (SIGNIN_JS, UserContentInjectedFrames::AllFrames),
        (RESOURCES_JS, UserContentInjectedFrames::TopFrame),
        (SCROLL_JS, UserContentInjectedFrames::TopFrame),
    ] {
        content.add_script(&UserScript::for_world(
            source,
            frames,
            UserScriptInjectionTime::End,
            WORLD,
            &[],
            &[],
        ));
    }
    for name in ["safnetSignin", "safnetResources", "safnetScroll"] {
        content.register_script_message_handler(name, Some(WORLD));
    }
    let builder = WebView::builder()
        .settings(&settings())
        .user_content_manager(&content);
    let view = match related {
        // A related view shares its opener's web process and session.
        Some(opener) => builder.related_view(opener).build(),
        None => builder.network_session(sessions.get(private)).build(),
    };
    view.connect_decide_policy(decide_policy);
    view
}

/// Schemes the web view handles itself; links to any other go to the system.
const OWN_SCHEMES: [&str; 8] = [
    "http",
    "https",
    "about",
    "data",
    "blob",
    "safnet",
    "file",
    "javascript",
];

/// Whether a link to `uri` is for another app (mailto:, tel:, …).
pub fn opens_outside(uri: &str) -> bool {
    let Some((scheme, _)) = uri.split_once(':') else {
        return false;
    };
    let valid = scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    valid && !OWN_SCHEMES.contains(&scheme.to_ascii_lowercase().as_str())
}

/// Pages the view can't show are downloaded (WebKit would drop them); links
/// the person clicked to other schemes open in their app.
fn decide_policy(_: &WebView, decision: &PolicyDecision, kind: PolicyDecisionType) -> bool {
    match kind {
        PolicyDecisionType::Response => {
            let Some(response) = decision.downcast_ref::<ResponsePolicyDecision>() else {
                return false;
            };
            let empty = response
                .response()
                .is_some_and(|r| matches!(r.status_code(), 204 | 205));
            // WebKit shows the rest (or downloads an attachment). A frame's file
            // can't raise a save dialog by itself.
            if response.is_mime_type_supported() || empty || !response.is_main_frame_main_resource()
            {
                return false;
            }
            decision.download();
            true
        }
        PolicyDecisionType::NavigationAction | PolicyDecisionType::NewWindowAction => {
            let Some(action) = decision
                .downcast_ref::<NavigationPolicyDecision>()
                .and_then(|d| d.navigation_action())
            else {
                return false;
            };
            let uri = action
                .request()
                .and_then(|r| r.uri())
                .map(|u| u.to_string())
                .unwrap_or_default();
            if !opens_outside(&uri) {
                return false;
            }
            // Only a click or key press opens another app; a page can't on its own.
            if action.is_user_gesture() {
                let ctx = gdk::Display::default().map(|d| d.app_launch_context());
                if let Err(e) = gio::AppInfo::launch_default_for_uri(&uri, ctx.as_ref()) {
                    eprintln!("safnet: opening {uri}: {e}");
                }
            }
            decision.ignore();
            true
        }
        _ => false,
    }
}

/// Calls `f` with the text our script posts to the handler `name`.
pub fn on_message(view: &WebView, name: &str, f: impl Fn(&str) + 'static) {
    if let Some(content) = view.user_content_manager() {
        content.connect_script_message_received(Some(name), move |_, v| f(&v.to_str()));
    }
}

/// Puts the filter on (`Some`) or takes it off (`None`) a view.
pub fn set_filter(view: &WebView, filter: Option<&UserContentFilter>) {
    if let Some(content) = view.user_content_manager() {
        content.remove_filter_by_id(FILTER_ID);
        if let Some(filter) = filter {
            content.add_filter(filter);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn other_schemes_open_outside() {
        for uri in [
            "mailto:me@a.org",
            "tel:+441234",
            "MAILTO:x@y",
            "magnet:?xt=urn:btih:abc",
            "zoommtg://zoom.us/join",
        ] {
            assert!(opens_outside(uri), "{uri}");
        }
        for uri in [
            "https://a.org/",
            "HTTP://a.org",
            "about:blank",
            "data:text/html,hi",
            "blob:https://a.org/1",
            "safnet://newtab",
            "file:///home/me/a.html",
            "javascript:void(0)",
            "",
            "no-scheme-here",
        ] {
            assert!(!opens_outside(uri), "{uri}");
        }
    }
}
