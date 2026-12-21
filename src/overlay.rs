use crate::app::{enqueue_event, enter_window_scope, main_hwnd_for_overlay, with_app_state, AppEvent};
use crate::overlay_ui::{handle_overlay_click, paint_overlay_d2d, OverlayViewData};
use std::cell::RefCell;
use std::collections::HashMap;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::{BeginPaint, CreateSolidBrush, EndPaint, InvalidateRect, UpdateWindow, PAINTSTRUCT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_BACK, VK_CONTROL, VK_DELETE,
    VK_DOWN, VK_END, VK_ESCAPE, VK_HOME, VK_LEFT, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, GetClientRect, KillTimer, RegisterClassW, SetForegroundWindow,
    SetTimer, SetWindowPos, ShowWindow, HWND_TOP, SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_HIDE,
    WA_INACTIVE, WM_ACTIVATE, WM_APP, WM_CHAR, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN,
    WM_MBUTTONDOWN, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_TIMER, WNDCLASSW, WS_CLIPCHILDREN,
    WS_EX_TOOLWINDOW, WS_POPUP,
};
use windows_core::w;

const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_APP_OV_VSYNC: u32 = WM_APP + 21;

// Carbon Matte #14171e -> Win32 COLORREF 0x00BBGGRR = 0x001E1714
const OVERLAY_BG: COLORREF = COLORREF(0x001E_1714);
const OV_CARET_TIMER_ID: usize = 42;

thread_local! {
    static OV_VSYNC_MAP: RefCell<HashMap<isize, crate::d2d::VsyncTicker>> = RefCell::new(HashMap::new());
}

pub fn start_overlay_vsync(hwnd: HWND) {
    OV_VSYNC_MAP.with(|m| {
        m.borrow_mut()
            .entry(hwnd.0 as isize)
            .or_default()
            .start(hwnd, WM_APP_OV_VSYNC);
    });
}

pub fn stop_overlay_vsync_for(hwnd: HWND) {
    OV_VSYNC_MAP.with(|m| {
        if let Some(t) = m.borrow().get(&(hwnd.0 as isize)) {
            t.stop();
        }
    });
}

pub fn remove_overlay_vsync(hwnd: HWND) {
    OV_VSYNC_MAP.with(|m| {
        if let Some(t) = m.borrow_mut().remove(&(hwnd.0 as isize)) {
            t.stop();
        }
    });
}

fn ack_overlay_vsync(hwnd: HWND) {
    OV_VSYNC_MAP.with(|m| {
        if let Some(t) = m.borrow().get(&(hwnd.0 as isize)) {
            t.ack_frame();
        }
    });
}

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

pub fn show_omnibox_dropdown(overlay_hwnd: HWND, screen_rect: RECT) {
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
        let _ = InvalidateRect(Some(overlay_hwnd), None, false);
    }
}

pub fn show_command_palette(overlay_hwnd: HWND, screen_rect: RECT) {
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
        let _ = SetTimer(Some(overlay_hwnd), OV_CARET_TIMER_ID, 530, None);
        let _ = InvalidateRect(Some(overlay_hwnd), None, false);
    }
}

pub fn hide_overlay(overlay_hwnd: HWND) {
    stop_overlay_vsync_for(overlay_hwnd);
    unsafe {
        let _ = KillTimer(Some(overlay_hwnd), OV_CARET_TIMER_ID);
        let _ = ShowWindow(overlay_hwnd, SW_HIDE);
    }
}

fn overlay_dpi_and_scale(hwnd: HWND) -> (f32, f32) {
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96) as f32;
    (dpi, dpi / 96.0)
}

extern "system" fn overlay_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let _scope = main_hwnd_for_overlay(hwnd).map(enter_window_scope);
    match msg {
        WM_ERASEBKGND => LRESULT(1),

        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let mut rc = RECT::default();
            unsafe {
                let _ = BeginPaint(hwnd, &mut ps);
                let _ = GetClientRect(hwnd, &mut rc);
            }
            let w_px = (rc.right - rc.left).max(1);
            let h_px = (rc.bottom - rc.top).max(1);
            let (dpi, _) = overlay_dpi_and_scale(hwnd);
            with_app_state(|st| {
                if let Ok(mut s) = st.try_borrow_mut() {
                    paint_overlay_d2d(&mut s.overlay_ui, hwnd, w_px, h_px, dpi);
                }
            });
            unsafe {
                let _ = EndPaint(hwnd, &ps);
            }
            LRESULT(0)
        }

        WM_MOUSEMOVE => {
            let mut tme = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            unsafe {
                let _ = TrackMouseEvent(&mut tme);
            }
            let (_, scale) = overlay_dpi_and_scale(hwnd);
            let x = ((lparam.0 & 0xFFFF) as i16 as f32) / scale;
            let y = (((lparam.0 >> 16) & 0xFFFF) as i16 as f32) / scale;
            let changed = with_app_state(|st| {
                let Ok(mut s) = st.try_borrow_mut() else {
                    return false;
                };
                let hit = s.overlay_ui.hit_test(x, y);
                let mut dirty = false;
                if s.overlay_ui.hover != hit {
                    s.overlay_ui.hover = hit.clone();
                    dirty = true;
                }
                if let Some(crate::overlay_ui::OverlayHitAction::ListRow(idx)) = hit {
                    if let OverlayViewData::List { selected, .. } = &mut s.overlay_ui.view {
                        if *selected != idx {
                            *selected = idx;
                            dirty = true;
                        }
                    }
                }
                dirty
            })
            .unwrap_or(false);
            if changed {
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
            LRESULT(0)
        }

        WM_MOUSELEAVE => {
            let changed = with_app_state(|st| {
                let Ok(mut s) = st.try_borrow_mut() else {
                    return false;
                };
                s.overlay_ui.hover.take().is_some()
            })
            .unwrap_or(false);
            if changed {
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
            LRESULT(0)
        }

        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) as i16) as f32;
            let (_, scale) = overlay_dpi_and_scale(hwnd);
            let mut rc = RECT::default();
            unsafe {
                let _ = GetClientRect(hwnd, &mut rc);
            }
            let h_dip = (rc.bottom - rc.top).max(1) as f32 / scale;
            let changed = with_app_state(|st| {
                st.try_borrow_mut()
                    .ok()
                    .is_some_and(|mut s| s.overlay_ui.scroll_by(delta * 0.45, h_dip))
            })
            .unwrap_or(false);
            if changed {
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
            LRESULT(0)
        }

        WM_LBUTTONDOWN | WM_MBUTTONDOWN => {
            let is_mid = msg == WM_MBUTTONDOWN;
            let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) < 0 };
            let (_, scale) = overlay_dpi_and_scale(hwnd);
            let x = ((lparam.0 & 0xFFFF) as i16 as f32) / scale;
            let y = (((lparam.0 >> 16) & 0xFFFF) as i16 as f32) / scale;
            with_app_state(|st| {
                if let Ok(mut s) = st.try_borrow_mut() {
                    if let Some(act) = s.overlay_ui.hit_test(x, y) {
                        handle_overlay_click(&mut s.overlay_ui, act, ctrl || is_mid, is_mid, hwnd);
                    }
                }
            });
            LRESULT(0)
        }

        WM_KEYDOWN => {
            let vk = wparam.0 as u16;
            let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) < 0 };
            let shift = unsafe { GetKeyState(VK_SHIFT.0 as i32) < 0 };
            let (_, scale) = overlay_dpi_and_scale(hwnd);
            let mut rc = RECT::default();
            unsafe {
                let _ = GetClientRect(hwnd, &mut rc);
            }
            let h_dip = (rc.bottom - rc.top).max(1) as f32 / scale;

            let repaint = with_app_state(|st| {
                let Ok(mut s) = st.try_borrow_mut() else {
                    return false;
                };
                if vk == VK_ESCAPE.0 {
                    if matches!(
                        &s.overlay_ui.view,
                        OverlayViewData::BrandMenu {
                            show_workspaces: true,
                            ..
                        }
                    ) {
                        s.overlay_ui.start_brand_slide(false);
                        start_overlay_vsync(hwnd);
                        return true;
                    }
                    enqueue_event(AppEvent::HideOverlay);
                    return false;
                }
                if vk == VK_DOWN.0 {
                    return s.overlay_ui.move_selection(1, h_dip);
                }
                if vk == VK_UP.0 {
                    return s.overlay_ui.move_selection(-1, h_dip);
                }
                if vk == VK_RETURN.0 {
                    match &s.overlay_ui.view {
                        OverlayViewData::List { selected, .. } => {
                            enqueue_event(AppEvent::OverlaySelect {
                                index: *selected,
                                new_tab: ctrl,
                                background: false,
                            });
                        }
                        OverlayViewData::Find { input } => {
                            enqueue_event(AppEvent::FindQuery {
                                query: input.text.clone(),
                                backwards: shift,
                            });
                        }
                        OverlayViewData::Prompt { action, input, .. } => {
                            enqueue_event(AppEvent::OverlayPromptSubmit {
                                action: action.clone(),
                                value: input.text.clone(),
                            });
                        }
                        OverlayViewData::SaveLogin { .. } => {
                            enqueue_event(AppEvent::SaveLoginConfirm);
                        }
                        _ => {}
                    }
                    return false;
                }

                // Text editing shortcuts
                let is_palette = matches!(s.overlay_ui.view, OverlayViewData::List { kind: crate::overlay_ui::OverlayListKind::Palette, .. });
                let is_find = matches!(s.overlay_ui.view, OverlayViewData::Find { .. });
                let mut text_changed: Option<String> = None;
                let mut dirty = false;
                if let Some(inp) = s.overlay_ui.active_input_mut() {
                    if ctrl && vk == b'A' as u16 {
                        inp.select_all();
                        dirty = true;
                    } else if ctrl && vk == b'C' as u16 {
                        inp.copy_to_clipboard(hwnd);
                    } else if ctrl && vk == b'X' as u16 {
                        if inp.cut_to_clipboard(hwnd) {
                            text_changed = Some(inp.text.clone());
                            dirty = true;
                        }
                    } else if ctrl && vk == b'V' as u16 {
                        if inp.paste_from_clipboard(hwnd) {
                            text_changed = Some(inp.text.clone());
                            dirty = true;
                        }
                    } else if vk == VK_BACK.0 {
                        if inp.backspace(ctrl) {
                            text_changed = Some(inp.text.clone());
                            dirty = true;
                        }
                    } else if vk == VK_DELETE.0 {
                        if inp.delete(ctrl) {
                            text_changed = Some(inp.text.clone());
                            dirty = true;
                        }
                    } else if vk == VK_LEFT.0 {
                        inp.move_left(shift, ctrl);
                        dirty = true;
                    } else if vk == VK_RIGHT.0 {
                        inp.move_right(shift, ctrl);
                        dirty = true;
                    } else if vk == VK_HOME.0 {
                        inp.move_home(shift);
                        dirty = true;
                    } else if vk == VK_END.0 {
                        inp.move_end(shift);
                        dirty = true;
                    }
                }
                if let Some(q) = text_changed {
                    if is_palette {
                        enqueue_event(AppEvent::PaletteQuery(q));
                    } else if is_find {
                        enqueue_event(AppEvent::FindQuery { query: q, backwards: false });
                    }
                }
                dirty
            })
            .unwrap_or(false);
            if repaint {
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
            LRESULT(0)
        }

        WM_CHAR => {
            let ch_u16 = wparam.0 as u16;
            if let Some(ch) = char::from_u32(ch_u16 as u32) {
                if !ch.is_control() {
                    let s_ins = ch.to_string();
                    let repaint = with_app_state(|st| {
                        let Ok(mut s) = st.try_borrow_mut() else {
                            return false;
                        };
                        let is_palette = matches!(
                            s.overlay_ui.view,
                            OverlayViewData::List {
                                kind: crate::overlay_ui::OverlayListKind::Palette,
                                ..
                            }
                        );
                        let is_find = matches!(s.overlay_ui.view, OverlayViewData::Find { .. });
                        let q = if let Some(inp) = s.overlay_ui.active_input_mut() {
                            inp.insert_str(&s_ins);
                            Some(inp.text.clone())
                        } else {
                            None
                        };
                        if let Some(q) = q {
                            if is_palette {
                                enqueue_event(AppEvent::PaletteQuery(q));
                            } else if is_find {
                                enqueue_event(AppEvent::FindQuery { query: q, backwards: false });
                            }
                            return true;
                        }
                        false
                    })
                    .unwrap_or(false);
                    if repaint {
                        unsafe {
                            let _ = InvalidateRect(Some(hwnd), None, false);
                        }
                    }
                }
            }
            LRESULT(0)
        }

        WM_TIMER => {
            if wparam.0 == OV_CARET_TIMER_ID {
                let dirty = with_app_state(|st| {
                    st.try_borrow_mut()
                        .ok()
                        .is_some_and(|mut s| s.overlay_ui.tick_caret())
                })
                .unwrap_or(false);
                if dirty {
                    unsafe {
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                }
            }
            LRESULT(0)
        }

        WM_APP_OV_VSYNC => {
            ack_overlay_vsync(hwnd);
            let still_anim = with_app_state(|st| {
                st.try_borrow_mut()
                    .ok()
                    .is_some_and(|mut s| s.overlay_ui.tick_brand_slide())
            })
            .unwrap_or(false);
            unsafe {
                let _ = InvalidateRect(Some(hwnd), None, false);
                let _ = UpdateWindow(hwnd);
            }
            if !still_anim {
                stop_overlay_vsync_for(hwnd);
            }
            LRESULT(0)
        }

        WM_ACTIVATE => {
            if (wparam.0 & 0xFFFF) as u32 == WA_INACTIVE {
                enqueue_event(AppEvent::OverlayLostFocus);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }

        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
