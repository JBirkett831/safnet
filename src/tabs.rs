use crate::site::host_of;

const NEW_TAB: &str = "safnet://newtab";
const MAX_CLOSED: usize = 20;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct TabId(u64);

#[derive(Clone, Debug)]
pub struct Tab {
    pub id: TabId,
    pub url: String,
    pub title: String,
    pub colour: Option<[u8; 3]>,
    pub loading: bool,
}

impl Tab {
    /// Title, else host, else "New tab".
    pub fn name(&self) -> String {
        if !self.title.is_empty() {
            return self.title.clone();
        }
        host_of(&self.url)
            .filter(|_| !self.url.starts_with("safnet://"))
            .unwrap_or_else(|| "New tab".to_string())
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Closed {
    Tab,
    LastTab,
}

pub struct Tabs {
    tabs: Vec<Tab>,
    current: Option<usize>,
    next_id: u64,
    closed: Vec<(usize, Tab)>,
}

impl Default for Tabs {
    fn default() -> Self {
        Self::new()
    }
}

impl Tabs {
    pub fn new() -> Tabs {
        let mut t = Tabs {
            tabs: Vec::new(),
            current: None,
            next_id: 0,
            closed: Vec::new(),
        };
        t.open(NEW_TAB, false);
        t
    }

    fn make(&mut self, url: &str) -> Tab {
        let id = TabId(self.next_id);
        self.next_id += 1;
        Tab {
            id,
            url: url.to_string(),
            title: String::new(),
            colour: None,
            loading: false,
        }
    }

    fn index_of(&self, id: TabId) -> Option<usize> {
        self.tabs.iter().position(|t| t.id == id)
    }

    /// Opens a tab and makes it current; after the current tab or at the end.
    pub fn open(&mut self, url: &str, after_current: bool) -> TabId {
        let tab = self.make(url);
        let id = tab.id;
        let at = match self.current {
            Some(i) if after_current => i + 1,
            _ => self.tabs.len(),
        };
        self.tabs.insert(at, tab);
        self.current = Some(at);
        id
    }

    pub fn close(&mut self, id: TabId) -> Closed {
        let Some(i) = self.index_of(id) else {
            return if self.tabs.is_empty() {
                Closed::LastTab
            } else {
                Closed::Tab
            };
        };
        let tab = self.tabs.remove(i);
        self.closed.push((i, tab));
        if self.closed.len() > MAX_CLOSED {
            self.closed.remove(0);
        }
        if self.tabs.is_empty() {
            self.current = None;
            return Closed::LastTab;
        }
        self.current = self.current.map(|c| {
            let c = if c > i { c - 1 } else { c };
            c.min(self.tabs.len() - 1)
        });
        Closed::Tab
    }

    pub fn reopen(&mut self) -> Option<TabId> {
        let (i, tab) = self.closed.pop()?;
        let i = i.min(self.tabs.len());
        let id = tab.id;
        self.tabs.insert(i, tab);
        self.current = Some(i);
        Some(id)
    }

    pub fn switch(&mut self, id: TabId) {
        if let Some(i) = self.index_of(id) {
            self.current = Some(i);
        }
    }

    /// Moves the current tab by `by`, wrapping around.
    pub fn next(&mut self, by: i32) {
        if let Some(c) = self.current {
            let n = self.tabs.len() as i64;
            self.current = Some((c as i64 + i64::from(by)).rem_euclid(n) as usize);
        }
    }

    /// Selects tab `n`; out of range selects the last tab.
    pub fn nth(&mut self, n: usize) {
        if !self.tabs.is_empty() {
            self.current = Some(n.min(self.tabs.len() - 1));
        }
    }

    pub fn current(&self) -> Option<&Tab> {
        self.current.map(|i| &self.tabs[i])
    }

    pub fn get_mut(&mut self, id: TabId) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|t| t.id == id)
    }

    pub fn list(&self) -> &[Tab] {
        &self.tabs
    }

    pub fn current_index(&self) -> Option<usize> {
        self.current
    }
}

/// Average colour of opaque pixels that are not near-white or near-black.
pub fn main_colour(rgba: &[u8]) -> Option<[u8; 3]> {
    let (mut sum, mut n) = ([0u64; 3], 0u64);
    for p in rgba.as_chunks::<4>().0 {
        let rgb = &p[..3];
        if p[3] < 128 || rgb.iter().all(|&c| c > 235) || rgb.iter().all(|&c| c < 20) {
            continue;
        }
        for (s, &c) in sum.iter_mut().zip(rgb) {
            *s += u64::from(c);
        }
        n += 1;
    }
    (n > 0).then(|| sum.map(|s| (s / n) as u8))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(t: &Tabs) -> Vec<TabId> {
        t.list().iter().map(|x| x.id).collect()
    }

    #[test]
    fn open_switch_close() {
        let mut t = Tabs::new();
        let a = t.current().unwrap().id;
        let b = t.open("https://b.org", false);
        let c = t.open("https://c.org", false);
        assert_eq!(ids(&t), vec![a, b, c]);
        t.switch(b);
        assert_eq!(t.close(b), Closed::Tab);
        assert_eq!(t.current().unwrap().id, c);
        assert_eq!(t.close(c), Closed::Tab);
        assert_eq!(t.current().unwrap().id, a);
        // closing a non-current tab keeps the current one
        let d = t.open("https://d.org", true);
        t.switch(a);
        t.close(d);
        assert_eq!(t.current().unwrap().id, a);
    }

    #[test]
    fn open_after_current_inserts_next_to_it() {
        let mut t = Tabs::new();
        let a = t.current().unwrap().id;
        let b = t.open("https://b.org", false);
        t.switch(a);
        let c = t.open("https://c.org", true);
        assert_eq!(ids(&t), vec![a, c, b]);
        assert_eq!(t.current().unwrap().id, c);
    }

    #[test]
    fn closing_last_tab_says_so() {
        let mut t = Tabs::new();
        let id = t.current().unwrap().id;
        assert_eq!(t.close(id), Closed::LastTab);
        assert!(t.list().is_empty());
        assert!(t.current().is_none());
        let n = t.open("https://a.org", true);
        assert_eq!(t.current().unwrap().id, n);
        assert_ne!(n, id);
    }

    #[test]
    fn reopen_restores_url_and_position() {
        let mut t = Tabs::new();
        let a = t.current().unwrap().id;
        let b = t.open("https://b.org", false);
        let c = t.open("https://c.org", false);
        t.close(b);
        assert_eq!(t.reopen(), Some(b));
        assert_eq!(ids(&t), vec![a, b, c]);
        assert_eq!(t.current().unwrap().id, b);
        assert_eq!(t.current().unwrap().url, "https://b.org");
        assert_eq!(t.reopen(), None);
    }

    #[test]
    fn reopen_keeps_last_twenty() {
        let mut t = Tabs::new();
        for i in 0..25 {
            let id = t.open(&format!("https://x{i}.org"), false);
            t.close(id);
        }
        let mut n = 0;
        while t.reopen().is_some() {
            n += 1;
        }
        assert_eq!(n, 20);
    }

    #[test]
    fn next_wraps() {
        let mut t = Tabs::new();
        t.open("https://b.org", false);
        t.open("https://c.org", false);
        t.next(1);
        assert_eq!(t.current_index(), Some(0));
        t.next(-1);
        assert_eq!(t.current_index(), Some(2));
    }

    #[test]
    fn nth_out_of_range_is_last() {
        let mut t = Tabs::new();
        t.open("https://b.org", false);
        t.open("https://c.org", false);
        t.nth(1);
        assert_eq!(t.current_index(), Some(1));
        t.nth(99);
        assert_eq!(t.current_index(), Some(2));
    }

    #[test]
    fn names_fall_back() {
        let mut t = Tabs::new();
        let id = t.open("https://a.org/x", false);
        assert_eq!(t.get_mut(id).unwrap().name(), "a.org");
        assert_eq!(t.list()[0].name(), "New tab");
        t.get_mut(id).unwrap().title = "Hello".into();
        assert_eq!(t.get_mut(id).unwrap().name(), "Hello");
    }

    #[test]
    fn main_colour_skips_white_and_transparent() {
        let px = [
            [255, 0, 0, 255],
            [255, 0, 0, 255],
            [255, 255, 255, 255],
            [250, 250, 250, 255],
            [9, 9, 9, 0],
            [0, 200, 0, 10],
        ]
        .concat();
        assert_eq!(main_colour(&px), Some([255, 0, 0]));
        assert_eq!(main_colour(&[255, 255, 255, 255, 255, 255, 255, 255]), None);
    }
}
