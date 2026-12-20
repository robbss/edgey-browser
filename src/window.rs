use crate::adblock::AdblockService;
use crate::app::{
    active_device_stage_layout, active_split_layout, drain_events, enqueue_event,
    focus_active_webview, hide_overlay_without_focus, install_app_state, is_active_tab_pdf,
    layout_webviews, push_chrome_state, start_webview_init, with_app_state, ActiveMenuKind,
    AppEvent, AppState, GestureContextPayload, OverlayMode, WM_APP_DISPATCH,
};
use crate::config::{default_config_path, Config};
use crate::gestures::{default_config_dir, default_gestures_path, GestureConfig};
use crate::macros::{default_macros_path, MacroConfig};
use crate::overlay::create_overlay_window;
use crate::storage::{Storage, WindowPlacement};
use crate::vault::VaultService;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmExtendFrameIntoClientArea, DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND, DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreatePen,
    CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, Ellipse, EndPaint, FillRect,
    GetMonitorInfoW, GetStockObject, InvalidateRect, LineTo, MonitorFromRect, MonitorFromWindow,
    MoveToEx, Rectangle, RoundRect, ScreenToClient, SelectObject, SetBkMode, SetTextColor,
    CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, DT_CENTER,
    DT_SINGLELINE, DT_VCENTER, FF_DONTCARE, FW_SEMIBOLD, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    NULL_BRUSH, OUT_DEFAULT_PRECIS, PAINTSTRUCT, PS_SOLID, SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::MARGINS;
use windows::Win32::UI::HiDpi::{
    GetDpiForWindow, GetSystemMetricsForDpi, SetProcessDpiAwarenessContext,
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, ReleaseCapture, SetCapture, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, CallNextHookEx, CreateWindowExW, DefWindowProcW, DispatchMessageW,
    EnumWindows, GetClassNameW, GetClientRect, GetCursorPos, GetForegroundWindow, GetMessageW,
    GetWindowLongW, GetWindowPlacement, GetWindowRect, GetWindowThreadProcessId, IsIconic,
    IsZoomed, KillTimer, LoadCursorW, LoadIconW, PostMessageW, PostQuitMessage, RegisterClassW,
    SendMessageW, SetCursor, SetForegroundWindow, SetTimer, SetWindowLongW, SetWindowPlacement,
    SetWindowPos, SetWindowsHookExW, ShowWindow, TranslateMessage, UnhookWindowsHookEx,
    CW_USEDEFAULT, GWL_STYLE, HHOOK, HTCLIENT, HTTOP, HTTOPLEFT, HTTOPRIGHT, HWND_TOP, IDC_ARROW,
    IDC_SIZENS, IDC_SIZENWSE, IDC_SIZEWE, MINMAXINFO, MSG, MSLLHOOKSTRUCT, NCCALCSIZE_PARAMS,
    SIZE_MAXIMIZED, SIZE_RESTORED, SM_CXFRAME, SM_CXPADDEDBORDER, SM_CYFRAME, SWP_FRAMECHANGED,
    SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SW_RESTORE, SW_SHOW,
    SW_SHOWMAXIMIZED, SW_SHOWNORMAL, WH_MOUSE_LL, WINDOWPLACEMENT, WM_ACTIVATE, WM_APP,
    WM_CAPTURECHANGED, WM_CLOSE, WM_COPYDATA, WM_DESTROY, WM_DPICHANGED, WM_ERASEBKGND,
    WM_EXITSIZEMOVE, WM_GETMINMAXINFO, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOVE,
    WM_NCACTIVATE, WM_NCCALCSIZE, WM_NCHITTEST, WM_PAINT, WM_RBUTTONDOWN, WM_RBUTTONUP,
    WM_SETCURSOR, WM_SETFOCUS, WM_SIZE, WM_TIMER, WNDCLASSW, WS_CLIPCHILDREN, WS_MAXIMIZE,
    WS_OVERLAPPEDWINDOW, WS_VISIBLE,
};
use windows_core::{w, BOOL, PCWSTR};

const RESIZE_BORDER_PX: i32 = 6;
const MAINTENANCE_TIMER_ID: usize = 1;
const MAINTENANCE_INTERVAL_MS: u32 = 30_000;
const AUTO_REFRESH_TIMER_ID: usize = 2;
const AUTO_REFRESH_INTERVAL_MS: u32 = 2_000;
const PDF_GESTURE_DEADZONE: f64 = 18.0;
// Win32 COLORREF is 0x00BBGGRR -> Content Carbon Matte #0c0e13 = 0x00130E0C
const CARBON_MATTE_BG: COLORREF = COLORREF(0x0013_0E0C);

// Lightweight state for the native Win32 PDF gesture fallback hook.
static PDF_DRAG_ACTIVE: AtomicBool = AtomicBool::new(false);
static PDF_DRAG_MOVED: AtomicBool = AtomicBool::new(false);
static PDF_LAST_X: AtomicI32 = AtomicI32::new(0);
static PDF_LAST_Y: AtomicI32 = AtomicI32::new(0);
static PDF_STROKE: Mutex<String> = Mutex::new(String::new());
static MAIN_HWND_RAW: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
static PDF_MOUSE_HOOK: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
static WINDOW_IS_FULLSCREEN: AtomicBool = AtomicBool::new(false);

pub fn sync_pdf_mouse_hook(want_hook: bool) {
    if want_hook {
        if PDF_MOUSE_HOOK.load(Ordering::Relaxed) == 0 {
            if let Ok(hook) =
                unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(pdf_mouse_hook_proc), None, 0) }
            {
                PDF_MOUSE_HOOK.store(hook.0 as isize, Ordering::Relaxed);
            }
        }
    } else {
        let raw = PDF_MOUSE_HOOK.swap(0, Ordering::Relaxed);
        if raw != 0 {
            unsafe {
                let _ = UnhookWindowsHookEx(HHOOK(raw as *mut _));
            }
        }
        PDF_DRAG_ACTIVE.store(false, Ordering::Relaxed);
        PDF_DRAG_MOVED.store(false, Ordering::Relaxed);
        if let Ok(mut s) = PDF_STROKE.lock() {
            s.clear();
        }
    }
}

#[derive(Clone)]
pub struct SavedFullscreenState {
    pub style: i32,
    pub placement: WINDOWPLACEMENT,
    pub saved_wp: Option<WindowPlacement>,
}

pub fn enter_window_fullscreen(hwnd: HWND) -> Option<SavedFullscreenState> {
    if WINDOW_IS_FULLSCREEN.load(Ordering::Relaxed) {
        return None;
    }
    let mut wp = WINDOWPLACEMENT {
        length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    unsafe {
        let _ = GetWindowPlacement(hwnd, &mut wp);
    }
    let style = unsafe { GetWindowLongW(hwnd, GWL_STYLE) };
    let saved_wp = capture_window_placement(hwnd);
    WINDOW_IS_FULLSCREEN.store(true, Ordering::Relaxed);

    let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    let mut mi = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let r = if unsafe { GetMonitorInfoW(monitor, &mut mi).as_bool() } {
        mi.rcMonitor
    } else {
        RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        }
    };

    unsafe {
        // Clear both WS_OVERLAPPEDWINDOW and WS_MAXIMIZE (WS_MAXIMIZE is not part of WS_OVERLAPPEDWINDOW).
        let fs_style = (style & !((WS_OVERLAPPEDWINDOW.0 | WS_MAXIMIZE.0) as i32))
            | (WS_VISIBLE.0 as i32)
            | (WS_CLIPCHILDREN.0 as i32);
        let _ = SetWindowLongW(hwnd, GWL_STYLE, fs_style);

        let corner = DWMWCP_DONOTROUND.0;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner as *const i32 as *const _,
            std::mem::size_of::<i32>() as u32,
        );
        let margins = MARGINS {
            cxLeftWidth: 0,
            cxRightWidth: 0,
            cyTopHeight: 0,
            cyBottomHeight: 0,
        };
        let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);

        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOP),
            r.left,
            r.top,
            r.right - r.left,
            r.bottom - r.top,
            SWP_NOOWNERZORDER | SWP_FRAMECHANGED | SWP_SHOWWINDOW,
        );
    }

    Some(SavedFullscreenState {
        style,
        placement: wp,
        saved_wp,
    })
}

pub fn exit_window_fullscreen(hwnd: HWND, prev: SavedFullscreenState) {
    if !WINDOW_IS_FULLSCREEN.load(Ordering::Relaxed) {
        return;
    }
    WINDOW_IS_FULLSCREEN.store(false, Ordering::Relaxed);
    unsafe {
        let _ = SetWindowLongW(hwnd, GWL_STYLE, prev.style);
        apply_dark_dwm_frame(hwnd);
        let _ = SetWindowPlacement(hwnd, &prev.placement);
        let _ = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_FRAMECHANGED,
        );
    }
}

pub const WM_APP_EXIT_ALL: u32 = WM_APP + 2;
pub const EDGY_COPYDATA_OPEN_URL: usize = 0x4544_4759;

const NORMAL_WINDOW_CLASS_NAME: &str = "EdgeyBrowserWindowClass";
const PRIVATE_WINDOW_CLASS_NAME: &str = "EdgeyPrivateWindowClass";

pub struct WindowLaunchConfig {
    pub initial_url: String,
    pub has_explicit_url: bool,
    pub is_private: bool,
    pub force_new_window: bool,
    pub restore_window_id: Option<String>,
    pub initial_pos: Option<(i32, i32)>,
}

struct EnumWindowsCtx {
    include_private: bool,
    out: Vec<HWND>,
}

unsafe extern "system" fn enum_edgey_windows_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let ctx = &mut *(lparam.0 as *mut EnumWindowsCtx);
    let mut buf = [0u16; 64];
    let len = GetClassNameW(hwnd, &mut buf);
    if len > 0 {
        let name = String::from_utf16_lossy(&buf[..len as usize]);
        if name == NORMAL_WINDOW_CLASS_NAME
            || (ctx.include_private && name == PRIVATE_WINDOW_CLASS_NAME)
        {
            ctx.out.push(hwnd);
        }
    }
    BOOL(1)
}

fn enumerate_edgey_windows(include_private: bool) -> Vec<HWND> {
    let mut ctx = EnumWindowsCtx {
        include_private,
        out: Vec::new(),
    };
    unsafe {
        let _ = EnumWindows(
            Some(enum_edgey_windows_proc),
            LPARAM(&mut ctx as *mut EnumWindowsCtx as isize),
        );
    }
    ctx.out
}

pub fn has_running_normal_edgey_window() -> bool {
    !enumerate_edgey_windows(false).is_empty()
}

pub fn count_other_normal_edgey_windows(self_hwnd: HWND) -> usize {
    enumerate_edgey_windows(false)
        .into_iter()
        .filter(|h| h.0 != self_hwnd.0)
        .count()
}

/// Deterministically selects exactly one running normal Edgey window as primary,
/// even when multiple windows are open simultaneously.
pub fn is_primary_normal_edgey_window(self_hwnd: HWND) -> bool {
    let windows = enumerate_edgey_windows(false);
    if windows.is_empty() {
        return true;
    }
    windows
        .into_iter()
        .map(|h| h.0 as usize)
        .min()
        .is_some_and(|min_id| min_id == self_hwnd.0 as usize)
}

pub fn broadcast_exit_all(self_hwnd: HWND) {
    let all = enumerate_edgey_windows(true);
    unsafe {
        for h in all {
            if h.0 != self_hwnd.0 {
                let _ = PostMessageW(Some(h), WM_APP_EXIT_ALL, WPARAM(0), LPARAM(0));
            }
        }
        let _ = PostMessageW(Some(self_hwnd), WM_APP_EXIT_ALL, WPARAM(0), LPARAM(0));
    }
}

pub fn try_forward_url_to_running_window(url: &str) -> bool {
    let Some(target) = enumerate_edgey_windows(false).into_iter().next() else {
        return false;
    };
    let bytes = url.as_bytes();
    unsafe {
        let mut pid: u32 = 0;
        let _ = GetWindowThreadProcessId(target, Some(&mut pid));
        if pid != 0 {
            let _ = AllowSetForegroundWindow(pid);
        }
        let cds = COPYDATASTRUCT {
            dwData: EDGY_COPYDATA_OPEN_URL,
            cbData: bytes.len() as u32,
            lpData: bytes.as_ptr() as *mut core::ffi::c_void,
        };
        let res = SendMessageW(
            target,
            WM_COPYDATA,
            Some(WPARAM(0)),
            Some(LPARAM(&cds as *const COPYDATASTRUCT as isize)),
        );
        res.0 == 1
    }
}

fn generate_window_id() -> String {
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    format!("w-{ms}-{}", std::process::id())
}

fn clamp_placement_to_nearest_monitor(wp: WindowPlacement) -> WindowPlacement {
    let target = RECT {
        left: wp.x,
        top: wp.y,
        right: wp.x + wp.width,
        bottom: wp.y + wp.height,
    };
    let work = unsafe {
        let mon = MonitorFromRect(&target, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(mon, &mut mi).as_bool() {
            mi.rcWork
        } else {
            RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            }
        }
    };
    clamp_window_rect(wp, work)
}

pub fn run(launch: WindowLaunchConfig) -> windows_core::Result<()> {
    let WindowLaunchConfig {
        initial_url,
        has_explicit_url,
        is_private,
        force_new_window,
        restore_window_id,
        initial_pos,
    } = launch;

    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
    }

    let config_dir = default_config_dir();
    let _ = std::fs::create_dir_all(&config_dir);
    let config_path = default_config_path();
    let config = Config::load_or_create(&config_path);
    let gestures = GestureConfig::load_or_create(&default_gestures_path());
    let macros_path = default_macros_path();
    let macros = MacroConfig::load_or_create(&macros_path);
    let filters_dir = config_dir.join("filters");
    let _ = std::fs::create_dir_all(&filters_dir);
    let adblock = Arc::new(AdblockService::new(Some(&filters_dir)));

    let db_path = config_dir.join("edgey.db");
    let storage = Storage::open(&db_path).expect("failed to open Edgey SQLite database");
    let search_keywords = storage.list_search_keywords();
    let workspaces = storage.list_workspaces();
    let default_ws_id = storage
        .load_active_workspace_id()
        .filter(|id| workspaces.iter().any(|w| w.id == *id))
        .unwrap_or_else(|| workspaces.first().map(|w| w.id).unwrap_or(1));

    let other_normal_running = has_running_normal_edgey_window();
    let mut extra_restore_ids: Vec<String> = Vec::new();

    let (window_id, save_session_enabled, restore_existing_session, active_workspace_id, saved_placement) =
        if is_private {
            let placement = storage.load_window_placement().map(|mut wp| {
                if !wp.maximized {
                    wp.x += 28;
                    wp.y += 28;
                }
                clamp_placement_to_nearest_monitor(wp)
            });
            (String::new(), false, false, default_ws_id, placement)
        } else if let Some(rid) = restore_window_id {
            let found = storage
                .list_session_windows()
                .into_iter()
                .find(|w| w.window_id == rid);
            let (ws_id, placement) = match found {
                Some(w) => {
                    let valid_ws = if workspaces.iter().any(|ws| ws.id == w.active_workspace_id) {
                        w.active_workspace_id
                    } else {
                        default_ws_id
                    };
                    (valid_ws, Some(clamp_placement_to_nearest_monitor(w.placement)))
                }
                None => (
                    default_ws_id,
                    storage
                        .load_window_placement()
                        .map(clamp_placement_to_nearest_monitor),
                ),
            };
            (rid, true, true, ws_id, placement)
        } else if !other_normal_running && !force_new_window {
            storage.prune_empty_session_windows();
            let saved_windows = storage.list_session_windows();
            if let Some(first) = saved_windows.first() {
                for w in saved_windows.iter().skip(1) {
                    extra_restore_ids.push(w.window_id.clone());
                }
                let valid_ws = if workspaces.iter().any(|ws| ws.id == first.active_workspace_id) {
                    first.active_workspace_id
                } else {
                    default_ws_id
                };
                (
                    first.window_id.clone(),
                    true,
                    true,
                    valid_ws,
                    Some(clamp_placement_to_nearest_monitor(first.placement)),
                )
            } else {
                (
                    generate_window_id(),
                    true,
                    false,
                    default_ws_id,
                    storage
                        .load_window_placement()
                        .map(clamp_placement_to_nearest_monitor),
                )
            }
        } else {
            let placement = storage.load_window_placement().map(|mut wp| {
                if let Some((px, py)) = initial_pos {
                    wp.x = px;
                    wp.y = py;
                    wp.maximized = false;
                } else if other_normal_running && !wp.maximized {
                    wp.x += 28;
                    wp.y += 28;
                }
                clamp_placement_to_nearest_monitor(wp)
            });
            (generate_window_id(), true, false, default_ws_id, placement)
        };

    let hwnd = create_main_window(is_private, saved_placement)?;
    MAIN_HWND_RAW.store(hwnd.0 as isize, Ordering::Relaxed);
    apply_dark_dwm_frame(hwnd);
    let overlay_hwnd = create_overlay_window(hwnd)?;
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);

    let tab_groups = storage.list_tab_groups();
    let fx_rates = storage.load_fx_rates().map(|(m, _)| m).unwrap_or_default();

    let state = Rc::new(RefCell::new(AppState {
        hwnd,
        dpi,
        is_private,
        window_id,
        restore_existing_session,
        preserve_session_on_close: false,
        environment: None,
        chrome_controller: None,
        chrome_webview: None,
        chrome_ui_loaded: false,
        overlay_hwnd,
        overlay_controller: None,
        overlay_webview: None,
        overlay_mode: OverlayMode::Hidden,
        active_menu_kind: ActiveMenuKind::None,
        overlay_opened_at: std::time::Instant::now(),
        overlay_items: Vec::new(),
        overlay_selected: 0,
        overlay_query: String::new(),
        overlay_allow_autocomplete: false,
        preview_tab_id: None,
        preview_anchor_dip: None,
        pending_save_login: None,
        pending_settings_css_host: None,
        pending_settings_section: None,
        omnibox_rect_dip: None,
        tabs: Vec::new(),
        active_tab_id: 0,
        split_view: None,
        tab_mru: Vec::new(),
        next_tab_id: 1,
        workspaces,
        active_workspace_id,
        tab_groups,
        fx_rates,
        downloads: Vec::new(),
        download_ops: std::collections::HashMap::new(),
        torrents: Vec::new(),
        recorded_torrent_history: std::collections::HashMap::new(),
        next_download_id: 1,
        initial_url,
        open_initial_url_after_restore: has_explicit_url,
        save_session_enabled,
        filters_dir,
        config,
        config_path,
        storage,
        update_status: crate::updater::default_status(),
        last_update_check: std::time::Instant::now(),
        vault: VaultService::new(),
        search_keywords,
        gestures,
        macros,
        macros_path,
        recording: None,
        pending_recorded_flow: None,
        adblock,
        pending_events: VecDeque::new(),
        agent_connected_count: 0,
        agent_paused: false,
        agent_status_text: String::new(),
        agent_status_until: None,
        pending_agent_tab_waits: Vec::new(),
        pending_agent_nav_waits: Vec::new(),
        html_fullscreen_tab_id: None,
        browser_fullscreen: false,
        pre_fullscreen_state: None,
        last_blocked_chrome_push: std::time::Instant::now(),
        blocked_chrome_dirty: false,
        last_cookie_snapshot: std::time::Instant::now(),
    }));

    install_app_state(state.clone());

    unsafe {
        let _ = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOOWNERZORDER,
        );
        if let Some(clamped) = saved_placement {
            let wp = WINDOWPLACEMENT {
                length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
                showCmd: if clamped.maximized {
                    SW_SHOWMAXIMIZED.0 as u32
                } else {
                    SW_SHOWNORMAL.0 as u32
                },
                rcNormalPosition: RECT {
                    left: clamped.x,
                    top: clamped.y,
                    right: clamped.x + clamped.width,
                    bottom: clamped.y + clamped.height,
                },
                ..Default::default()
            };
            let _ = SetWindowPlacement(hwnd, &wp);
        } else {
            let _ = ShowWindow(hwnd, SW_SHOW);
        }
        let _ = SetTimer(Some(hwnd), MAINTENANCE_TIMER_ID, MAINTENANCE_INTERVAL_MS, None);
        let _ = SetTimer(Some(hwnd), AUTO_REFRESH_TIMER_ID, AUTO_REFRESH_INTERVAL_MS, None);
    }

    if !extra_restore_ids.is_empty() {
        if let Ok(exe) = std::env::current_exe() {
            for wid in extra_restore_ids {
                let _ = std::process::Command::new(&exe)
                    .arg("--restore-window")
                    .arg(&wid)
                    .spawn();
            }
        }
    }

    start_webview_init(&state);

    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        sync_pdf_mouse_hook(false);
        let _ = KillTimer(Some(hwnd), MAINTENANCE_TIMER_ID);
        let _ = KillTimer(Some(hwnd), AUTO_REFRESH_TIMER_ID);
        CoUninitialize();
    }

    Ok(())
}

fn create_main_window(
    is_private: bool,
    placement: Option<WindowPlacement>,
) -> windows_core::Result<HWND> {
    unsafe {
        let hinstance = GetModuleHandleW(None)?;
        let class_name = if is_private {
            w!("EdgeyPrivateWindowClass")
        } else {
            w!("EdgeyBrowserWindowClass")
        };
        let bg_brush = CreateSolidBrush(CARBON_MATTE_BG);
        let hicon = LoadIconW(Some(hinstance.into()), PCWSTR(1 as *const u16)).unwrap_or_default();

        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: hinstance.into(),
            lpszClassName: class_name,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            hIcon: hicon,
            hbrBackground: bg_brush,
            ..Default::default()
        };
        RegisterClassW(&wc);

        let title = if is_private {
            w!("Edgey (Private)")
        } else {
            w!("Edgey")
        };

        let (x, y, w, h) = match placement {
            Some(p) => (p.x, p.y, p.width, p.height),
            None => (CW_USEDEFAULT, CW_USEDEFAULT, 1280, 820),
        };

        CreateWindowExW(
            Default::default(),
            class_name,
            title,
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            x,
            y,
            w,
            h,
            None,
            None,
            Some(hinstance.into()),
            None,
        )
    }
}

fn clamp_window_rect(wp: WindowPlacement, work: RECT) -> WindowPlacement {
    let work_w = (work.right - work.left).max(640);
    let work_h = (work.bottom - work.top).max(480);
    let width = wp.width.clamp(640, work_w);
    let height = wp.height.clamp(480, work_h);
    let max_x = work.right - width;
    let max_y = work.bottom - height;
    let x = wp.x.clamp(work.left, max_x.max(work.left));
    let y = wp.y.clamp(work.top, max_y.max(work.top));
    WindowPlacement {
        x,
        y,
        width,
        height,
        maximized: wp.maximized,
    }
}

pub fn capture_window_placement(hwnd: HWND) -> Option<WindowPlacement> {
    let mut wp = WINDOWPLACEMENT {
        length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    if unsafe { GetWindowPlacement(hwnd, &mut wp) }.is_err() {
        return None;
    }
    let rc = wp.rcNormalPosition;
    let raw_w = rc.right - rc.left;
    let raw_h = rc.bottom - rc.top;
    if raw_w <= 0 || raw_h <= 0 {
        return None;
    }
    let maximized =
        wp.showCmd == SW_SHOWMAXIMIZED.0 as u32 || unsafe { IsZoomed(hwnd).as_bool() };
    Some(WindowPlacement {
        x: rc.left,
        y: rc.top,
        width: raw_w.max(640),
        height: raw_h.max(480),
        maximized,
    })
}

fn save_current_window_placement(hwnd: HWND, s: &AppState) {
    if s.is_private || WINDOW_IS_FULLSCREEN.load(Ordering::Relaxed) {
        return;
    }
    let Some(wp) = capture_window_placement(hwnd) else {
        return;
    };
    if s.save_session_enabled && !s.window_id.is_empty() {
        s.storage
            .update_session_window_placement(&s.window_id, s.active_workspace_id, &wp);
    } else {
        s.storage.save_window_placement(&wp);
    }
}

fn apply_dark_dwm_frame(hwnd: HWND) {
    unsafe {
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

        let margins = MARGINS {
            cxLeftWidth: 0,
            cxRightWidth: 0,
            cyTopHeight: 1,
            cyBottomHeight: 0,
        };
        let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);
    }
}

extern "system" fn pdf_mouse_hook_proc(ncode: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if ncode >= 0 {
        let m = wparam.0 as u32;
        if (m == WM_MOUSEMOVE && !PDF_DRAG_ACTIVE.load(Ordering::Relaxed))
            || (m != WM_RBUTTONDOWN && m != WM_MOUSEMOVE && m != WM_RBUTTONUP)
        {
            return unsafe { CallNextHookEx(None, ncode, wparam, lparam) };
        }
        let fg = unsafe { GetForegroundWindow() };
        let is_ours = fg.0 as isize == MAIN_HWND_RAW.load(Ordering::Relaxed);

        if is_ours && is_active_tab_pdf() {
            let ms = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
            match m {
                WM_RBUTTONDOWN => {
                    PDF_DRAG_ACTIVE.store(true, Ordering::Relaxed);
                    PDF_DRAG_MOVED.store(false, Ordering::Relaxed);
                    PDF_LAST_X.store(ms.pt.x, Ordering::Relaxed);
                    PDF_LAST_Y.store(ms.pt.y, Ordering::Relaxed);
                    if let Ok(mut s) = PDF_STROKE.lock() {
                        s.clear();
                    }
                }
                WM_MOUSEMOVE if PDF_DRAG_ACTIVE.load(Ordering::Relaxed) => {
                    let lx = PDF_LAST_X.load(Ordering::Relaxed);
                    let ly = PDF_LAST_Y.load(Ordering::Relaxed);
                    let dx = (ms.pt.x - lx) as f64;
                    let dy = (ms.pt.y - ly) as f64;
                    if dx.hypot(dy) >= PDF_GESTURE_DEADZONE {
                        PDF_DRAG_MOVED.store(true, Ordering::Relaxed);
                        let dir = if dx.abs() >= dy.abs() {
                            if dx > 0.0 { 'R' } else { 'L' }
                        } else if dy > 0.0 {
                            'D'
                        } else {
                            'U'
                        };
                        if let Ok(mut s) = PDF_STROKE.lock() {
                            if !s.ends_with(dir) {
                                s.push(dir);
                            }
                        }
                        PDF_LAST_X.store(ms.pt.x, Ordering::Relaxed);
                        PDF_LAST_Y.store(ms.pt.y, Ordering::Relaxed);
                    }
                }
                WM_RBUTTONUP if PDF_DRAG_ACTIVE.swap(false, Ordering::Relaxed) => {
                    if PDF_DRAG_MOVED.swap(false, Ordering::Relaxed) {
                        let stroke = PDF_STROKE
                            .lock()
                            .map(|mut s| std::mem::take(&mut *s))
                            .unwrap_or_default();
                        if !stroke.is_empty() {
                            let shift = unsafe { GetAsyncKeyState(VK_SHIFT.0 as i32) < 0 };
                            enqueue_event(AppEvent::Gesture {
                                stroke,
                                shift,
                                context: GestureContextPayload {
                                    kind: "page".to_string(),
                                    url: String::new(),
                                    text: String::new(),
                                },
                            });
                            // Suppress PDF viewer context menu after completed gesture
                            return LRESULT(1);
                        }
                    }
                }
                _ => {}
            }
        } else if PDF_DRAG_ACTIVE.swap(false, Ordering::Relaxed) {
            PDF_DRAG_MOVED.store(false, Ordering::Relaxed);
            if let Ok(mut s) = PDF_STROKE.lock() {
                s.clear();
            }
        }
    }
    unsafe { CallNextHookEx(None, ncode, wparam, lparam) }
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_NCCALCSIZE => {
            if wparam.0 != 0 {
                if WINDOW_IS_FULLSCREEN.load(Ordering::Relaxed) {
                    return LRESULT(0);
                }
                unsafe {
                    let params = &mut *(lparam.0 as *mut NCCALCSIZE_PARAMS);
                    if IsZoomed(hwnd).as_bool() {
                        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
                        let mut mi = MONITORINFO {
                            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                            ..Default::default()
                        };
                        if GetMonitorInfoW(monitor, &mut mi).as_bool() {
                            params.rgrc[0] = mi.rcWork;
                        }
                    } else {
                        let dpi = GetDpiForWindow(hwnd).max(96);
                        let frame_x = GetSystemMetricsForDpi(SM_CXFRAME, dpi)
                            + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi);
                        let frame_y = GetSystemMetricsForDpi(SM_CYFRAME, dpi)
                            + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi);
                        params.rgrc[0].left += frame_x;
                        params.rgrc[0].right -= frame_x;
                        params.rgrc[0].bottom -= frame_y;
                    }
                }
                return LRESULT(0);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }

        WM_NCACTIVATE => unsafe { DefWindowProcW(hwnd, msg, wparam, LPARAM(-1)) },

        WM_NCHITTEST => unsafe {
            if WINDOW_IS_FULLSCREEN.load(Ordering::Relaxed) {
                return LRESULT(HTCLIENT as isize);
            }
            if !IsZoomed(hwnd).as_bool() {
                let pt = POINT {
                    x: (lparam.0 & 0xFFFF) as i16 as i32,
                    y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
                };
                let mut rc = RECT::default();
                if GetWindowRect(hwnd, &mut rc).is_ok() {
                    let left = pt.x < rc.left + RESIZE_BORDER_PX;
                    let right = pt.x >= rc.right - RESIZE_BORDER_PX;
                    let top = pt.y < rc.top + RESIZE_BORDER_PX;

                    if top && left {
                        return LRESULT(HTTOPLEFT as isize);
                    }
                    if top && right {
                        return LRESULT(HTTOPRIGHT as isize);
                    }
                    if top {
                        return LRESULT(HTTOP as isize);
                    }
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        },

        WM_GETMINMAXINFO => {
            unsafe {
                let mmi = &mut *(lparam.0 as *mut MINMAXINFO);
                mmi.ptMinTrackSize.x = 640;
                mmi.ptMinTrackSize.y = 480;
            }
            LRESULT(0)
        }

        WM_ACTIVATE => {
            if (wparam.0 & 0xFFFF) == 0 {
                sync_pdf_mouse_hook(false);
                with_app_state(|st| {
                    let is_other = st
                        .try_borrow()
                        .map(|s| lparam.0 != s.overlay_hwnd.0 as isize)
                        .unwrap_or(false);
                    if is_other {
                        enqueue_event(AppEvent::WindowDeactivated);
                    }
                });
            } else {
                sync_pdf_mouse_hook(is_active_tab_pdf());
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }

        WM_SETFOCUS => {
            with_app_state(|st| {
                let should_focus = st
                    .try_borrow()
                    .map(|s| {
                        !matches!(
                            s.overlay_mode,
                            OverlayMode::Palette
                                | OverlayMode::Find
                                | OverlayMode::Menu
                                | OverlayMode::BrandMenu
                                | OverlayMode::Prompt
                                | OverlayMode::QrCode
                        )
                    })
                    .unwrap_or(false);
                if should_focus {
                    focus_active_webview(st);
                }
            });
            LRESULT(0)
        }

        WM_MOVE => {
            with_app_state(|st| {
                hide_overlay_without_focus(st);
            });
            LRESULT(0)
        }

        WM_ERASEBKGND => LRESULT(1),

        WM_SETCURSOR => {
            if (lparam.0 & 0xFFFF) as u32 == HTCLIENT {
                let is_split_hover = SPLIT_DRAG_ACTIVE.with(|c| c.get()) || {
                    let mut pt = POINT::default();
                    let mut rc = RECT::default();
                    unsafe {
                        GetCursorPos(&mut pt).is_ok()
                            && ScreenToClient(hwnd, &mut pt).as_bool()
                            && GetClientRect(hwnd, &mut rc).is_ok()
                            && {
                                let w = (rc.right - rc.left).max(1);
                                let h = (rc.bottom - rc.top).max(1);
                                with_app_state(|st| {
                                    st.try_borrow().ok().is_some_and(|s| {
                                        active_device_stage_layout(&s, w, h).is_none()
                                            && active_split_layout(&s, w, h).is_some_and(|sp| {
                                                let d = sp.divider_rect;
                                                pt.x >= d.0 && pt.x <= d.2 && pt.y >= d.1 && pt.y <= d.3
                                            })
                                    })
                                })
                                .unwrap_or(false)
                            }
                    }
                };
                if is_split_hover {
                    unsafe {
                        if let Ok(cur) = LoadCursorW(None, IDC_SIZEWE) {
                            SetCursor(Some(cur));
                        }
                    }
                    return LRESULT(1);
                }
                let axis = STAGE_DRAG_STATE.with(|c| c.borrow().as_ref().map(|d| d.axis)).or_else(|| {
                    let mut pt = POINT::default();
                    let mut rc = RECT::default();
                    unsafe {
                        if GetCursorPos(&mut pt).is_ok()
                            && ScreenToClient(hwnd, &mut pt).as_bool()
                            && GetClientRect(hwnd, &mut rc).is_ok()
                        {
                            let w = (rc.right - rc.left).max(1);
                            let h = (rc.bottom - rc.top).max(1);
                            return with_app_state(|st| {
                                st.try_borrow()
                                    .ok()
                                    .and_then(|s| active_device_stage_layout(&s, w, h))
                                    .and_then(|l| l.hit_test_handle(pt.x, pt.y))
                            })
                            .flatten();
                        }
                    }
                    None
                });
                if let Some(a) = axis {
                    let cursor_id = match a {
                        crate::devtools::DragHandleAxis::Right => IDC_SIZEWE,
                        crate::devtools::DragHandleAxis::Bottom => IDC_SIZENS,
                        crate::devtools::DragHandleAxis::Corner => IDC_SIZENWSE,
                    };
                    unsafe {
                        if let Ok(cur) = LoadCursorW(None, cursor_id) {
                            SetCursor(Some(cur));
                        }
                    }
                    return LRESULT(1);
                }
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }

        WM_LBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let mut rc = RECT::default();
            let hit = unsafe { GetClientRect(hwnd, &mut rc).is_ok() }
                .then(|| {
                    let w = (rc.right - rc.left).max(1);
                    let h = (rc.bottom - rc.top).max(1);
                    with_app_state(|st| {
                        st.try_borrow().ok().and_then(|s| {
                            let layout = active_device_stage_layout(&s, w, h)?;
                            let axis = layout.hit_test_handle(x, y)?;
                            let dpi_scale = s.dpi.max(96) as f32 / 96.0;
                            Some(StageDragState {
                                axis,
                                start_x: x,
                                start_y: y,
                                start_w: layout.logical_w,
                                start_h: layout.logical_h,
                                render_scale: layout.render_scale,
                                dpi_scale,
                                last_w: layout.logical_w,
                                last_h: layout.logical_h,
                                last_cdp_at: std::time::Instant::now(),
                            })
                        })
                    })
                    .flatten()
                })
                .flatten();
            if let Some(drag) = hit {
                STAGE_DRAG_STATE.with(|c| *c.borrow_mut() = Some(drag));
                unsafe {
                    let _ = SetCapture(hwnd);
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                return LRESULT(0);
            }
            let split_hit = unsafe { GetClientRect(hwnd, &mut rc).is_ok() }
                .then(|| {
                    let w = (rc.right - rc.left).max(1);
                    let h = (rc.bottom - rc.top).max(1);
                    with_app_state(|st| {
                        st.try_borrow().ok().is_some_and(|s| {
                            active_device_stage_layout(&s, w, h).is_none()
                                && active_split_layout(&s, w, h).is_some_and(|sp| {
                                    let d = sp.divider_rect;
                                    x >= d.0 && x <= d.2 && y >= d.1 && y <= d.3
                                })
                        })
                    })
                    .unwrap_or(false)
                })
                .unwrap_or(false);
            if split_hit {
                SPLIT_DRAG_ACTIVE.with(|c| c.set(true));
                unsafe {
                    let _ = SetCapture(hwnd);
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                return LRESULT(0);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }

        WM_MOUSEMOVE => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            if SPLIT_DRAG_ACTIVE.with(|c| c.get()) {
                let mut rc = RECT::default();
                if unsafe { GetClientRect(hwnd, &mut rc).is_ok() } {
                    let w = (rc.right - rc.left).max(1) as f32;
                    let ratio = (x as f32 / w).clamp(0.20, 0.80);
                    with_app_state(|st| {
                        crate::app::update_split_ratio_live(st, ratio);
                    });
                }
                return LRESULT(0);
            }
            let update = STAGE_DRAG_STATE.with(|c| {
                let mut slot = c.borrow_mut();
                let d = slot.as_mut()?;
                let denom = (d.render_scale * d.dpi_scale as f64).max(0.1);
                let dx = (x - d.start_x) as f64 / denom;
                let dy = (y - d.start_y) as f64 / denom;
                let mut nw = d.last_w;
                let mut nh = d.last_h;
                if matches!(
                    d.axis,
                    crate::devtools::DragHandleAxis::Right | crate::devtools::DragHandleAxis::Corner
                ) {
                    nw = (d.start_w as f64 + dx * 2.0).round().clamp(200.0, 3000.0) as u32;
                }
                if matches!(
                    d.axis,
                    crate::devtools::DragHandleAxis::Bottom | crate::devtools::DragHandleAxis::Corner
                ) {
                    nh = (d.start_h as f64 + dy).round().clamp(200.0, 2400.0) as u32;
                }
                if nw == d.last_w && nh == d.last_h {
                    return None;
                }
                d.last_w = nw;
                d.last_h = nh;
                let send_cdp = d.last_cdp_at.elapsed() >= std::time::Duration::from_millis(40);
                if send_cdp {
                    d.last_cdp_at = std::time::Instant::now();
                }
                Some((nw, nh, send_cdp))
            });
            if let Some((nw, nh, send_cdp)) = update {
                with_app_state(|st| {
                    crate::app::update_active_viewport_dimensions_live(st, nw, nh, send_cdp);
                });
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                return LRESULT(0);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }

        WM_LBUTTONUP | WM_CAPTURECHANGED => {
            if SPLIT_DRAG_ACTIVE.with(|c| c.replace(false)) {
                if msg == WM_LBUTTONUP {
                    unsafe {
                        let _ = ReleaseCapture();
                    }
                }
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                return LRESULT(0);
            }
            let ended = STAGE_DRAG_STATE.with(|c| c.borrow_mut().take());
            if let Some(d) = ended {
                if msg == WM_LBUTTONUP {
                    unsafe {
                        let _ = ReleaseCapture();
                    }
                }
                with_app_state(|st| {
                    crate::app::update_active_viewport_dimensions_live(st, d.last_w, d.last_h, true);
                });
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                return LRESULT(0);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }

        WM_PAINT => {
            paint_window_stage(hwnd);
            LRESULT(0)
        }

        WM_SIZE => {
            with_app_state(|st| {
                hide_overlay_without_focus(st);
                layout_webviews(st);
                push_chrome_state(st);
                let sz = wparam.0 as u32;
                if (sz == SIZE_MAXIMIZED || sz == SIZE_RESTORED)
                    && unsafe { !IsIconic(hwnd).as_bool() }
                {
                    if let Ok(s) = st.try_borrow() {
                        if s.chrome_ui_loaded {
                            save_current_window_placement(hwnd, &s);
                        }
                    }
                }
            });
            LRESULT(0)
        }

        WM_EXITSIZEMOVE => {
            with_app_state(|st| {
                if let Ok(s) = st.try_borrow() {
                    if s.chrome_ui_loaded {
                        save_current_window_placement(hwnd, &s);
                    }
                }
            });
            LRESULT(0)
        }

        WM_COPYDATA => {
            if lparam.0 != 0 {
                let cds = unsafe { &*(lparam.0 as *const COPYDATASTRUCT) };
                if cds.dwData == EDGY_COPYDATA_OPEN_URL
                    && !cds.lpData.is_null()
                    && cds.cbData > 0
                    && cds.cbData <= 32_768
                {
                    let slice = unsafe {
                        std::slice::from_raw_parts(cds.lpData as *const u8, cds.cbData as usize)
                    };
                    let url = String::from_utf8_lossy(slice).into_owned();
                    if !url.is_empty() {
                        unsafe {
                            if IsIconic(hwnd).as_bool() {
                                let _ = ShowWindow(hwnd, SW_RESTORE);
                            }
                            let _ = SetForegroundWindow(hwnd);
                        }
                        enqueue_event(AppEvent::NewTab {
                            url,
                            activate: true,
                        });
                        return LRESULT(1);
                    }
                }
            }
            LRESULT(0)
        }

        WM_APP_EXIT_ALL => {
            with_app_state(|st| {
                st.borrow_mut().preserve_session_on_close = true;
                crate::app::save_session_now(st);
            });
            unsafe {
                let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
            LRESULT(0)
        }

        WM_CLOSE => {
            thread_local! {
                static CLOSING_WINDOW: Cell<bool> = const { Cell::new(false) };
            }
            if CLOSING_WINDOW.with(|c| c.get()) {
                return LRESULT(0);
            }
            CLOSING_WINDOW.with(|c| c.set(true));

            let teardown = with_app_state(|st| {
                let (is_private, save_enabled, preserve, window_id) = {
                    let s = st.borrow();
                    (
                        s.is_private,
                        s.save_session_enabled,
                        s.preserve_session_on_close,
                        s.window_id.clone(),
                    )
                };
                if is_private {
                    return None;
                }
                let wp_opt = if WINDOW_IS_FULLSCREEN.load(Ordering::Relaxed) {
                    st.borrow()
                        .pre_fullscreen_state
                        .as_ref()
                        .and_then(|f| f.saved_wp)
                } else {
                    capture_window_placement(hwnd)
                };
                if let Some(wp) = wp_opt {
                    st.borrow().storage.save_window_placement(&wp);
                }
                if save_enabled && !window_id.is_empty() {
                    if preserve || count_other_normal_edgey_windows(hwnd) == 0 {
                        crate::app::save_session_now(st);
                    } else {
                        st.borrow().storage.delete_session_window(&window_id);
                    }
                }
                let (chrome_wv, tab_ctrls) = {
                    let mut s = st.borrow_mut();
                    let cw = s.chrome_webview.clone();
                    let ctrls: Vec<_> = s
                        .tabs
                        .iter_mut()
                        .filter_map(|t| t.controller.take())
                        .collect();
                    (cw, ctrls)
                };
                Some((chrome_wv, tab_ctrls))
            })
            .flatten();

            if let Some((chrome_wv, tab_ctrls)) = teardown {
                if let Some(wv) = chrome_wv {
                    crate::webview::snapshot_session_cookies_sync(&wv, 250);
                }
                for ctrl in tab_ctrls {
                    unsafe {
                        let _ = ctrl.Close();
                    }
                }
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }

        WM_DPICHANGED => {
            let new_dpi = (wparam.0 & 0xFFFF) as u32;
            with_app_state(|st| {
                st.borrow_mut().dpi = new_dpi.max(96);
                layout_webviews(st);
            });
            LRESULT(0)
        }

        WM_TIMER => {
            if wparam.0 == MAINTENANCE_TIMER_ID {
                enqueue_event(AppEvent::MaintenanceTick);
            } else if wparam.0 == AUTO_REFRESH_TIMER_ID {
                enqueue_event(AppEvent::AutoRefreshTick);
            }
            LRESULT(0)
        }

        WM_APP_DISPATCH => {
            with_app_state(|st| {
                drain_events(st);
            });
            LRESULT(0)
        }

        WM_DESTROY => {
            sync_pdf_mouse_hook(false);
            unsafe {
                PostQuitMessage(0);
            }
            LRESULT(0)
        }

        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

struct StageDragState {
    axis: crate::devtools::DragHandleAxis,
    start_x: i32,
    start_y: i32,
    start_w: u32,
    start_h: u32,
    render_scale: f64,
    dpi_scale: f32,
    last_w: u32,
    last_h: u32,
    last_cdp_at: std::time::Instant,
}

thread_local! {
    static STAGE_DRAG_STATE: RefCell<Option<StageDragState>> = const { RefCell::new(None) };
    static SPLIT_DRAG_ACTIVE: Cell<bool> = const { Cell::new(false) };
}

const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF((r as u32) | ((g as u32) << 8) | ((b as u32) << 16))
}

fn paint_window_stage(hwnd: HWND) {
    unsafe {
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut ps);
        if hdc.is_invalid() {
            return;
        }
        let mut rc = RECT::default();
        if GetClientRect(hwnd, &mut rc).is_err() {
            let _ = EndPaint(hwnd, &ps);
            return;
        }
        let width = (rc.right - rc.left).max(1);
        let height = (rc.bottom - rc.top).max(1);

        let stage_info = with_app_state(|st| {
            st.try_borrow().ok().map(|s| {
                let scale = s.dpi.max(96) as f32 / 96.0;
                let dev = active_device_stage_layout(&s, width, height);
                let split = if dev.is_none() {
                    active_split_layout(&s, width, height)
                } else {
                    None
                };
                (scale, dev, split)
            })
        })
        .flatten();
        let active_drag = STAGE_DRAG_STATE.with(|c| {
            c.borrow()
                .as_ref()
                .map(|d| (d.axis, d.last_w, d.last_h))
        });

        let mem_dc = CreateCompatibleDC(Some(hdc));
        let mem_bmp = CreateCompatibleBitmap(hdc, width, height);
        let old_bmp = SelectObject(mem_dc, mem_bmp.into());

        if let Some((scale, Some(layout), _)) = stage_info {
            let stage_top = layout.stage_px.1;
            if stage_top > 0 {
                let top_br = CreateSolidBrush(rgb(16, 18, 23));
                let top_rc = RECT {
                    left: 0,
                    top: 0,
                    right: width,
                    bottom: stage_top,
                };
                FillRect(mem_dc, &top_rc, top_br);
                let _ = DeleteObject(top_br.into());
            }

            // Solid flat matte backdrop (#111318)
            let bg_br = CreateSolidBrush(rgb(17, 19, 24));
            let stage_rc = RECT {
                left: 0,
                top: stage_top,
                right: width,
                bottom: height,
            };
            FillRect(mem_dc, &stage_rc, bg_br);
            let _ = DeleteObject(bg_br.into());

            let (bl, bt, br, bb) = layout.bezel_px;
            let (vl, vt, vr, vb) = layout.viewport_px;
            let null_br = GetStockObject(NULL_BRUSH);

            if layout.show_frame && layout.frame_kind != crate::devtools::DeviceFrameKind::None {
                // Neutral dark device bezel (no colored glow)
                let frame_br = CreateSolidBrush(rgb(30, 34, 42));
                let rim_pen = CreatePen(PS_SOLID, 1, rgb(56, 63, 77));
                let ob = SelectObject(mem_dc, frame_br.into());
                let op = SelectObject(mem_dc, rim_pen.into());
                let diam = layout.bezel_radius_px * 2;
                let _ = RoundRect(mem_dc, bl, bt, br, bb, diam, diam);
                SelectObject(mem_dc, op);
                SelectObject(mem_dc, ob);
                let _ = DeleteObject(rim_pen.into());
                let _ = DeleteObject(frame_br.into());

                let cutout_pen = CreatePen(PS_SOLID, 1, rgb(12, 14, 18));
                let ob2 = SelectObject(mem_dc, null_br);
                let op2 = SelectObject(mem_dc, cutout_pen.into());
                let _ = Rectangle(mem_dc, vl - 1, vt - 1, vr + 1, vb + 1);
                SelectObject(mem_dc, op2);
                SelectObject(mem_dc, ob2);
                let _ = DeleteObject(cutout_pen.into());

                match layout.frame_kind {
                    crate::devtools::DeviceFrameKind::PhoneIPhone => {
                        let hw_br = CreateSolidBrush(rgb(12, 14, 18));
                        let ob3 = SelectObject(mem_dc, hw_br.into());
                        let op3 = SelectObject(mem_dc, GetStockObject(NULL_BRUSH));
                        if !layout.rotated {
                            let iw = (66.0 * scale).round() as i32;
                            let ih = (12.0 * scale).round() as i32;
                            let ix = (bl + br - iw) / 2;
                            let iy = bt + (vt - bt - ih) / 2;
                            let _ = RoundRect(mem_dc, ix, iy, ix + iw, iy + ih, ih, ih);

                            let bw = (84.0 * scale).round() as i32;
                            let bh = (3.0 * scale).round().max(2.0) as i32;
                            let bx = (bl + br - bw) / 2;
                            let by = vb + (bb - vb - bh) / 2;
                            let ind_br = CreateSolidBrush(rgb(78, 86, 102));
                            let oi = SelectObject(mem_dc, ind_br.into());
                            let _ = RoundRect(mem_dc, bx, by, bx + bw, by + bh, bh, bh);
                            SelectObject(mem_dc, oi);
                            let _ = DeleteObject(ind_br.into());
                        } else {
                            let iw = (12.0 * scale).round() as i32;
                            let ih = (64.0 * scale).round() as i32;
                            let ix = bl + (vl - bl - iw) / 2;
                            let iy = (bt + bb - ih) / 2;
                            let _ = RoundRect(mem_dc, ix, iy, ix + iw, iy + ih, iw, iw);
                        }
                        SelectObject(mem_dc, op3);
                        SelectObject(mem_dc, ob3);
                        let _ = DeleteObject(hw_br.into());
                    }
                    crate::devtools::DeviceFrameKind::PhonePixel
                    | crate::devtools::DeviceFrameKind::Tablet => {
                        let cam_br = CreateSolidBrush(rgb(48, 56, 70));
                        let oc = SelectObject(mem_dc, cam_br.into());
                        let r = (3.5 * scale).round().max(2.0) as i32;
                        let (cx, cy) = if !layout.rotated {
                            ((bl + br) / 2, bt + (vt - bt) / 2)
                        } else {
                            (bl + (vl - bl) / 2, (bt + bb) / 2)
                        };
                        let _ = Ellipse(mem_dc, cx - r, cy - r, cx + r, cy + r);
                        SelectObject(mem_dc, oc);
                        let _ = DeleteObject(cam_br.into());
                    }
                    crate::devtools::DeviceFrameKind::Monitor => {
                        let neck_w = (44.0 * scale).round() as i32;
                        let neck_h = (16.0 * scale).round() as i32;
                        let base_w = (164.0 * scale).round() as i32;
                        let base_h = (6.0 * scale).round().max(4.0) as i32;
                        let stand_br = CreateSolidBrush(rgb(38, 43, 53));
                        let stand_pen = CreatePen(PS_SOLID, 1, rgb(56, 63, 77));
                        let osb = SelectObject(mem_dc, stand_br.into());
                        let osp = SelectObject(mem_dc, stand_pen.into());
                        let nx = (bl + br - neck_w) / 2;
                        let _ = Rectangle(mem_dc, nx, bb, nx + neck_w, bb + neck_h);
                        let bx = (bl + br - base_w) / 2;
                        let by = bb + neck_h - 1;
                        let _ = RoundRect(mem_dc, bx, by, bx + base_w, by + base_h, base_h, base_h);
                        SelectObject(mem_dc, osp);
                        SelectObject(mem_dc, osb);
                        let _ = DeleteObject(stand_pen.into());
                        let _ = DeleteObject(stand_br.into());
                    }
                    crate::devtools::DeviceFrameKind::None => {}
                }
            } else {
                // Crisp 1px viewport border (#2d3340)
                let border_pen = CreatePen(PS_SOLID, 1, rgb(45, 51, 64));
                let ob = SelectObject(mem_dc, null_br);
                let op = SelectObject(mem_dc, border_pen.into());
                let _ = Rectangle(mem_dc, bl, bt, br, bb);
                SelectObject(mem_dc, op);
                SelectObject(mem_dc, ob);
                let _ = DeleteObject(border_pen.into());
            }

            if layout.show_handles {
                // Chrome-style 12px drag handles (right, bottom, corner) — Responsive mode only
                let draw_handle = |h_rc: (i32, i32, i32, i32), axis: crate::devtools::DragHandleAxis| {
                    let is_dragging = active_drag.is_some_and(|d| d.0 == axis);
                    let h_br = CreateSolidBrush(if is_dragging {
                        rgb(34, 40, 54)
                    } else {
                        rgb(23, 26, 34)
                    });
                    let h_pen = CreatePen(PS_SOLID, 1, rgb(37, 43, 55));
                    let ob = SelectObject(mem_dc, h_br.into());
                    let op = SelectObject(mem_dc, h_pen.into());
                    let _ = Rectangle(mem_dc, h_rc.0, h_rc.1, h_rc.2, h_rc.3);
                    SelectObject(mem_dc, op);
                    SelectObject(mem_dc, ob);
                    let _ = DeleteObject(h_pen.into());
                    let _ = DeleteObject(h_br.into());

                    let grip_br = CreateSolidBrush(rgb(78, 88, 110));
                    let cx = (h_rc.0 + h_rc.2) / 2;
                    let cy = (h_rc.1 + h_rc.3) / 2;
                    match axis {
                        crate::devtools::DragHandleAxis::Right => {
                            let gh = (28.0 * scale).round().max(16.0) as i32;
                            let gw = (2.0 * scale).round().max(2.0) as i32;
                            let g_rc = RECT {
                                left: cx - gw / 2,
                                top: cy - gh / 2,
                                right: cx - gw / 2 + gw,
                                bottom: cy + gh / 2,
                            };
                            FillRect(mem_dc, &g_rc, grip_br);
                        }
                        crate::devtools::DragHandleAxis::Bottom => {
                            let gw = (28.0 * scale).round().max(16.0) as i32;
                            let gh = (2.0 * scale).round().max(2.0) as i32;
                            let g_rc = RECT {
                                left: cx - gw / 2,
                                top: cy - gh / 2,
                                right: cx + gw / 2,
                                bottom: cy - gh / 2 + gh,
                            };
                            FillRect(mem_dc, &g_rc, grip_br);
                        }
                        crate::devtools::DragHandleAxis::Corner => {
                            let grip_pen = CreatePen(PS_SOLID, (1.5 * scale).round().max(1.0) as i32, rgb(96, 108, 133));
                            let ogp = SelectObject(mem_dc, grip_pen.into());
                            let pad = (3.0 * scale).round().max(2.0) as i32;
                            let _ = MoveToEx(mem_dc, h_rc.2 - pad, h_rc.1 + pad, None);
                            let _ = LineTo(mem_dc, h_rc.2 - pad, h_rc.3 - pad);
                            let _ = LineTo(mem_dc, h_rc.0 + pad, h_rc.3 - pad);
                            SelectObject(mem_dc, ogp);
                            let _ = DeleteObject(grip_pen.into());
                        }
                    }
                    let _ = DeleteObject(grip_br.into());
                };
                draw_handle(layout.handle_r_px, crate::devtools::DragHandleAxis::Right);
                draw_handle(layout.handle_b_px, crate::devtools::DragHandleAxis::Bottom);
                draw_handle(layout.handle_c_px, crate::devtools::DragHandleAxis::Corner);
            }

            // Live W × H badge shown only while dragging a handle
            if let Some((_, dw, dh)) = active_drag {
                let badge_text = format!("{dw} × {dh}");
                let pill_h = (24.0 * scale).round() as i32;
                let pill_w = ((badge_text.len() as f32 * 7.8 + 22.0) * scale).round() as i32;
                let pill_x = ((width - pill_w) / 2).max(12);
                let pill_y = stage_top + (6.0 * scale).round() as i32;

                let pill_br = CreateSolidBrush(rgb(20, 24, 32));
                let pill_pen = CreatePen(PS_SOLID, 1, rgb(60, 70, 90));
                let opb = SelectObject(mem_dc, pill_br.into());
                let opp = SelectObject(mem_dc, pill_pen.into());
                let _ = RoundRect(
                    mem_dc,
                    pill_x,
                    pill_y,
                    pill_x + pill_w,
                    pill_y + pill_h,
                    (6.0 * scale).round() as i32,
                    (6.0 * scale).round() as i32,
                );
                SelectObject(mem_dc, opp);
                SelectObject(mem_dc, opb);
                let _ = DeleteObject(pill_pen.into());
                let _ = DeleteObject(pill_br.into());

                let font = CreateFontW(
                    -(11.5 * scale).round() as i32,
                    0,
                    0,
                    0,
                    FW_SEMIBOLD.0 as i32,
                    0,
                    0,
                    0,
                    DEFAULT_CHARSET,
                    OUT_DEFAULT_PRECIS,
                    CLIP_DEFAULT_PRECIS,
                    CLEARTYPE_QUALITY,
                    (DEFAULT_PITCH.0 | FF_DONTCARE.0) as u32,
                    w!("Segoe UI"),
                );
                let old_font = SelectObject(mem_dc, font.into());
                let _ = SetBkMode(mem_dc, TRANSPARENT);
                let _ = SetTextColor(mem_dc, rgb(241, 245, 249));
                let mut text_rc = RECT {
                    left: pill_x,
                    top: pill_y,
                    right: pill_x + pill_w,
                    bottom: pill_y + pill_h,
                };
                let mut wide: Vec<u16> = badge_text.encode_utf16().collect();
                let _ = DrawTextW(
                    mem_dc,
                    &mut wide,
                    &mut text_rc,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                );
                SelectObject(mem_dc, old_font);
                let _ = DeleteObject(font.into());
            }
        } else if let Some((scale, None, Some(split))) = stage_info {
            let bg_br = CreateSolidBrush(CARBON_MATTE_BG);
            FillRect(mem_dc, &rc, bg_br);
            let _ = DeleteObject(bg_br.into());

            // 2px active-pane top indicator strip
            let accent_h = (2.0 * scale).round().max(2.0) as i32;
            let active_br = CreateSolidBrush(rgb(96, 165, 250));
            let inactive_br = CreateSolidBrush(rgb(22, 25, 32));
            let left_strip = RECT {
                left: 0,
                top: split.stage_top,
                right: split.divider_rect.0,
                bottom: split.stage_top + accent_h,
            };
            let right_strip = RECT {
                left: split.divider_rect.2,
                top: split.stage_top,
                right: split.client_w,
                bottom: split.stage_top + accent_h,
            };
            FillRect(
                mem_dc,
                &left_strip,
                if split.active_is_left { active_br } else { inactive_br },
            );
            FillRect(
                mem_dc,
                &right_strip,
                if split.active_is_left { inactive_br } else { active_br },
            );
            let _ = DeleteObject(active_br.into());
            let _ = DeleteObject(inactive_br.into());

            // Divider bar & centered grip
            let is_dragging = SPLIT_DRAG_ACTIVE.with(|c| c.get());
            let div_br = CreateSolidBrush(if is_dragging {
                rgb(36, 42, 56)
            } else {
                rgb(22, 25, 32)
            });
            let div_rc = RECT {
                left: split.divider_rect.0,
                top: split.divider_rect.1,
                right: split.divider_rect.2,
                bottom: split.divider_rect.3,
            };
            FillRect(mem_dc, &div_rc, div_br);
            let _ = DeleteObject(div_br.into());

            let edge_pen = CreatePen(PS_SOLID, 1, rgb(38, 43, 54));
            let op = SelectObject(mem_dc, edge_pen.into());
            let _ = MoveToEx(mem_dc, div_rc.left, div_rc.top, None);
            let _ = LineTo(mem_dc, div_rc.left, div_rc.bottom);
            let _ = MoveToEx(mem_dc, div_rc.right - 1, div_rc.top, None);
            let _ = LineTo(mem_dc, div_rc.right - 1, div_rc.bottom);
            SelectObject(mem_dc, op);
            let _ = DeleteObject(edge_pen.into());

            let cx = (div_rc.left + div_rc.right) / 2;
            let cy = (div_rc.top + div_rc.bottom) / 2;
            let gw = (2.0 * scale).round().max(2.0) as i32;
            let gh = (36.0 * scale).round().max(24.0) as i32;
            let grip_br = CreateSolidBrush(rgb(78, 88, 110));
            let grip_rc = RECT {
                left: cx - gw / 2,
                top: cy - gh / 2,
                right: cx - gw / 2 + gw,
                bottom: cy + gh / 2,
            };
            FillRect(mem_dc, &grip_rc, grip_br);
            let _ = DeleteObject(grip_br.into());
        } else {
            let bg_br = CreateSolidBrush(CARBON_MATTE_BG);
            FillRect(mem_dc, &rc, bg_br);
            let _ = DeleteObject(bg_br.into());
        }

        let _ = BitBlt(hdc, 0, 0, width, height, Some(mem_dc), 0, 0, SRCCOPY);
        SelectObject(mem_dc, old_bmp);
        let _ = DeleteObject(mem_bmp.into());
        let _ = DeleteDC(mem_dc);
        let _ = EndPaint(hwnd, &ps);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamps_offscreen_disconnected_monitor_rect() {
        let work = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };
        let saved = WindowPlacement {
            x: 3000,
            y: -500,
            width: 1280,
            height: 820,
            maximized: false,
        };
        let out = clamp_window_rect(saved, work);
        assert_eq!(out.x, 640);
        assert_eq!(out.y, 0);
        assert_eq!(out.width, 1280);
        assert_eq!(out.height, 820);
        assert!(!out.maximized);
    }

    #[test]
    fn enforces_min_and_max_size_and_preserves_maximized() {
        let work = RECT {
            left: 100,
            top: 50,
            right: 1380,
            bottom: 770,
        };
        let tiny = WindowPlacement {
            x: 200,
            y: 100,
            width: 200,
            height: 150,
            maximized: true,
        };
        let clamped_tiny = clamp_window_rect(tiny, work);
        assert_eq!(clamped_tiny.width, 640);
        assert_eq!(clamped_tiny.height, 480);
        assert!(clamped_tiny.maximized);

        let huge = WindowPlacement {
            x: 0,
            y: 0,
            width: 5000,
            height: 3000,
            maximized: true,
        };
        let clamped_huge = clamp_window_rect(huge, work);
        assert_eq!(clamped_huge.x, 100);
        assert_eq!(clamped_huge.y, 50);
        assert_eq!(clamped_huge.width, 1280);
        assert_eq!(clamped_huge.height, 720);
        assert!(clamped_huge.maximized);
    }
}
