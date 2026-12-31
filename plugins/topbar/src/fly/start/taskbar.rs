//! Windows 11 Start mirrors taskbar apps, optionally including closed pins.
//! These transient entries never change the separate saved Start pins or the complete All catalog.

use super::*;

pub(in crate::fly) fn enabled() -> bool {
    !crate::start_win7() && matches!(style(), Style::Win11Light | Style::Win11Dark)
}

#[cfg(test)]
thread_local!(static TEST_INCLUDE_CLOSED: Cell<Option<bool>> = const { Cell::new(None) });

pub(in crate::fly) fn include_closed() -> bool {
    #[cfg(test)]
    if let Some(include) = TEST_INCLUDE_CLOSED.get() { return include; }
    i18n::startmenu::include_closed_pins()
}

pub(in crate::fly) fn heading() -> &'static str {
    if include_closed() {
        t!("Закреплённые и открытые", "Pinned + open", ar: "المثبتة والمفتوحة", ja: "ピン留め済み + 起動中", pt: "Fixados + abertos", zh: "固定和已打开", cs: "Připnuté + otevřené", es: "Ancladas + abiertas", de: "Angeheftet + geöffnet", fr: "Épinglés + ouverts", tr: "Sabitlenen + açık", tw: "釘選和已開啟", ko: "고정 + 실행 중", uk: "Закріплені та відкриті", pl: "Przypięte + otwarte")
    } else {
        t!("Открытые", "Open", ar: "المفتوحة", ja: "起動中", pt: "Abertos", zh: "已打开", cs: "Otevřené", es: "Abiertas", de: "Geöffnet", fr: "Ouverts", tr: "Açık", tw: "已開啟", ko: "실행 중", uk: "Відкриті", pl: "Otwarte")
    }
}

/// Buttons carry the user's drag order. Keep one launcher per pin, then include any pin not yet refreshed into buttons.
fn ordered_pins(count: usize, buttons: impl Iterator<Item = Option<usize>>) -> Vec<usize> {
    let mut order = Vec::with_capacity(count);
    for i in buttons.flatten().chain(0..count) {
        if i < count && !order.contains(&i) { order.push(i); }
    }
    order
}

#[derive(Clone, PartialEq)]
struct Source {
    path: Vec<u16>, target: String, plain: bool, id: String, window: isize, pid: u32,
}

// Secondary taskbars can hide idle pins, or show just this monitor's windows.
// Reuse their actual button projection, ignoring synthetic search slots.
fn monitor_buttons() -> (Vec<usize>, isize, bool) {
    let secondary = unsafe { second_bar() };
    if let Some(bar) = secondary {
        let own = crate::opt(crate::Opt::OwnMonitor) != 0;
        let mon = if own { unsafe { crate::second::monitor_of(bar).map_or(0, |m| crate::mon_id(m)) } } else { 0 };
        return (unsafe { crate::second::shown_buttons(bar) }, mon, true);
    }
    (crate::BTNS.with_borrow(|b| (0..b.len()).filter(|&i| b[i].mon == 0).collect()), 0, false)
}

fn sources() -> Vec<Source> {
    let include_closed = include_closed();
    let (slots, monitor, secondary) = monitor_buttons();
    crate::PINS.with_borrow(|pins| {
        crate::BTNS.with_borrow(|buttons| {
            let mut out = Vec::new();
            let mut seen = Vec::new();
            let pin = |p: &crate::Pin| Source { path: p.lnk.clone(), target: p.target.clone(), plain: p.args.is_empty(), id: p.aumid.clone(), window: 0, pid: 0 };
            for b in slots.iter().filter_map(|&i| buttons.get(i)) {
                let visible = b.wins.iter().filter(|_| b.mon == monitor).find_map(|&w| {
                    let mut pid = 0;
                    unsafe { (GetWindowThreadProcessId(w, &mut pid) != 0 && IsWindowVisible(w) != 0).then_some((w, pid)) }
                });
                if let Some(i) = b.pin.filter(|&i| i < pins.len()) {
                    if (include_closed || visible.is_some()) && !seen.contains(&i) {
                        seen.push(i); out.push(pin(&pins[i]));
                    }
                } else if let Some((w, pid)) = visible {
                    out.push(Source { path: Vec::new(), target: String::new(), plain: false, id: String::new(), window: w as isize, pid });
                }
            }
            // Includes closed pins even if buttons have not yet refreshed. Start and system buttons have no app windows.
            if include_closed && !secondary {
                for i in ordered_pins(pins.len(), seen.into_iter().map(Some)) {
                    if !out.iter().any(|s| s.window == 0 && s.path == pins[i].lnk) { out.push(pin(&pins[i])); }
                }
            }
            out
        })
    })
}

fn pin_name(apps: &[AppEntry], path: &[u16], target: &str, id: &str) -> String {
    if let Some(a) = apps.iter().find(|a| !a.taskbar_pin && a.path == path) { return a.name.clone(); }
    let p = wstr(path);
    // Normal shortcuts carry the app/profile label. Taskband-only copies have generated hash names.
    if !p.to_lowercase().contains(r"\topbar-taskband\") {
        return super::favorites::pin_name(&p);
    }
    let known = APP_NAMES.lock().unwrap().as_ref().and_then(|(exes, ids)| {
        ids.get(id).or_else(|| exes.get(target)).cloned()
    });
    known.unwrap_or_else(|| {
        let name = unsafe { crate::mac::real_name(target, null_mut(), id) };
        if name.is_empty() { crate::fly::app_name_for_path(apps, &p) } else { name }
    })
}

/// Run before the filter's generation key is read. No shell lookups or catalog mutation on the normal paint path.
pub(super) fn sync() {
    let pins = if enabled() { sources() } else { Vec::new() };
    let mut apps = lock_apps();
    let old: Vec<_> = apps.iter().filter(|a| a.taskbar_pin).collect();
    let same = |a: &AppEntry, s: &Source| a.taskbar_window == s.window && a.taskbar_pid == s.pid &&
        (s.window != 0 || (a.path == s.path && a.program == if s.plain { s.target.as_str() } else { "" }));
    if old.len() == pins.len() && old.iter().zip(&pins).all(|(a, s)| same(a, s)) {
        return;
    }
    let old: Vec<_> = old.into_iter().cloned().collect();
    apps.retain(|a| !a.taskbar_pin);
    for s in pins {
        if let Some(app) = old.iter().find(|a| same(a, &s)) {
            apps.push(app.clone());
            continue;
        }
        let (name, path) = if s.window == 0 {
            (pin_name(&apps, &s.path, &s.target, &s.id), s.path)
        } else { unsafe {
            let w = s.window as HWND;
            let exe = crate::apps::exe_of(w);
            let id = crate::apps::win_aumid(w).to_lowercase();
            // Desktop AUMIDs distinguish browser profiles/web apps; never infer them from browser.exe alone.
            let path = if !id.is_empty() { wide(&format!(r"shell:AppsFolder\{id}")) } else { wide(&exe) };
            let name = crate::mac::real_name(&exe, w, &id);
            (if name.is_empty() { crate::win_title(w) } else { name }, path)
        }};
        let mut app = AppEntry::new(name, path, true);
        app.pin_search = true;
        app.taskbar_pin = true;
        app.taskbar_window = s.window;
        app.taskbar_pid = s.pid;
        if s.plain { app.program = s.target; }
        apps.push(app);
    }
    APPS_GEN.fetch_add(1, Release);
}

/// Relaunch an unpinned taskbar window using its own app/profile command, then the taskbar's usual new-instance action.
pub(in crate::fly) unsafe fn launch_window(app: &AppEntry) -> bool {
    if app.taskbar_window == 0 || target(app, false).is_none() { return false; }
    close_now();
    let w = app.taskbar_window as HWND;
    if !crate::pins::launch_window_relaunch(w) {
        crate::activate::launch_instance(crate::DragButton::Window(app.taskbar_window));
    }
    true
}

fn live_window(app: &AppEntry, w: HWND) -> bool {
    let mut pid = 0;
    unsafe {
        GetWindowThreadProcessId(w, &mut pid) != 0 && pid == app.taskbar_pid && IsWindowVisible(w) != 0
    }
}

fn choose(app: &AppEntry, shift: bool, valid: impl Fn(HWND) -> bool) -> Option<HWND> {
    if !app.taskbar_pin || shift { return None; }
    if app.taskbar_window != 0 {
        let w = app.taskbar_window as HWND;
        return valid(w).then_some(w);
    }
    let (_, monitor, _) = monitor_buttons();
    crate::PINS.with_borrow(|pins| {
        let pin = pins.iter().position(|p| p.lnk == app.path)?;
        crate::BTNS.with_borrow(|buttons| buttons.iter().filter(|b| b.mon == monitor && b.pin == Some(pin))
            .flat_map(|b| &b.wins).copied().find(|&w| valid(w)))
    })
}

/// The prefix and All share row indices for painting, mouse hits, arrows, Enter and alphabet jumps.
pub(super) fn prepend(all: Vec<usize>) -> (Vec<usize>, Seg) {
    let mut head: Vec<_> = lock_apps().iter().enumerate().filter(|(_, a)| a.taskbar_pin).map(|(i, _)| i).collect();
    let seg = Seg { at: 0, n: head.len(), new: 0 };
    head.extend(all);
    (head, seg)
}

/// Keep a taskbar alias out of search when the ordinary catalog already has the same plain launcher.
/// Argument-bearing browser profiles/web apps retain their separate shortcut identity.
pub(super) fn search_entry(apps: &[AppEntry], app: &AppEntry) -> bool {
    if app.taskbar_window != 0 {
        if let Some(covered) = super::running::catalog_window(apps, app.taskbar_window, app.taskbar_pid) {
            return !covered;
        }
    }
    !app.taskbar_pin || !apps.iter().any(|a| !a.taskbar_pin && !a.is_group &&
        (a.path == app.path || (app.taskbar_window != 0 && a.lower == app.lower)
            || (!app.program.is_empty() && a.program == app.program && a.lower == app.lower)))
}

pub(super) fn window_row(app: &AppEntry) -> Option<(isize, u32, String)> {
    (app.taskbar_window != 0 && target(app, false).is_some()).then(||
        (app.taskbar_window, app.taskbar_pid, unsafe { crate::win_title(app.taskbar_window as HWND) }))
}

/// Borrowed taskbar/window icons cover transient desktop AUMIDs that have no Shell AppsFolder icon.
pub(in crate::fly) unsafe fn icon(app: &AppEntry) -> HICON {
    if !app.taskbar_pin { return null_mut(); }
    if app.taskbar_window != 0 {
        let w = app.taskbar_window as HWND;
        if !live_window(app, w) { return null_mut(); }
        return crate::win_meta(w).1;
    }
    crate::PINS.with_borrow(|pins| pins.iter().find(|p| p.lnk == app.path).map_or(null_mut(), |p| p.icon))
}

pub(in crate::fly) fn target(app: &AppEntry, shift: bool) -> Option<HWND> {
    choose(app, shift, |w| if app.taskbar_window != 0 { live_window(app, w) } else {
        unsafe { IsWindow(w) != 0 && IsWindowVisible(w) != 0 }
    })
}

#[cfg(test)]
mod tests;
