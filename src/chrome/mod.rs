//! The glass bar, tab beads, hover names and the popups above the bar,
//! drawn over the page in the window's Overlay.

use std::cell::{Cell, OnceCell, RefCell};
use std::rc::{Rc, Weak};

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib};
use webkit6::prelude::*;

use crate::downloads::{self, RowAction};
use crate::keys::Action;
use crate::outline::{self, Layout, Outline, Rect};
use crate::panels::{self, PanelAction};
use crate::window::BrowserWindow;

mod draw;
mod field;
mod geom;

use draw::point;
pub use geom::*;

const CSS: &str = "
.safnet-panel { padding: 8px; }
.safnet-panel label { color: #444; font-size: 13px; }
.safnet-chrome.dark .safnet-panel label { color: #eee; }
.safnet-panel .heading { font-weight: bold; padding: 2px 10px 4px; }
.safnet-panel .dim { opacity: 0.6; font-size: 11px; }
.safnet-panel .row { padding: 1px 10px; }
.safnet-panel separator { margin: 4px 6px; background: alpha(#888, 0.3); }
.safnet-panel button { background: none; border: none; box-shadow: none; outline: none;
  padding: 4px 10px; border-radius: 10px; min-height: 0; }
.safnet-panel button:hover, .safnet-panel button:focus-visible, .safnet-panel button.selected
  { background: alpha(#000, 0.07); }
.safnet-chrome.dark .safnet-panel button:hover, .safnet-chrome.dark .safnet-panel button:focus-visible,
.safnet-chrome.dark .safnet-panel button.selected { background: alpha(#fff, 0.12); }
.safnet-panel button.destructive label { color: #c0392b; }
.safnet-panel entry { margin: 4px 6px; background: alpha(#000, 0.05); border: none;
  box-shadow: none; outline: none; border-radius: 10px; color: #444; font-size: 13px; }
.safnet-chrome.dark .safnet-panel entry { background: alpha(#fff, 0.08); color: #eee; }
.safnet-panel entry.error { box-shadow: inset 0 0 0 1px #c0392b; }
.safnet-field { background: none; color: #444; font-size: 13px; }
.safnet-chrome.dark .safnet-field { color: #eee; }
";

#[derive(Clone, Default)]
struct BeadInfo {
    name: String,
    colour: Option<[u8; 3]>,
    loading: bool,
}

/// What the chrome shows, gathered from the window on refresh.
#[derive(Clone, Default)]
struct Info {
    tabs: Vec<BeadInfo>,
    current: Option<usize>,
    url: String,
    back: bool,
    forward: bool,
    blocked: usize,
    /// The page was refused the microphone.
    asked: bool,
    bookmarked: bool,
    private: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
enum Mode {
    #[default]
    View,
    Edit,
    Find,
}

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
enum Popup {
    #[default]
    None,
    Suggest,
    Blocked,
    /// The blocked sites list.
    BlockedSites,
    Search,
    Confirm,
    Downloads,
    /// The first-run default browser question (or its failure note).
    Default,
}

#[derive(Clone, Copy, PartialEq)]
struct Key {
    w: f64,
    h: f64,
    o: Outline,
    tabs: usize,
    shown: bool,
    downloading: bool,
    scroll: f64,
}

#[derive(Default)]
struct State {
    info: Info,
    outline: Option<Outline>,
    /// The layout at tuck 0, and what it was computed for.
    cache: Option<(Key, Layout)>,
    scroll: f64,
    tuck: f64,
    /// Tuck animation: from, to, start (monotonic µs).
    anim: Option<(f64, f64, i64)>,
    hovered: Option<usize>,
    /// The last pointer position over the window, in chrome coordinates.
    pointer: Option<(f64, f64)>,
    mode: Mode,
    popup: Popup,
    popup_rect: Option<Rect>,
    suggestions: Vec<(String, String)>,
    sel: Option<usize>,
    /// Matches found by the find field.
    found: Option<u32>,
    badge_w: f64,
    dark: bool,
    beads_hidden: bool,
    download: Option<f64>,
    /// The current tab whose bead was last scrolled into view.
    followed: Option<usize>,
    /// The site the blocked panel was opened for.
    panel_site: String,
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Chrome {
        pub(super) win: RefCell<Weak<BrowserWindow>>,
        pub(super) st: RefCell<State>,
        pub(super) text: OnceCell<gtk::Text>,
        pub(super) popup: RefCell<Option<gtk::Widget>>,
        pub(super) paintable: OnceCell<gtk::WidgetPaintable>,
        /// A stand-in page covers the pages: the glass blurs its colour, not them.
        pub(super) covered: Cell<bool>,
        pub(super) tick: RefCell<Option<gtk::TickCallbackId>>,
        pub(super) finder: RefCell<Option<(webkit6::FindController, Vec<glib::SignalHandlerId>)>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Chrome {
        const NAME: &'static str = "SafnetChrome";
        type Type = super::Chrome;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Chrome {
        fn dispose(&self) {
            if let Some(t) = self.text.get() {
                t.unparent();
            }
            if let Some(p) = self.popup.take() {
                p.unparent();
            }
            if let Some(p) = self.paintable.get() {
                p.set_widget(gtk::Widget::NONE);
            }
        }
    }

    impl WidgetImpl for Chrome {
        fn measure(&self, _: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            (0, 0, -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, _baseline: i32) {
            self.obj().allocate(f64::from(width), f64::from(height));
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            self.obj().draw(snapshot);
        }

        fn contains(&self, x: f64, y: f64) -> bool {
            self.obj().hit_at(x, y).is_some()
        }
    }
}

glib::wrapper! {
    /// The bar, beads and panels, laid over the page; only its controls take input.
    pub struct Chrome(ObjectSubclass<imp::Chrome>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Chrome {
    /// Chrome over `stack`, whose picture it blurs behind the glass.
    pub fn new(stack: &gtk::Stack) -> Chrome {
        let c: Chrome = glib::Object::new();
        c.add_css_class("safnet-chrome");
        let p = gtk::WidgetPaintable::new(Some(stack));
        let weak = c.downgrade();
        p.connect_invalidate_contents(move |_| {
            if let Some(c) = weak.upgrade() {
                c.queue_draw();
            }
        });
        let _ = c.imp().paintable.set(p);
        let text = gtk::Text::new();
        text.add_css_class("safnet-field");
        text.set_visible(false);
        text.set_parent(&c);
        let _ = c.imp().text.set(text);
        c.connect_input();
        c
    }

    /// Ties the chrome to its window: pointer, click-away, theme, prefs.
    pub fn attach(&self, w: &Rc<BrowserWindow>) {
        *self.imp().win.borrow_mut() = Rc::downgrade(w);
        install_css();
        let hidden = w.main_store().pref("beads_hidden").as_deref() == Some("1");
        {
            let mut st = self.st();
            st.beads_hidden = hidden;
            // Hidden with Ctrl+H last time: start with the bar away too.
            st.tuck = rest_tuck(hidden, false);
        }

        let motion = gtk::EventControllerMotion::new();
        motion.set_propagation_phase(gtk::PropagationPhase::Capture);
        let me = self.downgrade();
        let win = w.window.clone();
        motion.connect_motion(move |_, x, y| {
            if let Some(c) = me.upgrade()
                && let Some(p) = win.compute_point(&c, &point(x, y))
            {
                c.pointer(f64::from(p.x()), f64::from(p.y()));
            }
        });
        let me = self.downgrade();
        motion.connect_leave(move |_| {
            if let Some(c) = me.upgrade() {
                c.set_hovered(None);
            }
        });
        w.window.add_controller(motion);

        let away = gtk::GestureClick::new();
        away.set_button(0);
        away.set_propagation_phase(gtk::PropagationPhase::Capture);
        let me = self.downgrade();
        let win = w.window.clone();
        away.connect_pressed(move |_, _, x, y| {
            if let Some(c) = me.upgrade()
                && let Some(p) = win.compute_point(&c, &point(x, y))
            {
                c.pressed_anywhere(f64::from(p.x()), f64::from(p.y()));
            }
        });
        w.window.add_controller(away);

        self.watch_theme();
        self.downloads_changed();
        #[cfg(debug_assertions)]
        self.debug_panel();
        self.refresh();
    }

    fn st(&self) -> std::cell::RefMut<'_, State> {
        self.imp().st.borrow_mut()
    }

    fn win(&self) -> Option<Rc<BrowserWindow>> {
        self.imp().win.borrow().upgrade()
    }

    fn text(&self) -> &gtk::Text {
        self.imp().text.get().expect("text made in new")
    }

    /// Uses the drop's real outline (from meniscus) instead of the inscribed circle.
    pub fn set_outline(&self, o: Outline) {
        self.st().outline = Some(o);
        self.queue_allocate();
        self.queue_draw();
    }

    /// Download progress 0..1 for the progress bead; None hides it.
    pub fn set_download(&self, fraction: Option<f64>) {
        self.st().download = fraction;
        self.queue_allocate();
        self.queue_draw();
    }

    /// Redraws from the window's state (tabs, page, blocked count, bookmark).
    pub fn refresh(&self) {
        let Some(w) = self.win() else { return };
        let info = gather(&w);
        let switched = {
            let mut st = self.st();
            let switched = st.info.current != info.current;
            st.info = info;
            switched
        };
        if switched && self.st().mode != Mode::View {
            self.leave(false);
        }
        self.measure_badge();
        self.update_tone_class();
        self.follow_current();
        self.ensure_tick();
        self.queue_allocate();
        self.queue_draw();
    }

    /// The layout at tuck 0 for the current size, cached.
    fn base_layout(&self) -> Option<Layout> {
        let (w, h) = (f64::from(self.width()), f64::from(self.height()));
        if w <= 0.0 || h <= 0.0 {
            return None;
        }
        let mut st = self.st();
        let key = Key {
            w,
            h,
            o: st.outline.unwrap_or(Outline::inscribed(w, h)),
            tabs: st.info.tabs.len(),
            shown: !st.beads_hidden,
            downloading: st.download.is_some(),
            scroll: st.scroll,
        };
        if let Some((k, l)) = &st.cache
            && *k == key
        {
            return Some(l.clone());
        }
        let l = outline::layout(
            &key.o,
            w,
            h,
            key.tabs,
            key.shown,
            key.downloading,
            0.0,
            key.scroll,
        );
        st.scroll = st.scroll.min(l.bead_scroll_max);
        st.cache = Some((key, l.clone()));
        Some(l)
    }

    fn layout_now(&self) -> Option<Layout> {
        let l = self.base_layout()?;
        let tuck = self.imp().st.borrow().tuck;
        Some(if tuck > 0.0 { tucked(&l, tuck) } else { l })
    }

    /// Scrolls the bead row to the current tab's bead when the current tab changed.
    fn follow_current(&self) {
        let Some(l) = self.base_layout() else { return };
        let mut st = self.st();
        if st.followed == st.info.current {
            return;
        }
        st.followed = st.info.current;
        if let Some(i) = st.info.current {
            st.scroll = keep_visible(&l, st.scroll, i);
        }
    }

    fn hit_at(&self, x: f64, y: f64) -> Option<Hit> {
        let l = self.layout_now()?;
        let st = self.imp().st.borrow();
        if st.tuck > 0.5 {
            return None;
        }
        hit(
            &l,
            &bar_parts(l.bar, st.badge_w),
            st.scroll,
            st.hovered,
            x,
            y,
        )
    }

    fn connect_input(&self) {
        let click = gtk::GestureClick::new();
        click.set_button(0);
        let me = self.downgrade();
        click.connect_released(move |g, _, x, y| {
            if let Some(c) = me.upgrade() {
                c.clicked(g.current_button(), x, y);
            }
        });
        self.add_controller(click);

        let wheel = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::BOTH_AXES);
        let me = self.downgrade();
        wheel.connect_scroll(move |ctl, dx, dy| {
            let Some(c) = me.upgrade() else {
                return glib::Propagation::Proceed;
            };
            let step = if ctl.unit() == gdk::ScrollUnit::Wheel {
                30.0
            } else {
                1.0
            };
            let over = c.imp().st.borrow().pointer;
            match over.and_then(|(x, y)| c.hit_at(x, y)) {
                Some(Hit::Bead(_) | Hit::Close(_) | Hit::Plus | Hit::Progress | Hit::Row) => {
                    c.scroll_row((dx + dy) * step);
                    glib::Propagation::Stop
                }
                _ => glib::Propagation::Proceed,
            }
        });
        self.add_controller(wheel);

        let text = self.text();
        let me = self.downgrade();
        text.connect_changed(move |_| {
            if let Some(c) = me.upgrade() {
                c.text_changed();
            }
        });
        let me = self.downgrade();
        text.connect_activate(move |_| {
            if let Some(c) = me.upgrade() {
                c.enter(false);
            }
        });
        let keys = gtk::EventControllerKey::new();
        // Before GtkText's own bindings see the arrows.
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let me = self.downgrade();
        keys.connect_key_pressed(move |_, key, _, state| {
            let Some(c) = me.upgrade() else {
                return glib::Propagation::Proceed;
            };
            let shift = state.contains(gdk::ModifierType::SHIFT_MASK);
            match key {
                gdk::Key::Up | gdk::Key::Down => {
                    c.pick_step(key == gdk::Key::Down);
                    glib::Propagation::Stop
                }
                gdk::Key::Return | gdk::Key::KP_Enter if shift => {
                    c.enter(true);
                    glib::Propagation::Stop
                }
                _ => glib::Propagation::Proceed,
            }
        });
        text.add_controller(keys);
    }

    fn clicked(&self, button: u32, x: f64, y: f64) {
        let (Some(hit), Some(w)) = (self.hit_at(x, y), self.win()) else {
            return;
        };
        let tab = |i: usize| w.tabs.borrow().list().get(i).map(|t| t.id);
        match (hit, button) {
            (Hit::Bead(i), 2) | (Hit::Close(i), 1) => {
                if let Some(id) = tab(i) {
                    self.set_hovered(None);
                    w.close_tab(id);
                }
            }
            (Hit::Bead(i), 1) => {
                if let Some(id) = tab(i) {
                    w.switch_tab(id);
                }
            }
            (Hit::Plus, 1) => w.act(Action::NewTab),
            (Hit::Progress, 1) => {
                if self.imp().st.borrow().popup == Popup::Downloads {
                    self.close_popup();
                } else {
                    self.open_downloads();
                }
            }
            (Hit::Back, 1) => w.act(Action::Back),
            (Hit::Forward, 1) => w.act(Action::Forward),
            (Hit::Star, 1) => w.act(Action::Bookmark),
            (Hit::Address, 1) => {
                if self.imp().st.borrow().mode == Mode::View {
                    self.edit();
                }
            }
            (Hit::Badge, 1) if self.imp().st.borrow().mode != Mode::Find => {
                if self.imp().st.borrow().popup == Popup::Blocked {
                    self.close_popup();
                } else {
                    self.open_blocked();
                }
            }
            _ => {}
        }
    }

    /// A press anywhere in the window: closes popups and editing when it's elsewhere.
    fn pressed_anywhere(&self, x: f64, y: f64) {
        let Some(l) = self.layout_now() else { return };
        let (popup, rect, mode) = {
            let st = self.imp().st.borrow();
            (st.popup, st.popup_rect, st.mode)
        };
        let inside = |r: &Rect| x >= r.x && x <= r.x + r.w && y >= r.y && y <= r.y + r.h;
        if inside(&l.bar) || rect.as_ref().is_some_and(inside) {
            return;
        }
        if popup != Popup::None && popup != Popup::Suggest {
            self.close_popup();
        }
        if mode != Mode::View {
            self.leave(false);
        }
    }

    fn pointer(&self, x: f64, y: f64) {
        self.st().pointer = Some((x, y));
        let Some(base) = self.base_layout() else {
            return;
        };
        let tuck = self.imp().st.borrow().tuck;
        if tuck > 0.0 && near(&base.bar, x, y, NEAR_PX) {
            self.untuck();
        }
        let (s, hovered) = {
            let st = self.imp().st.borrow();
            (st.scroll, st.hovered)
        };
        self.set_hovered(if tuck == 0.0 {
            hover_at(&base, s, hovered, x, y)
        } else {
            None
        });
    }

    fn set_hovered(&self, h: Option<usize>) {
        let changed = {
            let mut st = self.st();
            std::mem::replace(&mut st.hovered, h) != h
        };
        if changed {
            self.queue_draw();
        }
    }

    fn scroll_row(&self, by: f64) {
        let Some(l) = self.base_layout() else { return };
        {
            let mut st = self.st();
            st.scroll = (st.scroll + by).clamp(0.0, l.bead_scroll_max);
            st.hovered = None;
        }
        self.queue_allocate();
        self.queue_draw();
    }

    /// Ctrl+H: hides or shows the beads and the bar, remembered.
    pub fn toggle_beads(&self) {
        let hidden = {
            let mut st = self.st();
            st.beads_hidden = !st.beads_hidden;
            st.hovered = None;
            st.followed = None;
            st.beads_hidden
        };
        if let Some(w) = self.win()
            && let Err(e) = w
                .main_store()
                .set_pref("beads_hidden", if hidden { "1" } else { "0" })
        {
            eprintln!("safnet: saving beads_hidden: {e}");
        }
        self.untuck();
        self.queue_allocate();
        self.queue_draw();
    }

    /// The page scrolled: down tucks the bar away, up brings it back.
    pub fn scrolled(&self, down: bool) {
        let idle = {
            let st = self.imp().st.borrow();
            st.mode == Mode::View && st.popup == Popup::None
        };
        if !down {
            self.untuck();
        } else if idle {
            self.tuck_to(1.0);
        }
    }

    /// Brings the bar back (pointer near, Ctrl+L, page load), unless Ctrl+H
    /// hid it and nothing needs it.
    pub fn untuck(&self) {
        self.tuck_to(self.rest());
    }

    /// Where the bar rests now (see `rest_tuck`).
    fn rest(&self) -> f64 {
        let st = self.imp().st.borrow();
        rest_tuck(
            st.beads_hidden,
            st.mode != Mode::View || st.popup != Popup::None,
        )
    }

    /// Done typing or with a panel: a hidden bar goes away again.
    fn settle(&self) {
        if self.rest() == 1.0 {
            self.tuck_to(1.0);
        }
    }

    fn tuck_to(&self, to: f64) {
        {
            let mut st = self.st();
            let target = st.anim.map_or(st.tuck, |a| a.1);
            if target == to {
                return;
            }
            st.anim = Some((st.tuck, to, glib::monotonic_time()));
            st.hovered = None;
        }
        self.ensure_tick();
    }

    /// Ticks while the bar moves or a tab loads (its bead shimmers).
    fn ensure_tick(&self) {
        let need = {
            let st = self.imp().st.borrow();
            st.anim.is_some() || (!st.beads_hidden && st.info.tabs.iter().any(|t| t.loading))
        };
        let mut tick = self.imp().tick.borrow_mut();
        if need && tick.is_none() {
            *tick = Some(self.add_tick_callback(|c, clock| c.tick(clock.frame_time())));
        }
    }

    fn tick(&self, now: i64) -> glib::ControlFlow {
        let go_on = {
            let mut st = self.st();
            if let Some((from, to, start)) = st.anim {
                let ms = (now - start) as f64 / 1000.0;
                st.tuck = tuck_at(from, to, ms);
                if ms >= TUCK_MS {
                    st.tuck = to;
                    st.anim = None;
                }
            }
            st.anim.is_some() || (!st.beads_hidden && st.info.tabs.iter().any(|t| t.loading))
        };
        self.queue_allocate();
        self.queue_draw();
        if go_on {
            glib::ControlFlow::Continue
        } else {
            self.imp().tick.borrow_mut().take();
            glib::ControlFlow::Break
        }
    }

    // -- address and find field --

    // -- popups --

    fn show_popup(&self, kind: Popup, widget: gtk::Widget) {
        if let Some(old) = self.imp().popup.take() {
            old.unparent();
        }
        widget.set_parent(self);
        *self.imp().popup.borrow_mut() = Some(widget.clone());
        self.st().popup = kind;
        if matches!(kind, Popup::Confirm | Popup::Default) {
            widget.child_focus(gtk::DirectionType::TabForward);
        }
        self.untuck();
        self.queue_allocate();
        self.queue_draw();
    }

    fn close_popup(&self) {
        if let Some(old) = self.imp().popup.take() {
            // The keyboard was in the panel: give it back to the page.
            let focused = self
                .root()
                .and_then(|r| r.focus())
                .is_some_and(|f| f == old || f.is_ancestor(&old));
            old.unparent();
            if focused && let Some(w) = self.win() {
                w.focus_page();
            }
        }
        {
            let mut st = self.st();
            st.popup = Popup::None;
            st.popup_rect = None;
        }
        self.settle();
        self.queue_allocate();
        self.queue_draw();
    }

    fn on_action(&self) -> panels::OnAction {
        let me = self.downgrade();
        Rc::new(move |a| {
            if let Some(c) = me.upgrade() {
                c.panel_action(a);
            }
        })
    }

    fn open_blocked(&self) {
        let Some(w) = self.win() else { return };
        self.open_blocked_for(&w.panel_site());
    }

    /// The blocked panel for `site`; its buttons act on that site even if the tab changes.
    fn open_blocked_for(&self, site: &str) {
        let Some(w) = self.win() else { return };
        self.st().panel_site = site.to_string();
        let allowed = w.allowed_sites().contains(site);
        let kept = w.main_store().kept().contains(site);
        let blocked = w.is_blocked(site);
        let mic = w.main_store().mic_allowed().contains(site);
        let actions = panels::blocked_actions(site, allowed, kept, w.private, blocked, mic);
        let widget = panels::blocked(&w.blocked(), w.mic_asked(), actions, self.on_action());
        self.show_popup(Popup::Blocked, widget);
    }

    fn open_blocked_sites(&self) {
        let Some(w) = self.win() else { return };
        let widget = panels::blocked_sites(&w.blocked_sites(), self.on_action());
        self.show_popup(Popup::BlockedSites, widget);
    }

    fn open_search(&self) {
        let Some(w) = self.win() else { return };
        let pref = w.main_store().pref("search");
        self.show_popup(
            Popup::Search,
            panels::search(pref.as_deref(), self.on_action()),
        );
    }

    /// Ctrl+Shift+Delete and "Forget everything…": asks first.
    pub fn confirm_forget(&self) {
        self.show_popup(Popup::Confirm, panels::confirm(self.on_action()));
    }

    /// The app's downloads changed: the bead, and the panel if it's open.
    pub fn downloads_changed(&self) {
        let Some(w) = self.win() else { return };
        self.set_download(downloads::bead(&w.downloads().list(), w.private));
        if self.imp().st.borrow().popup == Popup::Downloads {
            self.open_downloads();
        }
    }

    fn open_downloads(&self) {
        let Some(w) = self.win() else { return };
        let list = w.downloads();
        let items: Vec<_> = list
            .list()
            .into_iter()
            .enumerate()
            .filter(|(_, d)| d.private == w.private)
            .collect();
        self.show_popup(
            Popup::Downloads,
            panels::downloads(&items, self.on_action()),
        );
        list.mark_seen(w.private);
    }

    /// First run: "Make SafNet your default browser?"
    pub fn ask_default(&self) {
        self.show_popup(Popup::Default, panels::make_default(self.on_action()));
    }

    /// Making SafNet the default browser didn't work.
    pub fn default_failed(&self) {
        let note = panels::notice(panels::DEFAULT_FAILED, self.on_action());
        self.show_popup(Popup::Default, note);
    }

    fn panel_action(&self, a: PanelAction) {
        let Some(w) = self.win() else { return };
        let site = self.imp().st.borrow().panel_site.clone();
        match a {
            PanelAction::Allow(on) => {
                w.set_allowed(&site, on);
                self.close_popup();
            }
            PanelAction::Mic(on) => {
                w.set_mic(&site, on);
                self.close_popup();
            }
            PanelAction::Keep(on) => {
                w.set_kept(&site, on);
                self.open_blocked_for(&site);
            }
            PanelAction::Block(site, on) => {
                w.set_blocked(&site, on);
                if self.imp().st.borrow().popup == Popup::BlockedSites {
                    self.open_blocked_sites();
                } else {
                    self.close_popup();
                }
            }
            PanelAction::BlockedSites => self.open_blocked_sites(),
            PanelAction::SearchMenu => self.open_search(),
            PanelAction::Search(pref) => {
                if let Err(e) = w.main_store().set_pref("search", &pref) {
                    eprintln!("safnet: saving search: {e}");
                }
                self.close_popup();
            }
            PanelAction::Forget => self.confirm_forget(),
            PanelAction::ForgetNow => {
                w.forget_everything();
                self.close_popup();
            }
            PanelAction::Download(i, act) => {
                let list = w.downloads();
                match act {
                    RowAction::Cancel => list.cancel(i),
                    RowAction::Open | RowAction::Show => {
                        self.close_popup();
                        if act == RowAction::Open {
                            list.open(i);
                        } else {
                            list.show(i);
                        }
                    }
                }
            }
            PanelAction::MakeDefault(yes) => {
                self.close_popup();
                w.answer_default(yes);
            }
            PanelAction::Cancel => self.close_popup(),
        }
    }

    /// Esc: closes a panel, else leaves the field. True when it did something.
    pub fn escape(&self) -> bool {
        let (popup, mode) = {
            let st = self.imp().st.borrow();
            (st.popup, st.mode)
        };
        if popup != Popup::None && popup != Popup::Suggest {
            self.close_popup();
            true
        } else if mode != Mode::View {
            self.leave(true);
            true
        } else {
            false
        }
    }

    // -- theme --

    fn watch_theme(&self) {
        let Some(settings) = gtk::Settings::default() else {
            return;
        };
        self.theme_changed(&settings);
        for prop in [
            "gtk-application-prefer-dark-theme",
            "gtk-interface-color-scheme",
        ] {
            if settings.find_property(prop).is_some() {
                let me = self.downgrade();
                settings.connect_notify_local(Some(prop), move |s, _| {
                    if let Some(c) = me.upgrade() {
                        c.theme_changed(s);
                    }
                });
            }
        }
    }

    fn theme_changed(&self, s: &gtk::Settings) {
        let scheme = s.find_property("gtk-interface-color-scheme").and_then(|_| {
            let v = s.property_value("gtk-interface-color-scheme");
            glib::EnumValue::from_value(&v).map(|(_, e)| e.nick().to_string())
        });
        let dark = is_dark(s.is_gtk_application_prefer_dark_theme(), scheme.as_deref());
        self.st().dark = dark;
        self.queue_draw();
        self.update_tone_class();
    }

    /// Whether pages show dark (SafNet's own pages follow the system).
    pub fn page_dark(&self) -> bool {
        self.imp().st.borrow().dark
    }

    /// A stand-in page covers the pages (or no longer does).
    pub fn set_covered(&self, covered: bool) {
        self.imp().covered.set(covered);
        self.queue_draw();
    }

    fn tone(&self) -> Tone {
        let st = self.imp().st.borrow();
        tone(st.dark, st.info.private)
    }

    fn update_tone_class(&self) {
        if self.tone() == Tone::Light {
            self.remove_css_class("dark");
        } else {
            self.add_css_class("dark");
        }
    }

    /// SAFNET_DEBUG_PANEL=blocked|blocked-sites|search|confirm|hover|edit|downloads|default-yes
    /// opens that (default-yes: answers the first-run question Yes) after 4 s (for
    /// screenshots); block|unblock act on the panel's site, block:<site> blocks that
    /// site, back|forward|reload move in history, js runs SAFNET_DEBUG_JS
    /// in the current page. Several, comma-separated, run 4 s apart. Debug builds only.
    #[cfg(debug_assertions)]
    fn debug_panel(&self) {
        let Ok(all) = std::env::var("SAFNET_DEBUG_PANEL") else {
            return;
        };
        for (i, what) in all.split(',').map(str::to_string).enumerate() {
            let me = self.downgrade();
            let after = std::time::Duration::from_secs(4 * (i as u64 + 1));
            glib::timeout_add_local_once(after, move || {
                let Some(c) = me.upgrade() else { return };
                c.debug_step(&what);
            });
        }
    }

    #[cfg(debug_assertions)]
    fn debug_step(&self, what: &str) {
        let Some(w) = self.win() else { return };
        match what {
            "blocked" => self.open_blocked(),
            "blocked-sites" => self.open_blocked_sites(),
            "search" => self.open_search(),
            "confirm" => self.confirm_forget(),
            "edit" => self.edit(),
            "downloads" => self.open_downloads(),
            "default-yes" => self.panel_action(PanelAction::MakeDefault(true)),
            "block" | "unblock" => {
                self.panel_action(PanelAction::Block(w.panel_site(), what == "block"))
            }
            "back" => w.act(crate::keys::Action::Back),
            "forward" => w.act(crate::keys::Action::Forward),
            "reload" => w.act(crate::keys::Action::Reload),
            _ if what.starts_with("block:") => w.set_blocked(&what[6..], true),
            "js" => {
                let js = std::env::var("SAFNET_DEBUG_JS").unwrap_or_default();
                if let Some(web) = w.current_web() {
                    web.evaluate_javascript(&js, None, None, gtk::gio::Cancellable::NONE, |_| {});
                }
            }
            "hover" => {
                let cur = self.imp().st.borrow().info.current;
                self.set_hovered(cur);
            }
            _ => {}
        }
    }

    // -- layout and drawing --

    fn allocate(&self, w: f64, h: f64) {
        self.follow_current();
        let Some(l) = self.layout_now() else { return };
        let Some(home) = self.base_layout() else {
            return;
        };
        let (mode, badge_w) = {
            let st = self.imp().st.borrow();
            (st.mode, st.badge_w)
        };
        let text = self.text();
        if mode != Mode::View {
            let a = bar_parts(l.bar, badge_w).address;
            let (_, nat, _, _) = text.measure(gtk::Orientation::Vertical, -1);
            let th = f64::from(nat);
            text.size_allocate(
                &gtk::Allocation::new(
                    a.x.round() as i32,
                    (a.y + (a.h - th) / 2.0).round() as i32,
                    a.w.max(1.0) as i32,
                    nat,
                ),
                -1,
            );
        }
        let popup = self.imp().popup.borrow().clone();
        let rect = popup.map(|p| {
            let pw = home.bar.w.max(300.0).min(w - 16.0).max(1.0);
            let x = (home.bar.x + home.bar.w / 2.0 - pw / 2.0).clamp(8.0, (w - pw - 8.0).max(8.0));
            let (_, nat, _, _) = p.measure(gtk::Orientation::Vertical, pw as i32);
            let bottom = home.bar.y - 10.0;
            let y = (bottom - f64::from(nat)).max(8.0);
            let r = Rect {
                x,
                y,
                w: pw,
                h: (bottom - y).max(1.0),
            };
            p.size_allocate(
                &gtk::Allocation::new(r.x as i32, r.y as i32, r.w as i32, r.h as i32),
                -1,
            );
            r
        });
        let _ = h;
        self.st().popup_rect = rect;
    }
}

fn gather(w: &BrowserWindow) -> Info {
    let web = w.current_web();
    let tabs = w.tabs.borrow();
    let url = tabs.current().map(|t| t.url.clone()).unwrap_or_default();
    Info {
        tabs: tabs
            .list()
            .iter()
            .map(|t| BeadInfo {
                name: t.name(),
                colour: t.colour,
                loading: t.loading,
            })
            .collect(),
        current: tabs.current_index(),
        back: web.as_ref().is_some_and(|v| v.can_go_back()),
        forward: web.as_ref().is_some_and(|v| v.can_go_forward()),
        blocked: w.blocked().iter().map(|(_, n)| n).sum(),
        asked: w.mic_asked(),
        bookmarked: w.main_store().is_bookmarked(&url),
        private: w.private,
        url,
    }
}

fn install_css() {
    thread_local! {
        static DONE: Cell<bool> = const { Cell::new(false) };
    }
    if DONE.with(|d| d.replace(true)) {
        return;
    }
    let Some(display) = gdk::Display::default() else {
        return;
    };
    let css = gtk::CssProvider::new();
    css.load_from_string(CSS);
    gtk::style_context_add_provider_for_display(
        &display,
        &css,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
}
