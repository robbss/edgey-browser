use crate::app::{enqueue_event, AppEvent};
use webview2_com::Microsoft::Web::WebView2::Win32::{
    ICoreWebView2Controller, COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC,
};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::CreateSolidBrush;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, RegisterClassW, SetForegroundWindow, SetWindowPos, ShowWindow,
    HWND_TOP, SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_HIDE, WA_INACTIVE, WM_ACTIVATE, WNDCLASSW,
    WS_CLIPCHILDREN, WS_EX_TOOLWINDOW, WS_POPUP,
};
use windows_core::w;

// Carbon Matte #14171e -> Win32 COLORREF 0x00BBGGRR = 0x001E1714
const OVERLAY_BG: COLORREF = COLORREF(0x001E_1714);

pub fn create_overlay_window(owner: HWND) -> windows_core::Result<HWND> {
    unsafe {
        let hinstance = GetModuleHandleW(None)?;
        let class_name = w!("EdgeyOverlayWindowClass");
        let bg_brush = CreateSolidBrush(OVERLAY_BG);

        let wc = WNDCLASSW {
            lpfnWndProc: Some(overlay_wndproc),
            hInstance: hinstance.into(),
            lpszClassName: class_name,
            hbrBackground: bg_brush,
            ..Default::default()
        };
        RegisterClassW(&wc);

        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            class_name,
            w!("Edgey Overlay"),
            WS_POPUP | WS_CLIPCHILDREN,
            0,
            0,
            1,
            1,
            Some(owner),
            None,
            Some(hinstance.into()),
            None,
        )?;

        let dark: i32 = 1;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark as *const i32 as *const _,
            std::mem::size_of::<i32>() as u32,
        );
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

pub fn show_omnibox_dropdown(
    overlay_hwnd: HWND,
    controller: &ICoreWebView2Controller,
    screen_rect: RECT,
) {
    let w = (screen_rect.right - screen_rect.left).max(1);
    let h = (screen_rect.bottom - screen_rect.top).max(1);
    unsafe {
        let _ = SetWindowPos(
            overlay_hwnd,
            Some(HWND_TOP),
            screen_rect.left,
            screen_rect.top,
            w,
            h,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
        let _ = controller.SetBounds(RECT {
            left: 0,
            top: 0,
            right: w,
            bottom: h,
        });
        let _ = controller.SetIsVisible(true);
    }
}

pub fn show_command_palette(
    overlay_hwnd: HWND,
    controller: &ICoreWebView2Controller,
    screen_rect: RECT,
) {
    let w = (screen_rect.right - screen_rect.left).max(1);
    let h = (screen_rect.bottom - screen_rect.top).max(1);
    unsafe {
        let _ = SetWindowPos(
            overlay_hwnd,
            Some(HWND_TOP),
            screen_rect.left,
            screen_rect.top,
            w,
            h,
            SWP_SHOWWINDOW,
        );
        let _ = SetForegroundWindow(overlay_hwnd);
        let _ = controller.SetBounds(RECT {
            left: 0,
            top: 0,
            right: w,
            bottom: h,
        });
        let _ = controller.SetIsVisible(true);
        let _ = controller.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
    }
}

pub fn hide_overlay(overlay_hwnd: HWND, controller: Option<&ICoreWebView2Controller>) {
    unsafe {
        if let Some(ctrl) = controller {
            let _ = ctrl.SetIsVisible(false);
        }
        let _ = ShowWindow(overlay_hwnd, SW_HIDE);
    }
}

extern "system" fn overlay_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ACTIVATE => {
            if (wparam.0 & 0xFFFF) as u32 == WA_INACTIVE {
                enqueue_event(AppEvent::OverlayLostFocus);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
