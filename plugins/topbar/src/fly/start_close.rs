//! A local Start command. Only the same window still under the painted selection may close.
use super::*;
use winrust_common::shortcuts::{self, Action};

#[derive(Clone, Copy, PartialEq, Eq)]
struct Target { row: usize, query: u64, scroll: i32, hwnd: HWND, pid: u32 }

thread_local! {
    static SHOWN: Cell<Option<Target>> = const { Cell::new(None) };
}

pub(super) fn clear() { SHOWN.set(None); }

fn target(row: usize, app: &start::AppEntry) -> Option<Target> {
    let hwnd = start::running::target(row, app, false)?;
    let mut pid = 0;
    if unsafe { GetWindowThreadProcessId(hwnd, &mut pid) } == 0 { return None; }
    Some(Target { row, query: QUERY_GEN.get(), scroll: SCROLL_Y.get(), hwnd, pid })
}

pub(super) fn remember(row: usize, app: &start::AppEntry, kind: &str) -> String {
    let shown = target(row, app);
    SHOWN.set(shown);
    let key = shortcuts::cached(Action::StartCloseSelected);
    if shown.is_none() || key.is_none() { return kind.into(); }
    format!("{kind}    {} {}", t!("Закрыть", "Close"), key.format())
}

pub(super) unsafe fn handle(hw: HWND, wp: WPARAM, lp: LPARAM) -> bool {
    let key = shortcuts::cached(Action::StartCloseSelected);
    if !key.matches(shortcuts::current_mods(), wp as u32)
        || !start::taskbar::enabled() || ime::composing() || start_letters_active()
        || OPEN_PIN_GROUP.get().is_some() || asks_power() || POWER_MENU.get() { return false; }
    if lp & (1 << 30) != 0 || !start_selection_active() || PREVIEW.load(Relaxed) || GetForegroundWindow() != hw { return true; }
    let Some(shown) = SHOWN.get() else { return true };
    let row = SEL.get();
    let Some(index) = filtered().get(row).copied() else { return true };
    let current = lock_apps().get(index).and_then(|app| target(row, app));
    if current == Some(shown) && request_close(shown.hwnd) {
        clear();
        close_now();
    }
    true
}

// Never use the taskbar's elevated taskkill fallback. Let the app prompt for unsaved work.
unsafe fn request_close(hwnd: HWND) -> bool {
    PostMessageW(hwnd, WM_SYSCOMMAND, SC_CLOSE as usize, 0) != 0
}

#[test]
fn start_close_posts_one_normal_close_command() {
    let key = Action::StartCloseSelected.default();
    assert!(!Action::StartCloseSelected.global() && key.matches(shortcuts::MOD_CONTROL, 0x57));
    assert!(Action::StartCloseSelected.accepts_binding(key));
    assert!(!Action::StartCloseSelected.accepts_binding(shortcuts::Shortcut::new(shortcuts::MOD_SHIFT, 0x57)));
    assert!(!Action::StartCloseSelected.accepts_binding(shortcuts::Shortcut::new(0, 0x2e)));
    unsafe {
        let w = CreateWindowExW(0, wide("STATIC").as_ptr(), null(), 0, 0, 0, 0, 0, HWND_MESSAGE, null_mut(), null_mut(), null());
        assert!(!w.is_null());
        assert!(request_close(w));
        let mut msg: MSG = zeroed();
        assert_ne!(PeekMessageW(&mut msg, w, WM_SYSCOMMAND, WM_SYSCOMMAND, PM_REMOVE), 0);
        assert_eq!(msg.wParam, SC_CLOSE as usize);
        assert_ne!(IsWindow(w), 0);
        DestroyWindow(w);
    }
}
