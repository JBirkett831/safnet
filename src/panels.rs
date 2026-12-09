//! The glass lists above the bar: address suggestions, the blocked list with
//! its site buttons, the search engine choice, the forget-everything confirm,
//! downloads and the first-run default browser question.

use crate::downloads::{self, Download, RowAction};
use crate::site::site_of_input;

/// What a panel button asks the window to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PanelAction {
    /// Allow (true) or block again (false) on the current site.
    Allow(bool),
    /// Keep (true) or stop keeping (false) the current site's sign-in.
    Keep(bool),
    /// Let (true) or stop letting (false) the current site use the microphone.
    Mic(bool),
    /// Block (true) or unblock (false) this site.
    Block(String, bool),
    /// Show the blocked sites list.
    BlockedSites,
    /// Show the search engine choice.
    SearchMenu,
    /// Set the `search` pref to this value.
    Search(String),
    /// Ask before forgetting everything.
    Forget,
    /// Forget everything now.
    ForgetNow,
    /// A Downloads panel button for download `.0` of the app's list.
    Download(usize, RowAction),
    /// The first-run question: make SafNet the default browser (true) or not now.
    MakeDefault(bool),
    Cancel,
}

/// The search engines offered, with their `search` pref values.
pub const SEARCH_CHOICES: [(&str, &str); 4] = [
    ("SafNet search", "safnet"),
    ("DuckDuckGo", "ddg"),
    ("Startpage", "startpage"),
    ("Brave Search", "brave"),
];

pub const MIC_ASKED: &str = "This site asked for the microphone";
pub const CONFIRM_QUESTION: &str = "Forget all history and sign-ins?";
pub const DEFAULT_QUESTION: &str = "Make SafNet your default browser?";
pub const DEFAULT_FAILED: &str = "Couldn't make SafNet the default browser.";

/// The blocked panel's buttons for the current `site` ("" for none); a `blocked`
/// site only offers to unblock it. Private windows save nothing, so they get no
/// keep or microphone buttons. `mic`: the site may use the microphone.
pub fn blocked_actions(
    site: &str,
    allowed: bool,
    kept: bool,
    private: bool,
    blocked: bool,
    mic: bool,
) -> Vec<(&'static str, PanelAction)> {
    use PanelAction::*;
    let mut v = Vec::new();
    if blocked && !site.is_empty() {
        v.push(("Unblock this site", Block(site.to_string(), false)));
    } else if !site.is_empty() {
        v.push(if allowed {
            ("Block on this site again", Allow(false))
        } else {
            ("Allow this site", Allow(true))
        });
        if !private {
            v.push(if kept {
                ("Stop keeping me signed in", Keep(false))
            } else {
                ("Keep me signed in here", Keep(true))
            });
            v.push(if mic {
                ("Stop allowing microphone", Mic(false))
            } else {
                ("Allow microphone", Mic(true))
            });
        }
        v.push(("Block this site", Block(site.to_string(), true)));
    }
    v.push(("Blocked sites…", BlockedSites));
    v.push(("Search engine…", SearchMenu));
    v.push(("Forget everything…", Forget));
    v
}

/// The `search` pref for a custom search URL, if it is a web URL with `%s`.
pub fn custom_pref(url: &str) -> Option<String> {
    let u = url.trim();
    let web = u.starts_with("https://") || u.starts_with("http://");
    (web && u.contains("%s")).then(|| format!("custom:{u}"))
}

/// The suggestion picked after ↓ (`down`) or ↑; ↑ from the first leaves the list.
pub fn step(sel: Option<usize>, len: usize, down: bool) -> Option<usize> {
    if len == 0 {
        return None;
    }
    match (sel, down) {
        (None, true) => Some(0),
        (Some(i), true) => Some((i + 1).min(len - 1)),
        (Some(i), false) => i.checked_sub(1).map(|i| i.min(len - 1)),
        (None, false) => None,
    }
}

use std::rc::Rc;

use gtk::prelude::*;

/// Hosts listed in the blocked panel before "and N more".
const HOSTS_SHOWN: usize = 8;

pub type OnAction = Rc<dyn Fn(PanelAction)>;

fn list() -> gtk::Box {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 1);
    b.add_css_class("safnet-panel");
    b
}

fn label(text: &str, class: &str) -> gtk::Label {
    let l = gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .build();
    if !class.is_empty() {
        l.add_css_class(class);
    }
    l
}

fn button(text: &str, act: PanelAction, on: &OnAction) -> gtk::Button {
    let b = gtk::Button::builder().child(&label(text, "")).build();
    let on = on.clone();
    b.connect_clicked(move |_| on(act.clone()));
    b
}

/// What was blocked on the page (by host) and the site's buttons.
/// `asked`: the page asked for the microphone and was refused.
pub fn blocked(
    hosts: &[(String, usize)],
    asked: bool,
    actions: Vec<(&'static str, PanelAction)>,
    on: OnAction,
) -> gtk::Widget {
    let b = list();
    if asked {
        b.append(&label(MIC_ASKED, "heading"));
    }
    b.append(&label(
        if hosts.is_empty() {
            "Nothing blocked on this page"
        } else {
            "Blocked on this page"
        },
        "heading",
    ));
    for (host, n) in hosts.iter().take(HOSTS_SHOWN) {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        row.add_css_class("row");
        let name = label(host, "");
        name.set_hexpand(true);
        row.append(&name);
        row.append(&label(&n.to_string(), "dim"));
        b.append(&row);
    }
    if hosts.len() > HOSTS_SHOWN {
        let more = format!("and {} more", hosts.len() - HOSTS_SHOWN);
        b.append(&label(&more, "dim"));
    }
    b.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    for (text, act) in actions {
        b.append(&button(text, act, &on));
    }
    b.upcast()
}

/// How tall the blocked sites list grows before it scrolls.
const SITES_HEIGHT: i32 = 240;

/// The blocked sites, each with an unblock (×) button, and a field to block one.
pub fn blocked_sites(sites: &[String], on: OnAction) -> gtk::Widget {
    let b = list();
    b.append(&label("Blocked sites", "heading"));
    let rows = gtk::Box::new(gtk::Orientation::Vertical, 1);
    if sites.is_empty() {
        rows.append(&label("No sites blocked", "row"));
    }
    for site in sites {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        row.add_css_class("row");
        let name = label(site, "");
        name.set_hexpand(true);
        row.append(&name);
        let remove = button("×", PanelAction::Block(site.clone(), false), &on);
        remove.set_tooltip_text(Some("Unblock"));
        row.append(&remove);
        rows.append(&row);
    }
    let scroll = gtk::ScrolledWindow::builder()
        .child(&rows)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .max_content_height(SITES_HEIGHT)
        .build();
    b.append(&scroll);
    let entry = gtk::Entry::builder()
        .placeholder_text("Site to block: example.com")
        .hexpand(true)
        .build();
    let block = Rc::new(move |e: &gtk::Entry| match site_of_input(&e.text()) {
        Some(site) => on(PanelAction::Block(site, true)),
        None => e.add_css_class("error"),
    });
    let go = block.clone();
    entry.connect_activate(move |e| go(e));
    let add = gtk::Button::builder().child(&label("Block", "")).build();
    let e = entry.clone();
    add.connect_clicked(move |_| block(&e));
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    row.append(&entry);
    row.append(&add);
    b.append(&row);
    b.upcast()
}

/// The engine buttons' labels, with "✓ " on the current one (no pref is SafNet search).
pub fn search_labels(pref: Option<&str>) -> Vec<String> {
    let current = pref.unwrap_or("safnet");
    SEARCH_CHOICES
        .iter()
        .map(|(name, value)| {
            let mark = if current == *value { "✓ " } else { "" };
            format!("{mark}{name}")
        })
        .collect()
}

/// The search engine choice; `pref` is the current `search` pref.
pub fn search(pref: Option<&str>, on: OnAction) -> gtk::Widget {
    let b = list();
    b.append(&label("Search engine", "heading"));
    let current = pref.unwrap_or("safnet");
    for ((_, value), label) in SEARCH_CHOICES.iter().zip(search_labels(pref)) {
        b.append(&button(&label, PanelAction::Search(value.to_string()), &on));
    }
    let custom = gtk::Entry::builder()
        .placeholder_text("Custom: https://…?q=%s")
        .text(current.strip_prefix("custom:").unwrap_or_default())
        .build();
    custom.connect_activate(move |e| match custom_pref(&e.text()) {
        Some(p) => on(PanelAction::Search(p)),
        None => e.add_css_class("error"),
    });
    b.append(&custom);
    b.upcast()
}

/// "Forget all history and sign-ins?" with Cancel (focused first) and Forget.
pub fn confirm(on: OnAction) -> gtk::Widget {
    let no = ("Cancel", PanelAction::Cancel);
    let yes = ("Forget", PanelAction::ForgetNow);
    let (b, forget) = ask(CONFIRM_QUESTION, no, yes, &on);
    forget.add_css_class("destructive");
    b.upcast()
}

/// A question with "No"-like (focused first) and "Yes"-like buttons.
fn ask(
    question: &str,
    no: (&str, PanelAction),
    yes: (&str, PanelAction),
    on: &OnAction,
) -> (gtk::Box, gtk::Button) {
    let b = list();
    b.append(&label(question, "heading"));
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    row.set_halign(gtk::Align::End);
    row.append(&button(no.0, no.1, on));
    let yes = button(yes.0, yes.1, on);
    row.append(&yes);
    b.append(&row);
    (b, yes)
}

/// "Make SafNet your default browser?" with Not now (focused first) and Yes.
pub fn make_default(on: OnAction) -> gtk::Widget {
    let no = ("Not now", PanelAction::MakeDefault(false));
    let yes = ("Yes", PanelAction::MakeDefault(true));
    ask(DEFAULT_QUESTION, no, yes, &on).0.upcast()
}

/// A quiet note with an OK button.
pub fn notice(text: &str, on: OnAction) -> gtk::Widget {
    let b = list();
    b.append(&label(text, "row"));
    let ok = button("OK", PanelAction::Cancel, &on);
    ok.set_halign(gtk::Align::End);
    b.append(&ok);
    b.upcast()
}

/// The session's downloads (index in the app's list, download), newest last.
pub fn downloads(items: &[(usize, Download)], on: OnAction) -> gtk::Widget {
    let b = list();
    b.append(&label("Downloads", "heading"));
    if items.is_empty() {
        b.append(&label("Nothing downloaded yet", "row"));
    }
    for (i, d) in items {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        row.add_css_class("row");
        let name = label(&d.name, "");
        name.set_hexpand(true);
        row.append(&name);
        row.append(&label(&downloads::status(d), "dim"));
        for (text, act) in downloads::row_actions(d) {
            row.append(&button(text, PanelAction::Download(*i, act), &on));
        }
        b.append(&row);
    }
    b.upcast()
}

/// Address suggestions (url, title); `sel` is highlighted.
pub fn suggestions(
    items: &[(String, String)],
    sel: Option<usize>,
    pick: Rc<dyn Fn(String)>,
) -> gtk::Widget {
    let b = list();
    for (i, (url, title)) in items.iter().enumerate() {
        let inner = gtk::Box::new(gtk::Orientation::Vertical, 0);
        if !title.is_empty() {
            inner.append(&label(title, ""));
        }
        inner.append(&label(url, "dim"));
        let row = gtk::Button::builder().child(&inner).build();
        if sel == Some(i) {
            row.add_css_class("selected");
        }
        let (pick, url) = (pick.clone(), url.clone());
        row.connect_clicked(move |_| pick(url.clone()));
        b.append(&row);
    }
    b.upcast()
}

#[cfg(test)]
mod tests {
    use super::PanelAction::*;
    use super::*;

    fn labels(v: &[(&str, PanelAction)]) -> Vec<String> {
        v.iter().map(|(l, _)| l.to_string()).collect()
    }

    #[test]
    fn blocked_buttons_follow_the_site() {
        let a = blocked_actions("news.com", false, false, false, false, false);
        assert_eq!(
            labels(&a),
            [
                "Allow this site",
                "Keep me signed in here",
                "Allow microphone",
                "Block this site",
                "Blocked sites…",
                "Search engine…",
                "Forget everything…"
            ]
        );
        assert_eq!(a[0].1, Allow(true));
        assert_eq!(a[1].1, Keep(true));
        assert_eq!(a[2].1, Mic(true));
        assert_eq!(a[3].1, Block("news.com".into(), true));
        assert_eq!(a[4].1, BlockedSites);
        assert_eq!(a[5].1, SearchMenu);
        assert_eq!(a[6].1, Forget);
        let b = blocked_actions("news.com", true, true, false, false, false);
        assert_eq!(b[0], ("Block on this site again", Allow(false)));
        assert_eq!(b[1], ("Stop keeping me signed in", Keep(false)));
        let p = blocked_actions("news.com", false, false, true, false, false);
        assert!(!p.iter().any(|(_, a)| matches!(a, Keep(_))));
        assert_eq!(p[0].1, Allow(true));
        assert!(p.contains(&("Block this site", Block("news.com".into(), true))));
        let none = blocked_actions("", false, false, false, false, false);
        assert_eq!(
            labels(&none),
            ["Blocked sites…", "Search engine…", "Forget everything…"]
        );
    }

    #[test]
    fn mic_button() {
        let on = blocked_actions("talk.org", false, true, false, false, true);
        assert_eq!(on[2], ("Stop allowing microphone", Mic(false)));
    }

    #[test]
    fn private_has_no_mic_button() {
        let p = blocked_actions("talk.org", false, false, true, false, false);
        assert!(!p.iter().any(|(_, a)| matches!(a, Mic(_))));
    }

    #[test]
    fn blocked_site_has_no_mic_button() {
        let b = blocked_actions("bad.com", false, false, false, true, true);
        assert!(!b.iter().any(|(_, a)| matches!(a, Mic(_))));
    }

    #[test]
    fn no_site_no_mic_button() {
        let n = blocked_actions("", false, false, false, false, false);
        assert!(!n.iter().any(|(_, a)| matches!(a, Mic(_))));
    }

    #[test]
    fn a_blocked_site_offers_only_unblock() {
        // Allowing or keeping a site that never loads means nothing.
        let a = blocked_actions("bad.com", true, true, false, true, false);
        assert_eq!(
            labels(&a),
            [
                "Unblock this site",
                "Blocked sites…",
                "Search engine…",
                "Forget everything…"
            ]
        );
        assert_eq!(a[0].1, Block("bad.com".into(), false));
    }

    #[test]
    fn no_pref_marks_safnet_search() {
        assert_eq!(search_labels(None)[0], "✓ SafNet search");
        assert_eq!(search_labels(None)[1], "DuckDuckGo");
        assert_eq!(search_labels(Some("ddg"))[0], "SafNet search");
        assert_eq!(search_labels(Some("ddg"))[1], "✓ DuckDuckGo");
    }

    #[test]
    fn custom_search_needs_a_web_url_with_query() {
        assert_eq!(
            custom_pref(" https://s.org/?q=%s "),
            Some("custom:https://s.org/?q=%s".into())
        );
        assert_eq!(custom_pref("https://s.org/?q="), None);
        assert_eq!(custom_pref("javascript:%s"), None);
        assert_eq!(custom_pref(""), None);
    }

    #[test]
    fn arrows_move_through_suggestions() {
        assert_eq!(step(None, 3, true), Some(0));
        assert_eq!(step(Some(0), 3, true), Some(1));
        assert_eq!(step(Some(2), 3, true), Some(2));
        assert_eq!(step(Some(1), 3, false), Some(0));
        assert_eq!(step(Some(0), 3, false), None);
        assert_eq!(step(None, 3, false), None);
        assert_eq!(step(None, 0, true), None);
        assert_eq!(step(Some(5), 2, true), Some(1));
    }
}
