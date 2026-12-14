use std::sync::atomic::{AtomicBool, Ordering};
use tauri::{AppHandle, Manager, WebviewWindow};
use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
    Graphics::{
        Dwm::{DwmEnableBlurBehindWindow, DWM_BB_BLURREGION, DWM_BB_ENABLE, DWM_BLURBEHIND},
        Gdi::{
            CombineRgn, CreateRectRgn, CreateRoundRectRgn, DeleteObject, SetWindowRgn, HRGN,
            RGN_OR,
        },
    },
    UI::{
        Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::{
            GetClientRect, WM_DISPLAYCHANGE, WM_DPICHANGED, WM_DWMCOMPOSITIONCHANGED,
            WM_NCDESTROY, WM_POWERBROADCAST, WM_SHOWWINDOW, WM_SIZE,
        },
    },
};

const MINI_PLAYER_SUBCLASS_ID: usize = 0x4a_41_4d_44;
const TRANSPARENT_OVERLAY_SUBCLASS_ID: usize = 0x4a_41_4d_45;
const LOGICAL_WINDOW_WIDTH: f64 = 160.0;
const LOGICAL_WINDOW_HEIGHT: f64 = 80.0;
const COLLAPSED_LEFT: f64 = 11.0;
const COLLAPSED_RIGHT: f64 = 149.0;
const BOTTOM_PILL_TOP: f64 = 40.0;
const TOP_PILL_TOP: f64 = 2.0;
const TOP_PILL_BOTTOM: f64 = 38.0;

static MINI_PLAYER_EXPANDED: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PillRect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
    ellipse: i32,
}

fn compute_pill_rects(width: i32, height: i32, expanded: bool) -> Vec<PillRect> {
    if width <= 0 || height <= 0 {
        return Vec::new();
    }

    let scale_x = width as f64 / LOGICAL_WINDOW_WIDTH;
    let scale_y = height as f64 / LOGICAL_WINDOW_HEIGHT;
    let bottom_top = (BOTTOM_PILL_TOP * scale_y).round() as i32;
    let bottom_ellipse = (height - bottom_top).max(1);

    if !expanded {
        let left = (COLLAPSED_LEFT * scale_x).round() as i32;
        let right = (COLLAPSED_RIGHT * scale_x).round() as i32;
        return vec![PillRect {
            left,
            top: bottom_top,
            right,
            bottom: height,
            ellipse: bottom_ellipse,
        }];
    }

    let top_top = (TOP_PILL_TOP * scale_y).round() as i32;
    let top_bottom = (TOP_PILL_BOTTOM * scale_y).round() as i32;
    let top_ellipse = (top_bottom - top_top).max(1);

    vec![
        PillRect {
            left: 0,
            top: top_top,
            right: width,
            bottom: top_bottom,
            ellipse: top_ellipse,
        },
        PillRect {
            left: 0,
            top: bottom_top,
            right: width,
            bottom: height,
            ellipse: bottom_ellipse,
        },
    ]
}

unsafe fn create_pill_hrgn(rect: PillRect) -> HRGN {
    // CreateRoundRectRgn excludes the right and bottom border coordinates, so add 1px
    // to keep the pill's 0.5px border intact on both edges.
    CreateRoundRectRgn(
        rect.left,
        rect.top,
        rect.right.saturating_add(1),
        rect.bottom.saturating_add(1),
        rect.ellipse,
        rect.ellipse,
    )
}

unsafe fn ensure_dwm_transparency(hwnd: HWND) {
    let region = CreateRectRgn(0, 0, -1, -1);
    if region.is_invalid() {
        return;
    }

    let blur_behind = DWM_BLURBEHIND {
        dwFlags: DWM_BB_ENABLE | DWM_BB_BLURREGION,
        fEnable: true.into(),
        hRgnBlur: region,
        fTransitionOnMaximized: false.into(),
    };
    let _ = DwmEnableBlurBehindWindow(hwnd, &blur_behind);
    let _ = DeleteObject(region.into());
}

unsafe fn apply_window_region(hwnd: HWND, expanded: bool) {
    let mut client = RECT::default();
    if GetClientRect(hwnd, &mut client).is_err() {
        return;
    }

    let width = client.right - client.left;
    let height = client.bottom - client.top;
    let pills = compute_pill_rects(width, height, expanded);
    if pills.is_empty() {
        return;
    }

    let final_region = if pills.len() == 1 {
        create_pill_hrgn(pills[0])
    } else {
        let combined = CreateRectRgn(0, 0, 0, 0);
        if combined.is_invalid() {
            return;
        }
        for pill in pills {
            let part = create_pill_hrgn(pill);
            if !part.is_invalid() {
                let _ = CombineRgn(Some(combined), Some(combined), Some(part), RGN_OR);
                let _ = DeleteObject(part.into());
            }
        }
        combined
    };

    if final_region.is_invalid() {
        return;
    }

    // SetWindowRgn takes ownership of the region on success (non-zero return value).
    if SetWindowRgn(hwnd, Some(final_region), true) == 0 {
        let _ = DeleteObject(final_region.into());
    }
}

unsafe extern "system" fn mini_player_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    subclass_id: usize,
    _ref_data: usize,
) -> LRESULT {
    if msg == WM_NCDESTROY {
        let _ = RemoveWindowSubclass(hwnd, Some(mini_player_subclass_proc), subclass_id);
        return DefSubclassProc(hwnd, msg, wparam, lparam);
    }

    let result = DefSubclassProc(hwnd, msg, wparam, lparam);

    match msg {
        WM_DWMCOMPOSITIONCHANGED | WM_DISPLAYCHANGE | WM_POWERBROADCAST => {
            ensure_dwm_transparency(hwnd);
            apply_window_region(hwnd, MINI_PLAYER_EXPANDED.load(Ordering::Relaxed));
        }
        WM_SHOWWINDOW if wparam.0 != 0 => {
            ensure_dwm_transparency(hwnd);
            apply_window_region(hwnd, MINI_PLAYER_EXPANDED.load(Ordering::Relaxed));
        }
        WM_DPICHANGED | WM_SIZE => {
            apply_window_region(hwnd, MINI_PLAYER_EXPANDED.load(Ordering::Relaxed));
        }
        _ => {}
    }

    result
}

unsafe extern "system" fn transparent_overlay_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    subclass_id: usize,
    _ref_data: usize,
) -> LRESULT {
    if msg == WM_NCDESTROY {
        let _ = RemoveWindowSubclass(hwnd, Some(transparent_overlay_subclass_proc), subclass_id);
        return DefSubclassProc(hwnd, msg, wparam, lparam);
    }

    let result = DefSubclassProc(hwnd, msg, wparam, lparam);

    match msg {
        WM_DWMCOMPOSITIONCHANGED | WM_DISPLAYCHANGE | WM_POWERBROADCAST => {
            ensure_dwm_transparency(hwnd);
        }
        WM_SHOWWINDOW if wparam.0 != 0 => {
            ensure_dwm_transparency(hwnd);
        }
        _ => {}
    }

    result
}

pub fn configure_transparent_overlay_window(window: &WebviewWindow) {
    let window_for_thread = window.clone();
    let _ = window.run_on_main_thread(move || {
        let Ok(raw_hwnd) = window_for_thread.hwnd() else {
            return;
        };
        let hwnd = HWND(raw_hwnd.0);
        unsafe {
            let _ = SetWindowSubclass(
                hwnd,
                Some(transparent_overlay_subclass_proc),
                TRANSPARENT_OVERLAY_SUBCLASS_ID,
                0,
            );
            ensure_dwm_transparency(hwnd);
        }
    });
}

pub fn configure_mini_player_window(window: &WebviewWindow) {
    MINI_PLAYER_EXPANDED.store(false, Ordering::Relaxed);
    let window_for_thread = window.clone();
    let _ = window.run_on_main_thread(move || {
        let Ok(raw_hwnd) = window_for_thread.hwnd() else {
            return;
        };
        let hwnd = HWND(raw_hwnd.0);
        unsafe {
            let _ = SetWindowSubclass(
                hwnd,
                Some(mini_player_subclass_proc),
                MINI_PLAYER_SUBCLASS_ID,
                0,
            );
            ensure_dwm_transparency(hwnd);
            apply_window_region(hwnd, false);
        }
    });
}

pub fn set_expanded(app: &AppHandle, expanded: bool) -> Result<(), String> {
    MINI_PLAYER_EXPANDED.store(expanded, Ordering::Relaxed);
    let Some(mini) = app.get_webview_window("mini-player") else {
        return Ok(());
    };

    let mini_for_thread = mini.clone();
    mini.run_on_main_thread(move || {
        let Ok(raw_hwnd) = mini_for_thread.hwnd() else {
            return;
        };
        let hwnd = HWND(raw_hwnd.0);
        unsafe {
            ensure_dwm_transparency(hwnd);
            apply_window_region(hwnd, expanded);
        }
    })
    .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::{compute_pill_rects, PillRect};

    #[test]
    fn collapsed_region_matches_centered_bottom_pill() {
        assert_eq!(
            compute_pill_rects(160, 80, false),
            vec![PillRect {
                left: 11,
                top: 40,
                right: 149,
                bottom: 80,
                ellipse: 40,
            }]
        );
    }

    #[test]
    fn expanded_region_covers_top_and_bottom_pills_at_hidpi() {
        // 150% DPI -> 240x120 physical client rect
        assert_eq!(
            compute_pill_rects(240, 120, true),
            vec![
                PillRect {
                    left: 0,
                    top: 3,
                    right: 240,
                    bottom: 57,
                    ellipse: 54,
                },
                PillRect {
                    left: 0,
                    top: 60,
                    right: 240,
                    bottom: 120,
                    ellipse: 60,
                },
            ]
        );
    }

    #[test]
    fn empty_dimensions_produce_no_region_rects() {
        assert!(compute_pill_rects(0, 80, false).is_empty());
        assert!(compute_pill_rects(160, 0, true).is_empty());
    }
}
