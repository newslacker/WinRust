//! Focus mode. Keep rendering and the mouse hook off the taskbar's UI thread.
pub(crate) mod controls;
mod drag;
mod shade;

use std::{cell::{Cell, RefCell}, ptr::{null, null_mut}, time::Instant};
use windows_sys::Win32::{
    Foundation::*,
    System::LibraryLoader::GetModuleHandleW,
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};
use windows_sys::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};

pub(crate) const TOGGLE: u32 = WM_APP + 95;
const REFRESH: u32 = WM_APP + 1;
const CLICK: u32 = WM_APP + 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct App(HWND, u32);

#[derive(Default)]
struct Group {
    members: Vec<App>,
}

impl Group {
    // A new pair keeps both windows bright when the user moves to a third app.
    // Removing a member never takes focus away from that third app.
    fn click(&mut self, active: App, target: App) -> bool {
        if active == target { return false; }
        if let Some(i) = self.members.iter().position(|w| *w == target) {
            self.members.swap_remove(i);
            false
        } else {
            if !self.members.contains(&active) { self.members.push(active); }
            self.members.push(target);
            true
        }
    }

    fn bright(&self, active: App, w: App) -> bool {
        w == active || self.members.contains(&w)
    }
}

#[derive(Default)]
struct Scene {
    group: Group,
    apps: Vec<App>,
    active: Option<App>,
}

thread_local! {
    static SCENE: RefCell<Scene> = RefCell::default();
    static EAT_UP: Cell<Option<Instant>> = const { Cell::new(None) };
}

unsafe fn identity(w: HWND) -> App {
    let mut pid = 0;
    GetWindowThreadProcessId(w, &mut pid);
    App(w, pid)
}

unsafe fn under(pt: POINT) -> App {
    identity(GetAncestor(WindowFromPoint(pt), GA_ROOT))
}

unsafe fn ctrl_click(pt: POINT) -> bool {
    let active = identity(GetForegroundWindow());
    let target = under(pt);
    if active == target { return false; }
    SCENE.with(|s| {
        let Ok(scene) = s.try_borrow() else { return false; };
        if scene.active != Some(active) || !scene.apps.contains(&target) { return false; }
        // Return from the hook before asking Windows to change foreground.
        PostMessageW(null_mut(), CLICK, target.0 as usize, target.1 as isize) != 0
    })
}

unsafe fn apply_click(target: App) {
    let active = identity(GetForegroundWindow());
    if identity(target.0) != target || !crate::menu_dismiss::restorable(target.0) { return; }
    let activate = SCENE.with(|s| {
        let mut scene = s.borrow_mut();
        scene.active == Some(active) && scene.apps.contains(&target) && scene.group.click(active, target)
    });
    if activate { SetForegroundWindow(target.0); }
}

unsafe extern "system" fn mouse(code: i32, wp: usize, lp: isize) -> isize {
    if code >= 0 {
        // A secure desktop switch can lose the release. Never eat the next gesture's up.
        if wp as u32 == WM_LBUTTONDOWN { EAT_UP.set(None); }
        if wp as u32 == WM_LBUTTONUP && EAT_UP.take().is_some_and(|t| t.elapsed().as_secs() < 2) { return 1; }
        if wp as u32 == WM_LBUTTONDOWN && controls::enabled() && GetAsyncKeyState(VK_CONTROL as i32) < 0
            && [VK_SHIFT, VK_MENU, VK_LWIN, VK_RWIN].iter().all(|&k| GetAsyncKeyState(k as i32) >= 0)
            && ctrl_click((*(lp as *const MSLLHOOKSTRUCT)).pt)
        {
            EAT_UP.set(Some(Instant::now()));
            return 1;
        }
    }
    CallNextHookEx(null_mut(), code, wp, lp)
}

// Explorer shows a large, mostly transparent Snap Layouts surface while dragging.
// Its rectangular bounds would otherwise punch a bright hole through background apps.
fn snap_surface(ex: u32, class: &[u16]) -> bool {
    let flags = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW;
    ex & flags == flags && class.iter().copied().eq("XamlExplorerHostIslandWindow".encode_utf16())
}

unsafe fn is_snap_surface(w: HWND) -> bool {
    let ex = GetWindowLongW(w, GWL_EXSTYLE) as u32;
    if ex & WS_EX_TRANSPARENT == 0 { return false; }
    let mut class = [0u16; 64];
    let len = GetClassNameW(w, class.as_mut_ptr(), 64).max(0) as usize;
    snap_surface(ex, &class[..len])
}

unsafe extern "system" fn collect(w: HWND, lp: isize) -> i32 {
    if IsWindowVisible(w) != 0 && IsIconic(w) == 0 && !is_snap_surface(w) {
        (*(lp as *mut Vec<HWND>)).push(w);
    }
    1
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Surface { App, Desktop, Bar, Popup }

fn classify(class: &str, ours: bool, ex: u32) -> Surface {
    if crate::fullscreen::is_desktop_class(class) { return Surface::Desktop; }
    if matches!(class, "Shell_TrayWnd" | "Shell_SecondaryTrayWnd")
        || (ours && matches!(class, "topbar" | "topbar_second")) {
        return Surface::Bar;
    }
    if ours || ex & WS_EX_NOACTIVATE != 0 || matches!(class, "#32768" | "ComboLBox" | "tooltips_class32") {
        return Surface::Popup;
    }
    if crate::arrange::arrangeable(false, true, false, false, ex & WS_EX_TOOLWINDOW != 0, ex & WS_EX_APPWINDOW != 0, class) {
        Surface::App
    } else {
        Surface::Popup
    }
}

unsafe fn surface(w: HWND, pid: u32) -> Surface {
    let mut buf = [0u16; 80];
    let len = GetClassNameW(w, buf.as_mut_ptr(), 80).max(0) as usize;
    classify(&String::from_utf16_lossy(&buf[..len]), pid == std::process::id(), GetWindowLongW(w, GWL_EXSTYLE) as u32)
}

unsafe fn frame(shade: &mut shade::Shade) {
    let fg = GetForegroundWindow();
    let start = IsWindowVisible(crate::fly::start_hwnd()) != 0;
    let strength = if start { controls::start_strength() } else { controls::strength() };
    // The foreground can be null for one tick between two windows.
    if !start && fg.is_null() {
        SCENE.with(|s| s.borrow_mut().active = None);
        return;
    }
    let active = identity(fg);
    let foreground = surface(fg, active.1);
    if strength == 0 || (!start && (foreground == Surface::Desktop
        || (foreground == Surface::App && crate::fullscreen::covers_own_monitor(fg)))) {
        SCENE.with(|s| s.borrow_mut().active = None);
        shade.hide();
        return;
    }
    let mut windows: Vec<HWND> = Vec::new();
    EnumWindows(Some(collect), &mut windows as *mut _ as isize);
    windows.retain(|&w| !shade.owns(w) && crate::menu_dismiss::restorable(w));
    let mut bars = Vec::new();
    let layers = SCENE.with(|s| {
        let Scene { apps, active: current, group } = &mut *s.borrow_mut();
        apps.clear();
        group.members.retain(|w| identity(w.0) == *w);
        let layers = windows.iter().map(|&w| {
            let id = identity(w);
            let dim = match surface(w, id.1) {
                Surface::App => {
                    apps.push(id);
                    start || !group.bright(active, id)
                }
                Surface::Desktop => true,
                // The bar stays above a dragged app. Shade it separately so the
                // moving window can still pass over the desktop shade.
                Surface::Bar => {
                    if w != fg { bars.push(w); }
                    false
                }
                Surface::Popup => false,
            };
            (w, dim)
        }).collect::<Vec<_>>();
        *current = (!start && apps.contains(&active)).then_some(active);
        layers
    });
    // During a native move/resize DWM can composite the foreground window directly.
    // Recheck the actual move state so a missed end event cannot leave us underneath.
    let behind = if !start && drag::moving(fg) { drag::below(&layers, fg) } else { None };
    if let Some(background) = behind {
        shade.draw(background, strength, fg);
    } else {
        shade.draw(&layers, strength, HWND_TOPMOST);
    }
    shade.draw_bars(&windows, &bars, strength);
}

static STOP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

unsafe extern "system" fn foreground_changed(_: HWINEVENTHOOK, _: u32, _: HWND, _: i32, _: i32, _: u32, _: u32) {
    // Queue a frame immediately. The timer is still needed for window movement.
    PostMessageW(null_mut(), REFRESH, 0, 0);
}

pub(crate) fn shutdown() { STOP.store(true, std::sync::atomic::Ordering::Release); }

pub(crate) fn start() {
    let _ = std::thread::Builder::new().name("focus".into()).spawn(|| unsafe {
        let Some(mut shade) = shade::Shade::new() else { return };
        let mut hook: HHOOK = null_mut();
        let mut showing = false;
        let mut msg = MSG::default();
        if SetTimer(null_mut(), 0, 32, None) == 0 { return; }
        let events = SetWinEventHook(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND,
            null_mut(), Some(foreground_changed), 0, 0, WINEVENT_OUTOFCONTEXT);
        let moves = SetWinEventHook(EVENT_SYSTEM_MOVESIZESTART, EVENT_SYSTEM_MOVESIZEEND,
            null_mut(), Some(foreground_changed), 0, 0, WINEVENT_OUTOFCONTEXT);
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            if STOP.load(std::sync::atomic::Ordering::Acquire) { break; }
            if msg.hwnd.is_null() && matches!(msg.message, WM_TIMER | REFRESH | CLICK) {
                if controls::enabled() {
                    if msg.message == CLICK { apply_click(App(msg.wParam as HWND, msg.lParam as u32)); }
                    if hook.is_null() {
                        hook = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse), GetModuleHandleW(null()), 0);
                    }
                    showing = true;
                    frame(&mut shade);
                } else {
                    if showing {
                        showing = false;
                        shade.hide();
                        SCENE.with(|s| *s.borrow_mut() = Scene::default());
                    }
                    if !hook.is_null() && EAT_UP.get().is_none_or(|t| t.elapsed().as_secs() >= 2) {
                        UnhookWindowsHookEx(hook);
                        hook = null_mut();
                    }
                }
            } else {
                DispatchMessageW(&msg);
            }
        }
        if !hook.is_null() { UnhookWindowsHookEx(hook); }
        if !events.is_null() { UnhookWinEvent(events); }
        if !moves.is_null() { UnhookWinEvent(moves); }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    const A: App = App(1 as HWND, 1);
    const B: App = App(2 as HWND, 2);
    const C: App = App(3 as HWND, 3);

    #[test]
    fn transparent_snap_panel_does_not_exempt_the_apps_behind_it() {
        let class: Vec<_> = "XamlExplorerHostIslandWindow".encode_utf16().collect();
        assert!(snap_surface(0x2800A8, &class));
        assert!(!snap_surface(0x2800A8 & !WS_EX_TRANSPARENT, &class));
        assert!(!snap_surface(0x2800A8, &[]));
    }

    #[test]
    fn desktop_and_taskbars_dim_without_treating_popups_as_apps() {
        for class in ["Progman", "WorkerW", "WinRustFence"] {
            assert_eq!(classify(class, false, WS_EX_TOOLWINDOW), Surface::Desktop);
        }
        for class in ["topbar", "topbar_second"] {
            assert_eq!(classify(class, true, WS_EX_NOACTIVATE), Surface::Bar);
        }
        assert_eq!(classify("Shell_TrayWnd", false, 0), Surface::Bar);
        assert_eq!(classify("topbar_fly", true, 0), Surface::Popup);
        assert_eq!(classify("#32768", false, 0), Surface::Popup);
        assert_eq!(classify("RustExplorer", false, 0), Surface::App);
    }

    #[test]
    fn active_click_never_changes_the_group() {
        let mut group = Group::default();
        assert!(!group.click(A, A));
        assert!(group.members.is_empty());
        assert!(group.click(A, B));
        assert!(!group.click(B, B));
        assert!(group.bright(C, B));
    }

    #[test]
    fn pair_then_unpin_either_from_a_third_window_without_activating_it() {
        let mut group = Group::default();
        assert!(group.click(A, B));
        assert!(group.bright(C, B) && group.bright(C, A));
        assert!(!group.click(C, B));
        assert!(group.bright(C, A) && !group.bright(C, B));
        assert!(!group.bright(C, App(A.0, 77)));
        assert!(!group.click(C, A));
        assert!(group.members.is_empty());
    }
}
