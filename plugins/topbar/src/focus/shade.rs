//! Solid-alpha, click-through shade. All handles belong to the focus thread.
use std::{mem::{size_of, zeroed}, ptr::{null, null_mut}};
use windows_sys::Win32::{Foundation::{HWND, RECT}, Graphics::{Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS}, Gdi::*}, System::LibraryLoader::GetModuleHandleW, UI::WindowsAndMessaging::*};

const CLASS: *const u16 = windows_sys::w!("WinRustFocusShade");
struct Region(HRGN);

impl Region {
    unsafe fn rect(r: RECT) -> Option<Self> {
        let h = CreateRectRgn(r.left, r.top, r.right, r.bottom);
        (!h.is_null()).then_some(Self(h))
    }

    unsafe fn empty() -> Option<Self> { Self::rect(zeroed()) }
    unsafe fn combine(&self, other: &Self, mode: RGN_COMBINE_MODE) -> bool {
        CombineRgn(self.0, self.0, other.0, mode) != 0
    }
    unsafe fn copy(&self) -> Option<Self> {
        let copy = Self::empty()?;
        (CombineRgn(copy.0, self.0, null_mut(), RGN_COPY) != 0).then_some(copy)
    }
    unsafe fn bounds(&self) -> Option<RECT> {
        let mut r = zeroed();
        (GetRgnBox(self.0, &mut r) > NULLREGION).then_some(r)
    }
}

impl Drop for Region {
    fn drop(&mut self) { unsafe { DeleteObject(self.0); } }
}

/// Explicit window regions are relative to GetWindowRect, not to DWM's visible frame.
unsafe fn window_region(hwnd: HWND) -> Option<Region> {
    let mut outer: RECT = zeroed();
    if GetWindowRect(hwnd, &mut outer) == 0 { return None; }
    let shape = Region::empty()?;
    if GetWindowRgn(hwnd, shape.0) != 0 {
        OffsetRgn(shape.0, outer.left, outer.top);
        return Some(shape);
    }
    let mut frame: RECT = zeroed();
    if DwmGetWindowAttribute(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS as u32, &mut frame as *mut RECT as _, size_of::<RECT>() as u32) != 0
        || frame.right <= frame.left || frame.bottom <= frame.top {
        frame = outer;
    }
    Region::rect(frame)
}

struct Layer { hwnd: HWND, clip: Option<Region>, rect: [i32; 4], alpha: u8, shown: bool }

impl Layer {
    unsafe fn new(owner: HWND) -> Option<Self> {
        let ex = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        let hwnd = CreateWindowExW(ex, CLASS, null(), WS_POPUP | WS_DISABLED,
            0, 0, 0, 0, owner, null_mut(), GetModuleHandleW(null()), null());
        if hwnd.is_null() { return None; }
        // A newly shown layer must never briefly appear opaque.
        if SetLayeredWindowAttributes(hwnd, 0, 0, LWA_ALPHA) == 0 {
            DestroyWindow(hwnd);
            return None;
        }
        Some(Self { hwnd, clip: None, rect: [0; 4], alpha: 0, shown: false })
    }

    unsafe fn hide(&mut self) {
        if self.shown { ShowWindow(self.hwnd, SW_HIDE); self.shown = false; }
    }

    unsafe fn show(&mut self, alpha: u8, clip: Region, r: RECT, after: HWND) {
        if clip.bounds().is_none() { self.hide(); return; }
        let rect = [r.left, r.top, r.right, r.bottom];
        // Lower the shade before filling the old cutout. On release restore the
        // cutout first, then raise the shade. Neither operation activates a window.
        let flags = SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_NOREDRAW;
        if after != HWND_TOPMOST && GetWindow(self.hwnd, GW_HWNDPREV) != after
            && SetWindowPos(self.hwnd, after, 0, 0, 0, 0, flags | SWP_NOMOVE | SWP_NOSIZE) == 0
        {
            self.hide();
            return;
        }
        let changed = self.clip.as_ref().is_none_or(|old| EqualRgn(old.0, clip.0) == 0);
        if changed {
            let Some(local) = clip.copy() else { self.hide(); return; };
            OffsetRgn(local.0, -r.left, -r.top);
            if SetWindowRgn(self.hwnd, local.0, 0) == 0 { self.hide(); return; }
            std::mem::forget(local); // USER owns the region after a successful SetWindowRgn.
            self.clip = Some(clip);
        }
        if alpha != self.alpha {
            if SetLayeredWindowAttributes(self.hwnd, 0, alpha, LWA_ALPHA) == 0 { self.hide(); return; }
            self.alpha = alpha;
        }
        let raise = after == HWND_TOPMOST && GetWindowLongW(self.hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST == 0;
        if rect != self.rect || !self.shown || raise {
            if SetWindowPos(self.hwnd, after, r.left, r.top, r.right - r.left, r.bottom - r.top,
                flags | SWP_SHOWWINDOW) == 0 { self.hide(); return; }
            self.rect = rect;
        }
        if changed || !self.shown {
            // Erase with the black class brush when the clip grows. Alpha changes need no paint.
            RedrawWindow(self.hwnd, null(), null_mut(), RDW_INVALIDATE | RDW_ERASE | RDW_UPDATENOW);
        }
        self.shown = true;
    }
}

impl Drop for Layer {
    fn drop(&mut self) { unsafe { DestroyWindow(self.hwnd); } }
}

pub(super) struct Shade {
    layer: Layer,
    bars: Layer,
    owner: Owner,
}

impl Shade {
    pub(super) unsafe fn new() -> Option<Self> {
        // SS_BLACKRECT uses the theme's scrollbar color, which can be gray.
        let instance = GetModuleHandleW(null());
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(DefWindowProcW), hInstance: instance, lpszClassName: CLASS,
            hbrBackground: GetStockObject(BLACK_BRUSH) as _, ..zeroed()
        });
        // Owned overlays are excluded by Process.MainWindowHandle, used by the rollback script.
        let owner = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, CLASS, null(), WS_POPUP,
            0, 0, 0, 0, null_mut(), null_mut(), instance, null());
        if owner.is_null() { return None; }
        let owner = Owner(owner);
        let layer = Layer::new(owner.0)?;
        let bars = Layer::new(owner.0)?;
        Some(Self { owner, layer, bars })
    }

    pub(super) fn owns(&self, hwnd: HWND) -> bool {
        hwnd == self.owner.0 || self.layer.hwnd == hwnd || self.bars.hwnd == hwnd
    }

    // Keep one surface at fixed virtual-screen coordinates. Switching apps changes only
    // its clip, so no frame can show an old clip translated onto the new window.
    pub(super) unsafe fn draw(&mut self, windows: &[(HWND, bool)], strength: u8, after: HWND) {
        let x = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let y = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let screen = RECT { left: x, top: y,
            right: x.saturating_add(GetSystemMetrics(SM_CXVIRTUALSCREEN)),
            bottom: y.saturating_add(GetSystemMetrics(SM_CYVIRTUALSCREEN)) };
        let Some(clip) = shade_region(screen, windows) else { self.hide(); return; };
        let alpha = ((strength.min(100) as u16 * 255 + 50) / 100) as u8;
        self.layer.show(alpha, clip, screen, after);
    }

    pub(super) unsafe fn draw_bars(&mut self, windows: &[HWND], bars: &[HWND], strength: u8) {
        let x = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let y = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let screen = RECT { left: x, top: y,
            right: x.saturating_add(GetSystemMetrics(SM_CXVIRTUALSCREEN)),
            bottom: y.saturating_add(GetSystemMetrics(SM_CYVIRTUALSCREEN)) };
        let mut cursor = zeroed();
        let hover = (GetCursorPos(&mut cursor) != 0).then_some((cursor.x, cursor.y));
        let Some(clip) = bar_region(screen, windows, bars, hover) else { self.bars.hide(); return; };
        let Some(bounds) = clip.bounds() else { self.bars.hide(); return; };
        let alpha = ((strength.min(100) as u16 * 255 + 50) / 100) as u8;
        self.bars.show(alpha, clip, bounds, HWND_TOPMOST);
        if !self.bars.shown { return; }
        // Shell bars can raise themselves while already topmost. Reassert only
        // when one overtakes us; unrelated topmost windows must not cause a fight.
        let mut above = GetWindow(self.bars.hwnd, GW_HWNDPREV);
        while !above.is_null() {
            if bars.contains(&above) {
                if SetWindowPos(self.bars.hwnd, HWND_TOPMOST, 0, 0, 0, 0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER) == 0 {
                    self.bars.hide();
                }
                break;
            }
            above = GetWindow(above, GW_HWNDPREV);
        }
    }

    pub(super) unsafe fn hide(&mut self) { self.layer.hide(); self.bars.hide(); }
}

// Walk front to back: only windows encountered before a bar may occlude it.
// Subtract the original shape, not its visible fragment, from what remains.
unsafe fn bar_region(screen: RECT, windows: &[HWND], bars: &[HWND], hover: Option<(i32, i32)>) -> Option<Region> {
    let clip = Region::empty()?;
    let Some(last) = windows.iter().rposition(|hwnd| bars.contains(hwnd)) else { return Some(clip); };
    let remaining = Region::rect(screen)?;
    for &hwnd in &windows[..=last] {
        let Some(shape) = window_region(hwnd) else { continue; };
        if bars.contains(&hwnd) {
            let visible = shape.copy()?;
            if !visible.combine(&remaining, RGN_AND) { return None; }
            // Only reveal the hovered bar. A popup covering it doesn't count.
            let hovered = hover.is_some_and(|(x, y)| PtInRegion(visible.0, x, y) != 0);
            if !hovered && !clip.combine(&visible, RGN_OR) { return None; }
        }
        if !remaining.combine(&shape, RGN_DIFF) { return None; }
        if remaining.bounds().is_none() { break; }
    }
    Some(clip)
}

// Only the visible part of a bright window can punch a hole in the shade.
// A dimmed window in front must still obscure a bright one behind it.
unsafe fn shade_region(screen: RECT, windows: &[(HWND, bool)]) -> Option<Region> {
    let shade = Region::rect(screen)?;
    let remaining = Region::rect(screen)?;
    for &(hwnd, dim) in windows {
        let Some(shape) = window_region(hwnd) else { continue; };
        if !dim && (!shape.combine(&remaining, RGN_AND) || !shade.combine(&shape, RGN_DIFF)) {
            return None;
        }
        if !remaining.combine(&shape, RGN_DIFF) { return None; }
        if remaining.bounds().is_none() { break; }
    }
    Some(shade)
}

// Drop the owned window before destroying its owner.
struct Owner(HWND);
impl Drop for Owner {
    fn drop(&mut self) { unsafe { DestroyWindow(self.0); } }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn occlusion_preserves_front_window_and_negative_monitor_coordinates() {
        unsafe {
            let back = Region::rect(RECT { left: -200, top: -100, right: 200, bottom: 100 }).unwrap();
            let front = Region::rect(RECT { left: -50, top: -50, right: 50, bottom: 50 }).unwrap();
            assert!(back.combine(&front, RGN_DIFF));
            assert_eq!(PtInRegion(back.0, -150, 0), 1);
            assert_eq!(PtInRegion(back.0, 0, 0), 0);
            assert_eq!(PtInRegion(front.0, 0, 0), 1);
        }
    }

    #[test]
    fn hidden_owned_windows_cannot_become_the_shells_main_window() {
        unsafe {
            let shade = Shade::new().unwrap();
            assert_eq!(IsWindowVisible(shade.owner.0), 0);
            for layer in [&shade.layer, &shade.bars] {
                assert_eq!(GetWindow(layer.hwnd, GW_OWNER), shade.owner.0);
                assert!(shade.owns(layer.hwnd));
                let ex = GetWindowLongW(layer.hwnd, GWL_EXSTYLE) as u32;
                assert_eq!(ex & (WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE),
                    WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE);
            }
            let handles = [shade.layer.hwnd, shade.bars.hwnd, shade.owner.0];
            drop(shade);
            for hwnd in handles { assert_eq!(IsWindow(hwnd), 0); }
        }
    }

    #[test]
    fn bar_clip_respects_front_occlusion_bounds_and_ignores_windows_below() {
        unsafe {
            let shade = Shade::new().unwrap();
            let front = rectangular_layer(shade.owner.0, RECT { left: -20, top: 0, right: 20, bottom: 20 });
            let bar = rectangular_layer(shade.owner.0, RECT { left: -200, top: 0, right: 200, bottom: 40 });
            let back = rectangular_layer(shade.owner.0, RECT { left: -80, top: 0, right: 80, bottom: 40 });
            let screen = RECT { left: -100, top: -100, right: 100, bottom: 100 };
            let windows = [front.hwnd, bar.hwnd, back.hwnd];
            let clip = bar_region(screen, &windows, &[bar.hwnd], None).unwrap();
            assert_eq!(PtInRegion(clip.0, -150, 10), 0); // Beyond the screen.
            assert_eq!(PtInRegion(clip.0, -90, 10), 1);
            assert_eq!(PtInRegion(clip.0, 0, 10), 0); // Window in front of the bar.
            assert_eq!(PtInRegion(clip.0, 0, 30), 1); // Window behind must not punch a hole.
            assert_eq!(PtInRegion(clip.0, 90, 30), 1);
            assert_eq!(PtInRegion(clip.0, 90, 50), 0); // Beyond the bar.
            assert!(bar_region(screen, &windows, &[], None).unwrap().bounds().is_none());
            let at = |x, y| bar_region(screen, &windows, &[bar.hwnd], Some((x, y))).unwrap();
            assert!(at(-90, 10).bounds().is_none());
            assert!(at(0, 10).bounds().is_some()); // Over the popup.
            assert!(at(-90, 40).bounds().is_some()); // Just outside the bar.
            let two = bar_region(screen, &windows, &[front.hwnd, bar.hwnd], Some((0, 10))).unwrap();
            assert_eq!(PtInRegion(two.0, 0, 10), 0);
            assert_eq!(PtInRegion(two.0, -90, 10), 1);
        }
    }

    unsafe fn rectangular_layer(owner: HWND, r: RECT) -> Layer {
        let layer = Layer::new(owner).unwrap();
        assert_ne!(SetWindowPos(layer.hwnd, null_mut(), r.left, r.top, r.right - r.left, r.bottom - r.top,
            SWP_NOZORDER | SWP_NOACTIVATE), 0);
        let region = Region::rect(RECT { left: 0, top: 0, right: r.right - r.left, bottom: r.bottom - r.top }).unwrap();
        assert_ne!(SetWindowRgn(layer.hwnd, region.0, 0), 0);
        std::mem::forget(region);
        layer
    }
}
