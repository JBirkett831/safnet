//! Downloads: each one asks where to save (the portal's picker), shows on the
//! progress bead and in the Downloads panel. The list lives for the app session only.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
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

/// Saved names are cut to this many bytes.
const NAME_MAX_BYTES: usize = 200;

/// Direction marks, embeddings, overrides and isolates: they can make
/// "x\u{202e}fdp.exe" look like "xexe.pdf".
fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{200e}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// A file name from the page's suggestion: no folders, no control or bidi
/// characters, at most NAME_MAX_BYTES (keeping the extension).
pub fn safe_name(suggested: &str) -> String {
    let last = suggested.rsplit(['/', '\\']).next().unwrap_or_default();
    let clean: String = last
        .chars()
        .map(|c| {
            if c.is_control() || is_bidi_control(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    let clean = clean.trim().trim_start_matches('.');
    if clean.is_empty() {
        "download".into()
    } else {
        cut_name(clean)
    }
}

fn cut_name(name: &str) -> String {
    if name.len() <= NAME_MAX_BYTES {
        return name.to_string();
    }
    let ext = match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() && ext.len() <= 16 => {
            &name[stem.len()..]
        }
        _ => "",
    };
    let stem = &name[..name.len() - ext.len()];
    let mut end = NAME_MAX_BYTES - ext.len();
    while !stem.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{ext}", &stem[..end])
}

/// The session's downloads (each with an id) and the WebKit jobs of listed ones.
#[derive(Default)]
pub struct Downloads {
    list: RefCell<Vec<(u64, Download)>>,
    jobs: RefCell<HashMap<u64, webkit6::Download>>,
    next_id: Cell<u64>,
    /// Jobs saving to disk, listed or not.
    running: Cell<usize>,
    /// Jobs waiting on the save picker (WebKit holds them until it answers).
    asking: Cell<usize>,
    changed: RefCell<Option<Rc<dyn Fn()>>>,
}

impl Downloads {
    pub fn new() -> Rc<Downloads> {
        Rc::default()
    }

    /// `f` runs whenever the list, a shown percentage or the running count changes.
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
        self.list.borrow().iter().map(|(_, d)| d.clone()).collect()
    }

    /// How many downloads are still saving (including ones no longer listed) or
    /// waiting on the save picker: the app stays up for them.
    pub fn running(&self) -> usize {
        self.running.get() + self.asking.get()
    }

    /// One more download waits on the picker until the returned mark is dropped.
    fn asking(self: &Rc<Self>) -> Asking {
        self.asking.set(self.asking.get() + 1);
        self.notify();
        Asking(Rc::downgrade(self))
    }

    /// Drops the listed downloads `which` picks (a running one goes on saving, unlisted).
    pub fn forget(&self, which: impl Fn(&Download) -> bool) {
        let mut gone = Vec::new();
        self.list.borrow_mut().retain(|(id, d)| {
            let drop = which(d);
            if drop {
                gone.push(*id);
            }
            !drop
        });
        if gone.is_empty() {
            return;
        }
        let mut jobs = self.jobs.borrow_mut();
        for id in gone {
            jobs.remove(&id);
        }
        drop(jobs);
        self.notify();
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
        let id = self.next_id.get();
        self.next_id.set(id + 1);
        self.list.borrow_mut().push((
            id,
            Download {
                name: path
                    .file_name()
                    .map_or_else(|| "download".into(), |n| n.to_string_lossy().into_owned()),
                fraction: 0.0,
                done: false,
                path: Some(path),
                stop: None,
                private,
                seen: false,
            },
        ));
        self.jobs.borrow_mut().insert(id, job.clone());
        self.running.set(self.running.get() + 1);
        let me = Rc::downgrade(self);
        job.connect_estimated_progress_notify(move |job| {
            update(&me, id, |d| {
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
            update(&me, id, |d| d.stop.replace(stop).is_none());
        });
        let me = Rc::downgrade(self);
        job.connect_finished(move |_| {
            // Also emitted after "failed", once per job.
            let Some(m) = me.upgrade() else { return };
            m.running.set(m.running.get().saturating_sub(1));
            let listed = update(&me, id, |d| {
                if d.stop.is_none() {
                    d.done = true;
                    d.fraction = 1.0;
                }
                true
            });
            if !listed {
                // The running count still changed.
                m.notify();
            }
        });
        self.notify();
    }

    pub fn cancel(&self, i: usize) {
        let id = self.list.borrow().get(i).map(|(id, _)| *id);
        let job = id.and_then(|id| self.jobs.borrow().get(&id).cloned());
        if let Some(job) = job {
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
        self.list.borrow().get(i).and_then(|(_, d)| d.path.clone())
    }

    /// The panel showed `private` (or normal) downloads: ended ones need no bead.
    pub fn mark_seen(&self, private: bool) {
        let mut changed = false;
        for (_, d) in self.list.borrow_mut().iter_mut() {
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

/// A download waiting on the save picker; dropped once it's answered.
struct Asking(Weak<Downloads>);

impl Drop for Asking {
    fn drop(&mut self) {
        if let Some(me) = self.0.upgrade() {
            me.asking.set(me.asking.get().saturating_sub(1));
            me.notify();
        }
    }
}

/// Changes download `id` if it's still listed; `f` says whether anything shown changed.
/// True when it notified.
fn update(me: &Weak<Downloads>, id: u64, f: impl FnOnce(&mut Download) -> bool) -> bool {
    let Some(me) = me.upgrade() else {
        return false;
    };
    let changed = me
        .list
        .borrow_mut()
        .iter_mut()
        .find(|(i, _)| *i == id)
        .is_some_and(|(_, d)| f(d));
    if changed {
        me.notify();
    }
    changed
}

/// The save dialog for `job` (WebKit waits until a destination is set or it's cancelled).
fn ask_destination(me: Weak<Downloads>, job: &webkit6::Download, name: &str, private: bool) {
    let parent = job
        .web_view()
        .and_then(|v| v.root())
        .and_downcast::<gtk::Window>();
    let job = job.clone();
    // The app stays up while the picker is open; WebKit holds the job meanwhile.
    let asking = me.upgrade().map(|m| m.asking());
    let chosen = move |path: Option<PathBuf>| match (me.upgrade(), path) {
        (Some(me), Some(path)) => {
            // The picker already asked before replacing a file.
            job.set_allow_overwrite(true);
            job.set_destination(&path.to_string_lossy());
            me.add(&job, path, private);
            // Only now: the app's hold passes straight from asking to saving.
            drop(asking);
        }
        _ => {
            drop(asking);
            job.cancel();
        }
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
        eprintln!("safnet: opening a download: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_download_at_the_picker_holds_the_app() {
        let d = Downloads::new();
        let told = Rc::new(Cell::new(0));
        let t = told.clone();
        d.on_change(move || t.set(t.get() + 1));
        let a = d.asking();
        assert_eq!((d.running(), told.get()), (1, 1));
        let b = d.asking();
        assert_eq!(d.running(), 2);
        drop(a);
        drop(b);
        // Picked or cancelled: no longer waiting, and the app heard.
        assert_eq!((d.running(), told.get()), (0, 4));
    }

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
    fn forget_drops_the_picked_downloads() {
        let list = Downloads::new();
        let mut p = dl(0.5, false, None);
        p.private = true;
        for (id, d) in [dl(1.0, true, None), p, dl(0.2, false, None)]
            .into_iter()
            .enumerate()
        {
            list.list.borrow_mut().push((id as u64, d));
        }
        let told = Rc::new(Cell::new(0));
        let t = told.clone();
        list.on_change(move || t.set(t.get() + 1));
        list.forget(|d| d.private);
        assert_eq!(list.list().len(), 2);
        assert!(list.list().iter().all(|d| !d.private));
        assert_eq!(told.get(), 1);
        list.forget(|d| !d.running());
        assert_eq!(list.list(), [dl(0.2, false, None)]);
        // nothing picked: no change to tell
        list.forget(|_| false);
        assert_eq!(told.get(), 2);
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

    #[test]
    fn bidi_controls_cannot_disguise_a_name() {
        assert_eq!(safe_name("invoice\u{202e}fdp.exe"), "invoice_fdp.exe");
        assert_eq!(
            safe_name("a\u{200e}b\u{200f}c\u{202a}\u{202d}\u{2066}\u{2069}.txt"),
            "a_b_c____.txt"
        );
    }

    #[test]
    fn long_names_cut_keeping_the_extension() {
        let long = format!("{}.pdf", "é".repeat(150));
        let cut = safe_name(&long);
        assert!(cut.len() <= 200, "{}", cut.len());
        assert!(cut.ends_with("é.pdf"));
        assert_eq!(cut, format!("{}.pdf", "é".repeat(98)));
        // no usable extension: just cut
        let plain = "x".repeat(300);
        assert_eq!(safe_name(&plain), "x".repeat(200));
        assert_eq!(safe_name("short.txt"), "short.txt");
    }
}
