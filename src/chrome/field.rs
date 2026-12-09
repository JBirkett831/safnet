//! The address and find field over the bar, its suggestions and find count.

use std::rc::Rc;

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use webkit6::prelude::*;

use super::geom::*;
use super::{Chrome, Mode, Popup};
use crate::panels;

pub(super) const SUGGESTIONS: usize = 6;
pub(super) const FIND_MAX: u32 = 1000;

impl Chrome {
    /// Ctrl+L / click on the address: edit it, with suggestions.
    pub fn edit(&self) {
        self.stop_find();
        self.close_popup();
        self.st().mode = Mode::View;
        let url = self.imp().st.borrow().info.url.clone();
        let text = self.text();
        text.set_placeholder_text(Some("Search or type a URL"));
        text.set_text(&bar_text(&url));
        {
            let mut st = self.st();
            st.mode = Mode::Edit;
            st.sel = None;
            st.suggestions.clear();
        }
        self.untuck();
        self.show_text();
    }

    /// Ctrl+F: the field finds in the page.
    pub fn find(&self) {
        self.close_popup();
        self.stop_find();
        self.st().mode = Mode::View;
        let text = self.text();
        text.set_placeholder_text(Some("Find in page"));
        text.set_text("");
        self.st().mode = Mode::Find;
        self.start_find();
        self.untuck();
        self.show_text();
    }

    pub(super) fn show_text(&self) {
        let text = self.text();
        text.set_visible(true);
        text.grab_focus();
        text.select_region(0, -1);
        self.measure_badge();
        self.queue_allocate();
        self.queue_draw();
    }

    /// Back to showing the address; `focus_page` gives the page the keyboard.
    pub(super) fn leave(&self, focus_page: bool) {
        self.stop_find();
        let had_suggest = {
            let mut st = self.st();
            st.mode = Mode::View;
            st.suggestions.clear();
            st.popup == Popup::Suggest
        };
        if had_suggest {
            self.close_popup();
        }
        self.text().set_visible(false);
        if focus_page && let Some(w) = self.win() {
            w.focus_page();
        }
        self.settle();
        self.measure_badge();
        self.queue_allocate();
        self.queue_draw();
    }

    pub(super) fn text_changed(&self) {
        let mode = self.imp().st.borrow().mode;
        let typed = self.text().text().to_string();
        match mode {
            Mode::Edit => {
                let items = self
                    .win()
                    .map(|w| w.main_store().suggest(typed.trim(), SUGGESTIONS))
                    .unwrap_or_default();
                {
                    let mut st = self.st();
                    st.suggestions = items;
                    st.sel = None;
                }
                self.show_suggestions();
            }
            Mode::Find => {
                if let Some((fc, _)) = self.imp().finder.borrow().as_ref() {
                    if typed.is_empty() {
                        fc.search_finish();
                    } else {
                        let opts = webkit6::FindOptions::CASE_INSENSITIVE
                            | webkit6::FindOptions::WRAP_AROUND;
                        fc.search(&typed, opts.bits(), FIND_MAX);
                    }
                }
                if typed.is_empty() {
                    self.set_found(None);
                }
            }
            Mode::View => {}
        }
    }

    pub(super) fn show_suggestions(&self) {
        let (items, sel) = {
            let st = self.imp().st.borrow();
            (st.suggestions.clone(), st.sel)
        };
        if items.is_empty() {
            if self.imp().st.borrow().popup == Popup::Suggest {
                self.close_popup();
            }
            return;
        }
        let me = self.downgrade();
        let pick = Rc::new(move |url: String| {
            if let Some(c) = me.upgrade()
                && let Some(w) = c.win()
            {
                w.load(&url);
                c.leave(true);
            }
        });
        self.show_popup(Popup::Suggest, panels::suggestions(&items, sel, pick));
    }

    /// ↑/↓ in the field: pick a suggestion, or the previous/next match.
    pub(super) fn pick_step(&self, down: bool) {
        let mode = self.imp().st.borrow().mode;
        match mode {
            Mode::Edit => {
                {
                    let mut st = self.st();
                    st.sel = panels::step(st.sel, st.suggestions.len(), down);
                }
                self.show_suggestions();
            }
            Mode::Find => {
                if let Some((fc, _)) = self.imp().finder.borrow().as_ref() {
                    if down {
                        fc.search_next();
                    } else {
                        fc.search_previous();
                    }
                }
            }
            Mode::View => {}
        }
    }

    /// Enter in the field: load, or next (previous with Shift) match.
    pub(super) fn enter(&self, shift: bool) {
        let mode = self.imp().st.borrow().mode;
        match mode {
            Mode::Edit => {
                let picked = {
                    let st = self.imp().st.borrow();
                    st.sel
                        .and_then(|i| st.suggestions.get(i))
                        .map(|s| s.0.clone())
                };
                let typed = picked.unwrap_or_else(|| self.text().text().to_string());
                if let Some(w) = self.win()
                    && !typed.trim().is_empty()
                {
                    w.load(&typed);
                }
                self.leave(true);
            }
            Mode::Find => {
                if let Some((fc, _)) = self.imp().finder.borrow().as_ref() {
                    if shift {
                        fc.search_previous();
                    } else {
                        fc.search_next();
                    }
                }
            }
            Mode::View => {}
        }
    }

    pub(super) fn start_find(&self) {
        let Some(fc) = self
            .win()
            .and_then(|w| w.current_web())
            .and_then(|v| v.find_controller())
        else {
            return;
        };
        let me = self.downgrade();
        let found = fc.connect_found_text(move |_, n| {
            if let Some(c) = me.upgrade() {
                c.set_found(Some(n));
            }
        });
        let me = self.downgrade();
        let failed = fc.connect_failed_to_find_text(move |_| {
            if let Some(c) = me.upgrade() {
                c.set_found(Some(0));
            }
        });
        *self.imp().finder.borrow_mut() = Some((fc, vec![found, failed]));
    }

    pub(super) fn stop_find(&self) {
        if let Some((fc, ids)) = self.imp().finder.take() {
            fc.search_finish();
            for id in ids {
                fc.disconnect(id);
            }
        }
        self.st().found = None;
    }

    pub(super) fn set_found(&self, n: Option<u32>) {
        self.st().found = n;
        self.measure_badge();
        self.queue_allocate();
        self.queue_draw();
    }

    /// The badge's text: the find count while finding, else the blocked count.
    pub(super) fn badge_text(&self) -> Option<(String, Badge)> {
        let st = self.imp().st.borrow();
        match st.mode {
            Mode::Find => st.found.map(|n| {
                let t = match n {
                    0 => "No matches".to_string(),
                    1 => "1 match".to_string(),
                    n if n >= FIND_MAX => format!("{FIND_MAX}+ matches"),
                    n => format!("{n} matches"),
                };
                (t, Badge::None)
            }),
            _ => match badge(st.info.blocked, st.info.asked) {
                Badge::None => None,
                Badge::Count(n) => Some((n.to_string(), Badge::Count(n))),
                Badge::Quiet => Some((String::new(), Badge::Quiet)),
                Badge::Mic => Some(("mic".to_string(), Badge::Mic)),
            },
        }
    }

    pub(super) fn measure_badge(&self) {
        let w = match self.badge_text() {
            None => 0.0,
            Some((t, Badge::None)) => f64::from(self.text_layout(&t, 12.0, None).pixel_size().0),
            Some((t, _)) if t.is_empty() => 8.0,
            Some((t, _)) => 11.0 + f64::from(self.text_layout(&t, 12.0, None).pixel_size().0),
        };
        self.st().badge_w = w;
    }
}
