//! Keep drag-time shading below the moving foreground window when Z order permits it.
use windows_sys::Win32::{Foundation::HWND, UI::WindowsAndMessaging::{
    GUITHREADINFO, GUI_INMOVESIZE, GetGUIThreadInfo, GetWindowThreadProcessId,
}};

pub(super) unsafe fn moving(fg: HWND) -> bool {
    if fg.is_null() { return false; }
    let tid = GetWindowThreadProcessId(fg, std::ptr::null_mut());
    let mut gui = GUITHREADINFO { cbSize: std::mem::size_of::<GUITHREADINFO>() as u32, ..Default::default() };
    tid != 0 && GetGUIThreadInfo(tid, &mut gui) != 0
        && gui.flags & GUI_INMOVESIZE != 0 && gui.hwndMoveSize == fg
}

pub(super) fn below(windows: &[(HWND, bool)], fg: HWND) -> Option<&[(HWND, bool)]> {
    for (i, &(w, dim)) in windows.iter().enumerate() {
        if dim { return None; }
        if w == fg { return Some(&windows[i + 1..]); }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    const A: HWND = 1 as HWND;
    const B: HWND = 2 as HWND;
    const C: HWND = 3 as HWND;

    #[test]
    fn bright_foreground_returns_only_the_windows_below_it() {
        let windows = [(A, false), (B, false), (C, true)];
        assert_eq!(below(&windows, A), Some(&windows[1..]));
        assert_eq!(below(&windows, B), Some(&windows[2..]));
        assert_eq!(below(&windows[..2], B), Some(&windows[2..2]));
    }

    #[test]
    fn missing_or_dimmed_foreground_and_dimmed_windows_above_are_rejected() {
        assert_eq!(below(&[], A), None);
        assert_eq!(below(&[(A, false)], B), None);
        assert_eq!(below(&[(A, true)], A), None);
        assert_eq!(below(&[(A, true), (B, false), (C, true)], B), None);
    }
}
