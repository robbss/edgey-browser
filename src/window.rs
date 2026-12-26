use crate::adblock::AdblockService;
use crate::app::{
    active_device_stage_layout, active_split_layout, all_window_hwnds, close_spare_webview,
    drain_events, effective_chrome_height_dip, enqueue_event, enqueue_event_for, enter_window_scope,
    focus_active_webview, get_shared_env, hide_overlay_without_focus, is_active_tab_pdf,
    layout_webviews, maybe_prewarm_spare, note_active_window, push_chrome_state,
    register_window_state, start_webview_init, unregister_window_state, with_app_state,
    with_window_state, ActiveMenuKind, AppEvent, AppState, GestureContextPayload, OverlayMode,
    WM_APP_DISPATCH,
};
use crate::chrome_ui::{handle_chrome_click, paint_window_d2d, remove_main_target, ChromeFocusedInput, ChromeHitAction, TabDragState};
use crate::config::{default_config_path, Config};
use crate::gestures::{default_config_dir, default_gestures_path, GestureConfig};
use crate::macros::{default_macros_path, MacroConfig};
use crate::overlay::{create_ext_popup_window, create_overlay_window};
use crate::storage::{Storage, WindowPlacement};
use crate::vault::VaultService;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::Mutex;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmExtendFrameIntoClientArea, DwmSetWindowAttribute, DWMWA_CAPTION_COLOR,
    DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND, DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, ClientToScreen, CreateSolidBrush, EndPaint, GetMonitorInfoW, InvalidateRect,
    MonitorFromRect, MonitorFromWindow, ScreenToClient, UpdateWindow, MONITORINFO,
    MONITOR_DEFAULTTONEAREST, PAINTSTRUCT,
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
    GetAsyncKeyState, GetCapture, GetKeyState, ReleaseCapture, SetCapture, SetFocus, TrackMouseEvent,
    TME_LEAVE, TRACKMOUSEEVENT, VK_BACK, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE,
    VK_HOME, VK_LEFT, VK_MENU, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_TAB, VK_UP, VK_V,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow,
    DispatchMessageW, EnumWindows, GetClassNameW, GetClientRect, GetCursorPos, GetForegroundWindow,
    GetMessageW,
    GetWindowLongW, GetWindowPlacement, GetWindowRect, GetWindowThreadProcessId, IsIconic,
    IsZoomed, KillTimer, LoadCursorW, LoadIconW, PostMessageW, PostQuitMessage, RegisterClassW,
    SendMessageW, SetCursor, SetForegroundWindow, SetTimer, SetWindowLongW, SetWindowPlacement,
    SetWindowPos, SetWindowsHookExW, ShowWindow, TranslateMessage, UnhookWindowsHookEx,
    CS_DBLCLKS, CW_USEDEFAULT, GWL_STYLE, HHOOK, HTCLIENT, HTTOP, HTTOPLEFT, HTTOPRIGHT, HWND_TOP,
    IDC_ARROW, IDC_HAND, IDC_IBEAM, IDC_SIZENS, IDC_SIZENWSE, IDC_SIZEWE, MINMAXINFO, MSG,
    MSLLHOOKSTRUCT, NCCALCSIZE_PARAMS, SIZE_MAXIMIZED, SIZE_RESTORED, SM_CXFRAME,
    SM_CXPADDEDBORDER, SM_CYFRAME, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER,
    SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SW_RESTORE, SW_SHOW, SW_SHOWMAXIMIZED, SW_SHOWNORMAL,
    WH_MOUSE_LL, WINDOWPLACEMENT, WM_ACTIVATE, WM_APP, WM_CAPTURECHANGED, WM_CHAR, WM_CLOSE,
    WM_COPYDATA, WM_DESTROY, WM_DISPLAYCHANGE, WM_DPICHANGED, WM_ERASEBKGND, WM_EXITSIZEMOVE,
    WM_GETMINMAXINFO,
    WM_KEYDOWN, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MOUSEMOVE,
    WM_MOUSEWHEEL, WM_MOVE, WM_NCACTIVATE, WM_NCCALCSIZE, WM_NCHITTEST, WM_PAINT, WM_RBUTTONDOWN,
    WM_RBUTTONUP, WM_SETCURSOR, WM_SETFOCUS, WM_SIZE, WM_SYSKEYDOWN, WM_TIMER, WNDCLASSW,
    WS_CLIPCHILDREN, WS_MAXIMIZE, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
};
use windows_core::{w, BOOL, HSTRING, PCWSTR};

const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_APP_CHROME_VSYNC: u32 = WM_APP + 22;

const RESIZE_BORDER_PX: i32 = 6;
const MAINTENANCE_TIMER_ID: usize = 1;
const MAINTENANCE_INTERVAL_MS: u32 = 30_000;
const AUTO_REFRESH_TIMER_ID: usize = 2;
const AUTO_REFRESH_INTERVAL_MS: u32 = 2_000;
const CHROME_CARET_TIMER_ID: usize = 103;
const CHROME_TICK_TIMER_ID: usize = 104;
const SESSION_SAVE_TIMER_ID: usize = 105;
const SPARE_PREWARM_TIMER_ID: usize = 106;

pub fn schedule_debounced_session_save(hwnd: HWND) {
    unsafe {
        let _ = SetTimer(Some(hwnd), SESSION_SAVE_TIMER_ID, 500, None);
    }
}

pub fn schedule_spare_prewarm(hwnd: HWND) {
    unsafe {
        let _ = SetTimer(Some(hwnd), SPARE_PREWARM_TIMER_ID, 600, None);
    }
}
const PDF_GESTURE_DEADZONE: f64 = 18.0;
// Win32 COLORREF is 0x00BBGGRR -> Content Carbon Matte #0c0e13 = 0x00130E0C
const CARBON_MATTE_BG: COLORREF = COLORREF(0x0013_0E0C);
// Tab strip #101217 in Win32 COLORREF 0x00BBGGRR order
const TAB_STRIP_BG: COLORREF = COLORREF(0x0017_1210);

/// Lets go of the mouse. While `hwnd` holds it, the web page gets no mouse input at all, so it seems
/// frozen until something else lets go, such as a click on a tab.
fn release_mouse(hwnd: HWND) {
    unsafe {
        if GetCapture() == hwnd {
            let _ = ReleaseCapture();
        }
    }
}

pub fn start_chrome_vsync(hwnd: HWND) {
    CHROME_VSYNC_MAP.with(|m| {
        m.borrow_mut()
            .entry(hwnd.0 as isize)
            .or_default()
            .start(hwnd, WM_APP_CHROME_VSYNC);
    });
}

fn stop_chrome_vsync(hwnd: HWND) {
    CHROME_VSYNC_MAP.with(|m| {
        if let Some(t) = m.borrow().get(&(hwnd.0 as isize)) {
            t.stop();
        }
    });
}

fn ack_chrome_vsync(hwnd: HWND) {
    CHROME_VSYNC_MAP.with(|m| {
        if let Some(t) = m.borrow().get(&(hwnd.0 as isize)) {
            t.ack_frame();
        }
    });
}

fn remove_chrome_vsync(hwnd: HWND) {
    CHROME_VSYNC_MAP.with(|m| {
        if let Some(t) = m.borrow_mut().remove(&(hwnd.0 as isize)) {
            t.stop();
        }
    });
}

// Lightweight state for the native Win32 PDF gesture fallback hook.
static PDF_DRAG_ACTIVE: AtomicBool = AtomicBool::new(false);
static PDF_DRAG_MOVED: AtomicBool = AtomicBool::new(false);
static PDF_LAST_X: AtomicI32 = AtomicI32::new(0);
static PDF_LAST_Y: AtomicI32 = AtomicI32::new(0);
static PDF_STROKE: Mutex<String> = Mutex::new(String::new());
static PDF_MOUSE_HOOK: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
static OUR_HWNDS: std::sync::LazyLock<Mutex<HashSet<isize>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashSet::new()));
static FULLSCREEN_HWNDS: std::sync::LazyLock<Mutex<HashSet<isize>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashSet::new()));

fn is_window_fullscreen(hwnd: HWND) -> bool {
    FULLSCREEN_HWNDS
        .lock()
        .map(|s| s.contains(&(hwnd.0 as isize)))
        .unwrap_or(false)
}

fn set_window_fullscreen(hwnd: HWND, fs: bool) {
    if let Ok(mut s) = FULLSCREEN_HWNDS.lock() {
        if fs {
            s.insert(hwnd.0 as isize);
        } else {
            s.remove(&(hwnd.0 as isize));
        }
    }
}

struct SharedBrowserContext {
    storage: Rc<Storage>,
    adblock: Rc<AdblockService>,
    config_path: PathBuf,
    macros_path: PathBuf,
    filters_dir: PathBuf,
}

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
    if is_window_fullscreen(hwnd) {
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
    set_window_fullscreen(hwnd, true);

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
    if !is_window_fullscreen(hwnd) {
        return;
    }
    set_window_fullscreen(hwnd, false);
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
pub const EDGY_COPYDATA_NEW_WINDOW: usize = 0x4544_475A;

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
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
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
    }))
    .unwrap_or(BOOL(1))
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

/// Puts the window in front of other programs. Windows refuses that to a program the user did not
/// touch last, such as one that a file was just dropped on, unless it shares input with the one in front.
pub fn bring_to_front(hwnd: HWND) {
    use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    unsafe {
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        let front = GetForegroundWindow();
        if front == hwnd || (SetForegroundWindow(hwnd).as_bool() && GetForegroundWindow() == hwnd) {
            return;
        }
        let theirs = GetWindowThreadProcessId(front, None);
        let ours = GetCurrentThreadId();
        if theirs != 0 && theirs != ours && AttachThreadInput(ours, theirs, true).as_bool() {
            let _ = SetForegroundWindow(hwnd);
            let _ = AttachThreadInput(ours, theirs, false);
        }
    }
}

/// Flashes the taskbar button until the user comes to the window. Does nothing if they are there.
pub fn flash_until_seen(hwnd: HWND) {
    use windows::Win32::UI::WindowsAndMessaging::{FlashWindowEx, FLASHWINFO, FLASHW_TIMERNOFG, FLASHW_TRAY};
    if unsafe { GetForegroundWindow() } == hwnd {
        return;
    }
    let info = FLASHWINFO {
        cbSize: std::mem::size_of::<FLASHWINFO>() as u32,
        hwnd,
        dwFlags: FLASHW_TRAY | FLASHW_TIMERNOFG,
        uCount: 5,
        dwTimeout: 0,
    };
    let _ = unsafe { FlashWindowEx(&info) };
}

pub fn has_running_normal_edgey_window() -> bool {
    !enumerate_edgey_windows(false).is_empty()
}

pub fn has_other_process_edgey_window() -> bool {
    let self_pid = std::process::id();
    enumerate_edgey_windows(true).into_iter().any(|hwnd| {
        let mut pid: u32 = 0;
        unsafe {
            let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid));
        }
        pid != 0 && pid != self_pid
    })
}

fn is_same_exe_hwnd(hwnd: HWND) -> bool {
    let Ok(cur_exe) = std::env::current_exe() else {
        return false;
    };
    let cur_norm = cur_exe.to_string_lossy().to_ascii_lowercase();
    let mut pid: u32 = 0;
    unsafe {
        let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return false;
        }
        if pid == std::process::id() {
            return true;
        }
        let Ok(handle) = windows::Win32::System::Threading::OpenProcess(
            windows::Win32::System::Threading::PROCESS_QUERY_LIMITED_INFORMATION,
            false,
            pid,
        ) else {
            return false;
        };
        let mut buf = [0u16; 1024];
        let mut size = buf.len() as u32;
        let ok = windows::Win32::System::Threading::QueryFullProcessImageNameW(
            handle,
            windows::Win32::System::Threading::PROCESS_NAME_WIN32,
            windows_core::PWSTR(buf.as_mut_ptr()),
            &mut size,
        )
        .is_ok();
        let _ = windows::Win32::Foundation::CloseHandle(handle);
        if !ok || size == 0 {
            return false;
        }
        let other = String::from_utf16_lossy(&buf[..size as usize]).to_ascii_lowercase();
        other == cur_norm
    }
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
    let mut targets: Vec<isize> = enumerate_edgey_windows(true)
        .into_iter()
        .map(|h| h.0 as isize)
        .collect();
    for h in all_window_hwnds() {
        let raw = h.0 as isize;
        if !targets.contains(&raw) {
            targets.push(raw);
        }
    }
    unsafe {
        for raw in targets {
            if raw != self_hwnd.0 as isize {
                let _ = PostMessageW(Some(HWND(raw as *mut _)), WM_APP_EXIT_ALL, WPARAM(0), LPARAM(0));
            }
        }
        let _ = PostMessageW(Some(self_hwnd), WM_APP_EXIT_ALL, WPARAM(0), LPARAM(0));
    }
}

pub fn try_forward_url_to_running_window(url: &str) -> bool {
    let Some(target) = enumerate_edgey_windows(false)
        .into_iter()
        .find(|h| is_same_exe_hwnd(*h))
    else {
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

pub fn try_forward_new_window_to_running_window() -> bool {
    let Some(target) = enumerate_edgey_windows(false)
        .into_iter()
        .find(|h| is_same_exe_hwnd(*h))
    else {
        return false;
    };
    unsafe {
        let mut pid: u32 = 0;
        let _ = GetWindowThreadProcessId(target, Some(&mut pid));
        if pid != 0 {
            let _ = AllowSetForegroundWindow(pid);
        }
        let cds = COPYDATASTRUCT {
            dwData: EDGY_COPYDATA_NEW_WINDOW,
            cbData: 0,
            lpData: std::ptr::null_mut(),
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

fn resolve_launch_params(
    storage: &Storage,
    workspaces: &[crate::storage::WorkspaceEntry],
    default_ws_id: i64,
    launch: &WindowLaunchConfig,
    other_normal_running: bool,
) -> (String, bool, bool, i64, Option<WindowPlacement>, Vec<String>) {
    let mut extra_restore_ids = Vec::new();
    if launch.is_private {
        let placement = storage.load_window_placement().map(|mut wp| {
            if !wp.maximized {
                wp.x += 28;
                wp.y += 28;
            }
            clamp_placement_to_nearest_monitor(wp)
        });
        return (String::new(), false, false, default_ws_id, placement, extra_restore_ids);
    }
    if let Some(ref rid) = launch.restore_window_id {
        let found = storage
            .list_session_windows()
            .into_iter()
            .find(|w| w.window_id == *rid);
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
        return (rid.clone(), true, true, ws_id, placement, extra_restore_ids);
    }
    if !other_normal_running && !launch.force_new_window {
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
            return (
                first.window_id.clone(),
                true,
                true,
                valid_ws,
                Some(clamp_placement_to_nearest_monitor(first.placement)),
                extra_restore_ids,
            );
        }
        return (
            generate_window_id(),
            true,
            false,
            default_ws_id,
            storage
                .load_window_placement()
                .map(clamp_placement_to_nearest_monitor),
            extra_restore_ids,
        );
    }
    let placement = storage.load_window_placement().map(|mut wp| {
        if let Some((px, py)) = launch.initial_pos {
            wp.x = px;
            wp.y = py;
            wp.maximized = false;
        } else if other_normal_running && !wp.maximized {
            wp.x += 28;
            wp.y += 28;
        }
        clamp_placement_to_nearest_monitor(wp)
    });
    (generate_window_id(), true, false, default_ws_id, placement, extra_restore_ids)
}

pub fn open_in_process_window(launch: WindowLaunchConfig) -> windows_core::Result<HWND> {
    let (storage, adblock, config_path, macros_path, filters_dir) = SHARED_CTX.with(|c| {
        let g = c.borrow();
        let ctx = g.as_ref().expect("SharedBrowserContext not initialized");
        (
            ctx.storage.clone(),
            ctx.adblock.clone(),
            ctx.config_path.clone(),
            ctx.macros_path.clone(),
            ctx.filters_dir.clone(),
        )
    });
    let config = Config::load_or_create(&config_path);
    crate::downloads::apply(&config);
    let gestures = GestureConfig::load_or_create(&default_gestures_path());
    let macros = MacroConfig::load_or_create(&macros_path);
    let search_keywords = storage.list_search_keywords();
    let workspaces = storage.list_workspaces();
    let default_ws_id = storage
        .load_active_workspace_id()
        .filter(|id| workspaces.iter().any(|w| w.id == *id))
        .unwrap_or_else(|| workspaces.first().map(|w| w.id).unwrap_or(1));

    let other_normal_running = has_running_normal_edgey_window();
    let (window_id, save_session_enabled, restore_existing_session, active_workspace_id, saved_placement, _) =
        resolve_launch_params(&storage, &workspaces, default_ws_id, &launch, other_normal_running);

    let initial_tab_title = if restore_existing_session
        && save_session_enabled
        && !launch.is_private
        && !window_id.is_empty()
    {
        let saved = storage.load_window_tabs(&window_id);
        saved
            .iter()
            .find(|t| t.is_active)
            .or_else(|| saved.first())
            .map(|t| {
                let tr = t.title.trim();
                if tr.is_empty() {
                    crate::app::default_title_for_url(&t.url)
                } else {
                    tr.to_string()
                }
            })
            .unwrap_or_else(|| crate::app::default_title_for_url(&launch.initial_url))
    } else {
        crate::app::default_title_for_url(&launch.initial_url)
    };
    let initial_window_title =
        crate::app::format_window_title(&initial_tab_title, launch.is_private);

    let hwnd = create_main_window(launch.is_private, saved_placement, &initial_window_title)?;
    if let Ok(mut s) = OUR_HWNDS.lock() {
        s.insert(hwnd.0 as isize);
    }
    apply_dark_dwm_frame(hwnd);
    let overlay_hwnd = create_overlay_window(hwnd)?;
    let toast_hwnd = crate::toast::create_toast_window(hwnd)?;
    let ext_popup_hwnd = if launch.is_private {
        HWND(std::ptr::null_mut())
    } else {
        create_ext_popup_window(hwnd).unwrap_or(HWND(std::ptr::null_mut()))
    };
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);

    let data_dir = filters_dir
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| filters_dir.clone());
    let extensions_dir = data_dir.join("extensions");
    let extensions_meta_path = data_dir.join("extensions.json");
    let ext_registry = if launch.is_private {
        crate::extensions::ExtensionsRegistry::default()
    } else {
        let _ = std::fs::create_dir_all(&extensions_dir);
        let mut reg = crate::extensions::load_registry(&extensions_meta_path);
        let mut reg_changed = false;
        for ext in &mut reg.extensions {
            if matches!(ext.source, crate::extensions::ExtensionSource::Unpacked) {
                continue;
            }
            let dir = std::path::Path::new(&ext.path);
            if dir.starts_with(&extensions_dir) && dir.is_dir() {
                let patched = crate::extensions::apply_webview2_compat_patches(dir).unwrap_or(false);
                if patched || ext.popup_path.is_none() {
                    if let Ok(manifest) = crate::extensions::parse_extension_manifest(dir) {
                        if ext.popup_path != manifest.popup_path
                            || ext.has_background != manifest.has_background
                        {
                            ext.popup_path = manifest.popup_path;
                            ext.has_background = manifest.has_background;
                            reg_changed = true;
                        }
                    }
                }
            }
        }
        if reg_changed {
            crate::extensions::save_registry(&extensions_meta_path, &reg);
        }
        reg
    };

    let tab_groups = storage.list_tab_groups();
    let fx_rates = storage.load_fx_rates().map(|(m, _)| m).unwrap_or_default();
    let speed_dial_tiles = storage.list_speed_dial();
    let speed_dial_suggestions =
        crate::app::collect_speed_dial_suggestions_public(&storage, &speed_dial_tiles);
    let (speed_dial_closed, speed_dial_recent) =
        crate::app::collect_continue_items(&storage, launch.is_private);

    let state = Rc::new(RefCell::new(AppState {
        hwnd,
        dpi,
        is_private: launch.is_private,
        window_id,
        restore_existing_session,
        preserve_session_on_close: false,
        environment: None,
        chrome_ui: crate::chrome_ui::ChromeUiState::default(),
        speed_dial_ui: crate::speed_dial_ui::SpeedDialUiState::default(),
        speed_dial_tiles,
        speed_dial_suggestions,
        speed_dial_closed,
        speed_dial_recent,
        overlay_hwnd,
        overlay_ui: crate::overlay_ui::OverlayUiState::default(),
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
        site_info_anchor_left_dip: 0.0,
        site_info_page: Default::default(),
        site_info_permissions: None,
        read_later_open: None,
        site_info_cert_status: crate::cert::SiteCertStatus::NotApplicable,
        omnibox_rect_dip: None,
        tabs: Vec::new(),
        active_tab_id: 0,
        split_view: None,
        tab_mru: Vec::new(),
        tab_close_mode: crate::app::TabCloseMode::History,
        workspaces,
        active_workspace_id,
        tab_groups,
        fx_rates,
        downloads: Vec::new(),
        download_ops: std::collections::HashMap::new(),
        earlier_download_ops: Vec::new(),
        downloads_button_shown: false,
        download_outcome: None,
        downloads_menu_close_at: None,
        torrent_requested: false,
        panel_just_closed: None,
        toast_hwnd,
        toast_shown: false,
        torrents: Vec::new(),
        shares: Vec::new(),
        share_offer: None,
        recorded_torrent_history: std::collections::HashMap::new(),
        initial_url: launch.initial_url,
        open_initial_url_after_restore: launch.has_explicit_url,
        save_session_enabled,
        filters_dir,
        config,
        private_site_prefs: Default::default(),
        config_path,
        storage,
        update_status: crate::updater::default_status(),
        last_update_check: std::time::Instant::now(),
        last_filter_check: std::time::Instant::now(),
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
        agent_paused: crate::app::all_window_states()
            .iter()
            .any(|w| w.try_borrow().is_ok_and(|s| s.agent_paused)),
        agent_status_text: String::new(),
        agent_status_until: None,
        agent_last_tab: None,
        pending_agent_tab_waits: Vec::new(),
        pending_agent_nav_waits: Vec::new(),
        agent_page_waits: Vec::new(),
        agent_user_calls: Vec::new(),
        agent_open_calls: Vec::new(),
        agent_settling: Vec::new(),
        agent_next_id: 1,
        agent_workspaces: Default::default(),
        html_fullscreen_tab_id: None,
        browser_fullscreen: false,
        pre_fullscreen_state: None,
        last_blocked_chrome_push: std::time::Instant::now(),
        blocked_chrome_dirty: false,
        last_cookie_snapshot: std::time::Instant::now(),
        session_dirty: false,
        extensions_dir,
        extensions_meta_path,
        extensions: ext_registry.extensions,
        extensions_last_update_check: ext_registry.last_update_check_unix,
        last_ext_update_poll: std::time::Instant::now(),
        installing_cws_ids: HashSet::new(),
        synced_ext_profiles: HashMap::new(),
        ext_popup_hwnd,
        ext_popup_controller: None,
        ext_popup_webview: None,
        ext_popup_profile: None,
        ext_popup_ext_id: None,
        ext_popup_anchor_right_dip: -1.0,
        ext_popup_size_dip: (360.0, 420.0),
        ext_popup_visible: false,
        ext_popup_opened_at: std::time::Instant::now(),
        last_window_title: initial_window_title,
        palette_filter: crate::overlay_ui::PaletteFilter::All,
    }));

    register_window_state(hwnd, overlay_hwnd, state);

    // If WebView2 env is already live, initialize this window immediately in-process!
    if let Some(env) = get_shared_env() {
        enqueue_event_for(hwnd, AppEvent::EnvironmentReady(env));
    }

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
        let _ = InvalidateRect(Some(hwnd), None, true);
        let _ = UpdateWindow(hwnd);
        let _ = SetTimer(Some(hwnd), MAINTENANCE_TIMER_ID, MAINTENANCE_INTERVAL_MS, None);
        let _ = SetTimer(Some(hwnd), AUTO_REFRESH_TIMER_ID, AUTO_REFRESH_INTERVAL_MS, None);
        let _ = SetTimer(Some(hwnd), CHROME_TICK_TIMER_ID, 200, None);
    }

    Ok(hwnd)
}

pub fn run(launch: WindowLaunchConfig) -> windows_core::Result<()> {
    std::env::set_var("WEBVIEW2_DEFAULT_BACKGROUND_COLOR", "FF0C0E13");

    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let _ = windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID(w!("velopack.Edgey"));
    }

    let config_dir = default_config_dir();
    let _ = std::fs::create_dir_all(&config_dir);
    let config_path = default_config_path();
    let macros_path = default_macros_path();
    let filters_dir = config_dir.join("filters");
    let _ = std::fs::create_dir_all(&filters_dir);
    let initial_cfg = Config::load_or_create(&config_path);
    let adblock = AdblockService::new_async(
        Some(&filters_dir),
        &initial_cfg.adblock_paused_hosts,
        initial_cfg.adblock_block_cookie_banners,
    );
    let db_path = config_dir.join("edgey.db");
    let storage = Rc::new(Storage::open(&db_path).expect("failed to open Edgey SQLite database"));

    SHARED_CTX.with(|c| {
        *c.borrow_mut() = Some(SharedBrowserContext {
            storage: storage.clone(),
            adblock,
            config_path,
            macros_path,
            filters_dir,
        });
    });

    let workspaces = storage.list_workspaces();
    let default_ws_id = storage
        .load_active_workspace_id()
        .filter(|id| workspaces.iter().any(|w| w.id == *id))
        .unwrap_or_else(|| workspaces.first().map(|w| w.id).unwrap_or(1));
    let other_normal_running = has_running_normal_edgey_window();
    let (_, _, _, _, _, extra_restore_ids) =
        resolve_launch_params(&storage, &workspaces, default_ws_id, &launch, other_normal_running);

    let start_private = launch.is_private;
    let first_hwnd = open_in_process_window(launch)?;

    if !start_private {
        crate::torrent::resume_saved();
        crate::share::resume_saved();
    }

    // Start WebView2 environment creation early so Chromium boots in parallel
    // with restoring any secondary session windows.
    with_window_state(first_hwnd, |st| {
        start_webview_init(st);
    });

    for wid in extra_restore_ids {
        let _ = open_in_process_window(WindowLaunchConfig {
            initial_url: crate::omnibox::NEWTAB_URL.to_string(),
            has_explicit_url: false,
            is_private: false,
            force_new_window: false,
            restore_window_id: Some(wid),
            initial_pos: None,
        });
    }

    let mut msg = MSG::default();
    unsafe {
        loop {
            let ret = GetMessageW(&mut msg, None, 0, 0).0;
            if ret <= 0 {
                break;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        close_spare_webview();
        sync_pdf_mouse_hook(false);
        crate::sync::send_before_exit();
        CoUninitialize();
    }

    Ok(())
}

fn create_main_window(
    is_private: bool,
    placement: Option<WindowPlacement>,
    initial_title: &str,
) -> windows_core::Result<HWND> {
    static REGISTER_NORMAL: std::sync::Once = std::sync::Once::new();
    static REGISTER_PRIVATE: std::sync::Once = std::sync::Once::new();
    unsafe {
        let hinstance = GetModuleHandleW(None)?;
        let (class_name, reg_once) = if is_private {
            (w!("EdgeyPrivateWindowClass"), &REGISTER_PRIVATE)
        } else {
            (w!("EdgeyBrowserWindowClass"), &REGISTER_NORMAL)
        };
        let mut reg_err: Option<windows_core::Error> = None;
        reg_once.call_once(|| {
            let bg_brush = CreateSolidBrush(CARBON_MATTE_BG);
            let hicon =
                LoadIconW(Some(hinstance.into()), PCWSTR(std::ptr::dangling::<u16>()))
                    .unwrap_or_default();
            let hcursor = match LoadCursorW(None, IDC_ARROW) {
                Ok(c) => c,
                Err(e) => {
                    reg_err = Some(e);
                    return;
                }
            };
            let wc = WNDCLASSW {
                style: CS_DBLCLKS,
                lpfnWndProc: Some(wndproc),
                hInstance: hinstance.into(),
                lpszClassName: class_name,
                hCursor: hcursor,
                hIcon: hicon,
                hbrBackground: bg_brush,
                ..Default::default()
            };
            RegisterClassW(&wc);
        });
        if let Some(e) = reg_err {
            return Err(e);
        }

        let title_h = HSTRING::from(initial_title);

        let (x, y, w, h) = match placement {
            Some(p) => (p.x, p.y, p.width, p.height),
            None => (CW_USEDEFAULT, CW_USEDEFAULT, 1280, 820),
        };

        CreateWindowExW(
            Default::default(),
            class_name,
            &title_h,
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
    if s.is_private || is_window_fullscreen(hwnd) {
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

        let caption_color: u32 = TAB_STRIP_BG.0;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_CAPTION_COLOR,
            &caption_color as *const u32 as *const _,
            std::mem::size_of::<u32>() as u32,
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
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        pdf_mouse_hook_proc_inner(ncode, wparam, lparam)
    }))
    .unwrap_or_else(|_| {
        crate::webview::log_webview_error("Recovered from panic in pdf_mouse_hook_proc");
        unsafe { CallNextHookEx(None, ncode, wparam, lparam) }
    })
}

fn pdf_mouse_hook_proc_inner(ncode: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if ncode >= 0 {
        let m = wparam.0 as u32;
        if (m == WM_MOUSEMOVE && !PDF_DRAG_ACTIVE.load(Ordering::Relaxed))
            || (m != WM_RBUTTONDOWN && m != WM_MOUSEMOVE && m != WM_RBUTTONUP)
        {
            return unsafe { CallNextHookEx(None, ncode, wparam, lparam) };
        }
        let fg = unsafe { GetForegroundWindow() };
        let is_ours = OUR_HWNDS
            .lock()
            .map(|s| s.contains(&(fg.0 as isize)))
            .unwrap_or(false);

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
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        wndproc_inner(hwnd, msg, wparam, lparam)
    }))
    .unwrap_or_else(|_| {
        crate::webview::log_webview_error(&format!(
            "Recovered from panic in wndproc (msg=0x{msg:04X})"
        ));
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    })
}

fn compute_maximized_client_rect(
    proposed: RECT,
    monitor_work: RECT,
    frame_x: i32,
    frame_y: i32,
) -> RECT {
    let clamped = RECT {
        left: monitor_work.left.max(proposed.left),
        top: monitor_work.top.max(proposed.top),
        right: monitor_work.right.min(proposed.right),
        bottom: monitor_work.bottom.min(proposed.bottom),
    };
    if clamped.right > clamped.left && clamped.bottom > clamped.top {
        clamped
    } else {
        RECT {
            left: proposed.left + frame_x,
            top: proposed.top + frame_y,
            right: (proposed.right - frame_x).max(proposed.left + frame_x + 1),
            bottom: (proposed.bottom - frame_y).max(proposed.top + frame_y + 1),
        }
    }
}

fn wndproc_inner(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let _scope = enter_window_scope(hwnd);
    match msg {
        WM_NCCALCSIZE => {
            if wparam.0 != 0 {
                if is_window_fullscreen(hwnd) {
                    return LRESULT(0);
                }
                unsafe {
                    let params = &mut *(lparam.0 as *mut NCCALCSIZE_PARAMS);
                    let proposed = params.rgrc[0];
                    let dpi = GetDpiForWindow(hwnd).max(96);
                    let frame_x = GetSystemMetricsForDpi(SM_CXFRAME, dpi)
                        + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi);
                    let frame_y = GetSystemMetricsForDpi(SM_CYFRAME, dpi)
                        + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi);
                    if IsZoomed(hwnd).as_bool() {
                        // Use the proposed target rectangle, not the stale HWND position,
                        // so a maximized window moving between monitors gets the target monitor's work area.
                        let monitor = MonitorFromRect(&proposed, MONITOR_DEFAULTTONEAREST);
                        let mut mi = MONITORINFO {
                            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                            ..Default::default()
                        };
                        if GetMonitorInfoW(monitor, &mut mi).as_bool() {
                            params.rgrc[0] = compute_maximized_client_rect(
                                proposed, mi.rcWork, frame_x, frame_y,
                            );
                        } else {
                            params.rgrc[0] = RECT {
                                left: proposed.left + frame_x,
                                top: proposed.top + frame_y,
                                right: (proposed.right - frame_x).max(proposed.left + frame_x + 1),
                                bottom: (proposed.bottom - frame_y).max(proposed.top + frame_y + 1),
                            };
                        }
                    } else {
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
            if is_window_fullscreen(hwnd) {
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
                        .map(|s| {
                            lparam.0 != s.overlay_hwnd.0 as isize
                                && (s.ext_popup_hwnd.0.is_null()
                                    || lparam.0 != s.ext_popup_hwnd.0 as isize)
                        })
                        .unwrap_or(false);
                    if is_other {
                        enqueue_event(AppEvent::WindowDeactivated);
                    }
                });
            } else {
                note_active_window(hwnd);
                sync_pdf_mouse_hook(is_active_tab_pdf());
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }

        WM_SETFOCUS => {
            with_app_state(|st| {
                let should_focus = st
                    .try_borrow()
                    .map(|s| {
                        s.chrome_ui.active_input == ChromeFocusedInput::None
                            && !matches!(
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
                crate::app::hide_extension_popup(st);
                crate::toast::sync_toast(st);
            });
            LRESULT(0)
        }

        WM_ERASEBKGND => {
            if !FIRST_D2D_PAINT_HWNDS.with(|s| s.borrow().contains(&(hwnd.0 as isize))) {
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            } else {
                LRESULT(1)
            }
        }

        WM_SETCURSOR => {
            if (lparam.0 & 0xFFFF) as u32 == HTCLIENT {
                let mut pt = POINT::default();
                let mut rc = RECT::default();
                if unsafe {
                    GetCursorPos(&mut pt).is_ok()
                        && ScreenToClient(hwnd, &mut pt).as_bool()
                        && GetClientRect(hwnd, &mut rc).is_ok()
                } {
                    let chrome_cur = with_app_state(|st| {
                        let s = st.try_borrow().ok()?;
                        let scale = (s.dpi.max(96) as f32) / 96.0;
                        let chrome_h = effective_chrome_height_dip(&s);
                        let x_dip = pt.x as f32 / scale;
                        let y_dip = pt.y as f32 / scale;
                        if y_dip >= chrome_h {
                            if !s.speed_dial_ui.hit_boxes.is_empty() {
                                use crate::speed_dial_ui::SdHitAction;
                                return match s.speed_dial_ui.hit_test(x_dip, y_dip) {
                                    Some(SdHitAction::FormTitle)
                                    | Some(SdHitAction::FormUrl)
                                    | Some(SdHitAction::FormFolder)
                                    | Some(SdHitAction::FolderRenameInput)
                                    | Some(SdHitAction::WsNewInput) => Some(IDC_IBEAM),
                                    Some(SdHitAction::FormBackdrop)
                                    | Some(SdHitAction::FormModalBody)
                                    | Some(SdHitAction::FolderBackdrop)
                                    | Some(SdHitAction::FolderModalBody)
                                    | Some(SdHitAction::WsMenuBackdrop)
                                    | Some(SdHitAction::WsMenuBody)
                                    | None => Some(IDC_ARROW),
                                    Some(_) => Some(IDC_HAND),
                                };
                            }
                            return None;
                        }
                        match s.chrome_ui.hit_test(x_dip, y_dip) {
                            Some(ChromeHitAction::Omnibox)
                            | Some(ChromeHitAction::DevWidth)
                            | Some(ChromeHitAction::DevHeight) => Some(IDC_IBEAM),
                            Some(ChromeHitAction::DragSpacer) | None => Some(IDC_ARROW),
                            Some(_) => Some(IDC_HAND),
                        }
                    })
                    .flatten();
                    if let Some(cur_id) = chrome_cur {
                        unsafe {
                            if let Ok(cur) = LoadCursorW(None, cur_id) {
                                SetCursor(Some(cur));
                            }
                        }
                        return LRESULT(1);
                    }
                }
                let is_split_hover = SPLIT_DRAG_HWND.with(|c| c.get() == hwnd.0 as isize) || {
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
                let axis = STAGE_DRAG_STATE.with(|c| {
                    c.borrow()
                        .as_ref()
                        .filter(|(h, _)| *h == hwnd.0 as isize)
                        .map(|(_, d)| d.axis)
                }).or_else(|| {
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
            let chrome_handled = with_app_state(|st| {
                let Ok(mut s) = st.try_borrow_mut() else {
                    return false;
                };
                let scale = (s.dpi.max(96) as f32) / 96.0;
                let chrome_h = effective_chrome_height_dip(&s);
                let x_dip = x as f32 / scale;
                let y_dip = y as f32 / scale;
                if y_dip >= chrome_h {
                    return false;
                }
                s.speed_dial_ui.blur_form();
                let hit_info = s
                    .chrome_ui
                    .hit_boxes
                    .iter()
                    .rev()
                    .find(|hb| crate::d2d::pt_in_rect(x_dip, y_dip, hb.rect))
                    .map(|hb| (hb.action.clone(), hb.rect));
                let Some((act, rect)) = hit_info else {
                    s.chrome_ui.blur_all_inputs();
                    unsafe {
                        let _ = KillTimer(Some(hwnd), CHROME_CARET_TIMER_ID);
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                    return true;
                };
                match act {
                    ChromeHitAction::DragSpacer => {
                        s.chrome_ui.blur_all_inputs();
                        unsafe {
                            let _ = KillTimer(Some(hwnd), CHROME_CARET_TIMER_ID);
                            let _ = InvalidateRect(Some(hwnd), None, false);
                        }
                        enqueue_event(AppEvent::WindowDrag);
                    }
                    ChromeHitAction::Omnibox => {
                        let was_focused = s.chrome_ui.active_input == ChromeFocusedInput::Omnibox
                            && s.chrome_ui.omnibox.focused;
                        let inset_x = rect.0 + crate::chrome_ui::OMNIBOX_TEXT_INSET_X;
                        if !was_focused {
                            let active_url = s
                                .tabs
                                .iter()
                                .find(|t| t.id == s.active_tab_id)
                                .map(|t| t.url.clone())
                                .unwrap_or_default();
                            s.chrome_ui.focus_omnibox(&active_url, false);
                            let idx = crate::d2d::shared_d2d()
                                .map(|shared| {
                                    s.chrome_ui.omnibox.hit_test_x(
                                        &shared,
                                        &shared.formats.ui_13,
                                        x_dip - inset_x,
                                    )
                                })
                                .unwrap_or(s.chrome_ui.omnibox.text.len());
                            s.chrome_ui.omnibox_pending_drag = Some((x_dip, idx));
                            s.chrome_ui.omnibox_last_click =
                                Some((std::time::Instant::now(), x_dip, 1));
                            unsafe {
                                let _ = SetCapture(hwnd);
                            }
                        } else if let Some(shared) = crate::d2d::shared_d2d() {
                            let now = std::time::Instant::now();
                            let is_triple = s.chrome_ui.omnibox_last_click.is_some_and(
                                |(prev_t, prev_x, count)| {
                                    count == 2
                                        && now.duration_since(prev_t).as_millis() <= 450
                                        && (x_dip - prev_x).abs() <= 6.0
                                },
                            );
                            if is_triple {
                                s.chrome_ui.omnibox.select_all();
                                s.chrome_ui.omnibox_last_click = None;
                                s.chrome_ui.mouse_selecting = false;
                            } else {
                                let shift = unsafe { GetKeyState(VK_SHIFT.0 as i32) < 0 };
                                let idx = s.chrome_ui.omnibox.hit_test_x(
                                    &shared,
                                    &shared.formats.ui_13,
                                    x_dip - inset_x,
                                );
                                if shift {
                                    s.chrome_ui.omnibox.caret = idx;
                                } else {
                                    s.chrome_ui.omnibox.caret = idx;
                                    s.chrome_ui.omnibox.anchor = idx;
                                }
                                s.chrome_ui.omnibox.caret_visible = true;
                                s.chrome_ui.mouse_selecting = true;
                                s.chrome_ui.omnibox_pending_drag = None;
                                s.chrome_ui.omnibox_last_click = Some((now, x_dip, 1));
                                unsafe {
                                    let _ = SetCapture(hwnd);
                                }
                            }
                        }
                        unsafe {
                            let _ = SetFocus(Some(hwnd));
                            let _ = SetTimer(Some(hwnd), CHROME_CARET_TIMER_ID, 530, None);
                            let _ = InvalidateRect(Some(hwnd), None, false);
                        }
                    }
                    ChromeHitAction::DevWidth | ChromeHitAction::DevHeight => {
                        let is_w = act == ChromeHitAction::DevWidth;
                        let cur_val = s
                            .tabs
                            .iter()
                            .find(|t| t.id == s.active_tab_id)
                            .and_then(|t| t.dev_state.effective_viewport_dims())
                            .map(|(w, h, _, _)| if is_w { w.to_string() } else { h.to_string() })
                            .unwrap_or_default();
                        s.chrome_ui.omnibox.focused = false;
                        s.chrome_ui.dev_width_input.focused = is_w;
                        s.chrome_ui.dev_height_input.focused = !is_w;
                        s.chrome_ui.active_input = if is_w {
                            ChromeFocusedInput::DevWidth
                        } else {
                            ChromeFocusedInput::DevHeight
                        };
                        let inp = if is_w {
                            &mut s.chrome_ui.dev_width_input
                        } else {
                            &mut s.chrome_ui.dev_height_input
                        };
                        inp.set_text(&cur_val);
                        inp.select_all();
                        inp.caret_visible = true;
                        unsafe {
                            let _ = SetFocus(Some(hwnd));
                            let _ = SetTimer(Some(hwnd), CHROME_CARET_TIMER_ID, 530, None);
                            let _ = InvalidateRect(Some(hwnd), None, false);
                        }
                    }
                    ChromeHitAction::Tab(tid) => {
                        s.chrome_ui.blur_all_inputs();
                        s.chrome_ui.drag_tab = Some(TabDragState {
                            tab_id: tid,
                            grab_offset_x: (x_dip - rect.0).max(0.0),
                            start_x: x_dip,
                            start_y: y_dip,
                            current_x: x_dip,
                            active: false,
                        });
                        if s.chrome_ui.preview_shown_for.take().is_some() {
                            enqueue_event(AppEvent::TabHoverHide);
                        }
                        unsafe {
                            let _ = KillTimer(Some(hwnd), CHROME_CARET_TIMER_ID);
                            let _ = SetCapture(hwnd);
                            let _ = InvalidateRect(Some(hwnd), None, false);
                        }
                        enqueue_event(AppEvent::SwitchTab(tid));
                    }
                    ChromeHitAction::TabClose(tid) => {
                        s.chrome_ui.blur_all_inputs();
                        s.chrome_ui.pressed_action = Some(ChromeHitAction::TabClose(tid));
                        unsafe {
                            let _ = KillTimer(Some(hwnd), CHROME_CARET_TIMER_ID);
                            let _ = SetCapture(hwnd);
                            let _ = InvalidateRect(Some(hwnd), None, false);
                        }
                    }
                    other => {
                        s.chrome_ui.blur_all_inputs();
                        unsafe {
                            let _ = KillTimer(Some(hwnd), CHROME_CARET_TIMER_ID);
                            let _ = InvalidateRect(Some(hwnd), None, false);
                        }
                        handle_chrome_click(other, x_dip, y_dip, rect);
                    }
                }
                true
            })
            .unwrap_or(false);
            if chrome_handled {
                return LRESULT(0);
            }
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
                STAGE_DRAG_STATE.with(|c| *c.borrow_mut() = Some((hwnd.0 as isize, drag)));
                unsafe {
                    let _ = SetCapture(hwnd);
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                return LRESULT(0);
            }
            let split_hit = if unsafe { GetClientRect(hwnd, &mut rc).is_ok() } {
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
            } else {
                false
            };
            if split_hit {
                SPLIT_DRAG_HWND.with(|c| c.set(hwnd.0 as isize));
                unsafe {
                    let _ = SetCapture(hwnd);
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                return LRESULT(0);
            }
            // Native Direct2D Speed Dial click handling
            let sd_handled = with_app_state(|st| {
                let Ok(mut s) = st.try_borrow_mut() else {
                    return false;
                };
                if s.speed_dial_ui.hit_boxes.is_empty() {
                    return false;
                }
                let scale = (s.dpi.max(96) as f32) / 96.0;
                let x_dip = x as f32 / scale;
                let y_dip = y as f32 / scale;
                if !crate::d2d::pt_in_rect(x_dip, y_dip, s.speed_dial_ui.last_rect) {
                    return false;
                }
                use crate::speed_dial_ui::{SdDragKind, SdDragState, SdDragTarget, SdFormField, SdHitAction};
                s.chrome_ui.blur_all_inputs();
                let act = s.speed_dial_ui.hit_test(x_dip, y_dip);
                match act {
                    Some(SdHitAction::Tile(tid, _url)) => {
                        s.speed_dial_ui.blur_form();
                        if tid > 0 {
                            if s.speed_dial_ui.open_folder.is_none() {
                                s.speed_dial_ui
                                    .begin_root_drag(SdDragKind::Tile(tid), x_dip, y_dip);
                            } else {
                                s.speed_dial_ui.drag_tile = Some(SdDragState {
                                    kind: SdDragKind::Tile(tid),
                                    grab_offset_x: 0.0,
                                    grab_offset_y: 0.0,
                                    start_x: x_dip,
                                    start_y: y_dip,
                                    cur_x: x_dip,
                                    cur_y: y_dip,
                                    active: false,
                                    from_root_idx: 0,
                                    preview_idx: 0,
                                    target: SdDragTarget::Reorder(0),
                                    in_folder_modal: true,
                                });
                            }
                            unsafe {
                                let _ = SetCapture(hwnd);
                            }
                        } else {
                            enqueue_event(AppEvent::NavigateInput(_url));
                        }
                    }
                    Some(SdHitAction::TileEdit(tid)) => {
                        if let Some(tile) = s.speed_dial_tiles.iter().find(|t| t.id == tid).cloned() {
                            s.speed_dial_ui.open_edit_form(&tile);
                            unsafe {
                                let _ = SetFocus(Some(hwnd));
                                let _ = SetTimer(Some(hwnd), CHROME_CARET_TIMER_ID, 530, None);
                            }
                        }
                    }
                    Some(SdHitAction::TileRemove(tid)) => {
                        if s.speed_dial_ui.editing_id == Some(tid) {
                            s.speed_dial_ui.close_form();
                        }
                        enqueue_event(AppEvent::SpeedDialRemove(tid));
                    }
                    Some(SdHitAction::Folder(name)) => {
                        if s.speed_dial_ui.open_folder.is_none() {
                            s.speed_dial_ui
                                .begin_root_drag(SdDragKind::Folder(name), x_dip, y_dip);
                            unsafe {
                                let _ = SetCapture(hwnd);
                            }
                        } else if s.speed_dial_ui.open_folder.as_deref() == Some(name.as_str()) {
                            s.speed_dial_ui.close_folder_popout();
                        } else {
                            s.speed_dial_ui.open_folder_popout(name);
                        }
                    }
                    Some(SdHitAction::FolderBackdrop) | Some(SdHitAction::FolderClose) => {
                        s.speed_dial_ui.close_folder_popout();
                    }
                    Some(SdHitAction::FolderModalBody) => {
                        if s.speed_dial_ui.folder_renaming {
                            s.speed_dial_ui.cancel_folder_rename();
                            unsafe {
                                let _ = KillTimer(Some(hwnd), CHROME_CARET_TIMER_ID);
                            }
                        }
                    }
                    Some(SdHitAction::FolderRenameStart) => {
                        s.speed_dial_ui.start_folder_rename();
                        unsafe {
                            let _ = SetFocus(Some(hwnd));
                            let _ = SetTimer(Some(hwnd), CHROME_CARET_TIMER_ID, 530, None);
                        }
                    }
                    Some(SdHitAction::FolderRenameInput) => {
                        s.speed_dial_ui.focus_field(SdFormField::FolderRename);
                        unsafe {
                            let _ = SetFocus(Some(hwnd));
                            let _ = SetTimer(Some(hwnd), CHROME_CARET_TIMER_ID, 530, None);
                        }
                    }
                    Some(SdHitAction::FolderRenameSubmit) => {
                        if let Some((old_name, new_name)) = s.speed_dial_ui.commit_folder_rename() {
                            enqueue_event(AppEvent::SpeedDialRenameFolder { old_name, new_name });
                        }
                        unsafe {
                            let _ = KillTimer(Some(hwnd), CHROME_CARET_TIMER_ID);
                        }
                    }
                    Some(SdHitAction::AddTile) => {
                        let def_f = s.speed_dial_ui.open_folder.clone().unwrap_or_default();
                        s.speed_dial_ui.open_add_form(&def_f);
                        unsafe {
                            let _ = SetFocus(Some(hwnd));
                            let _ = SetTimer(Some(hwnd), CHROME_CARET_TIMER_ID, 530, None);
                        }
                    }
                    Some(SdHitAction::WorkspaceBadge) => {
                        if s.speed_dial_ui.ws_menu_open {
                            s.speed_dial_ui.close_ws_menu();
                        } else if !s.is_private {
                            s.speed_dial_ui.open_ws_menu();
                        }
                    }
                    Some(SdHitAction::WsMenuBackdrop) => {
                        s.speed_dial_ui.close_ws_menu();
                        unsafe {
                            let _ = KillTimer(Some(hwnd), CHROME_CARET_TIMER_ID);
                        }
                    }
                    Some(SdHitAction::WsMenuBody) => {}
                    Some(SdHitAction::WsSelect(ws_id)) => {
                        s.speed_dial_ui.close_ws_menu();
                        unsafe {
                            let _ = KillTimer(Some(hwnd), CHROME_CARET_TIMER_ID);
                        }
                        enqueue_event(AppEvent::SwitchWorkspace(ws_id));
                    }
                    Some(SdHitAction::WsNewInput) => {
                        s.speed_dial_ui.focus_field(SdFormField::WorkspaceNew);
                        unsafe {
                            let _ = SetFocus(Some(hwnd));
                            let _ = SetTimer(Some(hwnd), CHROME_CARET_TIMER_ID, 530, None);
                        }
                    }
                    Some(SdHitAction::WsNewSubmit) => {
                        let name = s.speed_dial_ui.ws_new_input.text.trim().to_string();
                        if !name.is_empty() {
                            s.speed_dial_ui.close_ws_menu();
                            unsafe {
                                let _ = KillTimer(Some(hwnd), CHROME_CARET_TIMER_ID);
                            }
                            enqueue_event(AppEvent::CreateWorkspace(name));
                        } else {
                            s.speed_dial_ui.focus_field(SdFormField::WorkspaceNew);
                            unsafe {
                                let _ = SetFocus(Some(hwnd));
                                let _ = SetTimer(Some(hwnd), CHROME_CARET_TIMER_ID, 530, None);
                            }
                        }
                    }
                    Some(SdHitAction::ContinueItem(url)) => {
                        s.speed_dial_ui.blur_form();
                        enqueue_event(AppEvent::NavigateInput(url));
                    }
                    Some(SdHitAction::FormTitle) => {
                        s.speed_dial_ui.focus_field(SdFormField::Title);
                        unsafe {
                            let _ = SetFocus(Some(hwnd));
                            let _ = SetTimer(Some(hwnd), CHROME_CARET_TIMER_ID, 530, None);
                        }
                    }
                    Some(SdHitAction::FormUrl) => {
                        s.speed_dial_ui.focus_field(SdFormField::Url);
                        unsafe {
                            let _ = SetFocus(Some(hwnd));
                            let _ = SetTimer(Some(hwnd), CHROME_CARET_TIMER_ID, 530, None);
                        }
                    }
                    Some(SdHitAction::FormFolder) => {
                        s.speed_dial_ui.focus_field(SdFormField::Folder);
                        unsafe {
                            let _ = SetFocus(Some(hwnd));
                            let _ = SetTimer(Some(hwnd), CHROME_CARET_TIMER_ID, 530, None);
                        }
                    }
                    Some(SdHitAction::FormSubmit) => {
                        let url = s.speed_dial_ui.url_input.text.trim().to_string();
                        if !url.is_empty() {
                            let title = s.speed_dial_ui.title_input.text.trim().to_string();
                            let folder = s.speed_dial_ui.folder_input.text.trim().to_string();
                            if let Some(id) = s.speed_dial_ui.editing_id {
                                enqueue_event(AppEvent::SpeedDialEdit { id, title, url, folder });
                            } else {
                                enqueue_event(AppEvent::SpeedDialAdd { title, url, folder });
                            }
                            s.speed_dial_ui.close_form();
                        }
                    }
                    Some(SdHitAction::FormBackdrop) | Some(SdHitAction::FormCancel) => {
                        s.speed_dial_ui.close_form();
                        unsafe {
                            let _ = KillTimer(Some(hwnd), CHROME_CARET_TIMER_ID);
                        }
                    }
                    Some(SdHitAction::FormModalBody) => {}
                    Some(SdHitAction::SuggestionFill { title, url }) => {
                        s.speed_dial_ui.title_input.set_text(&title);
                        s.speed_dial_ui.url_input.set_text(&url);
                        s.speed_dial_ui.focus_field(SdFormField::Title);
                    }
                    Some(SdHitAction::SuggestionQuickAdd { title, url }) => {
                        let folder = s.speed_dial_ui.folder_input.text.trim().to_string();
                        enqueue_event(AppEvent::SpeedDialAdd { title, url, folder });
                        s.speed_dial_ui.close_form();
                    }
                    None => {
                        s.speed_dial_ui.blur_form();
                    }
                }
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                true
            })
            .unwrap_or(false);
            if sd_handled {
                return LRESULT(0);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }

        WM_LBUTTONDBLCLK => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let handled = with_app_state(|st| {
                let Ok(mut s) = st.try_borrow_mut() else {
                    return false;
                };
                let scale = (s.dpi.max(96) as f32) / 96.0;
                let x_dip = x as f32 / scale;
                let y_dip = y as f32 / scale;
                if y_dip >= effective_chrome_height_dip(&s) {
                    return false;
                }
                match s.chrome_ui.hit_test(x_dip, y_dip) {
                    Some(ChromeHitAction::DragSpacer) => {
                        enqueue_event(AppEvent::WindowToggleMaximize);
                    }
                    Some(ChromeHitAction::Omnibox) => {
                        if let Some(shared) = crate::d2d::shared_d2d() {
                            let ox = s.chrome_ui.omnibox_rect_dip.0
                                + crate::chrome_ui::OMNIBOX_TEXT_INSET_X;
                            let idx = s.chrome_ui.omnibox.hit_test_x(
                                &shared,
                                &shared.formats.ui_13,
                                x_dip - ox,
                            );
                            s.chrome_ui.omnibox.select_word_at(idx);
                        } else {
                            s.chrome_ui.omnibox.select_all();
                        }
                        s.chrome_ui.omnibox_pending_drag = None;
                        s.chrome_ui.mouse_selecting = false;
                        s.chrome_ui.omnibox_last_click =
                            Some((std::time::Instant::now(), x_dip, 2));
                        unsafe {
                            let _ = InvalidateRect(Some(hwnd), None, false);
                        }
                    }
                    _ => {}
                }
                true
            })
            .unwrap_or(false);
            if handled {
                return LRESULT(0);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }

        WM_MBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let handled = with_app_state(|st| {
                let Ok(s) = st.try_borrow() else {
                    return false;
                };
                let scale = (s.dpi.max(96) as f32) / 96.0;
                let x_dip = x as f32 / scale;
                let y_dip = y as f32 / scale;
                if y_dip >= effective_chrome_height_dip(&s) {
                    match s.speed_dial_ui.hit_test(x_dip, y_dip) {
                        Some(crate::speed_dial_ui::SdHitAction::Tile(_, url))
                        | Some(crate::speed_dial_ui::SdHitAction::ContinueItem(url)) => {
                            enqueue_event(AppEvent::NewTab {
                                url,
                                activate: false,
                            });
                            return true;
                        }
                        _ => {}
                    }
                    return false;
                }
                match s.chrome_ui.hit_test(x_dip, y_dip) {
                    Some(ChromeHitAction::Tab(tid)) => {
                        enqueue_event(AppEvent::CloseTab(Some(tid)));
                    }
                    Some(ChromeHitAction::NewTab) => {
                        enqueue_event(AppEvent::NewTab {
                            url: crate::omnibox::NEWTAB_URL.to_string(),
                            activate: false,
                        });
                    }
                    _ => {}
                }
                true
            })
            .unwrap_or(false);
            if handled {
                return LRESULT(0);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }

        WM_RBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let shift = unsafe { GetKeyState(VK_SHIFT.0 as i32) < 0 };
            let handled = with_app_state(|st| {
                let Ok(mut s) = st.try_borrow_mut() else {
                    return false;
                };
                let scale = (s.dpi.max(96) as f32) / 96.0;
                let x_dip = x as f32 / scale;
                let y_dip = y as f32 / scale;
                if y_dip >= effective_chrome_height_dip(&s)
                    && s.config.gestures_enabled
                    && !s.speed_dial_ui.hit_boxes.is_empty()
                    && crate::d2d::pt_in_rect(x_dip, y_dip, s.speed_dial_ui.last_rect)
                {
                    s.speed_dial_ui.begin_gesture(x_dip, y_dip, shift);
                    unsafe {
                        let _ = SetCapture(hwnd);
                    }
                    return true;
                }
                false
            })
            .unwrap_or(false);
            if handled {
                return LRESULT(0);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }

        WM_RBUTTONUP => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let shift = unsafe { GetKeyState(VK_SHIFT.0 as i32) < 0 };
            let handled = with_app_state(|st| {
                let Ok(mut s) = st.try_borrow_mut() else {
                    return false;
                };
                if s.speed_dial_ui.gesture.is_some() {
                    unsafe {
                        let _ = ReleaseCapture();
                    }
                    if let Some((stroke, shift, kind, url)) = s.speed_dial_ui.finish_gesture(shift) {
                        enqueue_event(AppEvent::Gesture {
                            stroke,
                            shift,
                            context: GestureContextPayload {
                                kind,
                                url,
                                text: String::new(),
                            },
                        });
                    }
                    return true;
                }
                let scale = (s.dpi.max(96) as f32) / 96.0;
                let x_dip = x as f32 / scale;
                let y_dip = y as f32 / scale;
                if y_dip >= effective_chrome_height_dip(&s) {
                    return false;
                }
                match s.chrome_ui.hit_test(x_dip, y_dip) {
                    Some(ChromeHitAction::Tab(tid)) => {
                        enqueue_event(AppEvent::OpenTabMenu {
                            tab_id: tid,
                            x: x_dip,
                            y: y_dip,
                        });
                    }
                    Some(ChromeHitAction::TabGroup(gid)) => {
                        enqueue_event(AppEvent::OpenGroupMenu {
                            group_id: gid,
                            x: x_dip,
                            y: y_dip,
                        });
                    }
                    Some(ChromeHitAction::Shield) => {
                        enqueue_event(AppEvent::StartElementZapper);
                    }
                    _ => {}
                }
                true
            })
            .unwrap_or(false);
            if handled {
                return LRESULT(0);
            }
            release_mouse(hwnd);
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }

        WM_MOUSEMOVE => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            // Only a held button needs the mouse. Letting go of it may have been missed.
            if wparam.0 & 0x0003 == 0 {
                release_mouse(hwnd);
            }
            if SPLIT_DRAG_HWND.with(|c| c.get() == hwnd.0 as isize) {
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
                let (owner, d) = slot.as_mut()?;
                if *owner != hwnd.0 as isize {
                    return None;
                }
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
            if MOUSE_TRACKING_HWNDS.with(|s| s.borrow_mut().insert(hwnd.0 as isize)) {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                unsafe {
                    let _ = TrackMouseEvent(&mut tme);
                }
            }
            let repaint_chrome = with_app_state(|st| {
                let Ok(mut s) = st.try_borrow_mut() else {
                    return false;
                };
                let scale = (s.dpi.max(96) as f32) / 96.0;
                let x_dip = x as f32 / scale;
                let y_dip = y as f32 / scale;
                let mut dirty = false;

                if let Some((start_x, start_idx)) = s.chrome_ui.omnibox_pending_drag {
                    if s.chrome_ui.active_input == ChromeFocusedInput::Omnibox
                        && (x_dip - start_x).abs() > 4.0
                    {
                        s.chrome_ui.omnibox_pending_drag = None;
                        s.chrome_ui.mouse_selecting = true;
                        s.chrome_ui.omnibox.anchor = start_idx;
                        if let Some(shared) = crate::d2d::shared_d2d() {
                            let ox = s.chrome_ui.omnibox_rect_dip.0
                                + crate::chrome_ui::OMNIBOX_TEXT_INSET_X;
                            let idx = s.chrome_ui.omnibox.hit_test_x(
                                &shared,
                                &shared.formats.ui_13,
                                x_dip - ox,
                            );
                            s.chrome_ui.omnibox.caret = idx;
                        }
                        dirty = true;
                    }
                    return dirty;
                }

                if s.chrome_ui.mouse_selecting && s.chrome_ui.active_input == ChromeFocusedInput::Omnibox {
                    if let Some(shared) = crate::d2d::shared_d2d() {
                        let ox = s.chrome_ui.omnibox_rect_dip.0
                            + crate::chrome_ui::OMNIBOX_TEXT_INSET_X;
                        let idx = s.chrome_ui.omnibox.hit_test_x(&shared, &shared.formats.ui_13, x_dip - ox);
                        if s.chrome_ui.omnibox.caret != idx {
                            s.chrome_ui.omnibox.caret = idx;
                            dirty = true;
                        }
                    }
                    return dirty;
                }

                if let Some(mut drag) = s.chrome_ui.drag_tab.take() {
                    drag.current_x = x_dip;
                    if !drag.active
                        && ((x_dip - drag.start_x).abs() > 6.0 || (y_dip - drag.start_y).abs() > 8.0)
                    {
                        drag.active = true;
                        s.chrome_ui.last_anim_at = Some(std::time::Instant::now());
                        start_chrome_vsync(hwnd);
                    }
                    if drag.active {
                        dirty = true;
                        let bounds = crate::chrome_ui::same_pinned_drag_bounds(
                            &s.chrome_ui.tab_slots,
                            drag.tab_id,
                            s.chrome_ui.tab_strip_bounds,
                        );
                        if let Some((_, _, _, drag_w)) = s
                            .chrome_ui
                            .tab_slots
                            .iter()
                            .find(|sl| sl.0 == drag.tab_id)
                            .copied()
                        {
                            let drag_left = (x_dip - drag.grab_offset_x)
                                .clamp(bounds.0, (bounds.1 - drag_w).max(bounds.0));
                            if let Some((cur_slot_idx, other_slot_idx)) =
                                crate::chrome_ui::compute_tab_drag_swap(
                                    &s.chrome_ui.tab_slots,
                                    drag.tab_id,
                                    drag_left,
                                )
                            {
                                let other_id = s.chrome_ui.tab_slots[other_slot_idx].0;
                                if crate::app::swap_adjacent_tabs_in_state(
                                    &mut s,
                                    drag.tab_id,
                                    other_id,
                                ) {
                                    let cur_x = s.chrome_ui.tab_slots[cur_slot_idx].2;
                                    let oth_x = s.chrome_ui.tab_slots[other_slot_idx].2;
                                    s.chrome_ui.tab_slots.swap(cur_slot_idx, other_slot_idx);
                                    s.chrome_ui.tab_slots[cur_slot_idx].2 = cur_x;
                                    s.chrome_ui.tab_slots[other_slot_idx].2 = oth_x;
                                    s.chrome_ui.last_anim_at = Some(std::time::Instant::now());
                                    start_chrome_vsync(hwnd);
                                }
                            }
                        }
                    }
                    s.chrome_ui.drag_tab = Some(drag);
                    return dirty;
                }

                if s.speed_dial_ui.gesture.is_some() {
                    if (wparam.0 & 0x0002) != 0 {
                        s.speed_dial_ui.update_gesture(x_dip, y_dip);
                    } else {
                        s.speed_dial_ui.gesture = None;
                        unsafe {
                            let _ = ReleaseCapture();
                        }
                    }
                    return false;
                }

                if s.speed_dial_ui.drag_tile.is_some() {
                    s.speed_dial_ui.update_drag_position(x_dip, y_dip);
                    if s.speed_dial_ui
                        .drag_tile
                        .as_ref()
                        .is_some_and(|d| d.active && !d.in_folder_modal)
                    {
                        start_chrome_vsync(hwnd);
                    }
                    dirty = true;
                }

                let chrome_h = effective_chrome_height_dip(&s);
                if y_dip >= chrome_h && !s.speed_dial_ui.hit_boxes.is_empty() {
                    let sd_act = s.speed_dial_ui.hit_test(x_dip, y_dip);
                    let sd_tid = match sd_act.as_ref() {
                        Some(crate::speed_dial_ui::SdHitAction::Tile(id, _))
                        | Some(crate::speed_dial_ui::SdHitAction::TileEdit(id))
                        | Some(crate::speed_dial_ui::SdHitAction::TileRemove(id)) => Some(*id),
                        _ => None,
                    };
                    if s.speed_dial_ui.hover_action != sd_act || s.speed_dial_ui.hover_tile_id != sd_tid {
                        s.speed_dial_ui.hover_action = sd_act;
                        s.speed_dial_ui.hover_tile_id = sd_tid;
                        dirty = true;
                    }
                } else if s.speed_dial_ui.hover_action.take().is_some()
                    || s.speed_dial_ui.hover_tile_id.take().is_some()
                {
                    dirty = true;
                }
                let hit = if y_dip < chrome_h {
                    s.chrome_ui
                        .hit_boxes
                        .iter()
                        .rev()
                        .find(|hb| crate::d2d::pt_in_rect(x_dip, y_dip, hb.rect))
                        .map(|hb| (hb.action.clone(), hb.rect))
                } else {
                    None
                };
                let hit_action = hit.as_ref().map(|h| h.0.clone());
                if s.chrome_ui.hover_action != hit_action {
                    s.chrome_ui.hover_action = hit_action;
                    dirty = true;
                }
                match hit {
                    Some((ChromeHitAction::Tab(tid), rect)) if tid != s.active_tab_id => {
                        let same = s.chrome_ui.hover_tab_id.is_some_and(|(id, _, _, _)| id == tid);
                        if !same {
                            s.chrome_ui.hover_tab_id =
                                Some((tid, rect.0, rect.2 - rect.0, std::time::Instant::now()));
                            if s.chrome_ui.preview_shown_for.take().is_some() {
                                enqueue_event(AppEvent::TabHoverHide);
                            }
                        }
                    }
                    _ => {
                        if s.chrome_ui.hover_tab_id.take().is_some()
                            || s.chrome_ui.preview_shown_for.take().is_some()
                        {
                            enqueue_event(AppEvent::TabHoverHide);
                        }
                    }
                }
                dirty
            })
            .unwrap_or(false);
            if repaint_chrome {
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }

        WM_MOUSELEAVE => {
            MOUSE_TRACKING_HWNDS.with(|s| {
                s.borrow_mut().remove(&(hwnd.0 as isize));
            });
            let dirty = with_app_state(|st| {
                let Ok(mut s) = st.try_borrow_mut() else {
                    return false;
                };
                let mut d = s.chrome_ui.hover_action.take().is_some();
                d |= s.speed_dial_ui.hover_action.take().is_some();
                d |= s.speed_dial_ui.hover_tile_id.take().is_some();
                s.chrome_ui.hover_tab_id = None;
                if s.chrome_ui.preview_shown_for.take().is_some() {
                    enqueue_event(AppEvent::TabHoverHide);
                }
                d
            })
            .unwrap_or(false);
            if dirty {
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
            LRESULT(0)
        }

        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) as i16) as f32;
            let scroll = -delta * 0.45;
            let scrolled = with_app_state(|st| {
                let Ok(mut s) = st.try_borrow_mut() else {
                    return false;
                };
                if s.speed_dial_ui.hit_boxes.is_empty() {
                    return false;
                }
                s.speed_dial_ui.scroll_by(scroll)
            })
            .unwrap_or(false);
            if scrolled {
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                return LRESULT(0);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }

        WM_LBUTTONUP | WM_CAPTURECHANGED => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let sd_drag_end = with_app_state(|st| {
                let Ok(mut s) = st.try_borrow_mut() else {
                    return false;
                };
                if msg == WM_CAPTURECHANGED {
                    s.speed_dial_ui.gesture = None;
                }
                let Some(d) = s.speed_dial_ui.drag_tile.take() else {
                    return msg == WM_CAPTURECHANGED;
                };
                if msg == WM_LBUTTONUP {
                    let scale = (s.dpi.max(96) as f32) / 96.0;
                    let x_dip = x as f32 / scale;
                    let y_dip = y as f32 / scale;
                    use crate::speed_dial_ui::{SdDragKind, SdDragTarget, SdEntryKey};
                    if d.active {
                        if !d.in_folder_modal {
                            let drop_pos = (d.cur_x - d.grab_offset_x, d.cur_y - d.grab_offset_y);
                            let key = match &d.kind {
                                SdDragKind::Tile(id) => SdEntryKey::Tile(*id),
                                SdDragKind::Folder(name) => SdEntryKey::Folder(name.clone()),
                            };
                            s.speed_dial_ui.entry_anim_pos.insert(key, drop_pos);
                            s.speed_dial_ui.last_grid_anim_at = Some(std::time::Instant::now());

                            match d.target {
                                SdDragTarget::MergeTile(target_id) => {
                                    if let SdDragKind::Tile(dragged_id) = d.kind {
                                        if target_id > 0 && target_id != dragged_id {
                                            enqueue_event(AppEvent::SpeedDialMergeIntoFolder {
                                                dragged_id,
                                                target_id,
                                            });
                                        }
                                    }
                                }
                                SdDragTarget::AddToFolder(folder_name) => {
                                    if let SdDragKind::Tile(tile_id) = d.kind {
                                        enqueue_event(AppEvent::SpeedDialAddToFolder {
                                            tile_id,
                                            folder_name,
                                        });
                                    }
                                }
                                SdDragTarget::Reorder(to_root_idx) => {
                                    if to_root_idx != d.from_root_idx {
                                        let (from_tile_id, from_folder) = match d.kind {
                                            SdDragKind::Tile(id) => (Some(id), None),
                                            SdDragKind::Folder(name) => (None, Some(name)),
                                        };
                                        enqueue_event(AppEvent::SpeedDialReorderRoot {
                                            from_tile_id,
                                            from_folder,
                                            to_root_idx,
                                        });
                                    }
                                }
                            }
                            start_chrome_vsync(hwnd);
                        } else if let SdDragKind::Tile(from_id) = d.kind {
                            if !crate::d2d::pt_in_rect(x_dip, y_dip, s.speed_dial_ui.folder_modal_rect)
                            {
                                enqueue_event(AppEvent::SpeedDialRemoveFromFolder {
                                    tile_id: from_id,
                                });
                            } else if let Some(crate::speed_dial_ui::SdHitAction::Tile(to_id, _)) =
                                s.speed_dial_ui.hit_test(x_dip, y_dip)
                            {
                                if to_id > 0 && to_id != from_id {
                                    enqueue_event(AppEvent::SpeedDialReorder { from_id, to_id });
                                }
                            }
                        }
                    } else {
                        match d.kind {
                            SdDragKind::Tile(tid) => {
                                let url = s
                                    .speed_dial_tiles
                                    .iter()
                                    .find(|t| t.id == tid)
                                    .map(|t| t.url.clone());
                                if let Some(url) = url {
                                    s.speed_dial_ui.close_folder_popout();
                                    enqueue_event(AppEvent::NavigateInput(url));
                                }
                            }
                            SdDragKind::Folder(name) => {
                                if s.speed_dial_ui.open_folder.as_deref() == Some(name.as_str()) {
                                    s.speed_dial_ui.close_folder_popout();
                                } else {
                                    s.speed_dial_ui.open_folder_popout(name);
                                }
                            }
                        }
                    }
                    unsafe {
                        let _ = ReleaseCapture();
                    }
                }
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                true
            })
            .unwrap_or(false);
            if sd_drag_end {
                return LRESULT(0);
            }
            let mut need_save = false;
            let ended_chrome = with_app_state(|st| {
                let Ok(mut s) = st.try_borrow_mut() else {
                    return false;
                };
                if let Some(ChromeHitAction::TabClose(tid)) = s.chrome_ui.pressed_action.take() {
                    let scale = (s.dpi.max(96) as f32) / 96.0;
                    let x_dip = x as f32 / scale;
                    let y_dip = y as f32 / scale;
                    if msg == WM_LBUTTONUP
                        && s.chrome_ui.hit_test(x_dip, y_dip)
                            == Some(ChromeHitAction::TabClose(tid))
                    {
                        enqueue_event(AppEvent::CloseTab(Some(tid)));
                    }
                    unsafe {
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                    return true;
                }
                s.chrome_ui.omnibox_pending_drag = None;
                let was_sel = s.chrome_ui.mouse_selecting;
                s.chrome_ui.mouse_selecting = false;
                let drag = s.chrome_ui.drag_tab.take();
                if let Some(d) = drag {
                    if d.active {
                        let bounds = crate::chrome_ui::same_pinned_drag_bounds(
                            &s.chrome_ui.tab_slots,
                            d.tab_id,
                            s.chrome_ui.tab_strip_bounds,
                        );
                        let drag_w = s
                            .chrome_ui
                            .tab_slots
                            .iter()
                            .find(|sl| sl.0 == d.tab_id)
                            .map(|sl| sl.3)
                            .unwrap_or(140.0);
                        let release_left = (d.current_x - d.grab_offset_x)
                            .clamp(bounds.0, (bounds.1 - drag_w).max(bounds.0));
                        s.chrome_ui.tab_anim_x.insert(d.tab_id, release_left);
                        s.chrome_ui.last_anim_at = Some(std::time::Instant::now());
                        start_chrome_vsync(hwnd);
                        unsafe {
                            let _ = InvalidateRect(Some(hwnd), None, false);
                        }
                        if msg == WM_LBUTTONUP {
                            need_save = true;
                        }
                    }
                    if msg == WM_LBUTTONUP && d.active {
                        let scale = (s.dpi.max(96) as f32) / 96.0;
                        let y_dip = y as f32 / scale;
                        if !(-18.0..=58.0).contains(&y_dip) {
                            let mut pt = POINT {
                                x: (lparam.0 & 0xFFFF) as i16 as i32,
                                y,
                            };
                            unsafe {
                                let _ = ClientToScreen(hwnd, &mut pt);
                            }
                            enqueue_event(AppEvent::TearOffTab {
                                tab_id: d.tab_id,
                                x: pt.x,
                                y: pt.y,
                            });
                        }
                    }
                    return true;
                }
                was_sel
            })
            .unwrap_or(false);
            if need_save {
                with_app_state(|st| {
                    crate::app::save_session_now(st);
                });
            }
            if ended_chrome {
                if msg == WM_LBUTTONUP {
                    unsafe {
                        let _ = ReleaseCapture();
                    }
                }
                return LRESULT(0);
            }
            if SPLIT_DRAG_HWND.with(|c| {
                if c.get() == hwnd.0 as isize {
                    c.set(0);
                    true
                } else {
                    false
                }
            }) {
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
            let ended = STAGE_DRAG_STATE.with(|c| {
                let matches = c.borrow().as_ref().is_some_and(|(h, _)| *h == hwnd.0 as isize);
                if matches {
                    c.borrow_mut().take().map(|(_, d)| d)
                } else {
                    None
                }
            });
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
            if msg == WM_LBUTTONUP {
                release_mouse(hwnd);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }

        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let vk = wparam.0 as u16;
            let alt_gr = crate::webview::is_altgr_active();
            let ctrl = !alt_gr && unsafe { GetKeyState(VK_CONTROL.0 as i32) < 0 };
            let shift = unsafe { GetKeyState(VK_SHIFT.0 as i32) < 0 };
            let alt = !alt_gr && unsafe { GetKeyState(VK_MENU.0 as i32) < 0 };

            let handled_input = with_app_state(|st| {
                let Ok(mut s) = st.try_borrow_mut() else {
                    return false;
                };
                let active_input = s.chrome_ui.active_input;
                if active_input == ChromeFocusedInput::None {
                    // Handle native Speed Dial form / workspace popover keys & Escape-to-close-folder
                    if vk == VK_ESCAPE.0 && s.speed_dial_ui.form_open {
                        s.speed_dial_ui.close_form();
                        unsafe {
                            let _ = KillTimer(Some(hwnd), CHROME_CARET_TIMER_ID);
                            let _ = InvalidateRect(Some(hwnd), None, false);
                        }
                        return true;
                    }
                    if vk == VK_ESCAPE.0 && s.speed_dial_ui.ws_menu_open {
                        s.speed_dial_ui.close_ws_menu();
                        unsafe {
                            let _ = KillTimer(Some(hwnd), CHROME_CARET_TIMER_ID);
                            let _ = InvalidateRect(Some(hwnd), None, false);
                        }
                        return true;
                    }
                    if vk == VK_ESCAPE.0 && s.speed_dial_ui.folder_renaming {
                        s.speed_dial_ui.cancel_folder_rename();
                        unsafe {
                            let _ = KillTimer(Some(hwnd), CHROME_CARET_TIMER_ID);
                            let _ = InvalidateRect(Some(hwnd), None, false);
                        }
                        return true;
                    }
                    if (s.speed_dial_ui.form_open
                        || s.speed_dial_ui.ws_menu_open
                        || s.speed_dial_ui.folder_renaming)
                        && s.speed_dial_ui.focused_field != crate::speed_dial_ui::SdFormField::None
                    {
                        if s.speed_dial_ui.form_open && vk == VK_TAB.0 {
                            s.speed_dial_ui.cycle_field(shift);
                            unsafe {
                                let _ = InvalidateRect(Some(hwnd), None, false);
                            }
                            return true;
                        }
                        if vk == VK_RETURN.0 {
                            if s.speed_dial_ui.folder_renaming
                                && s.speed_dial_ui.focused_field
                                    == crate::speed_dial_ui::SdFormField::FolderRename
                            {
                                if let Some((old_name, new_name)) =
                                    s.speed_dial_ui.commit_folder_rename()
                                {
                                    enqueue_event(AppEvent::SpeedDialRenameFolder {
                                        old_name,
                                        new_name,
                                    });
                                }
                                unsafe {
                                    let _ = KillTimer(Some(hwnd), CHROME_CARET_TIMER_ID);
                                    let _ = InvalidateRect(Some(hwnd), None, false);
                                }
                                return true;
                            }
                            if s.speed_dial_ui.ws_menu_open
                                && s.speed_dial_ui.focused_field
                                    == crate::speed_dial_ui::SdFormField::WorkspaceNew
                            {
                                let name = s.speed_dial_ui.ws_new_input.text.trim().to_string();
                                if !name.is_empty() {
                                    s.speed_dial_ui.close_ws_menu();
                                    unsafe {
                                        let _ = KillTimer(Some(hwnd), CHROME_CARET_TIMER_ID);
                                        let _ = InvalidateRect(Some(hwnd), None, false);
                                    }
                                    enqueue_event(AppEvent::CreateWorkspace(name));
                                }
                                return true;
                            }
                            let url = s.speed_dial_ui.url_input.text.trim().to_string();
                            if !url.is_empty() {
                                let title = s.speed_dial_ui.title_input.text.trim().to_string();
                                let folder = s.speed_dial_ui.folder_input.text.trim().to_string();
                                if let Some(id) = s.speed_dial_ui.editing_id {
                                    enqueue_event(AppEvent::SpeedDialEdit { id, title, url, folder });
                                } else {
                                    enqueue_event(AppEvent::SpeedDialAdd { title, url, folder });
                                }
                                s.speed_dial_ui.close_form();
                                unsafe {
                                    let _ = KillTimer(Some(hwnd), CHROME_CARET_TIMER_ID);
                                    let _ = InvalidateRect(Some(hwnd), None, false);
                                }
                            }
                            return true;
                        }
                        if let Some(inp) = s.speed_dial_ui.active_input_mut() {
                            let handled = if ctrl && vk == b'A' as u16 {
                                inp.select_all();
                                true
                            } else if ctrl && vk == b'C' as u16 {
                                inp.copy_to_clipboard(hwnd);
                                return true;
                            } else if ctrl && vk == b'X' as u16 {
                                inp.cut_to_clipboard(hwnd)
                            } else if ctrl && vk == b'V' as u16 {
                                inp.paste_from_clipboard(hwnd)
                            } else if vk == VK_BACK.0 {
                                inp.backspace(ctrl);
                                true
                            } else if vk == VK_DELETE.0 {
                                inp.delete(ctrl);
                                true
                            } else if vk == VK_LEFT.0 {
                                inp.move_left(shift, ctrl);
                                true
                            } else if vk == VK_RIGHT.0 {
                                inp.move_right(shift, ctrl);
                                true
                            } else if vk == VK_HOME.0 {
                                inp.move_home(shift);
                                true
                            } else if vk == VK_END.0 {
                                inp.move_end(shift);
                                true
                            } else {
                                false
                            };
                            if handled {
                                unsafe {
                                    let _ = InvalidateRect(Some(hwnd), None, false);
                                }
                                return true;
                            }
                        }
                    } else if vk == VK_ESCAPE.0 && s.speed_dial_ui.open_folder.is_some() {
                        s.speed_dial_ui.close_folder_popout();
                        unsafe {
                            let _ = InvalidateRect(Some(hwnd), None, false);
                        }
                        return true;
                    } else if !ctrl
                        && !alt
                        && !shift
                        && !s.speed_dial_ui.form_open
                        && !s.speed_dial_ui.ws_menu_open
                        && !s.speed_dial_ui.folder_renaming
                        && !s.speed_dial_ui.hit_boxes.is_empty()
                        && (b'1' as u16..=b'9' as u16).contains(&vk)
                    {
                        let idx = (vk - b'1' as u16) as usize;
                        if let Some(act) = s.speed_dial_ui.root_shortcuts.get(idx).cloned() {
                            match act {
                                crate::speed_dial_ui::SdHitAction::Tile(_, url) => {
                                    enqueue_event(AppEvent::NavigateInput(url));
                                }
                                crate::speed_dial_ui::SdHitAction::Folder(name) => {
                                    if s.speed_dial_ui.open_folder.as_deref() == Some(name.as_str()) {
                                        s.speed_dial_ui.close_folder_popout();
                                    } else {
                                        s.speed_dial_ui.open_folder_popout(name);
                                    }
                                    unsafe {
                                        let _ = InvalidateRect(Some(hwnd), None, false);
                                    }
                                }
                                _ => {}
                            }
                            return true;
                        }
                    }
                    return false;
                }
                let omni_rect = s.chrome_ui.omnibox_rect_dip;
                if vk == VK_ESCAPE.0 {
                    s.chrome_ui.blur_all_inputs();
                    unsafe {
                        let _ = KillTimer(Some(hwnd), CHROME_CARET_TIMER_ID);
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                    enqueue_event(AppEvent::HideOverlay);
                    return true;
                }
                if vk == VK_RETURN.0 {
                    match active_input {
                        ChromeFocusedInput::Omnibox => {
                            let val = s.chrome_ui.omnibox.text.clone();
                            s.chrome_ui.blur_all_inputs();
                            unsafe {
                                let _ = KillTimer(Some(hwnd), CHROME_CARET_TIMER_ID);
                                let _ = InvalidateRect(Some(hwnd), None, false);
                            }
                            enqueue_event(AppEvent::OmniboxSubmit(val));
                        }
                        ChromeFocusedInput::DevWidth | ChromeFocusedInput::DevHeight => {
                            let cur = s
                                .tabs
                                .iter()
                                .find(|t| t.id == s.active_tab_id)
                                .and_then(|t| t.dev_state.effective_viewport_dims())
                                .map(|(w, h, _, _)| (w, h))
                                .unwrap_or((390, 844));
                            let w = s
                                .chrome_ui
                                .dev_width_input
                                .text
                                .trim()
                                .parse::<u32>()
                                .unwrap_or(cur.0)
                                .clamp(200, 3000);
                            let h = s
                                .chrome_ui
                                .dev_height_input
                                .text
                                .trim()
                                .parse::<u32>()
                                .unwrap_or(cur.1)
                                .clamp(200, 2400);
                            s.chrome_ui.blur_all_inputs();
                            unsafe {
                                let _ = KillTimer(Some(hwnd), CHROME_CARET_TIMER_ID);
                                let _ = InvalidateRect(Some(hwnd), None, false);
                            }
                            enqueue_event(AppEvent::SetTabViewportDimensions {
                                width: w,
                                height: h,
                            });
                        }
                        ChromeFocusedInput::None => {}
                    }
                    return true;
                }
                if active_input == ChromeFocusedInput::Omnibox {
                    if vk == VK_DOWN.0 {
                        enqueue_event(AppEvent::OmniboxMove(1));
                        return true;
                    }
                    if vk == VK_UP.0 {
                        enqueue_event(AppEvent::OmniboxMove(-1));
                        return true;
                    }
                }
                let mut text_changed = false;
                let mut dirty = false;
                if let Some(inp) = s.chrome_ui.active_text_input_mut() {
                    if ctrl && vk == b'A' as u16 {
                        inp.select_all();
                        dirty = true;
                    } else if ctrl && vk == b'C' as u16 {
                        inp.copy_to_clipboard(hwnd);
                        return true;
                    } else if ctrl && vk == b'X' as u16 {
                        if inp.cut_to_clipboard(hwnd) {
                            text_changed = true;
                            dirty = true;
                        } else {
                            return true;
                        }
                    } else if ctrl && vk == b'V' as u16 {
                        if inp.paste_from_clipboard(hwnd) {
                            text_changed = true;
                            dirty = true;
                        } else {
                            return true;
                        }
                    } else if vk == VK_BACK.0 {
                        text_changed = inp.backspace(ctrl);
                        dirty = true;
                    } else if vk == VK_DELETE.0 {
                        text_changed = inp.delete(ctrl);
                        dirty = true;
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
                    } else {
                        return false;
                    }
                }
                if text_changed && active_input == ChromeFocusedInput::Omnibox {
                    enqueue_event(AppEvent::OmniboxQuery {
                        query: s.chrome_ui.omnibox.text.clone(),
                        left: omni_rect.0,
                        width: (omni_rect.2 - omni_rect.0).max(320.0),
                        allow_autocomplete: false,
                    });
                }
                if dirty {
                    unsafe {
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                }
                true
            })
            .unwrap_or(false);
            if handled_input {
                return LRESULT(0);
            }
            if ctrl && shift && !alt && vk == VK_V.0 {
                enqueue_event(AppEvent::OpenClipboardViewer);
                return LRESULT(0);
            }
            if vk == windows::Win32::UI::Input::KeyboardAndMouse::VK_F2.0 && !ctrl && !shift && !alt {
                let sd_typing = with_app_state(|st| {
                    st.try_borrow().ok().is_some_and(|s| {
                        s.chrome_ui.active_input == ChromeFocusedInput::None
                            && (s.speed_dial_ui.form_open
                                || s.speed_dial_ui.ws_menu_open
                                || s.speed_dial_ui.folder_renaming)
                            && s.speed_dial_ui.focused_field
                                != crate::speed_dial_ui::SdFormField::None
                    })
                })
                .unwrap_or(false);
                if sd_typing {
                    return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
                }
            }
            if crate::webview::handle_accelerator_key(vk, ctrl, shift, alt) {
                return LRESULT(0);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }

        WM_CHAR => {
            let ch_u16 = wparam.0 as u16;
            if let Some(ch) = char::from_u32(ch_u16 as u32) {
                if !ch.is_control() {
                    let repaint = with_app_state(|st| {
                        let Ok(mut s) = st.try_borrow_mut() else {
                            return false;
                        };
                        let active_input = s.chrome_ui.active_input;
                        if active_input == ChromeFocusedInput::None {
                            if s.speed_dial_ui.form_open
                                || s.speed_dial_ui.ws_menu_open
                                || s.speed_dial_ui.folder_renaming
                            {
                                if let Some(inp) = s.speed_dial_ui.active_input_mut() {
                                    let s_ins = ch.to_string();
                                    inp.insert_str(&s_ins);
                                    return true;
                                }
                            }
                            return false;
                        }
                        if matches!(
                            active_input,
                            ChromeFocusedInput::DevWidth | ChromeFocusedInput::DevHeight
                        ) && !ch.is_ascii_digit()
                        {
                            return false;
                        }
                        let omni_rect = s.chrome_ui.omnibox_rect_dip;
                        let s_ins = ch.to_string();
                        if let Some(inp) = s.chrome_ui.active_text_input_mut() {
                            inp.insert_str(&s_ins);
                        }
                        if active_input == ChromeFocusedInput::Omnibox {
                            enqueue_event(AppEvent::OmniboxQuery {
                                query: s.chrome_ui.omnibox.text.clone(),
                                left: omni_rect.0,
                                width: (omni_rect.2 - omni_rect.0).max(320.0),
                                allow_autocomplete: !ch.is_whitespace(),
                            });
                        }
                        true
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

        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let mut rc = RECT::default();
            unsafe {
                let _ = BeginPaint(hwnd, &mut ps);
                let _ = GetClientRect(hwnd, &mut rc);
            }
            let width = (rc.right - rc.left).max(1);
            let height = (rc.bottom - rc.top).max(1);
            let active_drag = STAGE_DRAG_STATE.with(|c| {
                c.borrow()
                    .as_ref()
                    .filter(|(h, _)| *h == hwnd.0 as isize)
                    .map(|(_, d)| (d.axis, d.last_w, d.last_h))
            });
            let split_dragging = SPLIT_DRAG_HWND.with(|c| c.get() == hwnd.0 as isize);
            with_app_state(|st| {
                paint_window_d2d(st, hwnd, width, height, active_drag, split_dragging);
            });
            FIRST_D2D_PAINT_HWNDS.with(|s| {
                s.borrow_mut().insert(hwnd.0 as isize);
            });
            unsafe {
                let _ = EndPaint(hwnd, &ps);
            }
            LRESULT(0)
        }

        WM_SIZE => {
            with_app_state(|st| {
                hide_overlay_without_focus(st);
                crate::app::hide_extension_popup(st);
                layout_webviews(st);
                crate::toast::sync_toast(st);
                push_chrome_state(st);
                let sz = wparam.0 as u32;
                if (sz == SIZE_MAXIMIZED || sz == SIZE_RESTORED)
                    && unsafe { !IsIconic(hwnd).as_bool() }
                {
                    if let Ok(s) = st.try_borrow() {
                        if !s.tabs.is_empty() {
                            save_current_window_placement(hwnd, &s);
                        }
                    }
                    crate::app::save_session_now(st);
                }
            });
            LRESULT(0)
        }

        WM_EXITSIZEMOVE => {
            with_app_state(|st| {
                if let Ok(s) = st.try_borrow() {
                    if !s.tabs.is_empty() {
                        save_current_window_placement(hwnd, &s);
                    }
                }
            });
            LRESULT(0)
        }

        WM_COPYDATA => {
            if lparam.0 != 0 {
                let cds = unsafe { &*(lparam.0 as *const COPYDATASTRUCT) };
                if cds.dwData == EDGY_COPYDATA_NEW_WINDOW {
                    unsafe {
                        if IsIconic(hwnd).as_bool() {
                            let _ = ShowWindow(hwnd, SW_RESTORE);
                        }
                        let _ = SetForegroundWindow(hwnd);
                    }
                    enqueue_event(AppEvent::NewWindow);
                    return LRESULT(1);
                }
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
                crate::app::save_session_immediate(st);
            });
            unsafe {
                let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
            LRESULT(0)
        }

        WM_CLOSE => {
            if CLOSING_HWNDS.with(|s| !s.borrow_mut().insert(hwnd.0 as isize)) {
                return LRESULT(0);
            }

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
                let wp_opt = if is_window_fullscreen(hwnd) {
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
                        crate::app::save_session_immediate(st);
                    } else {
                        st.borrow().storage.delete_session_window(&window_id);
                    }
                }
                let (cookie_wvs, tab_ctrls) = {
                    let mut s = st.borrow_mut();
                    let cw = crate::app::session_cookie_sources(&s);
                    let ctrls: Vec<_> = s
                        .tabs
                        .iter_mut()
                        .filter_map(|t| t.controller.take())
                        .collect();
                    (cw, ctrls)
                };
                Some((cookie_wvs, tab_ctrls))
            })
            .flatten();

            if let Some((cookie_wvs, tab_ctrls)) = teardown {
                for (profile, wv) in cookie_wvs {
                    crate::webview::snapshot_session_cookies_sync(&wv, profile, 250);
                }
                for ctrl in tab_ctrls {
                    unsafe {
                        let _ = ctrl.Close();
                    }
                }
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }

        WM_DISPLAYCHANGE => {
            unsafe {
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_FRAMECHANGED,
                );
                let new_dpi = GetDpiForWindow(hwnd).max(96);
                with_app_state(|st| {
                    st.borrow_mut().dpi = new_dpi;
                    layout_webviews(st);
                    push_chrome_state(st);
                });
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }

        WM_DPICHANGED => {
            let new_dpi = (wparam.0 & 0xFFFF) as u32;
            unsafe {
                if !IsZoomed(hwnd).as_bool() && lparam.0 != 0 {
                    let r = &*(lparam.0 as *const RECT);
                    let _ = SetWindowPos(
                        hwnd,
                        None,
                        r.left,
                        r.top,
                        (r.right - r.left).max(640),
                        (r.bottom - r.top).max(480),
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                } else {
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
            with_app_state(|st| {
                st.borrow_mut().dpi = new_dpi.max(96);
                layout_webviews(st);
            });
            unsafe {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }

        WM_TIMER => {
            if wparam.0 == MAINTENANCE_TIMER_ID {
                enqueue_event(AppEvent::MaintenanceTick);
            } else if wparam.0 == AUTO_REFRESH_TIMER_ID {
                enqueue_event(AppEvent::AutoRefreshTick);
            } else if wparam.0 == CHROME_CARET_TIMER_ID {
                let dirty = with_app_state(|st| {
                    st.try_borrow_mut().ok().is_some_and(|mut s| {
                        s.chrome_ui.tick_caret_blink() || s.speed_dial_ui.tick_caret_blink()
                    })
                })
                .unwrap_or(false);
                if dirty {
                    unsafe {
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                }
            } else if wparam.0 == SESSION_SAVE_TIMER_ID {
                unsafe {
                    let _ = KillTimer(Some(hwnd), SESSION_SAVE_TIMER_ID);
                }
                with_app_state(|st| {
                    crate::app::flush_session_if_dirty(st);
                });
            } else if wparam.0 == SPARE_PREWARM_TIMER_ID {
                unsafe {
                    let _ = KillTimer(Some(hwnd), SPARE_PREWARM_TIMER_ID);
                }
                maybe_prewarm_spare(hwnd);
            } else if wparam.0 == CHROME_TICK_TIMER_ID {
                let dirty = with_app_state(|st| {
                    let Ok(mut s) = st.try_borrow_mut() else {
                        return false;
                    };
                    s.chrome_ui.expire_toast();
                    let mut d = crate::app::tick_downloads(&mut s);
                    if !s.speed_dial_ui.hit_boxes.is_empty() {
                        let cur_min = crate::speed_dial_ui::current_local_minute_key();
                        if s.speed_dial_ui.last_clock_minute != Some(cur_min) {
                            s.speed_dial_ui.last_clock_minute = Some(cur_min);
                            d = true;
                        }
                    }
                    if let Some((tid, x, w, since)) = s.chrome_ui.hover_tab_id {
                        if s.chrome_ui.preview_shown_for != Some(tid)
                            && since.elapsed() >= std::time::Duration::from_millis(420)
                        {
                            s.chrome_ui.preview_shown_for = Some(tid);
                            enqueue_event(AppEvent::TabHoverPreview { tab_id: tid, x, width: w });
                            d = true;
                        }
                    }
                    d
                })
                .unwrap_or(false);
                with_app_state(|st| {
                    let hide = st
                        .try_borrow()
                        .is_ok_and(|s| s.toast_shown && s.chrome_ui.toast.is_none());
                    if hide {
                        crate::toast::sync_toast(st);
                    }
                });
                if dirty {
                    unsafe {
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                }
            }
            LRESULT(0)
        }

        WM_APP_CHROME_VSYNC => {
            ack_chrome_vsync(hwnd);
            let still_anim = with_app_state(|st| {
                st.try_borrow_mut().ok().is_some_and(|mut s| {
                    let tab_anim = s.chrome_ui.step_tab_animations();
                    let sd_anim = s.speed_dial_ui.step_animations();
                    tab_anim || sd_anim
                })
            })
            .unwrap_or(false);
            unsafe {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            if !still_anim {
                stop_chrome_vsync(hwnd);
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
            let h_raw = hwnd.0 as isize;
            let (ov_hwnd, ext_popup_hwnd, ext_popup_ctrl) = with_window_state(hwnd, |st| {
                let mut s = st.borrow_mut();
                (s.overlay_hwnd, s.ext_popup_hwnd, s.ext_popup_controller.take())
            })
            .unwrap_or_default();
            CLOSING_HWNDS.with(|s| {
                s.borrow_mut().remove(&h_raw);
            });
            FIRST_D2D_PAINT_HWNDS.with(|s| {
                s.borrow_mut().remove(&h_raw);
            });
            MOUSE_TRACKING_HWNDS.with(|s| {
                s.borrow_mut().remove(&h_raw);
            });
            if let Ok(mut s) = OUR_HWNDS.lock() {
                s.remove(&h_raw);
            }
            set_window_fullscreen(hwnd, false);
            remove_chrome_vsync(hwnd);
            remove_main_target(hwnd);
            if ov_hwnd.0 as isize != 0 {
                crate::overlay::remove_overlay_vsync(ov_hwnd);
                crate::overlay_ui::remove_overlay_target(ov_hwnd);
                unsafe {
                    let _ = DestroyWindow(ov_hwnd);
                }
            }
            if let Some(ctrl) = ext_popup_ctrl {
                unsafe {
                    let _ = ctrl.Close();
                }
            }
            if ext_popup_hwnd.0 as isize != 0 {
                unsafe {
                    let _ = DestroyWindow(ext_popup_hwnd);
                }
            }
            unsafe {
                let _ = KillTimer(Some(hwnd), MAINTENANCE_TIMER_ID);
                let _ = KillTimer(Some(hwnd), AUTO_REFRESH_TIMER_ID);
                let _ = KillTimer(Some(hwnd), CHROME_CARET_TIMER_ID);
                let _ = KillTimer(Some(hwnd), CHROME_TICK_TIMER_ID);
                let _ = KillTimer(Some(hwnd), SESSION_SAVE_TIMER_ID);
                let _ = KillTimer(Some(hwnd), SPARE_PREWARM_TIMER_ID);
            }
            let remaining = unregister_window_state(hwnd, ov_hwnd);
            if remaining == 0 {
                close_spare_webview();
                crate::share::close_host();
                sync_pdf_mouse_hook(false);
                unsafe {
                    PostQuitMessage(0);
                }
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
    static SHARED_CTX: RefCell<Option<SharedBrowserContext>> = const { RefCell::new(None) };
    static CHROME_VSYNC_MAP: RefCell<HashMap<isize, crate::d2d::VsyncTicker>> = RefCell::new(HashMap::new());
    static STAGE_DRAG_STATE: RefCell<Option<(isize, StageDragState)>> = const { RefCell::new(None) };
    static SPLIT_DRAG_HWND: Cell<isize> = const { Cell::new(0) };
    static CLOSING_HWNDS: RefCell<HashSet<isize>> = RefCell::new(HashSet::new());
    static FIRST_D2D_PAINT_HWNDS: RefCell<HashSet<isize>> = RefCell::new(HashSet::new());
    static MOUSE_TRACKING_HWNDS: RefCell<HashSet<isize>> = RefCell::new(HashSet::new());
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

    #[test]
    fn maximized_client_rect_stays_within_proposed_monitor_rect() {
        let proposed_mon2 = RECT {
            left: 2552,
            top: -8,
            right: 4488,
            bottom: 1040,
        };
        let work_mon2 = RECT {
            left: 2560,
            top: 0,
            right: 4480,
            bottom: 1032,
        };
        let ok = compute_maximized_client_rect(proposed_mon2, work_mon2, 8, 8);
        assert_eq!(
            (ok.left, ok.top, ok.right, ok.bottom),
            (2560, 0, 4480, 1032)
        );

        // Even if a stale monitor work area from Monitor 1 is passed, never place client rect outside proposed.
        let proposed_strict_mon2 = RECT {
            left: 2560,
            top: -8,
            right: 4488,
            bottom: 1040,
        };
        let stale_mon1 = RECT {
            left: 0,
            top: 0,
            right: 2560,
            bottom: 1392,
        };
        let fallback = compute_maximized_client_rect(proposed_strict_mon2, stale_mon1, 8, 8);
        assert!(fallback.left >= proposed_strict_mon2.left);
        assert!(fallback.top >= proposed_strict_mon2.top);
        assert!(fallback.right <= proposed_strict_mon2.right);
        assert!(fallback.bottom <= proposed_strict_mon2.bottom);
    }

}
