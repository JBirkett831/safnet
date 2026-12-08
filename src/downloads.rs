//! Downloads: each one asks where to save (the portal's picker), shows on the
//! progress bead and in the Downloads panel. The list lives for the app session only.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::{Rc, Weak};

use gtk::prelude::*;
use gtk::{gdk, gio};
use webkit6::{DownloadError, NetworkSession};

/// Why a download stopped early.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    Failed,
    Cancelled,
}

/// One download in the session's list.
#[derive(Clone, Debug, PartialEq)]
pub struct Download {
    /// The saved file's name.
    pub name: String,
    pub fraction: f64,
    /// Finished and saved.
    pub done: bool,
    pub path: Option<PathBuf>,
    pub stop: Option<Stop>,
    /// Started from a private window: listed only in private windows.
    pub private: bool,
    /// Its end was seen in the Downloads panel (the bead can go).
    pub seen: bool,
}

/// What a Downloads panel row button does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowAction {
    Open,
    Show,
    Cancel,
}

impl Download {
    pub fn running(&self) -> bool {
        !self.done && self.stop.is_none()
    }
}

/// The row's state text: "42 %", "Done", "Failed" or "Cancelled".
pub fn status(d: &Download) -> String {
    match d.stop {
        Some(Stop::Failed) => "Failed".into(),
        Some(Stop::Cancelled) => "Cancelled".into(),
        None if d.done => "Done".into(),
        None => format!("{} %", (d.fraction.clamp(0.0, 1.0) * 100.0).floor()),
    }
}

/// The row's buttons: Open and Show in Files when done, Cancel while running.
pub fn row_actions(d: &Download) -> Vec<(&'static str, RowAction)> {
    if d.running() {
        vec![("Cancel", RowAction::Cancel)]
    } else if d.done && d.stop.is_none() && d.path.is_some() {
        vec![
            ("Open", RowAction::Open),
            ("Show in Files", RowAction::Show),
        ]
    } else {
        Vec::new()
    }
}

/// The progress bead for a window (`private` or not): the running downloads'
/// mean fraction; full once they ended until the panel has shown them; else none.
pub fn bead(list: &[Download], private: bool) -> Option<f64> {
    let mine = || list.iter().filter(move |d| d.private == private);
    let running: Vec<f64> = mine()
        .filter(|d| d.running())
        .map(|d| d.fraction.clamp(0.0, 1.0))
        .collect();
    if !running.is_empty() {
        Some(running.iter().sum::<f64>() / running.len() as f64)
    } else if mine().any(|d| !d.seen) {
        Some(1.0)
    } else {
        None
    }
}

/// A file name from the page's suggestion: no folders, no control characters.
pub fn safe_name(suggested: &str) -> String {
    let last = suggested.rsplit(['/', '\\']).next().unwrap_or_default();
    let clean: String = last
        .chars()
        .map(|c| if c.is_control() { '_' } else { c })
        .collect();
    let clean = clean.trim().trim_start_matches('.');
    if clean.is_empty() {
        "download".into()
    } else {
        clean.to_string()
    }
}

/// The session's downloads and their WebKit jobs (same order).
#[derive(Default)]
pub struct Downloads {
    list: RefCell<Vec<Download>>,
    jobs: RefCell<Vec<webkit6::Download>>,
    changed: RefCell<Option<Rc<dyn Fn()>>>,
}

impl Downloads {
    pub fn new() -> Rc<Downloads> {
        Rc::default()
    }

    /// `f` runs whenever the list or a shown percentage changes.
    pub fn on_change(&self, f: impl Fn() + 'static) {
        *self.changed.borrow_mut() = Some(Rc::new(f));
    }

    fn notify(&self) {
        let f = self.changed.borrow().clone();
        if let Some(f) = f {
            f();
        }
    }

    pub fn list(&self) -> Vec<Download> {
        self.list.borrow().clone()
    }

    /// Asks where to save each download of `session` (through the portal's picker).
    pub fn watch(self: &Rc<Self>, session: &NetworkSession, private: bool) {
        let me = Rc::downgrade(self);
        session.connect_download_started(move |_, job| {
            let me = me.clone();
            job.connect_decide_destination(move |job, suggested| {
                ask_destination(me.clone(), job, &safe_name(suggested), private);
                true
            });
        });
    }

    fn add(self: &Rc<Self>, job: &webkit6::Download, path: PathBuf, private: bool) {
        let i = {
            let mut list = self.list.borrow_mut();
            list.push(Download {
                name: path
                    .file_name()
                    .map_or_else(|| "download".into(), |n| n.to_string_lossy().into_owned()),
                fraction: 0.0,
                done: false,
                path: Some(path),
                stop: None,
                private,
                seen: false,
            });
            list.len() - 1
        };
        self.jobs.borrow_mut().push(job.clone());
        let me = Rc::downgrade(self);
        job.connect_estimated_progress_notify(move |job| {
            update(&me, i, |d| {
                let shown = status(d);
                d.fraction = job.estimated_progress();
                status(d) != shown
            });
        });
        let me = Rc::downgrade(self);
        job.connect_failed(move |_, e| {
            let stop = if e.matches(DownloadError::CancelledByUser) {
                Stop::Cancelled
            } else {
                Stop::Failed
            };
            update(&me, i, |d| d.stop.replace(stop).is_none());
        });
        let me = Rc::downgrade(self);
        job.connect_finished(move |_| {
            // Also emitted after "failed".
            update(&me, i, |d| {
                if d.stop.is_some() {
                    return false;
                }
                d.done = true;
                d.fraction = 1.0;
                true
            });
        });
        self.notify();
    }

    pub fn cancel(&self, i: usize) {
        if let Some(job) = self.jobs.borrow().get(i) {
            job.cancel();
        }
    }

    /// Opens the saved file with its default app.
    pub fn open(&self, i: usize) {
        if let Some(path) = self.path(i) {
            launch(&gio::File::for_path(path));
        }
    }

    /// Opens the folder holding the saved file (in Safyre Files).
    pub fn show(&self, i: usize) {
        if let Some(dir) = self.path(i).and_then(|p| p.parent().map(PathBuf::from)) {
            launch(&gio::File::for_path(dir));
        }
    }

    fn path(&self, i: usize) -> Option<PathBuf> {
        self.list.borrow().get(i).and_then(|d| d.path.clone())
    }

    /// The panel showed `private` (or normal) downloads: ended ones need no bead.
    pub fn mark_seen(&self, private: bool) {
        let mut changed = false;
        for d in self.list.borrow_mut().iter_mut() {
            if d.private == private && !d.running() && !d.seen {
                d.seen = true;
                changed = true;
            }
        }
        if changed {
            self.notify();
        }
    }
}

/// Changes download `i`; `f` says whether anything shown changed.
fn update(me: &Weak<Downloads>, i: usize, f: impl FnOnce(&mut Download) -> bool) {
    let Some(me) = me.upgrade() else { return };
    let changed = me.list.borrow_mut().get_mut(i).is_some_and(f);
    if changed {
        me.notify();
    }
}

/// The save dialog for `job` (WebKit waits until a destination is set or it's cancelled).
fn ask_destination(me: Weak<Downloads>, job: &webkit6::Download, name: &str, private: bool) {
    let parent = job
        .web_view()
        .and_then(|v| v.root())
        .and_downcast::<gtk::Window>();
    let job = job.clone();
    let chosen = move |path: Option<PathBuf>| match (me.upgrade(), path) {
        (Some(me), Some(path)) => {
            // The picker already asked before replacing a file.
            job.set_allow_overwrite(true);
            job.set_destination(&path.to_string_lossy());
            me.add(&job, path, private);
        }
        _ => job.cancel(),
    };
    // For offscreen checks, where no picker can be answered. Debug builds only:
    // a release build always asks.
    #[cfg(debug_assertions)]
    if let Some(dir) = std::env::var_os("SAFNET_DEBUG_SAVE_TO") {
        return chosen(Some(PathBuf::from(dir).join(name)));
    }
    let dialog = gtk::FileDialog::builder()
        .initial_name(name)
        .modal(true)
        .build();
    dialog.save(parent.as_ref(), gio::Cancellable::NONE, move |r| {
        chosen(r.ok().and_then(|f| f.path()));
    });
}

fn launch(file: &gio::File) {
    let ctx = gdk::Display::default().map(|d| d.app_launch_context());
    if let Err(e) = gio::AppInfo::launch_default_for_uri(&file.uri(), ctx.as_ref()) {
        eprintln!("safnet: opening {}: {e}", file.uri());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dl(fraction: f64, done: bool, stop: Option<Stop>) -> Download {
        Download {
            name: "a.pdf".into(),
            fraction,
            done,
            path: Some("/h/Downloads/a.pdf".into()),
            stop,
            private: false,
            seen: false,
        }
    }

    #[test]
    fn row_text_and_buttons_follow_the_state() {
        let run = dl(0.424, false, None);
        assert!(run.running());
        assert_eq!(status(&run), "42 %");
        assert_eq!(row_actions(&run), [("Cancel", RowAction::Cancel)]);
        let done = dl(1.0, true, None);
        assert!(!done.running());
        assert_eq!(status(&done), "Done");
        assert_eq!(
            row_actions(&done),
            [
                ("Open", RowAction::Open),
                ("Show in Files", RowAction::Show)
            ]
        );
        let failed = dl(0.3, false, Some(Stop::Failed));
        assert_eq!(status(&failed), "Failed");
        assert!(row_actions(&failed).is_empty());
        let cancelled = dl(0.3, false, Some(Stop::Cancelled));
        assert_eq!(status(&cancelled), "Cancelled");
        assert!(row_actions(&cancelled).is_empty());
        // done without a path can't be opened
        let mut nowhere = dl(1.0, true, None);
        nowhere.path = None;
        assert!(row_actions(&nowhere).is_empty());
    }

    #[test]
    fn bead_shows_running_then_unseen_ends() {
        assert_eq!(bead(&[], false), None);
        let list = [dl(0.2, false, None), dl(0.6, false, None)];
        assert!((bead(&list, false).unwrap() - 0.4).abs() < 1e-9);
        // a private window sees only private downloads, and the other way round
        assert_eq!(bead(&list, true), None);
        let mut p = dl(0.5, false, None);
        p.private = true;
        assert_eq!(bead(&[p], true), Some(0.5));
        // running ones count, ended ones don't, while anything runs
        let mixed = [dl(1.0, true, None), dl(0.3, false, None)];
        assert_eq!(bead(&mixed, false), Some(0.3));
        // all ended: a full ring until seen
        let mut ended = [dl(1.0, true, None), dl(0.1, false, Some(Stop::Failed))];
        assert_eq!(bead(&ended, false), Some(1.0));
        ended.iter_mut().for_each(|d| d.seen = true);
        assert_eq!(bead(&ended, false), None);
    }

    #[test]
    fn suggested_names_are_made_safe() {
        assert_eq!(safe_name("report.pdf"), "report.pdf");
        assert_eq!(safe_name("../../etc/passwd"), "passwd");
        assert_eq!(safe_name("a\\b.txt"), "b.txt");
        assert_eq!(safe_name("bad\nname\t.txt"), "bad_name_.txt");
        assert_eq!(safe_name("  "), "download");
        assert_eq!(safe_name(".."), "download");
        assert_eq!(safe_name(".hidden"), "hidden");
    }
}
