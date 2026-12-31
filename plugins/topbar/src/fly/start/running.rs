//! Keep window identity beside the filtered rows. The app catalog stays intact for
//! Shift+Enter, context menus and the unfiltered Start page.
use super::*;
use std::borrow::Cow;
use std::sync::mpsc::{channel, Receiver};

pub(in crate::fly) const READY: u32 = WM_APP + 49;

#[derive(Clone)]
struct Window {
    path: String,
    hwnd: isize,
    pid: u32,
    title: String,
}

thread_local! {
    static PENDING: RefCell<Option<Receiver<Vec<Window>>>> = const { RefCell::new(None) };
    static LIVE: RefCell<Vec<Window>> = const { RefCell::new(Vec::new()) };
    static LIVE_READY: Cell<bool> = const { Cell::new(false) };
    // Running rows form a prefix. The remaining rows use normal Start activation.
    static ROWS: RefCell<Vec<Window>> = const { RefCell::new(Vec::new()) };
}

pub(in crate::fly) fn begin(hw: HWND) {
    LIVE.with_borrow_mut(Vec::clear);
    LIVE_READY.set(false);
    refresh(hw);
}

// A search for loose executables can update the catalog while typing.
// Keep the last good window identities until their replacements arrive.
pub(in crate::fly) fn refresh(hw: HWND) {
    let (tx, rx) = channel();
    // Dropping the previous receiver discards late results from older Start windows.
    PENDING.set(Some(rx));
    ROWS.with_borrow_mut(Vec::clear);
    FILTER_CACHE.set(None);
    let handle = hw as isize;
    let _ = std::thread::Builder::new().spawn(move || {
        let mut apps = lock_apps().clone();
        // The filter adds custom pins lazily on the first keystroke. Include them
        // in the worker's private catalog even when the query is still blank.
        let pins: Vec<_> = lock_pins().all_paths().into_iter().map(str::to_owned).collect();
        for path in pins {
            if !apps.iter().any(|a| a.path_str.eq_ignore_ascii_case(&path)) {
                apps.push(AppEntry::new(String::new(), wide(&path), true));
            }
        }
        let indices: Vec<_> = (0..apps.len()).filter(|&i| !apps[i].is_group && apps[i].taskbar_window == 0).collect();
        let windows = super::identity::snapshot(&apps, &indices).into_iter().map(|(i, hwnd, pid, title)| {
            Window { path: apps[i].path_str.clone(), hwnd, pid, title }
        }).collect();
        if tx.send(windows).is_ok() && START_HW.load(Acquire) == handle {
            unsafe { PostMessageW(handle as HWND, READY, 0, 0) };
        }
    });
}

pub(in crate::fly) fn receive() -> bool {
    let Some(windows) = PENDING.with_borrow(|r| r.as_ref()?.try_recv().ok()) else { return false };
    PENDING.set(None);
    LIVE.set(windows);
    LIVE_READY.set(true);
    FILTER_CACHE.set(None);
    true
}

/// A completed catalog snapshot tells whether a transient taskbar window already has an exact searchable identity.
pub(super) fn catalog_window(apps: &[AppEntry], hwnd: isize, pid: u32) -> Option<bool> {
    LIVE_READY.get().then(|| LIVE.with_borrow(|windows| windows.iter().any(|w|
        w.hwnd == hwnd && w.pid == pid && apps.iter().any(|a| !a.taskbar_pin && a.path_str == w.path))))
}

pub(super) fn rank(apps: &[AppEntry], q: &str, mut found: Vec<usize>) -> Vec<usize> {
    ROWS.with_borrow_mut(Vec::clear);
    if q.is_empty() { return found; }
    let mut hits = LIVE.with_borrow(|windows| windows.iter().filter_map(|w| {
        let i = apps.iter().position(|a| a.path_str == w.path && a.taskbar_window == 0)?;
        let order = found.iter().position(|&ai| ai == i);
        if order.is_none() && !w.title.to_lowercase().contains(q) { return None; }
        Some((order.unwrap_or(usize::MAX), i, w.clone()))
    }).collect::<Vec<_>>());
    // Apps absent from Start's catalog remain searchable by app name and live window title.
    // Prefer the catalog snapshot's exact HWND when it already represents the same taskbar window.
    for (i, app) in apps.iter().enumerate().filter(|(_, a)| a.taskbar_window != 0) {
        if hits.iter().any(|(_, _, w)| w.hwnd == app.taskbar_window && w.pid == app.taskbar_pid) { continue; }
        let Some((hwnd, pid, title)) = super::taskbar::window_row(app) else { continue };
        let order = found.iter().position(|&ai| ai == i);
        if order.is_none() && !title.to_lowercase().contains(q) { continue; }
        if !super::taskbar::search_entry(apps, app) { continue; }
        hits.push((order.unwrap_or(usize::MAX), i, Window { path: app.path_str.clone(), hwnd, pid, title }));
    }
    // Preserve Start's own relevance ordering, then title-only hits in window order.
    hits.sort_by_key(|x| x.0);
    found.retain(|i| !hits.iter().any(|x| x.1 == *i || (apps[*i].taskbar_window != 0
        && x.2.hwnd == apps[*i].taskbar_window && x.2.pid == apps[*i].taskbar_pid)));
    let mut result = hits.iter().map(|x| x.1).collect::<Vec<_>>();
    result.append(&mut found);
    ROWS.set(hits.into_iter().map(|x| x.2).collect());
    result
}

pub(in crate::fly) fn is_running(i: usize, app: &AppEntry) -> bool {
    ROWS.with_borrow(|rows| rows.get(i).is_some_and(|w| w.path == app.path_str))
        || (app.taskbar_pin && super::taskbar::target(app, false).is_some())
}

pub(in crate::fly) fn label(i: usize, app: &AppEntry) -> Cow<'_, str> {
    ROWS.with_borrow(|rows| {
        let Some(w) = rows.get(i).filter(|w| w.path == app.path_str) else {
            return if app.taskbar_pin && super::taskbar::target(app, false).is_some() {
                Cow::Owned(format!("●  {}", app.name))
            } else { Cow::Borrowed(app.name.as_str()) };
        };
        let title = w.title.trim();
        if title.is_empty() || title.eq_ignore_ascii_case(&app.name) {
            Cow::Owned(format!("●  {}", app.name))
        } else {
            Cow::Owned(format!("●  {} — {title}", app.name))
        }
    })
}

fn choose(i: usize, app: &AppEntry, shift: bool, valid: impl FnOnce(&Window) -> bool) -> Option<HWND> {
    if shift { return None; }
    ROWS.with_borrow(|rows| {
        let w = rows.get(i)?;
        (w.path == app.path_str && valid(w)).then_some(w.hwnd as HWND)
    })
}

pub(in crate::fly) fn target(i: usize, app: &AppEntry, shift: bool) -> Option<HWND> {
    choose(i, app, shift, |w| unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(w.hwnd as HWND, &mut pid) != 0 && pid == w.pid && IsWindowVisible(w.hwnd as HWND) != 0
    }).or_else(|| super::taskbar::target(app, shift))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_transient_taskbar_rows_cannot_duplicate_typed_catalog_or_title_hits() {
        let catalog = AppEntry::new("YouTube Music".into(), wide("music.lnk"), false);
        let mut transient = AppEntry::new("YouTube Music".into(), wide(r"shell:AppsFolder\Music"), true);
        transient.taskbar_pin = true;
        transient.taskbar_window = 99;
        let apps = [catalog, transient];
        LIVE.set(apps.iter().enumerate().map(|(i, app)| Window {
            path: app.path_str.clone(), hwnd: i as isize + 1, pid: 9, title: "Your playlist".into(),
        }).collect());
        let found = super::super::filter::search(&apps, "you", |_| 0);
        assert_eq!(found, [0]);
        assert_eq!(rank(&apps, "you", found), [0]);
        assert_eq!(rank(&apps, "playlist", vec![]), [0], "late worker results cannot bring transient rows back by title");
        let mut alias = apps[0].clone();
        alias.taskbar_pin = true;
        assert_eq!(choose(0, &alias, false, |_| true).unwrap() as isize, 1, "typed rows retain the exact window identity");
        LIVE.with_borrow_mut(Vec::clear);
        ROWS.with_borrow_mut(Vec::clear);
    }

    #[test]
    fn running_rows_keep_window_identity_and_launch_override() {
        let apps = ["YouTube", "YouTube Music"].map(|name| AppEntry::new(name.into(), wide(name), false));
        LIVE.set(["Playlist", "Album"].into_iter().enumerate().map(|(i, title)| Window {
            path: apps[1].path_str.clone(), hwnd: i as isize + 1, pid: 9, title: title.into(),
        }).collect());
        assert_eq!(rank(&apps, "you", vec![0, 1]), [1, 1, 0]);
        assert!(is_running(0, &apps[1]));
        assert!(!is_running(2, &apps[0]));
        assert!(!is_running(0, &apps[0]));
        assert_eq!(label(1, &apps[1]), "●  YouTube Music — Album");
        assert_eq!(choose(1, &apps[1], false, |_| true).unwrap() as isize, 2);
        assert!(choose(0, &apps[1], true, |_| true).is_none());
        assert!(choose(0, &apps[1], false, |_| false).is_none());
        assert!(choose(0, &apps[0], false, |_| true).is_none());
        assert_eq!(rank(&apps, "album", vec![]), [1]);
        assert_eq!(label(0, &apps[1]), "●  YouTube Music — Album");
        assert_eq!(rank(&apps, "", vec![0, 1]), [0, 1]);
        assert_eq!(label(1, &apps[1]), "YouTube Music");
        LIVE.with_borrow_mut(Vec::clear);
    }
}
