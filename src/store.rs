//! Local SQLite store: history, bookmarks, per-site flags and prefs.

use std::collections::HashSet;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, params};

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS history(url TEXT PRIMARY KEY, title TEXT NOT NULL, visits INTEGER NOT NULL, last INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS bookmarks(url TEXT PRIMARY KEY, title TEXT NOT NULL, added INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS sites(site TEXT PRIMARY KEY, kept INTEGER NOT NULL DEFAULT 0, allowed INTEGER NOT NULL DEFAULT 0, blocked INTEGER NOT NULL DEFAULT 0, mic INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS prefs(key TEXT PRIMARY KEY, value TEXT NOT NULL);
";

/// SQLite-backed store. Reads return empty values on error; writes return the error.
pub struct Store {
    conn: Connection,
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// `%typed%` with LIKE wildcards escaped (use with `ESCAPE '\'`).
fn like_pattern(typed: &str) -> String {
    let mut p = String::from("%");
    for c in typed.chars() {
        if matches!(c, '%' | '_' | '\\') {
            p.push('\\');
        }
        p.push(c);
    }
    p.push('%');
    p
}

impl Store {
    pub fn open(path: &Path) -> anyhow::Result<Store> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        Self::init(Connection::open(path)?)
    }

    /// In-memory store for tests and private windows.
    pub fn memory() -> Store {
        let conn = Connection::open_in_memory().expect("in-memory sqlite");
        Self::init(conn).expect("schema")
    }

    fn init(conn: Connection) -> anyhow::Result<Store> {
        // Deleted rows are overwritten, not left in free pages.
        conn.execute_batch("PRAGMA secure_delete = ON;")?;
        conn.execute_batch(SCHEMA)?;
        // Databases made before site blocking lack the column.
        let has_blocked = conn
            .prepare("SELECT 1 FROM pragma_table_info('sites') WHERE name = 'blocked'")?
            .exists([])?;
        if !has_blocked {
            conn.execute_batch("ALTER TABLE sites ADD COLUMN blocked INTEGER NOT NULL DEFAULT 0;")?;
        }
        // ... and before microphone choices, this one.
        let has_mic = conn
            .prepare("SELECT 1 FROM pragma_table_info('sites') WHERE name = 'mic'")?
            .exists([])?;
        if !has_mic {
            conn.execute_batch("ALTER TABLE sites ADD COLUMN mic INTEGER NOT NULL DEFAULT 0;")?;
        }
        Ok(Store { conn })
    }

    fn pairs(&self, sql: &str, args: &[&dyn rusqlite::ToSql]) -> Vec<(String, String)> {
        let run = || -> rusqlite::Result<Vec<(String, String)>> {
            let mut st = self.conn.prepare(sql)?;
            st.query_map(args, |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect()
        };
        run().unwrap_or_default()
    }

    fn set_of(&self, sql: &str) -> HashSet<String> {
        let run = || -> rusqlite::Result<HashSet<String>> {
            let mut st = self.conn.prepare(sql)?;
            st.query_map([], |r| r.get(0))?.collect()
        };
        run().unwrap_or_default()
    }

    pub fn visit(&self, url: &str, title: &str) -> anyhow::Result<()> {
        self.conn.execute(
            "INSERT INTO history(url, title, visits, last) VALUES(?1, ?2, 1, ?3)
             ON CONFLICT(url) DO UPDATE SET visits = visits + 1, last = ?3,
               title = CASE WHEN ?2 = '' THEN title ELSE ?2 END",
            params![url, title, now()],
        )?;
        Ok(())
    }

    pub fn suggest(&self, typed: &str, limit: usize) -> Vec<(String, String)> {
        if typed.is_empty() || limit == 0 {
            return Vec::new();
        }
        let pat = like_pattern(typed);
        let mut out = self.pairs(
            "SELECT url, title FROM bookmarks WHERE url LIKE ?1 ESCAPE '\\' OR title LIKE ?1 ESCAPE '\\'
             ORDER BY added DESC, rowid DESC LIMIT ?2",
            &[&pat, &(limit as i64)],
        );
        let hist = self.pairs(
            "SELECT url, title FROM history
             WHERE (url LIKE ?1 ESCAPE '\\' OR title LIKE ?1 ESCAPE '\\')
               AND url NOT IN (SELECT url FROM bookmarks)
             ORDER BY visits DESC, last DESC LIMIT ?2",
            &[&pat, &(limit as i64)],
        );
        out.extend(hist);
        out.truncate(limit);
        out
    }

    /// Sets the title of a URL already in history (titles often arrive after the load).
    pub fn retitle(&self, url: &str, title: &str) -> anyhow::Result<()> {
        self.conn.execute(
            "UPDATE history SET title = ?2 WHERE url = ?1",
            params![url, title],
        )?;
        Ok(())
    }

    /// Forgets history and every site's kept/allowed/microphone mark (bookmarks, prefs and
    /// blocked sites stay), then compacts the file so nothing lingers in free pages.
    pub fn forget_everything(&self) -> anyhow::Result<()> {
        self.conn.execute_batch(
            "DELETE FROM history; DELETE FROM sites WHERE blocked = 0;
                 UPDATE sites SET kept = 0, allowed = 0, mic = 0; VACUUM;",
        )?;
        Ok(())
    }

    /// Returns true when the URL is bookmarked after the call.
    pub fn toggle_bookmark(&self, url: &str, title: &str) -> anyhow::Result<bool> {
        let removed = self
            .conn
            .execute("DELETE FROM bookmarks WHERE url = ?1", [url])?;
        if removed > 0 {
            return Ok(false);
        }
        self.conn.execute(
            "INSERT INTO bookmarks(url, title, added) VALUES(?1, ?2, ?3)",
            params![url, title, now()],
        )?;
        Ok(true)
    }

    pub fn is_bookmarked(&self, url: &str) -> bool {
        self.conn
            .query_row("SELECT 1 FROM bookmarks WHERE url = ?1", [url], |_| Ok(()))
            .is_ok()
    }

    /// Newest first.
    pub fn bookmarks(&self) -> Vec<(String, String)> {
        self.pairs(
            "SELECT url, title FROM bookmarks ORDER BY added DESC, rowid DESC",
            &[],
        )
    }

    pub fn keep(&self, site: &str, kept: bool) -> anyhow::Result<()> {
        self.conn.execute(
            "INSERT INTO sites(site, kept) VALUES(?1, ?2)
             ON CONFLICT(site) DO UPDATE SET kept = ?2",
            params![site, kept],
        )?;
        Ok(())
    }

    pub fn kept(&self) -> HashSet<String> {
        self.set_of("SELECT site FROM sites WHERE kept = 1")
    }

    pub fn allow(&self, site: &str, allowed: bool) -> anyhow::Result<()> {
        self.conn.execute(
            "INSERT INTO sites(site, allowed) VALUES(?1, ?2)
             ON CONFLICT(site) DO UPDATE SET allowed = ?2",
            params![site, allowed],
        )?;
        Ok(())
    }

    pub fn allowed(&self) -> HashSet<String> {
        self.set_of("SELECT site FROM sites WHERE allowed = 1")
    }

    pub fn block(&self, site: &str, blocked: bool) -> anyhow::Result<()> {
        self.conn.execute(
            "INSERT INTO sites(site, blocked) VALUES(?1, ?2)
             ON CONFLICT(site) DO UPDATE SET blocked = ?2",
            params![site, blocked],
        )?;
        Ok(())
    }

    pub fn blocked(&self) -> HashSet<String> {
        self.set_of("SELECT site FROM sites WHERE blocked = 1")
    }

    /// Lets `site` use the microphone (or no longer).
    pub fn allow_mic(&self, site: &str, on: bool) -> anyhow::Result<()> {
        self.conn.execute(
            "INSERT INTO sites(site, mic) VALUES(?1, ?2)
             ON CONFLICT(site) DO UPDATE SET mic = ?2",
            params![site, on],
        )?;
        Ok(())
    }

    pub fn mic_allowed(&self) -> HashSet<String> {
        self.set_of("SELECT site FROM sites WHERE mic = 1")
    }

    pub fn pref(&self, key: &str) -> Option<String> {
        self.conn
            .query_row("SELECT value FROM prefs WHERE key = ?1", [key], |r| {
                r.get(0)
            })
            .ok()
    }

    pub fn set_pref(&self, key: &str, value: &str) -> anyhow::Result<()> {
        self.conn.execute(
            "INSERT INTO prefs(key, value) VALUES(?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = ?2",
            params![key, value],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(s: &str) -> String {
        s.to_string()
    }

    #[test]
    fn history_suggests_bookmarks_first() {
        let s = Store::memory();
        s.visit("https://a.example/rust", "Rust A").unwrap();
        s.visit("https://b.example/rust", "Rust B").unwrap();
        s.visit("https://b.example/rust", "").unwrap();
        s.toggle_bookmark("https://c.example/", "My RUST notes")
            .unwrap();
        s.visit("https://c.example/", "My RUST notes").unwrap();
        s.visit("https://d.example/", "100% real_deal").unwrap();
        let got = s.suggest("rust", 10);
        assert_eq!(
            got,
            vec![
                (u("https://c.example/"), u("My RUST notes")),
                (u("https://b.example/rust"), u("Rust B")),
                (u("https://a.example/rust"), u("Rust A")),
            ]
        );
        assert_eq!(s.suggest("rust", 2).len(), 2);
        assert!(s.suggest("", 10).is_empty());
        assert_eq!(s.suggest("100%", 10).len(), 1);
        assert!(s.suggest("%", 10).len() == 1);
        assert!(s.suggest("e_l", 10).is_empty());
    }

    #[test]
    fn bookmark_toggles() {
        let s = Store::memory();
        assert!(!s.is_bookmarked("https://x/"));
        assert!(s.toggle_bookmark("https://x/", "X").unwrap());
        assert!(s.is_bookmarked("https://x/"));
        assert!(s.toggle_bookmark("https://y/", "Y").unwrap());
        assert_eq!(s.bookmarks().len(), 2);
        assert!(!s.toggle_bookmark("https://x/", "X").unwrap());
        assert!(!s.is_bookmarked("https://x/"));
        assert_eq!(s.bookmarks(), vec![(u("https://y/"), u("Y"))]);
    }

    #[test]
    fn block_and_unblock() {
        let s = Store::memory();
        s.keep("example.com", true).unwrap();
        s.allow("example.com", true).unwrap();
        s.block("example.com", true).unwrap();
        assert_eq!(s.blocked(), ["example.com"].map(u).into_iter().collect());
        s.block("example.com", false).unwrap();
        assert!(s.blocked().is_empty());
        assert_eq!(s.kept().len(), 1);
        assert_eq!(s.allowed().len(), 1);
    }

    #[test]
    fn forget_everything_keeps_blocks() {
        let s = Store::memory();
        s.block("bad.com", true).unwrap();
        s.keep("bad.com", true).unwrap();
        s.allow("bad.com", true).unwrap();
        s.keep("ok.com", true).unwrap();
        s.forget_everything().unwrap();
        assert_eq!(s.blocked(), ["bad.com"].map(u).into_iter().collect());
        assert!(s.kept().is_empty());
        assert!(s.allowed().is_empty());
    }

    #[test]
    fn old_database_gets_blocked_column() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("old.db");
        let old = Connection::open(&path).unwrap();
        old.execute_batch(
            "CREATE TABLE sites(site TEXT PRIMARY KEY, kept INTEGER NOT NULL DEFAULT 0, allowed INTEGER NOT NULL DEFAULT 0);
             INSERT INTO sites(site, kept) VALUES('old.com', 1);",
        )
        .unwrap();
        drop(old);
        let s = Store::open(&path).unwrap();
        s.block("x.com", true).unwrap();
        assert_eq!(s.blocked(), ["x.com"].map(u).into_iter().collect());
        assert_eq!(s.kept(), ["old.com"].map(u).into_iter().collect());
        drop(s);
        assert!(Store::open(&path).is_ok(), "reopening a migrated database");
    }

    #[test]
    fn mic_round_trip() {
        let s = Store::memory();
        s.allow_mic("a.org", true).unwrap();
        assert_eq!(s.mic_allowed(), ["a.org"].map(u).into_iter().collect());
        s.allow_mic("a.org", false).unwrap();
        assert!(s.mic_allowed().is_empty());
    }

    #[test]
    fn forget_clears_mic() {
        let s = Store::memory();
        s.allow_mic("a.org", true).unwrap();
        s.block("b.org", true).unwrap();
        s.forget_everything().unwrap();
        assert!(s.mic_allowed().is_empty());
        assert_eq!(s.blocked(), ["b.org"].map(u).into_iter().collect());
    }

    #[test]
    fn old_database_gains_mic() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("old.db");
        let old = Connection::open(&path).unwrap();
        old.execute_batch(
            "CREATE TABLE sites(site TEXT PRIMARY KEY, kept INTEGER NOT NULL DEFAULT 0, allowed INTEGER NOT NULL DEFAULT 0, blocked INTEGER NOT NULL DEFAULT 0);
             INSERT INTO sites(site, kept, blocked) VALUES('old.com', 1, 0), ('bad.com', 0, 1);",
        )
        .unwrap();
        drop(old);
        let s = Store::open(&path).unwrap();
        s.allow_mic("x.com", true).unwrap();
        assert_eq!(s.mic_allowed(), ["x.com"].map(u).into_iter().collect());
        assert_eq!(s.kept(), ["old.com"].map(u).into_iter().collect());
        assert_eq!(s.blocked(), ["bad.com"].map(u).into_iter().collect());
        drop(s);
        assert!(Store::open(&path).is_ok(), "reopening a migrated database");
    }

    #[test]
    fn kept_and_allowed_sets() {
        let s = Store::memory();
        s.keep("a.com", true).unwrap();
        s.allow("a.com", true).unwrap();
        s.allow("b.com", true).unwrap();
        s.keep("a.com", false).unwrap();
        assert!(s.kept().is_empty());
        assert_eq!(s.allowed(), ["a.com", "b.com"].map(u).into_iter().collect());
        s.allow("b.com", false).unwrap();
        assert_eq!(s.allowed(), ["a.com"].map(u).into_iter().collect());
        s.keep("c.com", true).unwrap();
        assert_eq!(s.kept(), ["c.com"].map(u).into_iter().collect());
    }

    #[test]
    fn prefs_round_trip() {
        let s = Store::memory();
        assert_eq!(s.pref("search"), None);
        s.set_pref("search", "brave").unwrap();
        s.set_pref("search", "ddg").unwrap();
        assert_eq!(s.pref("search"), Some(u("ddg")));
    }

    #[test]
    fn reopen_keeps_data() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested/dir/safnet.db");
        {
            let s = Store::open(&path).unwrap();
            s.visit("https://a/", "A").unwrap();
            s.toggle_bookmark("https://a/", "A").unwrap();
            s.set_pref("beads_hidden", "1").unwrap();
        }
        let s = Store::open(&path).unwrap();
        assert!(s.is_bookmarked("https://a/"));
        assert_eq!(s.suggest("a", 5).len(), 1);
        assert_eq!(s.pref("beads_hidden"), Some(u("1")));
    }

    #[test]
    fn retitle_updates_only_visited() {
        let s = Store::memory();
        s.visit("https://a/", "").unwrap();
        s.retitle("https://a/", "Late").unwrap();
        s.retitle("https://never/", "X").unwrap();
        assert_eq!(s.suggest("late", 5), vec![(u("https://a/"), u("Late"))]);
        assert!(s.suggest("never", 5).is_empty());
        s.visit("https://a/", "").unwrap();
        assert_eq!(s.suggest("a", 5), vec![(u("https://a/"), u("Late"))]);
    }

    #[test]
    fn forget_everything_clears_history_and_sites() {
        let dir = tempfile::tempdir().unwrap();
        let s = Store::open(&dir.path().join("s.db")).unwrap();
        let secure: i64 = s
            .conn
            .query_row("PRAGMA secure_delete", [], |r| r.get(0))
            .unwrap();
        assert_eq!(secure, 1);
        s.visit("https://hist/", "H").unwrap();
        s.keep("a.com", true).unwrap();
        s.allow("b.com", true).unwrap();
        s.toggle_bookmark("https://b/", "B").unwrap();
        s.set_pref("search", "brave").unwrap();
        s.forget_everything().unwrap();
        assert!(s.suggest("hist", 5).is_empty());
        assert!(s.kept().is_empty());
        assert!(s.allowed().is_empty());
        assert!(s.is_bookmarked("https://b/"));
        assert_eq!(s.pref("search"), Some(u("brave")));
    }
}
