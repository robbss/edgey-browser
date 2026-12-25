//! The small bubble below the toolbar for short messages such as "Saved".
//!
//! It is a window of its own because the page covers everything below the toolbar. It never takes
//! the focus.

use crate::app::{effective_chrome_height_dip, enter_window_scope, with_app_state, AppState};
use crate::chrome_ui::{toast_action_event, ChromeToast};
use crate::d2d::{pt_in_rect, rgb_f, rgba, shared_d2d, D2dShared, D2dTargetPool, DrawCtx};
use std::cell::RefCell;
use std::rc::Rc;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_PER_PRIMITIVE;
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, ClientToScreen, EndPaint, InvalidateRect, PAINTSTRUCT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, GetClientRect, GetWindow, IsIconic, LoadCursorW,
    RegisterClassW, SetWindowPos, ShowWindow, GW_OWNER, IDC_ARROW, MA_NOACTIVATE, SWP_NOACTIVATE,
    SWP_NOZORDER, SWP_SHOWWINDOW, SW_HIDE, WM_DESTROY, WM_ERASEBKGND, WM_LBUTTONDOWN,
    WM_MOUSEACTIVATE, WM_PAINT, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP,
};
use windows_core::w;

const HEIGHT: f32 = 34.0;
const MAX_WIDTH: f32 = 480.0;

thread_local! {
    static TARGETS: RefCell<D2dTargetPool> = const { RefCell::new(D2dTargetPool::new()) };
}

pub fn create_toast_window(owner: HWND) -> windows_core::Result<HWND> {
    static REGISTER_ONCE: std::sync::Once = std::sync::Once::new();
    unsafe {
        let hinstance = GetModuleHandleW(None)?;
        let class_name = w!("EdgeyToastWindowClass");
        REGISTER_ONCE.call_once(|| {
            let wc = WNDCLASSW {
                lpfnWndProc: Some(toast_wndproc),
                hInstance: hinstance.into(),
                lpszClassName: class_name,
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                ..Default::default()
            };
            RegisterClassW(&wc);
        });
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class_name,
            w!("Edgey Message"),
            WS_POPUP,
            0,
            0,
            1,
            1,
            Some(owner),
            None,
            Some(hinstance.into()),
            None,
        )?;
        let corner = DWMWCP_ROUND.0;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner as *const i32 as *const _,
            std::mem::size_of::<i32>() as u32,
        );
        Ok(hwnd)
    }
}

/// Width of the bubble and, if it has one, of the button at its right end.
fn measure(shared: &D2dShared, toast: &ChromeToast) -> (f32, f32) {
    let button = toast
        .action_label
        .as_ref()
        .map_or(0.0, |l| shared.measure_text_width(l, &shared.formats.ui_11_semi) + 20.0);
    let text = shared.measure_text_width(&toast.text, &shared.formats.ui_12) + 30.0;
    (text + button, button)
}

/// Shows, moves or hides the bubble to match the window's current message.
pub fn sync_toast(state_rc: &Rc<RefCell<AppState>>) {
    let (hwnd, rect) = {
        let Ok(mut st) = state_rc.try_borrow_mut() else {
            return;
        };
        if st.toast_hwnd.0.is_null() {
            return;
        }
        let chrome_h = effective_chrome_height_dip(&st);
        let toast = st
            .chrome_ui
            .toast
            .as_ref()
            .filter(|_| chrome_h > 0.0 && !unsafe { IsIconic(st.hwnd) }.as_bool());
        let rect = toast.zip(shared_d2d()).map(|(toast, shared)| {
            let scale = st.dpi.max(96) as f32 / 96.0;
            let mut client = RECT::default();
            let mut origin = POINT::default();
            unsafe {
                let _ = GetClientRect(st.hwnd, &mut client);
                let _ = ClientToScreen(st.hwnd, &mut origin);
            }
            let client_w = client.right as f32 / scale;
            let w = measure(&shared, toast).0.min(MAX_WIDTH).min(client_w - 24.0).max(60.0);
            let x = (client_w - w) * 0.5;
            (
                origin.x + (x * scale).round() as i32,
                origin.y + ((chrome_h + 8.0) * scale).round() as i32,
                (w * scale).ceil() as i32,
                (HEIGHT * scale).round() as i32,
            )
        });
        if rect.is_none() && !st.toast_shown {
            return;
        }
        st.toast_shown = rect.is_some();
        (st.toast_hwnd, rect)
    };
    unsafe {
        match rect {
            // Always above its own window, and never above another program's.
            Some((x, y, w, h)) => {
                let flags = SWP_NOACTIVATE | SWP_NOZORDER | SWP_SHOWWINDOW;
                let _ = SetWindowPos(hwnd, None, x, y, w, h, flags);
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            None => {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
        }
    }
}

fn button_rect(w: f32, button: f32) -> (f32, f32, f32, f32) {
    (w - button - 6.0, 6.0, w - 6.0, HEIGHT - 6.0)
}

fn paint(hwnd: HWND, toast: &ChromeToast) {
    let Some(shared) = shared_d2d() else {
        return;
    };
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96) as f32;
    let mut rc = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut rc);
    }
    let (w_px, h_px) = (rc.right.max(1) as u32, rc.bottom.max(1) as u32);
    let (w, h) = (w_px as f32 * 96.0 / dpi, h_px as f32 * 96.0 / dpi);
    let button = measure(&shared, toast).1;
    let ok = TARGETS.with(|pool| {
        pool.borrow_mut().with_target(hwnd, w_px, h_px, dpi, &shared, |rt, brush| {
            let ctx = DrawCtx::from_cached(rt, &shared, brush);
            unsafe {
                rt.BeginDraw();
                rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                rt.Clear(Some(&rgb_f(30, 35, 46)));
            }
            ctx.stroke_rounded(0.5, 0.5, w - 0.5, h - 0.5, 7.5, rgba(255, 255, 255, 0.16), 1.0);
            let text_r = if button > 0.0 { w - button - 12.0 } else { w - 12.0 };
            ctx.draw_text(&toast.text, &shared.formats.ui_12, 14.0, 0.0, text_r, h, rgb_f(226, 232, 240));
            if let Some(label) = &toast.action_label {
                let r = button_rect(w, button);
                ctx.fill_rounded(r.0, r.1, r.2, r.3, 5.0, rgba(16, 185, 129, 0.2));
                ctx.stroke_rounded(r.0, r.1, r.2, r.3, 5.0, rgba(16, 185, 129, 0.55), 1.0);
                ctx.draw_text_center(label, &shared.formats.ui_11_semi, r.0, r.1, r.2, r.3, rgb_f(110, 231, 183));
            }
            unsafe { rt.EndDraw(None, None).is_ok() }
        })
    });
    if !ok {
        unsafe {
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
    }
}

extern "system" fn toast_wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        toast_wndproc_inner(hwnd, msg, wparam, lparam)
    }))
    .unwrap_or_else(|_| unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) })
}

fn toast_wndproc_inner(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_PAINT => {
            let _scope = unsafe { GetWindow(hwnd, GW_OWNER) }.ok().map(enter_window_scope);
            let toast = with_app_state(|st| {
                st.try_borrow().ok().and_then(|s| s.chrome_ui.toast.clone())
            })
            .flatten();
            let mut ps = PAINTSTRUCT::default();
            unsafe {
                let _ = BeginPaint(hwnd, &mut ps);
            }
            if let Some(toast) = toast {
                paint(hwnd, &toast);
            }
            unsafe {
                let _ = EndPaint(hwnd, &ps);
            }
            LRESULT(0)
        }
        // A click on the button acts on the message. Anywhere else just closes it.
        WM_LBUTTONDOWN => {
            let _scope = unsafe { GetWindow(hwnd, GW_OWNER) }.ok().map(enter_window_scope);
            let scale = unsafe { GetDpiForWindow(hwnd) }.max(96) as f32 / 96.0;
            let x = (lparam.0 & 0xFFFF) as i16 as f32 / scale;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 / scale;
            let mut rc = RECT::default();
            unsafe {
                let _ = GetClientRect(hwnd, &mut rc);
            }
            with_app_state(|st| {
                let toast = st.try_borrow_mut().ok().and_then(|mut s| s.chrome_ui.toast.take());
                if let (Some(toast), Some(shared)) = (toast, shared_d2d()) {
                    let button = button_rect(rc.right as f32 / scale, measure(&shared, &toast).1);
                    if pt_in_rect(x, y, button) {
                        if let Some(event) = toast.action_id.as_deref().and_then(toast_action_event) {
                            crate::app::enqueue_event(event);
                        }
                    }
                }
                sync_toast(st);
            });
            LRESULT(0)
        }
        WM_DESTROY => {
            TARGETS.with(|pool| pool.borrow_mut().remove(hwnd));
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
