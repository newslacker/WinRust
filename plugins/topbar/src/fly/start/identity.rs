//! Match Start entries to live taskbar windows without treating browser web apps as the browser itself.

use super::AppEntry;
use std::{collections::HashMap, sync::{Mutex, atomic::Ordering::Acquire}};
use windows_sys::Win32::{Foundation::{HWND, LPARAM}, UI::WindowsAndMessaging::{EnumWindows, GetWindowThreadProcessId}};

#[derive(Clone, Debug)]
struct Identity {
    app: usize,
    exe: String,
    id: String,
    arguments: bool,
}

// Shared string values survive snapshot workers. The catalog watcher changes APPS_GEN when shortcuts change.
type LinkIds = (u64, HashMap<String, String>);
static LINK_IDS: Mutex<Option<LinkIds>> = Mutex::new(None);

fn runtime_exe(exe: &str) -> String {
    // Installed Chromium web apps launch through a proxy but their windows belong to the browser process.
    exe.strip_suffix("_proxy.exe").map_or_else(|| exe.to_string(), |base| format!("{base}.exe"))
}

fn browser(exe: &str) -> bool {
    matches!(exe.rsplit('\\').next().unwrap_or(exe), "msedge.exe" | "chrome.exe" | "brave.exe" | "vivaldi.exe" | "opera.exe" | "firefox.exe")
}

fn match_score(app: &Identity, exe: &str, id: &str) -> u8 {
    if !app.id.is_empty() && !id.is_empty() {
        return if app.id == id { 2 } else { 0 };
    }
    if app.exe.is_empty() || app.exe != exe || app.arguments {
        return 0;
    }
    // An unknown browser app ID cannot distinguish YouTube, Music and the browser's normal windows.
    if browser(exe) && (!app.id.is_empty() || !id.is_empty()) { return 0; }
    1
}

fn pick(identities: &[Identity], exe: &str, id: &str) -> Option<usize> {
    let best = identities.iter().map(|app| match_score(app, exe, id)).max().unwrap_or(0);
    (best > 0).then(|| identities.iter().find(|app| match_score(app, exe, id) == best).unwrap().app)
}

/// One row per window, in z-order. `matches` is the preferred catalog ordering, and may include all apps for title search.
/// Uses the taskbar's visibility rules, including minimized windows and excluding helper windows.
pub(super) fn snapshot(apps: &[AppEntry], matches: &[usize]) -> Vec<(usize, isize, u32, String)> {
    let _com = super::loader::Apartment::new();
    let mut wins: Vec<HWND> = Vec::new();
    unsafe { EnumWindows(Some(crate::apps::collect), &mut wins as *mut _ as LPARAM); }
    let windows: Vec<_> = wins.into_iter().map(|hwnd| unsafe {
        let exe = crate::apps::exe_of(hwnd);
        let id = crate::apps::win_aumid(hwnd);
        let id = if crate::apps::is_app_frame(&exe) { crate::apps::store_frame_aumid(hwnd, &id).unwrap_or(id) } else { id };
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        (hwnd as isize, pid, exe, id.to_lowercase(), crate::win_title(hwnd))
    }).collect();
    if windows.is_empty() { return Vec::new(); }
    let generation = super::APPS_GEN.load(Acquire);
    let identities = {
        let mut saved = LINK_IDS.lock().unwrap();
        let cache = saved.get_or_insert_with(|| (generation, HashMap::new()));
        if cache.0 != generation { *cache = (generation, HashMap::new()); }
        let links = super::LNK_SEEN.lock().unwrap();
        matches.iter().filter_map(|&app| {
            let entry = apps.get(app)?;
            if entry.is_group { return None; }
            if let Some(id) = entry.path_str.strip_prefix(r"shell:AppsFolder\") {
                // Native AppsFolder paths can be executable paths, package IDs or desktop AUMIDs.
                let exe = if entry.program.is_empty() { String::new() } else { runtime_exe(&entry.program) };
                let id = if exe.is_empty() { id.to_lowercase() } else { String::new() };
                return Some(Identity { app, exe, id, arguments: false });
            }
            let link = links.as_ref().and_then(|l| l.get(&entry.path));
            let lower = entry.path_str.to_ascii_lowercase();
            let (exe, arguments) = if let Some((target, args)) = link {
                (runtime_exe(target), *args)
            } else if lower.ends_with(".exe") {
                (entry.path_str.to_lowercase(), false)
            } else if lower.ends_with(".lnk") {
                let mut args = false;
                let target = unsafe { crate::read_link(&entry.path, Some(&mut args), None) };
                (runtime_exe(&target.to_lowercase()), args)
            } else {
                (runtime_exe(&entry.program), false)
            };
            if exe.is_empty() || !windows.iter().any(|w| w.2 == exe) { return None; }
            let id = if lower.ends_with(".lnk") {
                cache.1.entry(entry.path_str.clone()).or_insert_with(|| unsafe { crate::apps::lnk_aumid(&entry.path).to_lowercase() }).clone()
            } else { String::new() };
            Some(Identity { app, exe, id, arguments })
        }).collect::<Vec<_>>()
    };
    windows.into_iter().filter_map(|(hwnd, pid, exe, id, title)| {
        pick(&identities, &exe, &id).map(|app| (app, hwnd, pid, title))
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(index: usize, exe: &str, id: &str, arguments: bool) -> Identity {
        Identity { app: index, exe: exe.into(), id: id.into(), arguments }
    }

    #[test]
    #[ignore = "requires a desktop with the requested installed app open"]
    fn live_start_match() {
        let expected = std::env::var("START_TEST_APP").unwrap();
        let _com = super::super::loader::Apartment::new();
        let mut apps: Vec<_> = super::super::catalog::apps_folder().into_iter().map(|(name, id)| {
            AppEntry::new(name, crate::wide(&format!(r"shell:AppsFolder\{id}")), false)
        }).collect();
        // Desktop apps often publish an AppsFolder ID only on their shortcut.
        for root in ["APPDATA", "ProgramData"] {
            let path = std::path::PathBuf::from(std::env::var_os(root).unwrap())
                .join(r"Microsoft\Windows\Start Menu\Programs").join(format!("{expected}.lnk"));
            if path.is_file() {
                apps.push(AppEntry::new(expected.clone(), crate::wide(&path.to_string_lossy()), false));
            }
        }
        let indices = (0..apps.len()).collect::<Vec<_>>();
        let rows = snapshot(&apps, &indices);
        assert!(rows.iter().any(|&(i, _, pid, _)| apps[i].name == expected && pid != 0), "no live match for {expected}");
    }

    #[test]
    fn exact_web_app_id_beats_the_browser_and_other_web_apps() {
        let exe = r"c:\edge\msedge.exe";
        let apps = [app(0, exe, "", false), app(1, exe, "music", true), app(2, exe, "youtube", true)];
        assert_eq!(pick(&apps, exe, "music"), Some(1));
        assert_eq!(pick(&apps, exe, "youtube"), Some(2));
        assert_eq!(pick(&apps, exe, "another-web-app"), None);
        assert_eq!(pick(&apps, exe, ""), Some(0));
    }

    #[test]
    fn store_identity_survives_generic_frame_host_executable() {
        assert_eq!(pick(&[app(4, "", "package!app", false)], r"c:\windows\applicationframehost.exe", "package!app"), Some(4));
    }

    #[test]
    fn desktop_aliases_keep_preferred_order_but_argument_launchers_do_not_claim_windows() {
        let exe = r"c:\apps\editor.exe";
        let apps = [app(8, exe, "", true), app(3, exe, "", false), app(5, exe, "", false)];
        assert_eq!(pick(&apps, exe, ""), Some(3));
        assert_eq!(pick(&apps, r"d:\apps\editor.exe", ""), None);
        assert_eq!(runtime_exe(r"c:\edge\msedge_proxy.exe"), r"c:\edge\msedge.exe");
    }
}
