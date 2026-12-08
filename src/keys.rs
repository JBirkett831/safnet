#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    NewTab,
    CloseTab,
    ReopenTab,
    FocusAddress,
    NextTab,
    PrevTab,
    Tab(usize),
    Reload,
    Back,
    Forward,
    Find,
    Bookmark,
    ToggleBeads,
    PrivateWindow,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    FullScreen,
    ForgetEverything,
    Escape,
}

pub fn action(ctrl: bool, shift: bool, alt: bool, key: &str) -> Option<Action> {
    use Action::*;
    Some(match (ctrl, shift, alt, key) {
        (true, false, false, "t") => NewTab,
        (true, true, false, "t") => ReopenTab,
        (true, false, false, "w") => CloseTab,
        (true, false, false, "l") => FocusAddress,
        (true, false, false, "tab") => NextTab,
        (true, true, false, "tab" | "iso_left_tab") => PrevTab,
        (true, false, false, "r") | (false, false, false, "f5") => Reload,
        (true, false, false, "f") => Find,
        (true, false, false, "d") => Bookmark,
        (true, false, false, "h") => ToggleBeads,
        (true, true, false, "p") => PrivateWindow,
        (true, _, false, "equal" | "plus" | "kp_add") => ZoomIn,
        (true, false, false, "minus" | "kp_subtract") => ZoomOut,
        (true, false, false, "0") => ZoomReset,
        (true, false, false, n @ ("1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9")) => {
            Tab(n.parse::<usize>().ok()? - 1)
        }
        (false, false, true, "left") => Back,
        (false, false, true, "right") => Forward,
        (false, false, false, "f11") => FullScreen,
        (true, true, false, "delete") => ForgetEverything,
        (false, false, false, "escape") => Escape,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::Action::*;
    use super::*;

    #[test]
    fn shortcuts() {
        assert_eq!(action(true, false, false, "t"), Some(NewTab));
        assert_eq!(action(true, true, false, "t"), Some(ReopenTab));
        assert_eq!(action(true, false, false, "w"), Some(CloseTab));
        assert_eq!(action(true, false, false, "l"), Some(FocusAddress));
        assert_eq!(action(true, false, false, "tab"), Some(NextTab));
        assert_eq!(action(true, true, false, "tab"), Some(PrevTab));
        assert_eq!(action(true, false, false, "h"), Some(ToggleBeads));
        assert_eq!(action(true, true, false, "p"), Some(PrivateWindow));
        assert_eq!(action(true, false, false, "3"), Some(Tab(2)));
        assert_eq!(action(true, false, false, "9"), Some(Tab(8)));
        assert_eq!(action(true, false, false, "0"), Some(ZoomReset));
        assert_eq!(action(true, false, false, "r"), Some(Reload));
        assert_eq!(action(true, false, false, "f"), Some(Find));
        assert_eq!(action(true, false, false, "d"), Some(Bookmark));
        assert_eq!(action(true, false, false, "equal"), Some(ZoomIn));
        assert_eq!(action(true, false, false, "plus"), Some(ZoomIn));
        assert_eq!(action(true, true, false, "plus"), Some(ZoomIn));
        assert_eq!(action(true, false, false, "kp_add"), Some(ZoomIn));
        assert_eq!(action(true, false, false, "kp_subtract"), Some(ZoomOut));
        assert_eq!(action(true, true, false, "iso_left_tab"), Some(PrevTab));
        assert_eq!(action(true, false, false, "minus"), Some(ZoomOut));
        assert_eq!(action(false, false, true, "left"), Some(Back));
        assert_eq!(action(false, false, true, "right"), Some(Forward));
        assert_eq!(action(false, false, false, "f5"), Some(Reload));
        assert_eq!(action(false, false, false, "f11"), Some(FullScreen));
        assert_eq!(action(false, false, false, "escape"), Some(Escape));
        assert_eq!(action(true, true, false, "delete"), Some(ForgetEverything));
    }

    #[test]
    fn unbound_keys() {
        assert_eq!(action(false, false, false, "a"), None);
        assert_eq!(action(true, false, false, "delete"), None);
        assert_eq!(action(true, false, true, "t"), None);
        assert_eq!(action(false, false, false, "t"), None);
    }
}
