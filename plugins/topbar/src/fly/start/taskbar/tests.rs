use super::*;

#[test]
fn start_taskbar_order_keeps_closed_pins_and_ignores_control_slots() {
    assert_eq!(ordered_pins(4, [None, Some(2), None, Some(0), Some(2), Some(99)].into_iter()), [2, 0, 1, 3]);
    assert!(ordered_pins(0, [None, Some(99)].into_iter()).is_empty());
}

#[test]
fn start_taskbar_page_keeps_all_search_hits_scroll_and_window_identity() {
    use std::sync::atomic::AtomicU32;
    use windows_sys::Win32::System::{StationsAndDesktops::*, Threading::GetCurrentThreadId};
    const CHILD: &str = "WINRUST_START_TASKBAR_TEST_CHILD";
    const TEST: &str = "fly::start::taskbar::tests::start_taskbar_page_keeps_all_search_hits_scroll_and_window_identity";
    if std::env::var_os(CHILD).is_none() {
        let profile = std::env::temp_dir().join(format!("winrust-start-taskbar-{}", std::process::id()));
        assert!(!profile.exists());
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", TEST, "--nocapture"])
            .env(CHILD, "1").env("APPDATA", &profile).env("LOCALAPPDATA", &profile).env("PROGRAMDATA", &profile)
            .env_remove("WINRUST_STYLE").output().unwrap();
        assert!(result.status.success() && String::from_utf8_lossy(&result.stdout).contains("1 passed"),
            "{}\n{}", String::from_utf8_lossy(&result.stdout), String::from_utf8_lossy(&result.stderr));
        return;
    }

    unsafe {
        // Test app windows stay on an isolated desktop, away from the user's applications and taskbar.
        let original = GetThreadDesktop(GetCurrentThreadId());
        let desk = CreateDesktopW(wide(&format!("WinRustStartTaskbar-{}", std::process::id())).as_ptr(), null(), null(), 0,
            DESKTOP_CREATEWINDOW | DESKTOP_READOBJECTS | DESKTOP_WRITEOBJECTS, null());
        assert!(!desk.is_null());
        assert_ne!(SetThreadDesktop(desk), 0);
        let window = |title: &str| CreateWindowExW(0, wide("STATIC").as_ptr(), wide(title).as_ptr(), WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            0, 0, 320, 200, null_mut(), null_mut(), GetModuleHandleW(null()), null());
        let (minimized, unpinned) = (window("Minimized app"), window("Unpinned app"));
        let hidden = window("Hidden helper");
        ShowWindow(hidden, SW_HIDE);
        assert!(!minimized.is_null() && !unpinned.is_null());
        ShowWindow(minimized, SW_MINIMIZE);
        assert_ne!(IsIconic(minimized), 0);
        assert!(crate::options::OPT_VALS.set(std::array::from_fn(|_| AtomicU32::new(0))).is_ok());
        SCALE.set(1.0);
        BAR_ROOM.set(640);
        QUERY.set(String::new());
        SCROLL_Y.set(0);
        crate::PINS.set(["Running.lnk", "Closed custom profile.lnk"].map(|p| crate::Pin {
            lnk: wide(p), target: String::new(), args: String::new(), aumid: String::new(), icon: null_mut(), file_manager: false,
        }).into());
        let button = |pin, wins| crate::Btn { pin, wins, icon: null_mut(), mon: 0, title: String::new() };
        crate::BTNS.set(vec![button(None, vec![]), button(Some(1), vec![hidden]), button(None, vec![1 as HWND, unpinned]),
            button(Some(0), vec![minimized]), button(None, vec![hidden])]);
        lock_pins().items = vec![crate::start_pins::StartItem::App("Preserved legacy Start pin.lnk".into())];
        let legacy = lock_pins().clone();
        *lock_apps() = (b'A'..=b'Z').map(|c| AppEntry::new(format!("{} application", c as char), wide(&format!("C:\\Apps\\{c}.exe")), false)).collect();
        APPS_GEN.fetch_add(1, Release);

        for theme in [Style::Win11Light, Style::Win11Dark] {
            i18n::style::set_own_style(i18n::style::OwnStyle::Fixed(theme));
            for include_closed in [false, true] {
            TEST_INCLUDE_CLOSED.set(Some(include_closed));
            let count = if include_closed { 3 } else { 2 };
            let offset = usize::from(include_closed);
            let f = filtered();
            let apps = lock_apps();
            assert_eq!(f.len(), 26 + count, "taskbar rows plus the complete 26-entry catalog");
            if include_closed { assert_eq!(apps[f[0]].path, wide("Closed custom profile.lnk")); }
            assert_eq!(apps[f[offset]].taskbar_window, unpinned as isize);
            assert_eq!(apps[f[offset + 1]].path, wide("Running.lnk"));
            let (transient, running) = (apps[f[offset]].clone(), apps[f[offset + 1]].clone());
            assert_eq!(target(&running, false), Some(minimized), "minimized windows switch instead of launching");
            assert_eq!(target(&transient, false), Some(unpinned));
            if include_closed { assert!(target(&apps[f[0]], false).is_none()); }
            assert!(target(&running, true).is_none(), "Shift+Enter keeps the explicit launch override");
            assert!(target(&transient, true).is_none());
            assert!(search_entry(&apps, &transient), "a running app absent from the catalog remains searchable");
            drop(apps);

            let generation = APPS_GEN.load(Acquire);
            assert_eq!(filtered(), f);
            assert_eq!(APPS_GEN.load(Acquire), generation, "paint does not rebuild stable taskbar entries");
            let layout = start_layout(560);
            assert_eq!((layout.pin_count, layout.recent_count, layout.horizontal_recent), (0, count, false));
            assert!(matches!(layout.nodes[0], StartNode::SectionHeader { top: 0, bottom: 34, .. }));
            let prefix: Vec<_> = layout.nodes.iter().filter_map(|n| match n {
                StartNode::AppRow { idx, top, bottom, tile, .. } if *idx < count => Some((*idx, *top, *bottom, *tile)), _ => None,
            }).collect();
            let expected: Vec<_> = (0..count).map(|i| (i, 34 + i as i32 * 40, 74 + i as i32 * 40, false)).collect();
            assert_eq!(prefix, expected);
            assert!(matches!(layout.nodes[count + 1], StartNode::SectionHeader { top, .. } if top == 42 + count as i32 * 40), "All follows the compact prefix");
            assert!(!layout.nodes.iter().any(|n| matches!(n, StartNode::PinTile { .. })));
            assert_eq!(*lock_pins(), legacy, "legacy Start pins remain untouched");
            let rects = start_content_rects(560, &layout);
            assert!(rects.iter().any(|(_, act)| *act == Act::App(0)));
            CHOSEN.set(false);
            SEL.set(0);
            assert!(move_start_sel(560, VK_DOWN as usize));
            assert_eq!(SEL.get(), 0);
            assert!(move_start_sel(560, VK_DOWN as usize));
            assert_eq!(SEL.get(), 1);
            for _ in 0..30 { move_start_sel(560, VK_DOWN as usize); }
            assert_eq!(SEL.get(), count + 25);
            assert!(SCROLL_Y.get() > 0, "the complete All list scrolls with keyboard selection");
            assert!(layout.rail.iter().any(|r| r.label == "Z"), "alphabet navigation retains All's final bucket");

            QUERY.set("unpinned app".into());
            QUERY_GEN.set(QUERY_GEN.get().wrapping_add(1));
            let missing = filtered();
            assert_eq!(missing.len(), 1, "window-title search finds an app absent from the catalog once");
            let missing_app = lock_apps()[missing[0]].clone();
            assert_eq!(super::super::running::target(0, &missing_app, false), Some(unpinned));
            QUERY.set("a application".into());
            QUERY_GEN.set(QUERY_GEN.get().wrapping_add(1));
            let search = start_layout(560);
            assert_eq!(search.recent_count, 0);
            assert!(search.nodes.iter().all(|n| matches!(n, StartNode::AppRow { .. })));
            QUERY.set(String::new());
            QUERY_GEN.set(QUERY_GEN.get().wrapping_add(1));
            SCROLL_Y.set(0);
            assert_eq!(start_layout(560).recent_count, count, "clearing the query restores the prefix");
            }
        }
        let stale = { let f = filtered(); lock_apps()[f[1]].clone() };
        DestroyWindow(unpinned);
        assert!(target(&stale, false).is_none(), "a closed HWND must never switch to a reused/stale target");
        assert_eq!(filtered().len(), 28);
        DestroyWindow(minimized);
        DestroyWindow(hidden);
        SetThreadDesktop(original);
        CloseDesktop(desk);
    }
}
