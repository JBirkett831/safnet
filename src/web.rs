//! WebKit glue: network sessions, web views with their settings, filter and scripts.

use std::cell::RefCell;
use std::collections::HashSet;
use std::path::Path;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::Duration;

use gtk::{gdk, gio, glib};

use webkit6::prelude::*;
use webkit6::soup;
use webkit6::{
    BackForwardListItem, CookieAcceptPolicy, CookiePersistentStorage, NavigationPolicyDecision,
    NavigationType, NetworkSession, PolicyDecision, PolicyDecisionType, ResponsePolicyDecision,
    Settings, URISchemeRequest, URISchemeResponse, UserContentFilter, UserContentInjectedFrames,
    UserContentManager, UserScript, UserScriptInjectionTime, WebContext, WebView,
};

use crate::app::App;
use crate::blocked_page;
use crate::blocking;
use crate::maps::details::{self, Details, Spacer};
use crate::maps::places::OsmId;
use crate::maps::{self, MapsReq};
use crate::newtab;
use crate::place_window::Places;
use crate::search;
use crate::search_page::{self, SearchReq};
use crate::store::Store;
use crate::thumb;

use crate::privacy::ThirdParty;

/// Identifier of the compiled EasyList + EasyPrivacy filter in the filter store.
pub const FILTER_ID: &str = "safnet-lists";
/// Identifier of the filter with only the blocked sites' rules (for allowed sites).
pub const BLOCKS_ID: &str = "safnet-blocks";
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

/// Serves safnet://newtab (the new tab page, with `store`'s bookmarks),
/// safnet://blocked, safnet://search and safnet://thumb to every view: all of
/// them use the default web context, whichever session they're in. Searches
/// and thumbnails are fetched off the main thread. Maps selections and place
/// actions go to `app`; place pages come from `places`.
pub fn register_pages(store: Rc<Store>, places: Rc<RefCell<Places>>, app: Weak<App>) {
    let Some(context) = WebContext::default() else {
        return;
    };
    // Web pages can't show or frame our pages.
    if let Some(security) = context.security_manager() {
        security.register_uri_scheme_as_display_isolated("safnet");
    }
    let tiles = Arc::new(maps::tiles::Source::online(
        glib::user_data_dir().join("safnet"),
    ));
    let spacer = Arc::new(Spacer::default());
    context.register_uri_scheme("safnet", move |req| {
        let uri = req.uri().map(|u| u.to_string()).unwrap_or_default();
        if let Some(page) = maps::parse(&uri) {
            match page {
                MapsReq::Select(sel) => serve_select(req, sel, &app),
                // A place page's buttons never load: the place view's
                // decide-policy takes them (see `place_navigation`).
                MapsReq::Act { .. } => {
                    finish_error(req, gio::IOErrorEnum::PermissionDenied, "Not a Maps page")
                }
                MapsReq::Place(id) => serve_place(req, id, &places, &spacer),
                page => serve_maps(req, page, &tiles, &store),
            }
        } else if let Some(search) = search_page::parse_uri(&uri) {
            serve_search(req, search, &store);
        } else if uri.starts_with("safnet://thumb?") {
            serve_thumb(req, &uri, store.blocked());
        } else if uri.trim_end_matches('/') == "safnet://newtab" {
            finish_html(req, newtab::html(&store.bookmarks()));
        } else if let Some(site) = blocked_page::page_site(&uri) {
            finish_html(req, blocked_page::html(&site));
        } else {
            finish_error(req, gio::IOErrorEnum::NotFound, "No such SafNet page");
        }
    });
}

/// Tiles and the TileJSON are fetched on a worker thread; a failure is an
/// error reply (MapLibre leaves that tile blank).
fn serve_maps(
    req: &URISchemeRequest,
    page: MapsReq,
    tiles: &Arc<maps::tiles::Source>,
    store: &Store,
) {
    match page {
        MapsReq::View(at) => {
            let view = req.web_view();
            let uri = view.as_ref().and_then(|v| v.uri());
            if !maps::endpoint_allowed(uri.as_deref(), maps::Endpoint::View) {
                finish_error(req, gio::IOErrorEnum::PermissionDenied, "Not a Maps page");
                return;
            }
            if !is_private(view.as_ref())
                && let Err(e) = store.set_pref("maps_view", &at.to_string())
            {
                eprintln!("safnet: maps view: {e}");
            }
            finish_no_content(req);
        }
        MapsReq::Asset(name) => match maps::asset(name) {
            Some((bytes, content_type)) => {
                finish_map_data(req, glib::Bytes::from_static(bytes), content_type)
            }
            None => finish_error(req, gio::IOErrorEnum::NotFound, "No such SafNet page"),
        },
        MapsReq::Glyphs { stack, range } => match maps::glyphs::get(&stack, &range) {
            Some(bytes) => finish_map_data(
                req,
                glib::Bytes::from_static(bytes),
                "application/x-protobuf",
            ),
            None => finish_error(req, gio::IOErrorEnum::NotFound, "No such glyphs"),
        },
        MapsReq::TileJson => {
            let (req, tiles) = (req.clone(), tiles.clone());
            glib::spawn_future_local(async move {
                match gio::spawn_blocking(move || tiles.tilejson()).await {
                    Ok(Ok(json)) => finish_map_data(
                        &req,
                        glib::Bytes::from_owned(json.into_bytes()),
                        "application/json",
                    ),
                    other => map_failed(&req, other.map(|r| r.map(drop))),
                }
            });
        }
        MapsReq::Tile(tile) => {
            let (req, tiles) = (req.clone(), tiles.clone());
            glib::spawn_future_local(async move {
                match gio::spawn_blocking(move || tiles.tile(tile)).await {
                    Ok(Ok(bytes)) => finish_map_data(
                        &req,
                        glib::Bytes::from_owned(bytes),
                        "application/x-protobuf",
                    ),
                    other => map_failed(&req, other.map(|r| r.map(drop))),
                }
            });
        }
        MapsReq::Region(r) => serve_region(req, r, tiles),
        MapsReq::Spike => finish_html(req, maps::SPIKE_HTML.replace("{CSP}", maps::CSP)),
        MapsReq::SpikeJs => finish_bytes(req, maps::SPIKE_JS.into(), "text/javascript"),
        MapsReq::SpikeGeojson => finish_bytes(req, maps::SPIKE_GEOJSON.into(), "application/json"),
        MapsReq::Select(_) | MapsReq::Act { .. } | MapsReq::Place(_) => {
            finish_error(req, gio::IOErrorEnum::NotFound, "No such SafNet page")
        }
    }
}

/// Saved regions: only from a normal Maps page; the work runs off the main
/// thread.
fn serve_region(req: &URISchemeRequest, r: maps::RegionReq, tiles: &Arc<maps::tiles::Source>) {
    use maps::RegionReq;
    let view = req.web_view();
    let uri = view.as_ref().and_then(|v| v.uri());
    if !maps::endpoint_allowed(uri.as_deref(), maps::Endpoint::Region)
        || !maps::region_allowed(is_private(view.as_ref()))
    {
        finish_error(req, gio::IOErrorEnum::PermissionDenied, "Not a Maps page");
        return;
    }
    if let RegionReq::Estimate(b) = &r {
        let json = match maps::regions::estimate(b) {
            Ok(e) => serde_json::json!({
                "tiles": e.tiles,
                "bytes": e.bytes,
                "text": maps::estimate_text(e),
            }),
            Err(_) => serde_json::json!({"too_big": true}),
        };
        finish_map_data(
            req,
            glib::Bytes::from_owned(json.to_string().into_bytes()),
            "application/json",
        );
        return;
    }
    let (req, regions) = (req.clone(), tiles.regions().clone());
    glib::spawn_future_local(async move {
        let work = gio::spawn_blocking(move || -> anyhow::Result<Option<serde_json::Value>> {
            Ok(match r {
                RegionReq::Estimate(_) => None,
                RegionReq::Save { bbox, name } => {
                    Some(serde_json::json!({"id": regions.start(&name, bbox)?}))
                }
                RegionReq::List => {
                    let list: Vec<_> = regions
                        .list()
                        .into_iter()
                        .map(|g| {
                            serde_json::json!({
                                "id": g.id,
                                "name": g.name,
                                "tiles": g.tiles,
                                "done": g.done,
                                "bytes": g.bytes,
                                "running": regions.is_running(&g.id),
                                "bbox": [g.bbox.west, g.bbox.south, g.bbox.east, g.bbox.north],
                            })
                        })
                        .collect();
                    Some(serde_json::json!({"regions": list}))
                }
                RegionReq::Remove(id) => {
                    regions.remove(&id)?;
                    None
                }
            })
        })
        .await;
        match work {
            Ok(Ok(Some(json))) => finish_map_data(
                &req,
                glib::Bytes::from_owned(json.to_string().into_bytes()),
                "application/json",
            ),
            Ok(Ok(None)) => finish_no_content(&req),
            other => map_failed(&req, other.map(|r| r.map(drop))),
        }
    });
}

/// A Maps page's selection: checked, answered with 204, then done by the
/// app on the main loop.
fn serve_select(req: &URISchemeRequest, sel: maps::Selection, app: &Weak<App>) {
    let view = req.web_view();
    let shows = view.as_ref().and_then(|v| v.uri()).map(|u| u.to_string());
    let Some(view) =
        view.filter(|_| maps::endpoint_allowed(shows.as_deref(), maps::Endpoint::Select))
    else {
        finish_error(req, gio::IOErrorEnum::PermissionDenied, "Not a Maps page");
        return;
    };
    finish_no_content(req);
    let app = app.clone();
    glib::idle_add_local_once(move || {
        if let Some(app) = app.upgrade() {
            app.select_place(&view, sel);
        }
    });
}

/// How long and how much a place lookup may take.
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(10);
const LOOKUP_MAX: usize = 300 * 1024;

/// A place page: the selected place, with its OpenStreetMap details once
/// looked up (on a worker thread, a second apart); without them if that fails.
fn serve_place(
    req: &URISchemeRequest,
    id: OsmId,
    places: &Rc<RefCell<Places>>,
    spacer: &Arc<Spacer>,
) {
    // Private and normal windows know their places apart.
    let key = maps::place_key(is_private(req.web_view().as_ref()), &id);
    let (seed, cached) = {
        let p = places.borrow();
        (p.seed(&key), p.details(&key))
    };
    let Some(seed) = seed else {
        finish_error(req, gio::IOErrorEnum::NotFound, "No such place");
        return;
    };
    if let Some(d) = cached {
        finish_html(req, maps::place_page::html(&seed, Some(&d)));
        return;
    }
    let (req, places, spacer) = (req.clone(), places.clone(), spacer.clone());
    glib::spawn_future_local(async move {
        let got = gio::spawn_blocking(move || -> anyhow::Result<Details> {
            spacer.wait();
            let bytes = maps::net::get(&details::lookup_url(&id), LOOKUP_MAX, LOOKUP_TIMEOUT)?;
            details::parse(&String::from_utf8_lossy(&bytes))
        })
        .await;
        let found = match got {
            Ok(Ok(d)) => {
                places.borrow_mut().cache_details(key, d.clone());
                Some(d)
            }
            Ok(Err(e)) => {
                if crate::app::debugging() {
                    eprintln!("safnet: place details: {e:#}");
                }
                None
            }
            Err(_) => None,
        };
        finish_html(&req, maps::place_page::html(&seed, found.as_ref()));
    });
}

fn map_failed(
    req: &URISchemeRequest,
    result: Result<anyhow::Result<()>, Box<dyn std::any::Any + Send>>,
) {
    if let Ok(Err(e)) = result
        && crate::app::debugging()
    {
        eprintln!("safnet: maps: {e:#}");
    }
    finish_error(req, gio::IOErrorEnum::Failed, "No map data");
}

fn finish_bytes(req: &URISchemeRequest, bytes: Vec<u8>, content_type: &str) {
    finish_glib_bytes(req, glib::Bytes::from_owned(bytes), content_type);
}

fn finish_glib_bytes(req: &URISchemeRequest, bytes: glib::Bytes, content_type: &str) {
    let len = bytes.len() as i64;
    let stream = gio::MemoryInputStream::from_bytes(&bytes);
    req.finish(&stream, len, Some(content_type));
}

/// A thumbnail, with a policy that lets it do nothing if opened on its own.
fn finish_thumb(req: &URISchemeRequest, bytes: Vec<u8>, content_type: &str) {
    let bytes = glib::Bytes::from_owned(bytes);
    let len = bytes.len() as i64;
    let stream = gio::MemoryInputStream::from_bytes(&bytes);
    let response = URISchemeResponse::new(&stream, len);
    response.set_status(200, Some("OK"));
    response.set_content_type(content_type);
    let headers = soup::MessageHeaders::new(soup::MessageHeadersType::Response);
    headers.append("Content-Security-Policy", thumb::CSP);
    response.set_http_headers(headers);
    req.finish_with_response(&response);
}

/// Map data for the Maps page, which lives at `safnet://search`: another
/// origin than `safnet://maps`, so the reply names it for CORS.
fn finish_map_data(req: &URISchemeRequest, bytes: glib::Bytes, content_type: &str) {
    let len = bytes.len() as i64;
    let stream = gio::MemoryInputStream::from_bytes(&bytes);
    finish_map_response(
        req,
        &URISchemeResponse::new(&stream, len),
        200,
        content_type,
    );
}

/// An empty 204 reply, for the page's fire-and-forget requests.
fn finish_no_content(req: &URISchemeRequest) {
    let stream = gio::MemoryInputStream::new();
    finish_map_response(req, &URISchemeResponse::new(&stream, 0), 204, "text/plain");
}

fn finish_map_response(
    req: &URISchemeRequest,
    response: &URISchemeResponse,
    status: u32,
    content_type: &str,
) {
    response.set_status(status, None);
    response.set_content_type(content_type);
    let headers = soup::MessageHeaders::new(soup::MessageHeadersType::Response);
    headers.append("Access-Control-Allow-Origin", "safnet://search");
    response.set_http_headers(headers);
    req.finish_with_response(response);
}

/// Whether `view` is in the private session; unknown counts as private.
fn is_private(view: Option<&WebView>) -> bool {
    view.and_then(|v| v.network_session())
        .is_none_or(|s| s.is_ephemeral())
}

fn finish_html(req: &URISchemeRequest, page: String) {
    finish_bytes(req, page.into_bytes(), "text/html");
}

fn finish_error(req: &URISchemeRequest, code: gio::IOErrorEnum, message: &str) {
    let mut e = glib::Error::new(code, message);
    req.finish_error(&mut e);
}

/// The results page; the service is asked on a worker thread (no network
/// work for Shopping or an empty query).
fn serve_search(req: &URISchemeRequest, search: SearchReq, store: &Store) {
    if search.tab == search::Tab::Maps {
        serve_map_search(req, search, store);
        return;
    }
    let blocked = store.blocked();
    if search.tab.category().is_none() || search.q.trim().is_empty() {
        finish_html(req, search_page::html(&search, None, &blocked));
        return;
    }
    let socket = search::socket_path();
    let req = req.clone();
    glib::spawn_future_local(async move {
        let page = gio::spawn_blocking(move || {
            let hits = search::query_starting(
                &socket,
                &search.q,
                search.tab,
                search.page,
                search::start_service,
            );
            search_page::html(&search, Some(&hits), &blocked)
        })
        .await;
        match page {
            Ok(page) => finish_html(&req, page),
            Err(_) => finish_error(&req, gio::IOErrorEnum::Failed, "Search failed"),
        }
    });
}

/// The Maps tab: the map alone for an empty query, else the places from the
/// service (asked on a worker thread). A private page gets no last view.
fn serve_map_search(req: &URISchemeRequest, search: SearchReq, store: &Store) {
    let private = is_private(req.web_view().as_ref());
    let last = (!private)
        .then(|| store.pref("maps_view"))
        .flatten()
        .and_then(|s| maps::MapView::parse(&s));
    if search.q.trim().is_empty() {
        finish_html(req, maps::page::html(&search, None, private, last));
        return;
    }
    let socket = search::socket_path();
    let req = req.clone();
    glib::spawn_future_local(async move {
        let page = gio::spawn_blocking(move || {
            let places = search::query_json_starting(
                &socket,
                &search.q,
                search.tab,
                search.page,
                search::start_service,
            )
            .and_then(|json| maps::places::parse(&json));
            maps::page::html(&search, Some(&places), private, last)
        })
        .await;
        match page {
            Ok(page) => finish_html(&req, page),
            Err(_) => finish_error(&req, gio::IOErrorEnum::Failed, "Search failed"),
        }
    });
}

/// A thumbnail for the results page, fetched on a worker thread; never from
/// (or through) a blocked site.
fn serve_thumb(req: &URISchemeRequest, uri: &str, blocked: HashSet<String>) {
    let Some(url) = thumb::parse_uri(uri).and_then(|u| thumb::check_url(&u)) else {
        finish_error(req, gio::IOErrorEnum::InvalidArgument, "Not a web image");
        return;
    };
    if blocking::blocked_target(&url, &blocked).is_some() {
        finish_error(req, gio::IOErrorEnum::PermissionDenied, "Blocked site");
        return;
    }
    let req = req.clone();
    glib::spawn_future_local(async move {
        let image = gio::spawn_blocking(move || {
            thumb::fetch(&url, |u| blocking::blocked_target(u, &blocked).is_none())
        })
        .await;
        match image {
            Ok(Ok((bytes, content_type))) => finish_thumb(&req, bytes, &content_type),
            Ok(Err(e)) => {
                if crate::app::debugging() {
                    eprintln!("safnet: thumbnail: {e:#}");
                }
                finish_error(&req, gio::IOErrorEnum::Failed, "No thumbnail")
            }
            Err(_) => finish_error(&req, gio::IOErrorEnum::Failed, "No thumbnail"),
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

/// Whether a user-media request is granted: only the microphone, alone, for a
/// site the person allowed. WebKit can't grant part of a request, so asking for
/// the camera too is refused. Screen sharing (`display`, with or without its
/// sound) is always refused.
pub fn user_media_decision(audio: bool, video: bool, display: bool, site_allowed: bool) -> bool {
    audio && !video && !display && site_allowed
}

/// Whether a refused request earns the dot's "asked for the microphone" hint:
/// only when it wanted the microphone and the site isn't allowed (an allowed
/// site refused for asking for the camera too can't be helped by Allow, nor
/// is a screen share).
pub fn mic_hint(audio: bool, display: bool, site_allowed: bool) -> bool {
    audio && !display && !site_allowed
}

fn settings() -> Settings {
    let s = Settings::new();
    // DNS prefetching is always off in WebKitGTK 2.54 and its setter, like the
    // hyperlink-auditing one, is a deprecated no-op; `ping=` is blocked by
    // `blocking::PING_RULE` in the content filter instead.
    s.set_enable_developer_extras(false);
    s.set_enable_back_forward_navigation_gestures(true);
    // WebRTC on; WebKit hands out mDNS ICE candidates, so local IPs aren't exposed.
    s.set_enable_webrtc(true);
    // getUserMedia exists only with media streams on (off by default in
    // WebKitGTK); each request still needs the person's per-site yes.
    s.set_enable_media_stream(true);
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

/// What `decide-policy` asks the view's window about blocked sites.
pub trait Guard {
    /// The blocked site `uri` belongs to, if any, and whether the view's filter
    /// already has that site's rules.
    fn check(&self, view: &WebView, uri: &str) -> Option<(String, bool)>;
    /// A navigation to `uri` on the blocked `site` was stopped: show the blocked page.
    fn stopped(&self, view: &WebView, uri: &str, site: &str);
    /// The blocked page's Unblock button was clicked for `site`.
    fn unblock(&self, site: &str);
    /// The address of the page the view last committed (what it shows; during a
    /// back/forward WebKit already reports the target as the view's address).
    fn shows(&self, view: &WebView) -> String;
    /// A back/forward from the blocked page was turned past blocked addresses:
    /// go to `item`, or to the new tab page when None.
    fn skip(&self, view: &WebView, item: Option<BackForwardListItem>);
}

/// What happens to a navigation to a blocked site.
#[derive(Debug, PartialEq, Eq)]
pub enum Stop {
    /// Let it go: the content filter stops it (a failed page load shows the blocked page).
    Pass,
    /// Stop it quietly.
    Ignore,
    /// Stop it and show the blocked page in the view.
    Show,
}

/// Whether a navigation to `uri` is surely the page's own, not a frame's. A view
/// already showing `uri` (`view_uri`) is loading a typed address or following
/// the page's own redirect. A back/forward or reload to an address in the view's
/// `history` (its current item and its whole back and forward lists) moves the
/// page itself (and a page-cache restore makes no request the filter could
/// stop); WebKit gives a
/// frame its page's load type too, so a frame's address, not in the history,
/// doesn't count.
pub fn page_navigation(
    view_uri: Option<&str>,
    history: &[String],
    uri: &str,
    kind: NavigationType,
) -> bool {
    view_uri == Some(uri)
        || (matches!(kind, NavigationType::BackForward | NavigationType::Reload)
            && history.iter().any(|h| h == uri))
}

/// Where a back/forward from the blocked page to a blocked address goes instead.
#[derive(Debug, PartialEq, Eq)]
pub enum Skip {
    /// The history item at this index.
    To(usize),
    /// No allowed page that way: the new tab page.
    NewTab,
}

const BLOCKED_PAGE: &str = "safnet://blocked?";

/// A back/forward to the blocked `target` while the view `shows` the blocked
/// page: on past the target, the same way, to the first address that is neither
/// `blocked` nor a blocked page. `history` holds the view's addresses, oldest
/// first, `current` the current one's index. WebKit may already have made the
/// target current when it asks; then the move came from the nearest item
/// holding the page shown (on a tie, the later one: Back is the usual move).
/// None when the view doesn't show the blocked page, or `target` isn't in the
/// history (a frame's).
pub fn skip_blocked(
    history: &[String],
    shows: &str,
    current: usize,
    target: &str,
    blocked: impl Fn(&str) -> bool,
) -> Option<Skip> {
    if !shows.starts_with(BLOCKED_PAGE) {
        return None;
    }
    let nearest = |to: usize, want: &str| {
        (0..history.len())
            .filter(|&i| i != to && history[i] == want)
            .min_by_key(|&i| (i.abs_diff(to), std::cmp::Reverse(i)))
    };
    let (at, from) = if history.get(current)? == target {
        (current, nearest(current, shows)?)
    } else {
        (nearest(current, target)?, current)
    };
    let allowed = |i: &usize| !history[*i].starts_with(BLOCKED_PAGE) && !blocked(&history[*i]);
    let to = if from > at {
        (0..=at).rev().find(allowed)
    } else {
        (at..history.len()).find(allowed)
    };
    Some(to.map_or(Skip::NewTab, Skip::To))
}

/// `view`'s history items, oldest first, with their addresses, and the index
/// of the current one.
fn history_of(view: &WebView) -> (Vec<Option<BackForwardListItem>>, Vec<String>, usize) {
    let Some(list) = view.back_forward_list() else {
        return (Vec::new(), Vec::new(), 0);
    };
    let back = list.back_list().len() as i32;
    let forward = list.forward_list().len() as i32;
    let items: Vec<_> = (-back..=forward).map(|i| list.nth_item(i)).collect();
    // Every item keeps its place, so indexes match the items'.
    let uris = items
        .iter()
        .map(|item| {
            item.as_ref()
                .and_then(|i| i.uri())
                .map(|u| u.to_string())
                .unwrap_or_default()
        })
        .collect();
    (items, uris, back as usize)
}

/// WebKit doesn't say whether a navigation is the page's or a frame's, so a
/// frame must never be answered by replacing the page. When it is surely the
/// `page`'s ([`page_navigation`]) the blocked page shows. Otherwise, once the filter has the site it tells them apart
/// (only the page's own load fails); until then only a click shows the blocked
/// page. New windows to a blocked site never open.
pub fn stop(new_window: bool, page: bool, covered: bool, gesture: bool) -> Stop {
    if new_window {
        Stop::Ignore
    } else if page {
        Stop::Show
    } else if covered {
        Stop::Pass
    } else if gesture {
        Stop::Show
    } else {
        Stop::Ignore
    }
}

/// A web view in the right session, with the filter (if compiled yet) and our scripts.
/// `related` is the opener for views a page asks for (target=_blank, window.open).
pub fn new_view(
    sessions: &Sessions,
    private: bool,
    filter: Option<&UserContentFilter>,
    related: Option<&WebView>,
    guard: Box<dyn Guard>,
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
    view.connect_decide_policy(move |view, decision, kind| {
        decide_policy(view, decision, kind, guard.as_ref())
    });
    view
}

/// What a place view does with a navigation.
#[derive(Debug, PartialEq, Eq)]
pub enum PlaceNav {
    /// Its own page loads.
    Load,
    /// A button: the action is done in Rust and the page stays.
    Act(maps::ActKind, OsmId),
    Refuse,
}

/// A place view's navigation to `uri`: its own page loads; a button press
/// (the person's click, never a new window) is an action; nothing else goes.
pub fn place_navigation(uri: &str, new_window: bool, gesture: bool) -> PlaceNav {
    if new_window || !place_navigation_allowed(uri) {
        return PlaceNav::Refuse;
    }
    if uri.starts_with("safnet://place?") {
        return PlaceNav::Load;
    }
    match maps::parse(uri) {
        Some(MapsReq::Act { what, id }) if gesture => PlaceNav::Act(what, id),
        _ => PlaceNav::Refuse,
    }
}

/// A place drop's view: in the opener's session, no scripts, and it goes
/// nowhere but its own page; its buttons call `on_act` and never load.
pub fn place_view(
    sessions: &Sessions,
    private: bool,
    on_act: impl Fn(&WebView, maps::ActKind, OsmId) + 'static,
) -> WebView {
    let s = Settings::new();
    s.set_enable_javascript(false);
    s.set_enable_developer_extras(false);
    let view = WebView::builder()
        .settings(&s)
        .network_session(sessions.get(private))
        .build();
    let paper = 250.0 / 255.0;
    view.set_background_color(&gdk::RGBA::new(paper, paper, 248.0 / 255.0, 1.0));
    view.connect_decide_policy(move |view, decision, kind| {
        let new_window = kind == PolicyDecisionType::NewWindowAction;
        if !new_window && kind != PolicyDecisionType::NavigationAction {
            return false;
        }
        let Some(action) = decision
            .downcast_ref::<NavigationPolicyDecision>()
            .and_then(|d| d.navigation_action())
        else {
            decision.ignore();
            return true;
        };
        let uri = action
            .request()
            .and_then(|r| r.uri())
            .map(|u| u.to_string())
            .unwrap_or_default();
        match place_navigation(&uri, new_window, action.is_user_gesture()) {
            PlaceNav::Load => false,
            PlaceNav::Act(what, id) => {
                decision.ignore();
                on_act(view, what, id);
                true
            }
            PlaceNav::Refuse => {
                decision.ignore();
                true
            }
        }
    });
    view
}

/// Where a place drop's view may go: its own page and its buttons.
pub fn place_navigation_allowed(uri: &str) -> bool {
    uri.starts_with("safnet://place?") || uri.starts_with("safnet://maps/act?")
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

/// File-share and remote-file schemes: handed to the system they would mount a
/// share or connect out with the person's credentials, so they're refused.
const REFUSED_SCHEMES: [&str; 16] = [
    "smb", "cifs", "nfs", "afp", "sftp", "ssh", "fish", "ftp", "ftps", "dav", "davs", "webdav",
    "webdavs", "network", "mtp", "afc",
];

/// Whether a link to `uri` is for a file share (refused, never opened).
pub fn refused_outside(uri: &str) -> bool {
    uri.split_once(':')
        .is_some_and(|(s, _)| REFUSED_SCHEMES.contains(&s.to_ascii_lowercase().as_str()))
}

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
/// the person clicked to other schemes open in their app; blocked sites are
/// stopped (see [`stop`]) and the blocked page's Unblock is answered.
fn decide_policy(
    view: &WebView,
    decision: &PolicyDecision,
    kind: PolicyDecisionType,
    guard: &dyn Guard,
) -> bool {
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
            let from = view.uri();
            if let Some(site) = blocked_page::unblock_target(&uri, from.as_deref()) {
                decision.ignore();
                // Only the person's click, never a script on the page.
                if action.is_user_gesture() {
                    guard.unblock(&site);
                }
                return true;
            }
            if let Some((site, covered)) = guard.check(view, &uri) {
                let new_window = kind == PolicyDecisionType::NewWindowAction;
                let kind_of = action.navigation_type();
                let (items, history, current) = history_of(view);
                // Back/forward from the blocked page (as right after "Block this
                // site"): on past the blocked addresses, not onto them again.
                if !new_window
                    && kind_of == NavigationType::BackForward
                    && let Some(to) =
                        skip_blocked(&history, &guard.shows(view), current, &uri, |u| {
                            guard.check(view, u).is_some()
                        })
                {
                    if crate::app::debugging() {
                        eprintln!("safnet: {kind:?} (BackForward) to blocked {uri}: {to:?}");
                    }
                    decision.ignore();
                    let item = match to {
                        Skip::To(i) => items.into_iter().nth(i).flatten(),
                        Skip::NewTab => None,
                    };
                    guard.skip(view, item);
                    return true;
                }
                let page = page_navigation(from.as_deref(), &history, &uri, kind_of);
                let what = stop(new_window, page, covered, action.is_user_gesture());
                if crate::app::debugging() {
                    eprintln!("safnet: {kind:?} ({kind_of:?}) to blocked {uri}: {what:?}");
                }
                match what {
                    Stop::Pass => return false,
                    Stop::Ignore => decision.ignore(),
                    Stop::Show => {
                        decision.ignore();
                        guard.stopped(view, &uri, &site);
                    }
                }
                return true;
            }
            if !opens_outside(&uri) {
                return false;
            }
            // Only a click or key press opens another app; a page can't on its own.
            // File shares never.
            if action.is_user_gesture() && !refused_outside(&uri) {
                let ctx = gdk::Display::default().map(|d| d.app_launch_context());
                if let Err(e) = gio::AppInfo::launch_default_for_uri(&uri, ctx.as_ref()) {
                    // The scheme only: the address can hold anything.
                    let scheme = uri.split_once(':').map_or("", |(s, _)| s);
                    eprintln!("safnet: opening a {scheme}: link: {e}");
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

/// Puts `filter` on a view in place of the ones it had (`None`: no filter).
pub fn set_filter(view: &WebView, filter: Option<&UserContentFilter>) {
    if let Some(content) = view.user_content_manager() {
        content.remove_filter_by_id(FILTER_ID);
        content.remove_filter_by_id(BLOCKS_ID);
        if let Some(filter) = filter {
            content.add_filter(filter);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn place_buttons_act_without_loading() {
        let n1 = OsmId::parse("N1").unwrap();
        let act = "safnet://maps/act?do=copy&id=N1";
        assert_eq!(
            place_navigation(act, false, true),
            PlaceNav::Act(maps::ActKind::Copy, n1)
        );
        // Not the person's press, a new window, or a bad button: nothing.
        assert_eq!(place_navigation(act, false, false), PlaceNav::Refuse);
        assert_eq!(place_navigation(act, true, true), PlaceNav::Refuse);
        assert_eq!(
            place_navigation("safnet://maps/act?do=rm&id=N1", false, true),
            PlaceNav::Refuse
        );
        assert_eq!(
            place_navigation("safnet://place?id=N1", false, false),
            PlaceNav::Load
        );
        assert_eq!(
            place_navigation("safnet://place?id=N1", true, true),
            PlaceNav::Refuse
        );
        for uri in [
            "https://a.com",
            "safnet://newtab",
            "safnet://maps/select?id=N1",
        ] {
            assert_eq!(
                place_navigation(uri, false, true),
                PlaceNav::Refuse,
                "{uri}"
            );
        }
    }

    #[test]
    fn place_navigation_allowed_only_to_place_pages() {
        assert!(place_navigation_allowed("safnet://place?id=N1"));
        assert!(place_navigation_allowed("safnet://maps/act?do=web&id=N1"));
        for uri in [
            "https://a.com",
            "safnet://newtab",
            "safnet://maps/select?id=N1",
            "safnet://search?q=x&tab=maps",
            "javascript:alert(1)",
            "about:blank",
        ] {
            assert!(!place_navigation_allowed(uri), "{uri}");
        }
    }

    #[test]
    fn user_media_decision_allows_only_the_microphone_of_allowed_sites() {
        assert!(user_media_decision(true, false, false, true));
        // WebKit can't grant half a request: mic + camera is refused.
        assert!(!user_media_decision(true, true, false, true));
        assert!(!user_media_decision(false, true, false, true));
        assert!(!user_media_decision(true, false, false, false));
    }

    #[test]
    fn screen_share_is_always_refused() {
        // getDisplayMedia, with or without its sound, even on an allowed site.
        for audio in [false, true] {
            for video in [false, true] {
                for allowed in [false, true] {
                    assert!(!user_media_decision(audio, video, true, allowed));
                    // Allow microphone wouldn't help: no hint.
                    assert!(!mic_hint(audio, true, allowed));
                }
            }
        }
    }

    #[test]
    fn only_a_refused_unallowed_microphone_is_hinted() {
        // Not allowed yet: the dot can offer Allow.
        assert!(mic_hint(true, false, false));
        // Allowed, refused for asking for the camera too: Allow wouldn't help.
        assert!(!mic_hint(true, false, true));
        assert!(!mic_hint(false, false, false));
    }

    #[test]
    fn stopping_navigations_to_blocked_sites() {
        // New windows never open.
        for (page, covered, gesture) in [(false, false, false), (true, true, true)] {
            assert_eq!(stop(true, page, covered, gesture), Stop::Ignore);
        }
        // Surely the page's own load (typed, or its redirect): the blocked page,
        // even though the filter would stop it (a redirect it only blanks).
        assert_eq!(stop(false, true, true, false), Stop::Show);
        assert_eq!(stop(false, true, false, false), Stop::Show);
        // The compiled filter has the site: let it stop the load (frames quietly,
        // the page with a load failure that shows the blocked page).
        assert_eq!(stop(false, false, true, false), Stop::Pass);
        assert_eq!(stop(false, false, true, true), Stop::Pass);
        // Not compiled in yet: a click is the page's own link; anything else may
        // be a frame, which must not replace the page.
        assert_eq!(stop(false, false, false, true), Stop::Show);
        assert_eq!(stop(false, false, false, false), Stop::Ignore);
    }

    #[test]
    fn history_and_typed_loads_are_the_pages_own() {
        use NavigationType::*;
        let target = "https://bad.com/x";
        let other = Some("https://ok.org/");
        let history = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let page_back = history(&["https://ok.org/", "https://ok.org/a", target]);
        let no_back = history(&["https://ok.org/", "https://ok.org/a"]);
        // Back/forward (any number of steps) and reload to a page in the view's
        // history move the page itself (and may restore it from the page cache,
        // which no filter sees).
        assert!(page_navigation(other, &page_back, target, BackForward));
        assert!(page_navigation(other, &page_back, target, Reload));
        // A frame loaded again with its page (WebKit gives it the page's load
        // type) is not in the page's history: never the page's own.
        assert!(!page_navigation(other, &no_back, target, BackForward));
        assert!(!page_navigation(other, &no_back, target, Reload));
        // A typed address or the page's own redirect: the view already shows it.
        assert!(page_navigation(Some(target), &no_back, target, Other));
        // Anything else may be a frame's, even with the address in history.
        assert!(!page_navigation(other, &page_back, target, Other));
        assert!(!page_navigation(other, &page_back, target, LinkClicked));
        assert!(!page_navigation(None, &page_back, target, FormSubmitted));
    }

    #[test]
    fn back_from_the_blocked_page_skips_blocked_history() {
        let v = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let bad = |u: &str| u.contains("bad.com");
        let page = "safnet://blocked?site=bad%2Ecom";
        let x = "https://bad.com/x";
        // Hijacked to bad.com, blocked it, Back. WebKit has already made the
        // target current when it asks: on past bad.com to the page before.
        let h = v(&["https://ok.org/", x, page]);
        assert_eq!(skip_blocked(&h, page, 1, x, bad), Some(Skip::To(0)));
        // The same while the blocked page is still current.
        assert_eq!(skip_blocked(&h, page, 2, x, bad), Some(Skip::To(0)));
        // Past several blocked items and blocked pages too.
        let h = v(&[
            "https://ok.org/a",
            "https://ok.org/",
            "https://a.bad.com/",
            page,
            x,
            page,
        ]);
        assert_eq!(skip_blocked(&h, page, 4, x, bad), Some(Skip::To(1)));
        // history.go(-2) from the blocked page onto a blocked item: on from there.
        let h = v(&["https://ok.org/", x, "https://ok.org/b", page]);
        assert_eq!(skip_blocked(&h, page, 1, x, bad), Some(Skip::To(0)));
        assert_eq!(skip_blocked(&h, page, 3, x, bad), Some(Skip::To(0)));
        // Forward works the same.
        let h = v(&[page, x, "https://ok.org/c"]);
        assert_eq!(skip_blocked(&h, page, 1, x, bad), Some(Skip::To(2)));
        // Nothing allowed that way: the new tab page.
        let h = v(&[page, x, page]);
        assert_eq!(skip_blocked(&h, page, 1, x, bad), Some(Skip::NewTab));
        // Not from the blocked page (Back from an allowed page): no skip, the
        // blocked page shows as usual, even with a blocked page next to it.
        let h = v(&["https://ok.org/", x, "https://ok.org/b"]);
        assert_eq!(skip_blocked(&h, "https://ok.org/b", 1, x, bad), None);
        let h = v(&[page, x, "https://ok.org/b"]);
        assert_eq!(skip_blocked(&h, "https://ok.org/b", 1, x, bad), None);
        // Not a history item (a frame's): not a history move at all.
        let h = v(&["https://ok.org/", page]);
        assert_eq!(skip_blocked(&h, page, 1, x, bad), None);
    }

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
        // File shares are outside but refused, never handed to the system.
        for uri in [
            "smb://nas/share",
            "SFTP://me@host/",
            "dav://a.org/x",
            "davs://a.org/x",
            "nfs://h/e",
            "ftp://a.org/f",
        ] {
            assert!(opens_outside(uri) && refused_outside(uri), "{uri}");
        }
        for uri in [
            "mailto:me@a.org",
            "https://a.org/",
            "smbx://a",
            "zoommtg://z",
        ] {
            assert!(!refused_outside(uri), "{uri}");
        }
    }
}
