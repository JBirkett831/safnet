//! WebKit glue: network sessions, web views with their settings, filter and scripts.

use std::path::Path;

use webkit6::prelude::*;
use webkit6::{
    CookieAcceptPolicy, CookiePersistentStorage, NetworkSession, Settings, UserContentFilter,
    UserContentInjectedFrames, UserContentManager, UserScript, UserScriptInjectionTime, WebView,
};

use crate::privacy::ThirdParty;

/// Identifier of the compiled EasyList + EasyPrivacy filter in the filter store.
pub const FILTER_ID: &str = "safnet-lists";
/// Our scripts run in their own JS world, so pages can't call our message handlers.
const WORLD: &str = "safnet";
const SIGNIN_JS: &str = include_str!("../data/signin.js");
const RESOURCES_JS: &str = include_str!("../data/resources.js");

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
    for name in ["safnetSignin", "safnetResources"] {
        content.register_script_message_handler(name, Some(WORLD));
    }
    let builder = WebView::builder()
        .settings(&settings())
        .user_content_manager(&content);
    match related {
        // A related view shares its opener's web process and session.
        Some(opener) => builder.related_view(opener).build(),
        None => builder.network_session(sessions.get(private)).build(),
    }
}

/// Calls `signin` / `resources` with the JSON text each script posts.
pub fn on_messages(
    view: &WebView,
    signin: impl Fn(&str) + 'static,
    resources: impl Fn(&str) + 'static,
) {
    let Some(content) = view.user_content_manager() else {
        return;
    };
    content.connect_script_message_received(Some("safnetSignin"), move |_, v| signin(&v.to_str()));
    content.connect_script_message_received(Some("safnetResources"), move |_, v| {
        resources(&v.to_str())
    });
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
