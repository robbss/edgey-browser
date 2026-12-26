use crate::adblock::AdblockService;
use crate::app::{enqueue_event, enqueue_event_for, enter_window_scope, parse_content_message, AppEvent};
use crate::omnibox::{
    extract_host, BOOKMARKS_URL, READ_LATER_URL, DOWNLOADS_URL, EXTENSIONS_URL, HISTORY_URL, NEWTAB_URL,
    PASSWORDS_URL, SETTINGS_URL, VIEWER_URL,
};
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, AtomicU8, Ordering};
use std::sync::Arc;
use webview2_com::Microsoft::Web::WebView2::Win32::{
    ICoreWebView2File, ICoreWebView2WebMessageReceivedEventArgs,
    ICoreWebView2WebMessageReceivedEventArgs2,
    CreateCoreWebView2EnvironmentWithOptions, ICoreWebView2, ICoreWebView2BrowserExtension,
    ICoreWebView2BrowserExtensionList, ICoreWebView2Controller, ICoreWebView2Controller2,
    ICoreWebView2Controller3,
    ICoreWebView2CookieList, ICoreWebView2DownloadOperation, ICoreWebView2Environment,
    ICoreWebView2Environment10, ICoreWebView2Environment5, ICoreWebView2Environment9,
    ICoreWebView2Profile7, ICoreWebView2Settings, ICoreWebView2Settings2, ICoreWebView2Settings4,
    ICoreWebView2Settings8, ICoreWebView2_11,
    ICoreWebView2_13, ICoreWebView2_15, ICoreWebView2_19, ICoreWebView2_2, ICoreWebView2_3,
    ICoreWebView2_4, ICoreWebView2_8,
    COREWEBVIEW2_BROWSER_PROCESS_EXIT_KIND_NORMAL, COREWEBVIEW2_COLOR,
    COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_COMMAND, COREWEBVIEW2_CONTEXT_MENU_TARGET_KIND,
    COREWEBVIEW2_CONTEXT_MENU_TARGET_KIND_IMAGE, COREWEBVIEW2_CONTEXT_MENU_TARGET_KIND_PAGE, COREWEBVIEW2_CONTEXT_MENU_TARGET_KIND_SELECTED_TEXT, ICoreWebView2ContextMenuItemCollection,
    COREWEBVIEW2_COOKIE_SAME_SITE_KIND, COREWEBVIEW2_COOKIE_SAME_SITE_KIND_LAX,
    COREWEBVIEW2_COOKIE_SAME_SITE_KIND_NONE, COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON,
    COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_PAUSED, COREWEBVIEW2_DOWNLOAD_STATE_COMPLETED,
    COREWEBVIEW2_DOWNLOAD_STATE_INTERRUPTED, COREWEBVIEW2_FAVICON_IMAGE_FORMAT_PNG,
    COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN, COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN,
    COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL,
    COREWEBVIEW2_PREFERRED_COLOR_SCHEME_DARK,
    COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED,
    COREWEBVIEW2_PROCESS_FAILED_KIND_FRAME_RENDER_PROCESS_EXITED,
    COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED,
    COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE,
    COREWEBVIEW2_WEB_RESOURCE_CONTEXT,
    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT,
    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FONT, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_IMAGE,
    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_MEDIA, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_OTHER,
    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_PING, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_SCRIPT,
    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_STYLESHEET, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_WEBSOCKET,
    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_XML_HTTP_REQUEST,
};
use webview2_com::Microsoft::Web::WebView2::Win32::{
    ICoreWebView2PermissionRequestedEventArgs3, COREWEBVIEW2_PERMISSION_KIND,
    COREWEBVIEW2_PERMISSION_STATE_DENY,
};
use webview2_com::{
    PermissionRequestedEventHandler, AcceleratorKeyPressedEventHandler, AddScriptToExecuteOnDocumentCreatedCompletedHandler,
    BrowserExtensionEnableCompletedHandler, BrowserExtensionRemoveCompletedHandler,
    BrowserProcessExitedEventHandler, BytesReceivedChangedEventHandler,
    CallDevToolsProtocolMethodCompletedHandler, ContainsFullScreenElementChangedEventHandler,
    ContentLoadingEventHandler, DOMContentLoadedEventHandler,
    ContextMenuRequestedEventHandler, CoreWebView2EnvironmentOptions,
    CreateCoreWebView2ControllerCompletedHandler, CreateCoreWebView2EnvironmentCompletedHandler,
    CustomItemSelectedEventHandler, DevToolsProtocolEventReceivedEventHandler,
    DocumentTitleChangedEventHandler,
    DownloadStartingEventHandler, FaviconChangedEventHandler,
    FocusChangedEventHandler, GetCookiesCompletedHandler, GetFaviconCompletedHandler,
    IsDocumentPlayingAudioChangedEventHandler,
    NavigationCompletedEventHandler, NavigationStartingEventHandler,
    NewWindowRequestedEventHandler, ProcessFailedEventHandler,
    ProfileAddBrowserExtensionCompletedHandler,
    ProfileGetBrowserExtensionsCompletedHandler, SourceChangedEventHandler,
    StateChangedEventHandler, WebMessageReceivedEventHandler, WebResourceRequestedEventHandler,
    WindowCloseRequestedEventHandler, take_pwstr,
};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, VK_0, VK_ADD, VK_CONTROL, VK_D, VK_ESCAPE, VK_F, VK_F11, VK_F2, VK_F5, VK_H, VK_J,
    VK_K, VK_L,
    VK_LEFT, VK_LMENU, VK_M, VK_MBUTTON, VK_MENU, VK_N, VK_NUMPAD0, VK_O, VK_OEM_5, VK_OEM_COMMA, VK_OEM_MINUS, VK_OEM_PLUS, VK_P,
    VK_R, VK_RIGHT, VK_RMENU, VK_S, VK_SHIFT, VK_SUBTRACT, VK_T, VK_TAB, VK_V, VK_W, VK_X,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, PeekMessageW, PostQuitMessage, TranslateMessage, MSG, PM_REMOVE, WM_QUIT,
};
use windows_core::{Interface, HSTRING, PCWSTR};

const SETTINGS_HTML: &str = include_str!("../assets/settings.html");
const DOWNLOADS_HTML: &str = include_str!("../assets/downloads.html");
const HISTORY_HTML: &str = include_str!("../assets/history.html");
const BOOKMARKS_HTML: &str = include_str!("../assets/bookmarks.html");
const READ_LATER_HTML: &str = include_str!("../assets/readlater.html");
const PASSWORDS_HTML: &str = include_str!("../assets/passwords.html");
const EXTENSIONS_HTML: &str = include_str!("../assets/extensions.html");
const VIEWER_HTML: &str = r#"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="UTF-8" />
<title>Clipboard Viewer</title>
<style>
  html, body { margin: 0; padding: 0; background: #0c0e13; color: #e2e8f0; font-family: "Segoe UI", system-ui, sans-serif; }
  #__edgey_clip { margin: 0; padding: 20px; white-space: pre-wrap; word-break: break-word; }
</style>
</head>
<body>
<pre id="__edgey_clip"></pre>
<script>
(() => {
  const pre = document.getElementById("__edgey_clip");
  const wv = window.chrome && window.chrome.webview;
  if (!wv) return;
  let received = false;
  wv.addEventListener("message", (e) => {
    if (received || typeof e.data !== "string") return;
    received = true;
    pre.textContent = e.data;
    window.__edgeyViewerClipboard = true;
    try { wv.postMessage("__EDGEY_TOKEN__" + JSON.stringify({ type: "viewer_payload_ready" })); } catch (_) {}
  });
  try { wv.postMessage("__EDGEY_TOKEN__" + JSON.stringify({ type: "viewer_shell_ready" })); } catch (_) {}
})();
</script>
</body>
</html>"#;
const GESTURE_JS: &str = include_str!("../assets/gesture_inject.js");
const AUTOFILL_JS: &str = include_str!("../assets/autofill_inject.js");
const ZAPPER_JS: &str = include_str!("../assets/zapper_inject.js");
const READER_JS: &str = concat!(
    "(() => {\n",
    include_str!("../assets/article.js"),
    include_str!("../assets/reader_inject.js"),
    "\n})();"
);
const PIP_JS: &str = include_str!("../assets/pip.js");
/// Tells Edgey while a video floats, also when it was started from the video's own menu.
const PIP_WATCH_JS: &str = r#"if (window === top) for (const [name, enabled] of [["enterpictureinpicture", true], ["leavepictureinpicture", false]])
  addEventListener(name, () => { try { chrome.webview.postMessage(JSON.stringify({ type: "pip_state", enabled })); } catch (_) {} }, true);"#;
const FORMAT_JS: &str = include_str!("../assets/format_inject.js");
const RECORDER_JS: &str = include_str!("../assets/recorder_inject.js");
const POPUP_SHIELD_JS: &str = include_str!("../assets/popup_shield_inject.js");
const GENERIC_HIDE_JS: &str = include_str!("../assets/generic_hide_inject.js");
const CWS_INJECT_JS: &str = include_str!("../assets/cws_inject.js");

static EXTENSIONS_RUNTIME_ENABLED: AtomicBool = AtomicBool::new(true);
static USING_ALT_UDF: AtomicBool = AtomicBool::new(false);
static PRIMARY_UDF_RETRY_COUNT: AtomicU8 = AtomicU8::new(0);
const MAX_WEBVIEW_LOG_BYTES: u64 = 256 * 1024;

pub fn extensions_runtime_enabled() -> bool {
    EXTENSIONS_RUNTIME_ENABLED.load(Ordering::Acquire)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebViewProcessFailureKind {
    BrowserProcessExited,
    RenderProcessExited,
    RenderProcessUnresponsive,
    FrameRenderProcessExited,
    Other(i32),
}

fn map_process_failed_kind(
    kind: webview2_com::Microsoft::Web::WebView2::Win32::COREWEBVIEW2_PROCESS_FAILED_KIND,
) -> WebViewProcessFailureKind {
    if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED {
        WebViewProcessFailureKind::BrowserProcessExited
    } else if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED {
        WebViewProcessFailureKind::RenderProcessExited
    } else if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE {
        WebViewProcessFailureKind::RenderProcessUnresponsive
    } else if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_FRAME_RENDER_PROCESS_EXITED {
        WebViewProcessFailureKind::FrameRenderProcessExited
    } else {
        WebViewProcessFailureKind::Other(kind.0)
    }
}

/// Returns `true` when an HRESULT indicates the WebView2 controller, WebView, or
/// underlying Chromium browser process has closed, disconnected, or entered an invalid state.
pub fn is_webview_dead_hr(hr: i32) -> bool {
    matches!(
        hr as u32,
        0x8007139F // ERROR_INVALID_STATE
            | 0x80000013 // RO_E_CLOSED
            | 0x800706BA // RPC_S_SERVER_UNAVAILABLE
            | 0x800706BE // RPC_S_CALL_FAILED
            | 0x80010108 // RPC_E_DISCONNECTED
            | 0x80070006 // E_HANDLE
    )
}

pub fn is_controller_alive(controller: &ICoreWebView2Controller) -> bool {
    let mut vis = windows_core::BOOL(0);
    unsafe { controller.IsVisible(&mut vis) }.is_ok()
}

pub fn is_webview_alive(webview: &ICoreWebView2) -> bool {
    let mut can_back = windows_core::BOOL(0);
    unsafe { webview.CanGoBack(&mut can_back) }.is_ok()
}

pub fn current_webview_profile_dir() -> std::path::PathBuf {
    let base = crate::gestures::default_config_dir();
    if USING_ALT_UDF.load(Ordering::Acquire) {
        base.join("profile_sidebyside")
    } else {
        base.join("profile")
    }
}

pub fn is_using_alt_udf() -> bool {
    USING_ALT_UDF.load(Ordering::Acquire)
}

pub fn log_webview_error(msg: &str) {
    eprintln!("[edgey] {msg}");
    let log_dir = crate::gestures::default_config_dir();
    let _ = std::fs::create_dir_all(&log_dir);
    let path = log_dir.join("webview_errors.log");
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let line = format!("[{ts}] [pid={}] {msg}\r\n", std::process::id());
    let truncate = std::fs::metadata(&path)
        .map(|m| m.len() > MAX_WEBVIEW_LOG_BYTES)
        .unwrap_or(false);
    if truncate {
        let _ = std::fs::write(&path, line);
    } else if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        use std::io::Write;
        let _ = f.write_all(line.as_bytes());
    }
}

pub(crate) fn guard_com_callback<F: FnOnce() -> windows_core::Result<()>>(
    label: &'static str,
    f: F,
) -> windows_core::Result<()> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(res) => res,
        Err(_) => {
            log_webview_error(&format!(
                "Recovered from panic in WebView2 COM callback '{label}' (see panic hook entry above)"
            ));
            Ok(())
        }
    }
}

pub fn build_webview_args(doh_template_url: Option<&str>) -> String {
    let mut args = String::from(
        "--disable-background-networking \
         --disable-component-update \
         --disable-default-apps \
         --disable-domain-reliability \
         --disable-sync \
         --no-default-browser-check \
         --disable-features=msEdgeAutofillServerCommunication,msEdgePasswordManagerUI",
    );
    if let Some(tpl) = doh_template_url {
        args.push_str(&format!(
            " --dns-over-https-mode=secure --dns-over-https-templates={tpl}"
        ));
    }
    args
}

pub fn default_webview_profile_dir() -> std::path::PathBuf {
    let base = crate::gestures::default_config_dir();
    if crate::window::has_other_process_edgey_window() {
        USING_ALT_UDF.store(true, Ordering::Release);
        base.join("profile_sidebyside")
    } else {
        USING_ALT_UDF.store(false, Ordering::Release);
        base.join("profile")
    }
}

pub fn next_primary_udf_recovery(
    doh_template_url: Option<&str>,
) -> Option<(std::path::PathBuf, String, bool, bool, u64)> {
    let base = crate::gestures::default_config_dir();
    let args = build_webview_args(doh_template_url);
    let has_other = crate::window::has_other_process_edgey_window();
    let already_alt = USING_ALT_UDF.load(Ordering::Acquire);
    let (dir_opt, delay_ms) = select_recovery_udf(&base, has_other, already_alt, &PRIMARY_UDF_RETRY_COUNT, std::process::id());
    dir_opt.map(|dir| {
        if dir != base.join("profile") {
            USING_ALT_UDF.store(true, Ordering::Release);
        }
        (dir, args, true, true, delay_ms)
    })
}

fn select_recovery_udf(
    base: &Path,
    has_other_edgey: bool,
    already_alt: bool,
    retry_counter: &AtomicU8,
    pid: u32,
) -> (Option<std::path::PathBuf>, u64) {
    if has_other_edgey && !already_alt {
        retry_counter.store(2, Ordering::Release);
        return (Some(base.join("profile_sidebyside")), 0);
    }
    let attempt = retry_counter.fetch_add(1, Ordering::AcqRel);
    match attempt {
        0 | 1 => {
            let dir = if already_alt {
                base.join("profile_sidebyside")
            } else {
                base.join("profile")
            };
            (Some(dir), 750)
        }
        2 => (Some(base.join(format!("profile_sidebyside_{pid}"))), 0),
        _ => (None, 0),
    }
}

pub fn create_webview_environment(
    hwnd: HWND,
    user_data_dir: &Path,
    doh_template_url: Option<&str>,
) {
    PRIMARY_UDF_RETRY_COUNT.store(0, Ordering::Release);
    let _ = std::fs::create_dir_all(user_data_dir);
    let args = build_webview_args(doh_template_url);
    create_webview_environment_attempt(hwnd, user_data_dir.to_path_buf(), args, true, true);
}

pub(crate) fn create_webview_environment_attempt(
    hwnd: HWND,
    user_data_dir: std::path::PathBuf,
    args: String,
    enable_extensions: bool,
    retry_without_args: bool,
) {
    let user_data_h = HSTRING::from(user_data_dir.to_string_lossy().as_ref());
    let options = CoreWebView2EnvironmentOptions::default();
    unsafe {
        if !args.is_empty() {
            options.set_additional_browser_arguments(args.clone());
        }
        options.set_are_browser_extensions_enabled(enable_extensions);
    }

    let hwnd_raw = hwnd.0 as isize;
    let dir_cb = user_data_dir.clone();
    let args_cb = args.clone();
    let handler = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(
        move |result, env| {
        guard_com_callback("CreateCoreWebView2EnvironmentCompletedHandler", || {
            let target_hwnd = HWND(hwnd_raw as *mut _);
            if result.is_ok() {
                if let Some(env) = env {
                    EXTENSIONS_RUNTIME_ENABLED.store(enable_extensions, Ordering::Release);
                    if let Ok(env5) = env.cast::<ICoreWebView2Environment5>() {
                        let exited_handler = BrowserProcessExitedEventHandler::create(Box::new(
                            move |_, args| {
                                guard_com_callback("BrowserProcessExitedEventHandler", || {
                                    let mut kind = webview2_com::Microsoft::Web::WebView2::Win32::COREWEBVIEW2_BROWSER_PROCESS_EXIT_KIND(0);
                                    let mut pid = 0u32;
                                    if let Some(args) = args {
                                        unsafe {
                                            let _ = args.BrowserProcessExitKind(&mut kind);
                                            let _ = args.BrowserProcessId(&mut pid);
                                        }
                                    }
                                    let is_normal = kind == COREWEBVIEW2_BROWSER_PROCESS_EXIT_KIND_NORMAL;
                                    log_webview_error(&format!(
                                        "WebView2 BrowserProcessExited: kind={} pid={pid}",
                                        kind.0
                                    ));
                                    let ev = AppEvent::WebViewBrowserProcessExited {
                                        is_normal_exit: is_normal,
                                        browser_pid: pid,
                                    };
                                    let th = HWND(hwnd_raw as *mut _);
                                    if th.0.is_null() {
                                        enqueue_event(ev);
                                    } else {
                                        enqueue_event_for(th, ev);
                                    }
                                    Ok(())
                                })
                            },
                        ));
                        unsafe {
                            let mut tok = 0i64;
                            let _ = env5.add_BrowserProcessExited(&exited_handler, &mut tok);
                        }
                    }
                    if target_hwnd.0.is_null() {
                        enqueue_event(AppEvent::EnvironmentReady(env));
                    } else {
                        enqueue_event_for(target_hwnd, AppEvent::EnvironmentReady(env));
                    }
                    return Ok(());
                }
            }
            if enable_extensions {
                log_webview_error(&format!(
                    "WebView2 env failed with extensions enabled ({result:?}); scheduling retry without extensions"
                ));
                EXTENSIONS_RUNTIME_ENABLED.store(false, Ordering::Release);
                enqueue_event_for(
                    target_hwnd,
                    AppEvent::RetryWebViewEnvironment {
                        user_data_dir: dir_cb.clone(),
                        args: args_cb.clone(),
                        enable_extensions: false,
                        retry_without_args,
                    },
                );
            } else if retry_without_args {
                log_webview_error(&format!(
                    "WebView2 env failed with custom args ({result:?}); scheduling retry with default options"
                ));
                enqueue_event_for(
                    target_hwnd,
                    AppEvent::RetryWebViewEnvironment {
                        user_data_dir: dir_cb.clone(),
                        args: String::new(),
                        enable_extensions: false,
                        retry_without_args: false,
                    },
                );
            } else {
                let code = result.err().map(|e| e.code().0).unwrap_or(0);
                log_webview_error(&format!("Failed to create WebView2 environment: 0x{:08X}", code as u32));
                if target_hwnd.0.is_null() {
                    enqueue_event(AppEvent::WebViewEnvironmentFailed { hresult: code });
                } else {
                    enqueue_event_for(target_hwnd, AppEvent::WebViewEnvironmentFailed { hresult: code });
                }
            }
            Ok(())
                })
    },
    ));

    let sync_res = unsafe {
        let opts_iface = webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2EnvironmentOptions::from(options);
        CreateCoreWebView2EnvironmentWithOptions(
            PCWSTR::null(),
            &user_data_h,
            &opts_iface,
            &handler,
        )
    };
    if let Err(err) = sync_res {
        if enable_extensions {
            log_webview_error(&format!(
                "Sync WebView2 env creation failed with extensions enabled ({err:?}); retrying without extensions"
            ));
            EXTENSIONS_RUNTIME_ENABLED.store(false, Ordering::Release);
            create_webview_environment_attempt(hwnd, user_data_dir, args, false, retry_without_args);
        } else if retry_without_args {
            log_webview_error(&format!(
                "Sync WebView2 env creation failed with custom args ({err:?}); retrying with default options"
            ));
            create_webview_environment_attempt(hwnd, user_data_dir, String::new(), false, false);
        } else {
            let code = err.code().0;
            log_webview_error(&format!("Failed to create WebView2 environment (sync): {err:?}"));
            if hwnd.0.is_null() {
                enqueue_event(AppEvent::WebViewEnvironmentFailed { hresult: code });
            } else {
                enqueue_event_for(hwnd, AppEvent::WebViewEnvironmentFailed { hresult: code });
            }
        }
    }
}

#[derive(Clone)]
pub struct SpareWebView {
    pub controller: ICoreWebView2Controller,
    pub webview: ICoreWebView2,
    pub tab_id_cell: Arc<AtomicU64>,
    pub owner_hwnd_cell: Arc<AtomicIsize>,
    pub cached_source: Arc<std::sync::RwLock<(String, String)>>,
}

impl std::fmt::Debug for SpareWebView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SpareWebView")
            .field("tab_id", &self.tab_id_cell.load(Ordering::Relaxed))
            .field("owner_hwnd", &self.owner_hwnd_cell.load(Ordering::Relaxed))
            .finish()
    }
}

pub fn prewarm_spare_webview(
    env: &ICoreWebView2Environment,
    host_hwnd: HWND,
    adblock: Rc<AdblockService>,
) {
    let env_for_block = env.clone();
    let owner_raw = host_hwnd.0 as isize;
    let handler = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
        move |result, controller| {
        guard_com_callback("CreateCoreWebView2ControllerCompletedHandler", || {
            if let Err(err) = result {
                let code = err.code().0;
                log_webview_error(&format!(
                    "SpareWebView async controller creation failed: {err:?} (0x{:08X})",
                    code as u32
                ));
                enqueue_event_for(
                    HWND(owner_raw as *mut _),
                    AppEvent::SpareWebViewFailed { hresult: code },
                );
                return Ok(());
            }
            let Some(controller) = controller else {
                log_webview_error("SpareWebView async controller returned None");
                enqueue_event_for(
                    HWND(owner_raw as *mut _),
                    AppEvent::SpareWebViewFailed { hresult: 0 },
                );
                return Ok(());
            };
            let Ok(webview) = (unsafe { controller.CoreWebView2() }) else {
                unsafe {
                    let _ = controller.Close();
                }
                log_webview_error("SpareWebView CoreWebView2() failed");
                enqueue_event_for(
                    HWND(owner_raw as *mut _),
                    AppEvent::SpareWebViewFailed { hresult: 0 },
                );
                return Ok(());
            };
            let tab_id_cell = Arc::new(AtomicU64::new(0));
            let owner_hwnd_cell = Arc::new(AtomicIsize::new(owner_raw));
            let cached_source = Arc::new(std::sync::RwLock::new((String::new(), String::new())));
            attach_webview_handlers(
                &env_for_block,
                &controller,
                &webview,
                tab_id_cell.clone(),
                owner_hwnd_cell.clone(),
                cached_source.clone(),
                adblock.clone(),
                false,
            );
            enqueue_event_for(
                HWND(owner_raw as *mut _),
                AppEvent::SpareWebViewReady(SpareWebView {
                    controller,
                    webview,
                    tab_id_cell,
                    owner_hwnd_cell,
                    cached_source,
                }),
            );
            Ok(())
                })
    },
    ));
    let sync_res = unsafe { env.CreateCoreWebView2Controller(host_hwnd, &handler) };
    if let Err(err) = sync_res {
        let code = err.code().0;
        log_webview_error(&format!(
            "SpareWebView sync controller creation failed: {err:?} (0x{:08X})",
            code as u32
        ));
        enqueue_event_for(host_hwnd, AppEvent::SpareWebViewFailed { hresult: code });
    }
}

pub fn claim_spare_webview(
    spare: SpareWebView,
    target_hwnd: HWND,
    tab_id: u64,
    initial_url: &str,
    auto_dark_hosts: &[String],
) -> (ICoreWebView2Controller, ICoreWebView2) {
    let target_raw = target_hwnd.0 as isize;
    if spare.owner_hwnd_cell.load(Ordering::Acquire) != target_raw {
        unsafe {
            let _ = spare.controller.SetParentWindow(target_hwnd);
        }
        spare.owner_hwnd_cell.store(target_raw, Ordering::Release);
    }
    if let Ok(mut g) = spare.cached_source.write() {
        *g = (initial_url.to_string(), extract_host(initial_url));
    }
    spare.tab_id_cell.store(tab_id, Ordering::Release);
    update_auto_dark_preload(tab_id, &spare.webview, auto_dark_hosts);
    let initial_auto_dark = crate::app::check_site_auto_dark(initial_url);
    if initial_auto_dark {
        set_default_bg_override(&spare.webview, true);
    }
    (spare.controller, spare.webview)
}

/// How a navigation ended.
#[derive(Debug, Clone, Default)]
pub struct NavEnd {
    pub id: u64,
    /// The HTTP status, or 0 if there was no answer.
    pub status: i32,
    /// Why the page did not load.
    pub error: Option<&'static str>,
}

fn nav_error_text(error: webview2_com::Microsoft::Web::WebView2::Win32::COREWEBVIEW2_WEB_ERROR_STATUS) -> &'static str {
    use webview2_com::Microsoft::Web::WebView2::Win32::*;
    match error {
        COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_COMMON_NAME_IS_INCORRECT
        | COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_EXPIRED
        | COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_REVOKED
        | COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_IS_INVALID => "the site's certificate is not valid",
        COREWEBVIEW2_WEB_ERROR_STATUS_CLIENT_CERTIFICATE_CONTAINS_ERRORS => "the client certificate has errors",
        COREWEBVIEW2_WEB_ERROR_STATUS_SERVER_UNREACHABLE => "the server can't be reached",
        COREWEBVIEW2_WEB_ERROR_STATUS_TIMEOUT => "the server did not answer in time",
        COREWEBVIEW2_WEB_ERROR_STATUS_ERROR_HTTP_INVALID_SERVER_RESPONSE => "the server sent an invalid answer",
        COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_ABORTED => "the connection was aborted, which is also what a file download looks like",
        COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_RESET => "the connection was reset",
        COREWEBVIEW2_WEB_ERROR_STATUS_DISCONNECTED => "there is no network connection",
        COREWEBVIEW2_WEB_ERROR_STATUS_CANNOT_CONNECT => "the connection was refused",
        COREWEBVIEW2_WEB_ERROR_STATUS_HOST_NAME_NOT_RESOLVED => "the host name was not found",
        COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED => "the navigation was cancelled",
        COREWEBVIEW2_WEB_ERROR_STATUS_REDIRECT_FAILED => "the redirect failed",
        COREWEBVIEW2_WEB_ERROR_STATUS_VALID_AUTHENTICATION_CREDENTIALS_REQUIRED => "the site needs a login",
        COREWEBVIEW2_WEB_ERROR_STATUS_VALID_PROXY_AUTHENTICATION_REQUIRED => "the proxy needs a login",
        _ => "the page could not be loaded",
    }
}

fn started_navigation_id(
    args: &webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2NavigationStartingEventArgs,
) -> Option<u64> {
    let mut id = 0u64;
    unsafe { args.NavigationId(&mut id) }.is_ok().then_some(id)
}

#[allow(clippy::too_many_arguments)]
fn attach_webview_handlers(
    env_for_block: &ICoreWebView2Environment,
    controller: &ICoreWebView2Controller,
    webview: &ICoreWebView2,
    tab_id_cell: Arc<AtomicU64>,
    owner_hwnd_cell: Arc<AtomicIsize>,
    cached_source: Arc<std::sync::RwLock<(String, String)>>,
    adblock: Rc<AdblockService>,
    is_private: bool,
) {
    set_controller_visible(controller, false);
    set_page_background(controller, false);
    set_dark_color_scheme(webview);
    set_download_folder(webview, &crate::downloads::options().dir);
    configure_content_settings(webview);
    register_accelerators_for(controller, owner_hwnd_cell.clone());

    {
        let tid_c = tab_id_cell.clone();
        let own_c = owner_hwnd_cell.clone();
        let focus_handler = FocusChangedEventHandler::create(Box::new(move |_, _| {
            guard_com_callback("FocusChangedEventHandler", || {
            let tab_id = tid_c.load(Ordering::Acquire);
            if tab_id == 0 {
                return Ok(());
            }
            let owner = HWND(own_c.load(Ordering::Acquire) as *mut _);
            enqueue_event_for(owner, AppEvent::ContentFocused(tab_id));
            Ok(())
                    })
        }));
        unsafe {
            let mut focus_token = 0i64;
            let _ = controller.add_GotFocus(&focus_handler, &mut focus_token);
        }
    }

    unsafe {
        let g_script = HSTRING::from(GESTURE_JS);
        let _ = webview.AddScriptToExecuteOnDocumentCreated(&g_script, None);
        let _ = webview.AddScriptToExecuteOnDocumentCreated(&HSTRING::from(PIP_WATCH_JS), None);
        let p_script = HSTRING::from(POPUP_SHIELD_JS);
        let _ = webview.AddScriptToExecuteOnDocumentCreated(&p_script, None);
        if !is_private {
            let a_script = HSTRING::from(AUTOFILL_JS);
            let _ = webview.AddScriptToExecuteOnDocumentCreated(&a_script, None);
            let v_script = HSTRING::from(VIDEO_RESUME_JS);
            let _ = webview.AddScriptToExecuteOnDocumentCreated(&v_script, None);
            let cws_script = HSTRING::from(CWS_INJECT_JS);
            let _ = webview.AddScriptToExecuteOnDocumentCreated(&cws_script, None);
        }
    }

    let tid_msg = tab_id_cell.clone();
    let own_msg = owner_hwnd_cell.clone();
    let adblock_msg = adblock.clone();
    let msg_handler = WebMessageReceivedEventHandler::create(Box::new(move |sender, args| {
        guard_com_callback("WebMessageReceivedEventHandler", || {
        let tab_id = tid_msg.load(Ordering::Acquire);
        if tab_id == 0 {
            return Ok(());
        }
        let owner = HWND(own_msg.load(Ordering::Acquire) as *mut _);
        let _scope = enter_window_scope(owner);
        if let Some(args) = args {
            let mut pw = windows_core::PWSTR::null();
            if unsafe { args.TryGetWebMessageAsString(&mut pw) }.is_ok() {
                let msg = take_pwstr(pw);
                let mut src = windows_core::PWSTR::null();
                let source = if unsafe { args.Source(&mut src) }.is_ok() {
                    take_pwstr(src)
                } else {
                    String::new()
                };
                if msg.starts_with(PAGE_NAMES_PREFIX) {
                    if let Some(wv) = sender.filter(|_| !adblock_msg.is_tab_paused(tab_id)) {
                        answer_page_names(&wv, &adblock_msg, &msg, &source);
                    }
                    return Ok(());
                }
                if msg.strip_prefix(internal_page_token()) == Some(SHARE_DROP) {
                    if let Some(path) = dropped_file(&args) {
                        enqueue_event(AppEvent::ShareOffer { tab_id, path: Some(path) });
                    }
                    return Ok(());
                }
                parse_content_message(tab_id, &msg, &source);
            }
        }
        Ok(())
            })
    }));

    // Navigations that a newer one replaced: cancelled here to continue at a rewritten address, or
    // still loading when the next began. Their completion reports a failure that says nothing
    // about the newer navigation, such as an HTTPS upgrade.
    let replaced_navs: Rc<std::cell::RefCell<std::collections::HashSet<u64>>> = Rc::default();
    let current_nav: Rc<std::cell::Cell<Option<u64>>> = Rc::default();
    let replaced_navs_start = replaced_navs.clone();
    let current_nav_start = current_nav.clone();
    let tid_nav = tab_id_cell.clone();
    let own_nav = owner_hwnd_cell.clone();
    let cached_src_nav = cached_source.clone();
    let adblock_nav = adblock.clone();
    let nav_start = NavigationStartingEventHandler::create(Box::new(move |sender, args| {
        guard_com_callback("NavigationStartingEventHandler", || {
        let tab_id = tid_nav.load(Ordering::Acquire);
        if tab_id == 0 {
            return Ok(());
        }
        let owner = HWND(own_nav.load(Ordering::Acquire) as *mut _);
        let _scope = enter_window_scope(owner);
        let mut started = (0, String::new());
        if let Some(args) = args {
            let mut pw = windows_core::PWSTR::null();
            if unsafe { args.Uri(&mut pw) }.is_ok() {
                let uri = take_pwstr(pw);
                if crate::torrent::is_magnet_url(&uri) {
                    unsafe {
                        let _ = args.SetCancel(true);
                    }
                    enqueue_event_for(owner, AppEvent::ConfirmTorrent(uri));
                    return Ok(());
                }
                // Cancelling and navigating again would drop a form's POST body.
                let has_body = unsafe { args.RequestHeaders() }.is_ok_and(|h| {
                    let mut found = windows_core::BOOL(0);
                    let name = HSTRING::from("Content-Type");
                    unsafe { h.Contains(&name, &mut found) }.is_ok() && found.as_bool()
                });
                if let Some(cleaned) =
                    crate::app::check_strip_tracking(&uri).filter(|_| !has_body)
                {
                    unsafe {
                        let _ = args.SetCancel(true);
                    }
                    replaced_navs_start.borrow_mut().extend(started_navigation_id(&args));
                    enqueue_event_for(
                        owner,
                        AppEvent::TrackingStrippedNavigate {
                            tab_id,
                            cleaned_url: cleaned,
                        },
                    );
                    return Ok(());
                }
                if let Some(https_url) = crate::app::check_https_upgrade(&uri).filter(|_| !has_body)
                {
                    unsafe {
                        let _ = args.SetCancel(true);
                    }
                    replaced_navs_start.borrow_mut().extend(started_navigation_id(&args));
                    enqueue_event_for(
                        owner,
                        AppEvent::HttpsUpgrade {
                            tab_id,
                            original_http: uri,
                            https_url,
                        },
                    );
                    return Ok(());
                }
                if uri.starts_with("http://") || uri.starts_with("https://") {
                    let (prev_src, prev_host) = cached_src_nav
                        .read()
                        .map(|g| (g.0.clone(), g.1.clone()))
                        .unwrap_or_default();
                    if !prev_host.is_empty()
                        && !prev_src.starts_with("chrome-extension://")
                        && !crate::app::consume_allowed_popup_url(&uri)
                        && !adblock_nav.is_tab_paused(tab_id)
                        && adblock_nav.should_block_top_navigation(&uri, &prev_src, &prev_host)
                    {
                        unsafe {
                            let _ = args.SetCancel(true);
                        }
                        enqueue_event_for(owner, AppEvent::PopupBlocked { tab_id, url: uri });
                        return Ok(());
                    }
                    if let Ok(mut g) = cached_src_nav.write() {
                        *g = (uri.clone(), extract_host(&uri));
                    }
                }
                let nav_id = started_navigation_id(&args);
                started = (nav_id.unwrap_or(0), uri.clone());
                if let Some(prev) = current_nav_start.replace(nav_id).filter(|p| Some(*p) != nav_id) {
                    replaced_navs_start.borrow_mut().insert(prev);
                }
                if let Some(wv) = sender {
                    let disable_js = crate::app::check_site_disable_js(&uri);
                    set_script_enabled(&wv, !disable_js);
                    let auto_dark = crate::app::check_site_auto_dark(&uri);
                    set_default_bg_override(&wv, auto_dark);
                    set_cdp_auto_dark_fallback(&wv, disable_js && auto_dark);
                }
            }
        }
        let (nav_id, url) = started;
        enqueue_event_for(owner, AppEvent::TabNavigationStarting { tab_id, nav_id, url });
        Ok(())
            })
    }));

    let tid_done = tab_id_cell.clone();
    let own_done = owner_hwnd_cell.clone();
    let nav_done = NavigationCompletedEventHandler::create(Box::new(move |_, args| {
        guard_com_callback("NavigationCompletedEventHandler", || {
        let tab_id = tid_done.load(Ordering::Acquire);
        if tab_id == 0 {
            return Ok(());
        }
        let owner = HWND(own_done.load(Ordering::Acquire) as *mut _);
        let mut ok = windows_core::BOOL::from(true);
        let mut end = NavEnd::default();
        if let Some(args) = args {
            let mut nav_id = 0u64;
            let mut error = Default::default();
            let mut status = 0i32;
            unsafe {
                let _ = args.IsSuccess(&mut ok);
                let _ = args.NavigationId(&mut nav_id);
                let _ = args.WebErrorStatus(&mut error);
                if let Ok(args2) = args
                    .cast::<webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2NavigationCompletedEventArgs2>()
                 {
                    let _ = args2.HttpStatusCode(&mut status);
                }
            }
            end = NavEnd { id: nav_id, status, error: (!ok.as_bool()).then(|| nav_error_text(error)) };
            if current_nav.get() == Some(nav_id) {
                current_nav.set(None);
            }
            if replaced_navs.borrow_mut().remove(&nav_id) && !ok.as_bool() {
                return Ok(());
            }
        }
        enqueue_event_for(
            owner,
            AppEvent::TabNavigationCompleted {
                tab_id,
                success: ok.as_bool(),
                end,
            },
        );
        Ok(())
            })
    }));

    let tid_sc = tab_id_cell.clone();
    let own_sc = owner_hwnd_cell.clone();
    let cached_src_sc = cached_source.clone();
    let src_changed = SourceChangedEventHandler::create(Box::new(move |sender, _| {
        guard_com_callback("SourceChangedEventHandler", || {
        let tab_id = tid_sc.load(Ordering::Acquire);
        if tab_id == 0 {
            return Ok(());
        }
        let owner = HWND(own_sc.load(Ordering::Acquire) as *mut _);
        if let Some(wv) = sender {
            let mut pw = windows_core::PWSTR::null();
            let url = if unsafe { wv.Source(&mut pw) }.is_ok() {
                take_pwstr(pw)
            } else {
                String::new()
            };
            if let Ok(mut g) = cached_src_sc.write() {
                *g = (url.clone(), extract_host(&url));
            }
            let mut back = windows_core::BOOL::from(false);
            let mut fwd = windows_core::BOOL::from(false);
            unsafe {
                let _ = wv.CanGoBack(&mut back);
                let _ = wv.CanGoForward(&mut fwd);
            }
            enqueue_event_for(
                owner,
                AppEvent::TabSourceChanged {
                    tab_id,
                    url,
                    can_go_back: back.as_bool(),
                    can_go_forward: fwd.as_bool(),
                },
            );
        }
        Ok(())
            })
    }));

    let tid_title = tab_id_cell.clone();
    let own_title = owner_hwnd_cell.clone();
    let title_changed =
        DocumentTitleChangedEventHandler::create(Box::new(move |sender, _| {
            guard_com_callback("DocumentTitleChangedEventHandler", || {
            let tab_id = tid_title.load(Ordering::Acquire);
            if tab_id == 0 {
                return Ok(());
            }
            let owner = HWND(own_title.load(Ordering::Acquire) as *mut _);
            if let Some(wv) = sender {
                let mut pw = windows_core::PWSTR::null();
                let title = if unsafe { wv.DocumentTitle(&mut pw) }.is_ok() {
                    take_pwstr(pw)
                } else {
                    String::new()
                };
                enqueue_event_for(owner, AppEvent::TabTitleChanged { tab_id, title });
            }
            Ok(())
                    })
        }));

    let tid_nw = tab_id_cell.clone();
    let own_nw = owner_hwnd_cell.clone();
    let adblock_nw = adblock.clone();
    let cached_src_nw = cached_source.clone();
    let last_cross_popup_at = Arc::new(std::sync::Mutex::new(None::<std::time::Instant>));
    let new_win = NewWindowRequestedEventHandler::create(Box::new(move |_, args| {
        guard_com_callback("NewWindowRequestedEventHandler", || {
        let tab_id = tid_nw.load(Ordering::Acquire);
        if tab_id == 0 {
            return Ok(());
        }
        let owner = HWND(own_nw.load(Ordering::Acquire) as *mut _);
        let _scope = enter_window_scope(owner);
        if let Some(args) = args {
            let mut pw = windows_core::PWSTR::null();
            let uri = if unsafe { args.Uri(&mut pw) }.is_ok() {
                take_pwstr(pw)
            } else {
                String::new()
            };
            let mut user_init = windows_core::BOOL(0);
            unsafe {
                let _ = args.IsUserInitiated(&mut user_init);
                let _ = args.SetHandled(true);
            }

            let (source_url, page_host) = cached_src_nw
                .read()
                .map(|g| (g.0.clone(), g.1.clone()))
                .unwrap_or_default();
            let shield_on = adblock_nw.is_enabled_for(tab_id, &page_host);
            let target_host = extract_host(&uri);
            let is_cross_site = !page_host.is_empty()
                && !target_host.is_empty()
                && !target_host.eq_ignore_ascii_case(&page_host)
                && !target_host.ends_with(&format!(".{page_host}"))
                && !page_host.ends_with(&format!(".{target_host}"));

            let is_burst = if is_cross_site {
                last_cross_popup_at
                    .lock()
                    .ok()
                    .and_then(|g| *g)
                    .is_some_and(|t| t.elapsed() < std::time::Duration::from_millis(2500))
            } else {
                false
            };

            let is_ext_origin = uri.starts_with("chrome-extension://")
                || source_url.starts_with("chrome-extension://");
            let allowed_override =
                is_ext_origin || (!uri.is_empty() && crate::app::consume_allowed_popup_url(&uri));
            if !allowed_override
                && shield_on
                && (!user_init.as_bool()
                    || adblock_nw.should_block_popup(&uri, &source_url, &page_host)
                    || is_burst)
            {
                enqueue_event_for(owner, AppEvent::PopupBlocked { tab_id, url: uri });
                return Ok(());
            }

            if crate::torrent::is_magnet_url(&uri) {
                enqueue_event_for(owner, AppEvent::ConfirmTorrent(uri));
                return Ok(());
            }
            if is_cross_site {
                if let Ok(mut g) = last_cross_popup_at.lock() {
                    *g = Some(std::time::Instant::now());
                }
            }
            let open_in_bg = crate::app::consume_bg_open_hint(1200)
                || unsafe { (GetKeyState(VK_MBUTTON.0 as i32) as u16 & 0x8000) != 0 };
            if let Ok(deferral) = unsafe { args.GetDeferral() } {
                enqueue_event_for(
                    owner,
                    AppEvent::PopupRequested {
                        opener_tab_id: tab_id,
                        popup: Rc::new(PendingPopup {
                            uri,
                            args,
                            deferral,
                        }),
                        activate: !open_in_bg,
                    },
                );
            }
        }
        Ok(())
            })
    }));

    let tid_res = tab_id_cell.clone();
    let own_res = owner_hwnd_cell.clone();
    let adblock_ref = adblock.clone();
    let env_ref = env_for_block.clone();
    let cached_src_res = cached_source.clone();
    let blocked_status = HSTRING::from("Blocked");
    let blocked_headers = HSTRING::from("Content-Type: text/plain");
    let res_handler = WebResourceRequestedEventHandler::create(Box::new(
        move |_sender, args| {
        guard_com_callback("WebResourceRequestedEventHandler", || {
            let tab_id = tid_res.load(Ordering::Acquire);
            if tab_id == 0 {
                return Ok(());
            }
            let owner = HWND(own_res.load(Ordering::Acquire) as *mut _);
            let Some(args) = args else {
                return Ok(());
            };
            let Ok(req) = (unsafe { args.Request() }) else {
                return Ok(());
            };
            let mut uri_pw = windows_core::PWSTR::null();
            if unsafe { req.Uri(&mut uri_pw) }.is_err() {
                return Ok(());
            }
            let req_url = take_pwstr(uri_pw);
            let src_guard = cached_src_res.read().ok();
            let (source_url, page_host) = match src_guard.as_deref() {
                Some((s, h)) => (s.as_str(), h.as_str()),
                None => ("", ""),
            };
            if req_url.starts_with("chrome-extension://")
                || source_url.starts_with("chrome-extension://")
            {
                return Ok(());
            }

            let mut ctx = COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL;
            unsafe {
                let _ = args.ResourceContext(&mut ctx);
            }
            let res_type = map_resource_context(ctx);

            if !adblock_ref.is_tab_paused(tab_id)
                && adblock_ref.should_block(&req_url, source_url, res_type, page_host)
            {
                if let Ok(resp) = unsafe {
                    env_ref.CreateWebResourceResponse(None, 403, &blocked_status, &blocked_headers)
                } {
                    unsafe {
                        let _ = args.SetResponse(&resp);
                    }
                    enqueue_event_for(
                        owner,
                        AppEvent::TabBlockedRequest {
                            tab_id,
                            category: crate::adblock::BlockedCategory::from_resource_type(res_type),
                            domain: extract_host(&req_url),
                        },
                    );
                }
            }
            Ok(())
                })
    },
    ));

    let tid_fs = tab_id_cell.clone();
    let own_fs = owner_hwnd_cell.clone();
    let fs_handler = ContainsFullScreenElementChangedEventHandler::create(Box::new(
        move |sender, _| {
        guard_com_callback("ContainsFullScreenElementChangedEventHandler", || {
            let tab_id = tid_fs.load(Ordering::Acquire);
            if tab_id == 0 {
                return Ok(());
            }
            let owner = HWND(own_fs.load(Ordering::Acquire) as *mut _);
            if let Some(wv) = sender {
                let mut is_fs = windows_core::BOOL(0);
                if unsafe { wv.ContainsFullScreenElement(&mut is_fs) }.is_ok() {
                    enqueue_event_for(
                        owner,
                        AppEvent::TabFullscreenChanged {
                            tab_id,
                            is_fullscreen: is_fs.as_bool(),
                        },
                    );
                }
            }
            Ok(())
                })
    },
    ));

    let tid_pf = tab_id_cell.clone();
    let own_pf = owner_hwnd_cell.clone();
    let pf_handler = ProcessFailedEventHandler::create(Box::new(move |_, args| {
        guard_com_callback("ProcessFailedEventHandler", || {
            let tab_id = tid_pf.load(Ordering::Acquire);
            let owner = HWND(own_pf.load(Ordering::Acquire) as *mut _);
            let mut kind = webview2_com::Microsoft::Web::WebView2::Win32::COREWEBVIEW2_PROCESS_FAILED_KIND(0);
            if let Some(args) = args {
                unsafe {
                    let _ = args.ProcessFailedKind(&mut kind);
                }
            }
            let mapped = map_process_failed_kind(kind);
            log_webview_error(&format!(
                "WebView2 ProcessFailed (tab={tab_id}): {mapped:?}"
            ));
            if tab_id != 0 || mapped == WebViewProcessFailureKind::BrowserProcessExited {
                enqueue_event_for(owner, AppEvent::WebViewProcessFailed { tab_id, kind: mapped });
            }
            Ok(())
        })
    }));

    let tid_wcr = tab_id_cell.clone();
    let own_wcr = owner_hwnd_cell.clone();
    let wcr_handler = WindowCloseRequestedEventHandler::create(Box::new(move |_, _| {
        guard_com_callback("WindowCloseRequestedEventHandler", || {
            let tab_id = tid_wcr.load(Ordering::Acquire);
            if tab_id != 0 {
                let owner = HWND(own_wcr.load(Ordering::Acquire) as *mut _);
                enqueue_event_for(owner, AppEvent::WebViewWindowCloseRequested { tab_id });
            }
            Ok(())
        })
    }));

    let tid_cl = tab_id_cell.clone();
    let own_cl = owner_hwnd_cell.clone();
    let adblock_cl = adblock.clone();
    let content_loading = ContentLoadingEventHandler::create(Box::new(move |sender, _| {
        guard_com_callback("ContentLoadingEventHandler", || {
            let tab_id = tid_cl.load(Ordering::Acquire);
            // Hide ad boxes before the first paint. TabNavigationCompleted applies the same rules
            // again, for pages that replaced their style sheets or loaded before the filters did.
            if let Some(wv) = sender.filter(|_| tab_id != 0 && !adblock_cl.is_tab_paused(tab_id)) {
                let url = live_source(&wv);
                let cosmetic = adblock_cl.cosmetic_resources(&url, &extract_host(&url));
                if let Some(css) = cosmetic.css {
                    inject_cosmetic_css(&wv, &css);
                }
                if cosmetic.generic {
                    inject_generic_hiding(&wv);
                }
            }
            let owner = HWND(own_cl.load(Ordering::Acquire) as *mut _);
            enqueue_event_for(owner, AppEvent::TabPageBackground { tab_id, loaded: false });
            Ok(())
        })
    }));
    let tid_dcl = tab_id_cell.clone();
    let own_dcl = owner_hwnd_cell.clone();
    let dom_loaded = DOMContentLoadedEventHandler::create(Box::new(move |_, _| {
        guard_com_callback("DOMContentLoadedEventHandler", || {
            let tab_id = tid_dcl.load(Ordering::Acquire);
            let owner = HWND(own_dcl.load(Ordering::Acquire) as *mut _);
            enqueue_event_for(owner, AppEvent::TabPageBackground { tab_id, loaded: true });
            Ok(())
        })
    }));

    unsafe {
        let mut token = 0i64;
        let _ = webview.add_WebMessageReceived(&msg_handler, &mut token);
        let _ = webview.add_ContentLoading(&content_loading, &mut token);
        if let Ok(wv2) = webview.cast::<ICoreWebView2_2>() {
            let _ = wv2.add_DOMContentLoaded(&dom_loaded, &mut token);
        }
        let _ = webview.add_NavigationStarting(&nav_start, &mut token);
        let _ = webview.add_NavigationCompleted(&nav_done, &mut token);
        let _ = webview.add_SourceChanged(&src_changed, &mut token);
        let _ = webview.add_DocumentTitleChanged(&title_changed, &mut token);
        let _ = webview.add_NewWindowRequested(&new_win, &mut token);
        let _ = webview.add_ContainsFullScreenElementChanged(&fs_handler, &mut token);
        let _ = webview.add_ProcessFailed(&pf_handler, &mut token);
        let _ = webview.add_WindowCloseRequested(&wcr_handler, &mut token);

        // WebView2 asks the user itself. This only answers for what the user turned off for all
        // sites, without storing that answer for the site.
        let own_perm = owner_hwnd_cell.clone();
        let perm_handler = PermissionRequestedEventHandler::create(Box::new(move |_, args| {
            guard_com_callback("PermissionRequestedEventHandler", || {
                let Some(args) = args else {
                    return Ok(());
                };
                let _scope = enter_window_scope(HWND(own_perm.load(Ordering::Acquire) as *mut _));
                let mut kind = COREWEBVIEW2_PERMISSION_KIND::default();
                args.PermissionKind(&mut kind)?;
                if crate::permissions::key_of(kind).is_some_and(crate::app::is_permission_blocked) {
                    args.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY)?;
                    if let Ok(args) = args.cast::<ICoreWebView2PermissionRequestedEventArgs3>() {
                        args.SetSavesInProfile(false)?;
                    }
                }
                Ok(())
            })
        }));
        let _ = webview.add_PermissionRequested(&perm_handler, &mut token);

        if let (Ok(wv11), Ok(env9)) = (
            webview.cast::<ICoreWebView2_11>(),
            env_for_block.cast::<ICoreWebView2Environment9>(),
        ) {
            let own_cm = owner_hwnd_cell.clone();
            let tid_cm = tab_id_cell.clone();
            let cm_handler = ContextMenuRequestedEventHandler::create(Box::new(move |sender, args| {
                guard_com_callback("ContextMenuRequestedEventHandler", || {
                    let (Some(sender), Some(args)) = (sender, args) else {
                        return Ok(());
                    };
                    if crate::agent::is_agent_menu(tid_cm.load(Ordering::Acquire)) {
                        return args.SetHandled(true);
                    }
                    let target = args.ContextMenuTarget()?;
                    let items = args.MenuItems()?;
                    let mut kind = COREWEBVIEW2_CONTEXT_MENU_TARGET_KIND(0);
                    target.Kind(&mut kind)?;

                    if kind == COREWEBVIEW2_CONTEXT_MENU_TARGET_KIND_IMAGE {
                        // HasSourceUri reports false even for images that have one, so read the URI itself.
                        let mut pw = windows_core::PWSTR::null();
                        target.SourceUri(&mut pw)?;
                        let url = take_pwstr(pw).trim().to_string();
                        let lower = url.to_ascii_lowercase();
                        if ["http://", "https://", "data:image/"].iter().any(|p| lower.starts_with(p)) {
                            let event = AppEvent::NewTab { url, activate: true };
                            add_menu_item(&env9, &items, 0, "Open image in new tab", &own_cm, event)?;
                        }
                        return Ok(());
                    }

                    let page = live_source(&sender);
                    if !page.starts_with("http://") && !page.starts_with("https://") {
                        return Ok(());
                    }
                    let mut end = 0u32;
                    items.Count(&mut end)?;
                    if kind == COREWEBVIEW2_CONTEXT_MENU_TARGET_KIND_SELECTED_TEXT {
                        let mut pw = windows_core::PWSTR::null();
                        target.SelectionText(&mut pw)?;
                        let event = AppEvent::TranslateText(Some(take_pwstr(pw)));
                        add_menu_item(&env9, &items, end, "Translate selected text", &own_cm, event)?;
                    } else if kind == COREWEBVIEW2_CONTEXT_MENU_TARGET_KIND_PAGE {
                        add_menu_item(&env9, &items, end, "Translate page", &own_cm, AppEvent::TranslatePage)?;
                        add_menu_item(&env9, &items, end + 1, "Save for later", &own_cm, AppEvent::SaveForLater)?;
                    }
                    Ok(())
                })
            }));
            let _ = wv11.add_ContextMenuRequested(&cm_handler, &mut token);
        }

        let http_filter = HSTRING::from("http://*");
        let _ = webview.AddWebResourceRequestedFilter(
            &http_filter,
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
        );
        let https_filter = HSTRING::from("https://*");
        let _ = webview.AddWebResourceRequestedFilter(
            &https_filter,
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
        );
        let _ = webview.add_WebResourceRequested(&res_handler, &mut token);

        if let Ok(wv8) = webview.cast::<ICoreWebView2_8>() {
            let tid_aud = tab_id_cell.clone();
            let own_aud = owner_hwnd_cell.clone();
            let audio_handler = IsDocumentPlayingAudioChangedEventHandler::create(Box::new(
                move |sender, _| {
                guard_com_callback("IsDocumentPlayingAudioChangedEventHandler", || {
                    let tab_id = tid_aud.load(Ordering::Acquire);
                    if tab_id == 0 {
                        return Ok(());
                    }
                    let owner = HWND(own_aud.load(Ordering::Acquire) as *mut _);
                    if let Some(sender) = sender {
                        if let Ok(w8) = sender.cast::<ICoreWebView2_8>() {
                            let mut playing = windows_core::BOOL::from(false);
                            if w8.IsDocumentPlayingAudio(&mut playing).is_ok() {
                                enqueue_event_for(
                                    owner,
                                    AppEvent::TabAudioChanged {
                                        tab_id,
                                        is_playing: playing.as_bool(),
                                    },
                                );
                            }
                        }
                    }
                    Ok(())
                                })
            },
            ));
            let _ = wv8.add_IsDocumentPlayingAudioChanged(&audio_handler, &mut token);
        }

        if let Ok(wv15) = webview.cast::<ICoreWebView2_15>() {
            let tid_fav = tab_id_cell.clone();
            let own_fav = owner_hwnd_cell.clone();
            let fav_handler = FaviconChangedEventHandler::create(Box::new(
                move |sender, _| {
                guard_com_callback("FaviconChangedEventHandler", || {
                    let tab_id = tid_fav.load(Ordering::Acquire);
                    if tab_id == 0 {
                        return Ok(());
                    }
                    let owner = HWND(own_fav.load(Ordering::Acquire) as *mut _);
                    if let Some(sender) = sender {
                        if let Ok(w15) = sender.cast::<ICoreWebView2_15>() {
                            let mut pw = windows_core::PWSTR::null();
                            let raw_uri = if w15.FaviconUri(&mut pw).is_ok() {
                                take_pwstr(pw)
                            } else {
                                String::new()
                            };
                            let fallback_uri = raw_uri.clone();
                            let get_handler = GetFaviconCompletedHandler::create(Box::new(
                                move |hr, stream| {
                                guard_com_callback("GetFaviconCompletedHandler", || {
                                    if hr.is_ok() {
                                        if let Some(st) = stream {
                                            let bytes = read_com_stream_bytes(&st, 262_144);
                                            if !bytes.is_empty() {
                                                let b64 = encode_base64(&bytes);
                                                enqueue_event_for(
                                                    owner,
                                                    AppEvent::TabFaviconChanged {
                                                        tab_id,
                                                        uri: format!("data:image/png;base64,{b64}"),
                                                    },
                                                );
                                                return Ok(());
                                            }
                                        }
                                    }
                                    if !fallback_uri.is_empty() {
                                        enqueue_event_for(
                                            owner,
                                            AppEvent::TabFaviconChanged {
                                                tab_id,
                                                uri: fallback_uri.clone(),
                                            },
                                        );
                                    }
                                    Ok(())
                                                                })
                            },
                            ));
                            if w15
                                .GetFavicon(COREWEBVIEW2_FAVICON_IMAGE_FORMAT_PNG, &get_handler)
                                .is_err()
                                && !raw_uri.is_empty()
                            {
                                enqueue_event_for(
                                    owner,
                                    AppEvent::TabFaviconChanged {
                                        tab_id,
                                        uri: raw_uri,
                                    },
                                );
                            }
                        }
                    }
                    Ok(())
                                })
            },
            ));
            let _ = wv15.add_FaviconChanged(&fav_handler, &mut token);
        }

        if let Ok(wv4) = webview.cast::<ICoreWebView2_4>() {
            let own_dl = owner_hwnd_cell.clone();
            let tid_dl = tab_id_cell.clone();
            let dl_handler = DownloadStartingEventHandler::create(Box::new(move |sender, args| {
                guard_com_callback("DownloadStartingEventHandler", || {
                let owner = HWND(own_dl.load(Ordering::Acquire) as *mut _);
                let _scope = enter_window_scope(owner);
                let tab_id = tid_dl.load(Ordering::Acquire);
                let Some(args) = args else {
                    return Ok(());
                };
                let Ok(op) = args.DownloadOperation() else {
                    return Ok(());
                };
                let mut path_pw = windows_core::PWSTR::null();
                let path = if op.ResultFilePath(&mut path_pw).is_ok() {
                    take_pwstr(path_pw)
                } else {
                    String::new()
                };
                let mut uri_pw = windows_core::PWSTR::null();
                let source_url = if op.Uri(&mut uri_pw).is_ok() {
                    take_pwstr(uri_pw)
                } else {
                    String::new()
                };
                if is_internal_webstore_crx_download(&source_url, &path) {
                    let _ = args.SetCancel(true);
                    let _ = args.SetHandled(true);
                    return Ok(());
                }
                let _ = args.SetHandled(true);
                // WebView2 announces a download again each time it picks up after a lost connection,
                // under a new name. It is still the same download.
                if let Some((id, path)) = crate::app::continued_download(&source_url, &path, &op) {
                    let _ = args.SetResultFilePath(&HSTRING::from(&path));
                    track_download((owner, tab_id), op, path, source_url, Some(id));
                    return Ok(());
                }
                // A file that isn't headed for the usual folder was already placed by "Save as".
                let ask = crate::downloads::options().ask
                    && sender
                        .and_then(|wv| download_folder(&wv))
                        .is_some_and(|dir| crate::downloads::is_in_dir(&path, &dir));
                if ask {
                    if let Ok(deferral) = args.GetDeferral() {
                        enqueue_event_for(
                            owner,
                            AppEvent::DownloadAskPath { args, deferral, op, path, source_url, tab_id },
                        );
                        return Ok(());
                    }
                }
                track_download((owner, tab_id), op, path, source_url, None);
                Ok(())
                            })
            }));
            let _ = wv4.add_DownloadStarting(&dl_handler, &mut token);
        }
    }
}

pub struct CreateTabWebViewSpec {
    pub tab_id: u64,
    pub initial_url: String,
    pub adblock: Rc<AdblockService>,
    pub is_private: bool,
    pub profile_name: Option<String>,
    pub auto_dark_hosts: Vec<String>,
}

/// Why a download stopped, in a few words.
fn interrupt_text(reason: COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON) -> &'static str {
    use webview2_com::Microsoft::Web::WebView2::Win32::*;
    match reason {
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NETWORK_FAILED
        | COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NETWORK_TIMEOUT
        | COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NETWORK_DISCONNECTED
        | COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_CONTENT_LENGTH_MISMATCH => "Connection lost",
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NETWORK_SERVER_DOWN => "Couldn't reach the server",
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_BAD_CONTENT => "File not found on the server",
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_UNAUTHORIZED
        | COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_FORBIDDEN => "The server refused access",
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_NO_SPACE => "Not enough disk space",
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_ACCESS_DENIED => "Can't write to the folder",
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_NAME_TOO_LONG => "File name is too long",
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_TOO_LARGE => "Too large for this disk",
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_MALICIOUS
        | COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_BLOCKED_BY_POLICY
        | COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_SECURITY_CHECK_FAILED => "Blocked by Windows security",
        _ => "Download failed",
    }
}

fn can_resume_download(op: &ICoreWebView2DownloadOperation) -> bool {
    let mut can = windows_core::BOOL::default();
    unsafe { op.CanResume(&mut can) }.is_ok() && can.as_bool()
}

pub fn download_op_bytes(op: &ICoreWebView2DownloadOperation) -> (i64, i64) {
    let (mut received, mut total) = (0i64, 0i64);
    unsafe {
        let _ = op.BytesReceived(&mut received);
        let _ = op.TotalBytesToReceive(&mut total);
    }
    (received, total)
}

/// Shows a download in the app and keeps its progress up to date. `continues` is the id of the
/// download that this is the rest of, if any.
pub fn track_download(
    (owner, tab_id): (HWND, u64),
    op: ICoreWebView2DownloadOperation,
    path: String,
    source_url: String,
    continues: Option<u64>,
) {
    unsafe {
        let mut total_bytes = 0i64;
        let _ = op.TotalBytesToReceive(&mut total_bytes);
        let mut mime_pw = windows_core::PWSTR::null();
        let mime = if op.MimeType(&mut mime_pw).is_ok() {
            take_pwstr(mime_pw)
        } else {
            String::new()
        };
        let dl_id = continues.unwrap_or_else(crate::app::next_download_id_sync);
        enqueue_event_for(
            owner,
            AppEvent::DownloadStarted {
                id: dl_id,
                path: path.clone(),
                source_url,
                total_bytes: total_bytes.max(0) as u64,
                mime: mime.clone(),
                op: op.clone(),
                tab_id,
            },
        );

        let bytes_handler =
            BytesReceivedChangedEventHandler::create(Box::new(move |sender, _| {
                guard_com_callback("BytesReceivedChangedEventHandler", || {
                if let Some(sender) = sender {
                    let mut bytes = 0i64;
                    let mut tot = 0i64;
                    let _ = sender.TotalBytesToReceive(&mut tot);
                    if sender.BytesReceived(&mut bytes).is_ok() {
                        enqueue_event_for(
                            owner,
                            AppEvent::DownloadUpdated {
                                id: dl_id,
                                received_bytes: bytes.max(0) as u64,
                                total_bytes: tot.max(0) as u64,
                                status: "Downloading".to_string(),
                                error: "",
                                resumable: true,
                            },
                        );
                    }
                }
                Ok(())
                                    })
            }));

        let path_for_state = path.clone();
        let mime_for_state = mime.clone();
        let state_handler =
            StateChangedEventHandler::create(Box::new(move |sender, _| {
                guard_com_callback("StateChangedEventHandler", || {
                if let Some(sender) = sender {
                    let mut st = COREWEBVIEW2_DOWNLOAD_STATE_COMPLETED;
                    let mut bytes = 0i64;
                    let mut tot = 0i64;
                    let _ = sender.BytesReceived(&mut bytes);
                    let _ = sender.TotalBytesToReceive(&mut tot);
                    if sender.State(&mut st).is_ok() {
                        let mut error = "";
                        let label = if st == COREWEBVIEW2_DOWNLOAD_STATE_COMPLETED {
                            let lower_p = path_for_state.to_ascii_lowercase();
                            if lower_p.ends_with(".torrent")
                                || mime_for_state
                                    .eq_ignore_ascii_case("application/x-bittorrent")
                            {
                                enqueue_event_for(
                                    owner,
                                    AppEvent::ConfirmTorrent(path_for_state.clone()),
                                );
                            }
                            "Complete"
                        } else if st == COREWEBVIEW2_DOWNLOAD_STATE_INTERRUPTED {
                            let mut reason = COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON(0);
                            let _ = sender.InterruptReason(&mut reason);
                            if reason == COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_PAUSED {
                                "Paused"
                            } else {
                                error = interrupt_text(reason);
                                "Interrupted"
                            }
                        } else {
                            "Downloading"
                        };
                        enqueue_event_for(
                            owner,
                            AppEvent::DownloadUpdated {
                                id: dl_id,
                                received_bytes: bytes.max(0) as u64,
                                total_bytes: tot.max(0) as u64,
                                status: label.to_string(),
                                error,
                                resumable: can_resume_download(&sender),
                            },
                        );
                    }
                }
                Ok(())
                                    })
            }));

        let mut dl_tok = 0i64;
        let _ = op.add_BytesReceivedChanged(&bytes_handler, &mut dl_tok);
        let _ = op.add_StateChanged(&state_handler, &mut dl_tok);
    }
}

struct DownloadAgain {
    webview: ICoreWebView2,
    owner: HWND,
    url: String,
    name: String,
}

#[derive(Default)]
struct DownloadsAgain {
    waiting: std::collections::VecDeque<DownloadAgain>,
    /// The page that is busy with one. A page can only ask for one address at a time.
    busy: Option<ICoreWebView2>,
}

thread_local! {
    static DOWNLOADS_AGAIN: std::cell::RefCell<DownloadsAgain> = Default::default();
}

/// Gets the file at `url` once more, from the page in `webview`, which stays as it is. An address
/// that doesn't give a file any more opens in a tab of its own.
pub fn download_again(webview: ICoreWebView2, owner: HWND, url: String, name: String) {
    let start = DOWNLOADS_AGAIN.with(|d| {
        let mut d = d.borrow_mut();
        d.waiting.push_back(DownloadAgain { webview, owner, url, name });
        // A page that was closed meanwhile never reports back.
        let mut pid = 0;
        !d.busy.as_ref().is_some_and(|wv| unsafe { wv.BrowserProcessId(&mut pid) }.is_ok())
    });
    if start {
        next_download_again();
    }
}

fn next_download_again() {
    let next = DOWNLOADS_AGAIN.with(|d| {
        let mut d = d.borrow_mut();
        let next = d.waiting.pop_front();
        d.busy = next.as_ref().map(|n| n.webview.clone());
        next
    });
    let Some(DownloadAgain { webview, owner, url, name }) = next else {
        return;
    };
    // Changing the address later would show it as a new page in this tab.
    let mut target = crate::app::check_strip_tracking(&url).unwrap_or_else(|| url.clone());
    target = crate::app::check_https_upgrade(&target).unwrap_or(target);
    let open_instead = {
        let owner = owner.0 as isize;
        move || {
            let owner = HWND(owner as *mut _);
            enqueue_event_for(owner, AppEvent::NewTab { url: url.clone(), activate: true });
        }
    };

    let receiver = unsafe {
        webview.GetDevToolsProtocolEventReceiver(windows_core::w!("Fetch.requestPaused"))
    };
    let Ok(receiver) = receiver else {
        open_instead();
        next_download_again();
        return;
    };
    let (wv_paused, instead) = (webview.clone(), open_instead.clone());
    let paused = DevToolsProtocolEventReceivedEventHandler::create(Box::new(move |_, args| {
        guard_com_callback("DevToolsProtocolEventReceivedEventHandler(Fetch)", || {
            let mut pw = windows_core::PWSTR::null();
            if !args.is_some_and(|a| unsafe { a.ParameterObjectAsJson(&mut pw) }.is_ok()) {
                return Ok(());
            }
            let event: serde_json::Value = serde_json::from_str(&take_pwstr(pw)).unwrap_or_default();
            let id = &event["requestId"];
            let status = event["responseStatusCode"].as_u64().unwrap_or(0);
            if matches!(status, 301 | 302 | 303 | 307 | 308) {
                let params = serde_json::json!({ "requestId": id }).to_string();
                call_cdp_method(&wv_paused, "Fetch.continueRequest", &params, |_| {});
            } else if let Some(headers) = headers_for_saving(status, &event["responseHeaders"], &name) {
                let params =
                    serde_json::json!({ "requestId": id, "responseCode": status, "responseHeaders": headers });
                call_cdp_method(&wv_paused, "Fetch.continueResponse", &params.to_string(), |_| {});
            } else {
                let params = serde_json::json!({ "requestId": id, "errorReason": "Aborted" }).to_string();
                call_cdp_method(&wv_paused, "Fetch.failRequest", &params, |_| {});
                instead();
            }
            Ok(())
        })
    }));

    let cleanup = Rc::new(std::cell::Cell::new(None::<(i64, i64)>));
    let (cleanup_done, receiver_done) = (cleanup.clone(), receiver.clone());
    let done = NavigationCompletedEventHandler::create(Box::new(move |sender, _| {
        guard_com_callback("NavigationCompletedEventHandler(download again)", || {
            let Some((wv, (paused_token, done_token))) = sender.zip(cleanup_done.take()) else {
                return Ok(());
            };
            unsafe {
                let _ = receiver_done.remove_DevToolsProtocolEventReceived(paused_token);
                let _ = wv.remove_NavigationCompleted(done_token);
            }
            call_cdp_method(&wv, "Fetch.disable", "{}", |_| next_download_again());
            Ok(())
        })
    }));
    let (mut paused_token, mut done_token) = (0i64, 0i64);
    unsafe {
        let _ = receiver.add_DevToolsProtocolEventReceived(&paused, &mut paused_token);
        let _ = webview.add_NavigationCompleted(&done, &mut done_token);
    }
    cleanup.set(Some((paused_token, done_token)));

    let params = r#"{"patterns":[{"resourceType":"Document","requestStage":"Response"}]}"#;
    let wv = webview.clone();
    call_cdp_method(&webview, "Fetch.enable", params, move |enabled| {
        crate::app::allow_popup_url(&target);
        if enabled.is_err() || unsafe { wv.Navigate(&HSTRING::from(&target)) }.is_err() {
            unsafe {
                let _ = receiver.remove_DevToolsProtocolEventReceived(paused_token);
                let _ = wv.remove_NavigationCompleted(done_token);
            }
            open_instead();
            next_download_again();
        }
    });
}

/// The response headers that make the browser save the file as `name`, also when it could show it.
/// None when the address gives something else by now, such as an error or a page to sign in.
fn headers_for_saving(
    status: u64,
    headers: &serde_json::Value,
    name: &str,
) -> Option<Vec<serde_json::Value>> {
    let headers = headers.as_array().filter(|_| status == 200)?;
    let is = |h: &serde_json::Value, wanted: &str| {
        h["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(wanted))
    };
    let is_page = |s: &str| s.trim_start().to_ascii_lowercase().starts_with("text/html");
    let sends_page = headers
        .iter()
        .any(|h| is(h, "content-type") && h["value"].as_str().is_some_and(is_page));
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
    if sends_page && !matches!(ext.as_deref(), Some("html" | "htm")) {
        return None;
    }
    let encoded: String = name
        .bytes()
        .map(|b| match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'.' | b'-' | b'_' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect();
    let mut out: Vec<_> =
        headers.iter().filter(|h| !is(h, "content-disposition")).cloned().collect();
    out.push(serde_json::json!({
        "name": "Content-Disposition",
        "value": format!("attachment; filename*=UTF-8''{encoded}"),
    }));
    Some(out)
}

/// Sets where this webview's profile saves files. WebView2 remembers it between sessions.
pub fn set_download_folder(webview: &ICoreWebView2, dir: &std::path::Path) {
    unsafe {
        if let Ok(profile) = webview.cast::<ICoreWebView2_13>().and_then(|w| w.Profile()) {
            if let Err(err) = profile.SetDefaultDownloadFolderPath(&HSTRING::from(dir)) {
                log_webview_error(&format!("Failed to set the download folder: {err:?}"));
            }
        }
    }
}

fn download_folder(webview: &ICoreWebView2) -> Option<String> {
    unsafe {
        let profile = webview.cast::<ICoreWebView2_13>().ok()?.Profile().ok()?;
        let mut path = windows_core::PWSTR::null();
        profile.DefaultDownloadFolderPath(&mut path).ok()?;
        Some(take_pwstr(path))
    }
}

pub(crate) fn is_internal_webstore_crx_download(source_url: &str, path: &str) -> bool {
    if source_url
        .to_ascii_lowercase()
        .contains("permanently-removed.invalid")
    {
        return true;
    }
    let norm_path = path.to_ascii_lowercase().replace('/', "\\");
    norm_path.contains("\\ebwebview\\webstore downloads\\") && norm_path.ends_with(".crx")
}

pub fn create_tab_webview(
    env: &ICoreWebView2Environment,
    hwnd: HWND,
    spec: CreateTabWebViewSpec,
) {
    let CreateTabWebViewSpec {
        tab_id,
        initial_url,
        adblock,
        is_private,
        profile_name,
        auto_dark_hosts,
    } = spec;
    let env_for_block = env.clone();
    let owner_raw = hwnd.0 as isize;
    let handler = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
        move |result, controller| {
        guard_com_callback("CreateCoreWebView2ControllerCompletedHandler", || {
            let owner = HWND(owner_raw as *mut _);
            let _scope = enter_window_scope(owner);
            if let Err(err) = result {
                let code = err.code().0;
                log_webview_error(&format!(
                    "Failed to create tab {tab_id} controller (async): {err:?} (0x{:08X})",
                    code as u32
                ));
                enqueue_event_for(
                    owner,
                    AppEvent::TabControllerFailed {
                        tab_id,
                        hresult: code,
                    },
                );
                return Ok(());
            }
            let Some(controller) = controller else {
                log_webview_error(&format!(
                    "Tab {tab_id} controller callback returned None"
                ));
                enqueue_event_for(
                    owner,
                    AppEvent::TabControllerFailed { tab_id, hresult: 0 },
                );
                return Ok(());
            };
            let Ok(webview) = (unsafe { controller.CoreWebView2() }) else {
                unsafe {
                    let _ = controller.Close();
                }
                log_webview_error(&format!("Tab {tab_id} CoreWebView2() failed"));
                enqueue_event_for(
                    owner,
                    AppEvent::TabControllerFailed { tab_id, hresult: 0 },
                );
                return Ok(());
            };

            let tab_id_cell = Arc::new(AtomicU64::new(tab_id));
            let owner_hwnd_cell = Arc::new(AtomicIsize::new(owner_raw));
            let cached_source = Arc::new(std::sync::RwLock::new((
                initial_url.clone(),
                extract_host(&initial_url),
            )));
            attach_webview_handlers(
                &env_for_block,
                &controller,
                &webview,
                tab_id_cell,
                owner_hwnd_cell,
                cached_source,
                adblock.clone(),
                is_private,
            );
            update_auto_dark_preload(tab_id, &webview, &auto_dark_hosts);
            let initial_auto_dark = crate::app::check_site_auto_dark(&initial_url);
            if initial_auto_dark {
                set_default_bg_override(&webview, true);
            }

            enqueue_event_for(
                owner,
                AppEvent::TabReady {
                    tab_id,
                    controller,
                    webview,
                },
            );
            Ok(())
                })
    },
    ));

    let sync_res = unsafe {
        let has_profile = !is_private
            && profile_name
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty());
        if is_private || has_profile {
            if let Ok(env10) = env.cast::<ICoreWebView2Environment10>() {
                if let Ok(opts) = env10.CreateCoreWebView2ControllerOptions() {
                    if is_private {
                        let _ = opts.SetIsInPrivateModeEnabled(true);
                    } else if let Some(ref pname) = profile_name {
                        let h = HSTRING::from(pname.trim());
                        let _ = opts.SetProfileName(&h);
                    }
                    env10.CreateCoreWebView2ControllerWithOptions(hwnd, &opts, &handler)
                } else {
                    env.CreateCoreWebView2Controller(hwnd, &handler)
                }
            } else {
                env.CreateCoreWebView2Controller(hwnd, &handler)
            }
        } else {
            env.CreateCoreWebView2Controller(hwnd, &handler)
        }
    };
    if let Err(err) = sync_res {
        let code = err.code().0;
        log_webview_error(&format!(
            "Failed to create tab {tab_id} controller (sync): {err:?} (0x{:08X})",
            code as u32
        ));
        enqueue_event_for(
            hwnd,
            AppEvent::TabControllerFailed {
                tab_id,
                hresult: code,
            },
        );
    }
}

fn read_com_stream_bytes(stream: &windows::Win32::System::Com::IStream, max_bytes: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        if out.len() >= max_bytes {
            break;
        }
        let want = (max_bytes - out.len()).min(buf.len()) as u32;
        let mut read = 0u32;
        let hr = unsafe {
            stream.Read(
                buf.as_mut_ptr() as *mut core::ffi::c_void,
                want,
                Some(&mut read),
            )
        };
        if read == 0 {
            break;
        }
        out.extend_from_slice(&buf[..read as usize]);
        if hr.is_err() || read < want {
            break;
        }
    }
    out
}

const AUTO_DARK_CSS: &str = r#"html { color-scheme: dark !important; filter: invert(0.92) hue-rotate(180deg) !important; background: #0f1218 !important; } img, video, picture, canvas, svg, iframe, [style*="background-image"] { filter: invert(1) hue-rotate(180deg) !important; }"#;

thread_local! {
    static AUTO_DARK_SCRIPT_IDS: std::cell::RefCell<std::collections::HashMap<u64, String>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
}

pub fn build_auto_dark_preload_script(hosts: &[String]) -> String {
    let mut normalized: Vec<String> = hosts
        .iter()
        .map(|h| h.trim().to_ascii_lowercase())
        .filter(|h| !h.is_empty())
        .collect();
    normalized.sort();
    normalized.dedup();
    let hosts_json = serde_json::to_string(&normalized).unwrap_or_else(|_| "[]".to_string());
    let css_json = serde_json::to_string(AUTO_DARK_CSS).unwrap_or_else(|_| "\"\"".to_string());
    format!(
        r#"(() => {{
  try {{
    if (window.top !== window) return;
    const host = (location.hostname || '').toLowerCase();
    if (!host) return;
    const targets = new Set({hosts_json});
    if (!targets.has(host)) return;
    const apply = () => {{
      const root = document.head || document.documentElement;
      if (!root) return false;
      if (!document.getElementById('__edgey_auto_dark__')) {{
        const el = document.createElement('style');
        el.id = '__edgey_auto_dark__';
        el.textContent = {css_json};
        root.appendChild(el);
      }}
      return true;
    }};
    if (!apply()) {{
      const obs = new MutationObserver(() => {{
        if (apply()) obs.disconnect();
      }});
      obs.observe(document, {{ childList: true, subtree: true }});
    }}
  }} catch (_) {{}}
}})();"#
    )
}

pub fn update_auto_dark_preload(tab_id: u64, webview: &ICoreWebView2, hosts: &[String]) {
    let old_id = AUTO_DARK_SCRIPT_IDS.with(|m| m.borrow_mut().remove(&tab_id));
    if let Some(id) = old_id {
        let h = HSTRING::from(id);
        unsafe {
            let _ = webview.RemoveScriptToExecuteOnDocumentCreated(&h);
        }
    }
    if hosts.is_empty() {
        return;
    }
    let script = build_auto_dark_preload_script(hosts);
    let h = HSTRING::from(script);
    let handler = AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(Box::new(
        move |hr, id_str| {
        guard_com_callback("AddScriptToExecuteOnDocumentCreatedCompletedHandler", || {
            if hr.is_ok() && !id_str.is_empty() {
                AUTO_DARK_SCRIPT_IDS.with(|m| {
                    m.borrow_mut().insert(tab_id, id_str);
                });
            }
            Ok(())
                })
    },
    ));
    unsafe {
        let _ = webview.AddScriptToExecuteOnDocumentCreated(&h, &handler);
    }
}

pub fn set_default_bg_override(webview: &ICoreWebView2, dark: bool) {
    let params = if dark {
        r#"{"color":{"r":15,"g":18,"b":24,"a":1}}"#
    } else {
        "{}"
    };
    call_cdp_method(webview, "Emulation.setDefaultBackgroundColorOverride", params, |_| {});
}

pub fn set_cdp_auto_dark_fallback(webview: &ICoreWebView2, enabled: bool) {
    let params = if enabled { r#"{"enabled":true}"# } else { "{}" };
    call_cdp_method(webview, "Emulation.setAutoDarkModeOverride", params, |_| {});
}

pub fn inject_auto_dark(webview: &ICoreWebView2, enabled: bool) {
    let script = if enabled {
        let css_json = serde_json::to_string(AUTO_DARK_CSS).unwrap_or_else(|_| "\"\"".to_string());
        format!(
            r#"(() => {{
  let el = document.getElementById('__edgey_auto_dark__');
  if (!el) {{
    el = document.createElement('style');
    el.id = '__edgey_auto_dark__';
    el.textContent = {css_json};
    (document.head || document.documentElement).appendChild(el);
  }}
}})();"#
        )
    } else {
        r#"(() => { document.getElementById('__edgey_auto_dark__')?.remove(); })();"#.to_string()
    };
    let h = HSTRING::from(script);
    unsafe {
        let _ = webview.ExecuteScript(&h, None);
    }
}

pub fn set_script_enabled(webview: &ICoreWebView2, enabled: bool) {
    unsafe {
        if let Ok(settings) = webview.Settings() {
            let _ = settings.SetIsScriptEnabled(enabled);
        }
    }
}

static DEFAULT_UA: std::sync::OnceLock<String> = std::sync::OnceLock::new();
const MOBILE_IPHONE_UA: &str = "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Mobile/15E148 Safari/604.1";

pub fn set_mobile_user_agent(webview: &ICoreWebView2, mobile: bool) {
    unsafe {
        let Ok(settings) = webview.Settings() else {
            return;
        };
        let Ok(s2) = settings.cast::<ICoreWebView2Settings2>() else {
            return;
        };
        if DEFAULT_UA.get().is_none() {
            let mut pw = windows_core::PWSTR::null();
            if s2.UserAgent(&mut pw).is_ok() {
                let _ = DEFAULT_UA.set(take_pwstr(pw));
            }
        }
        let target = if mobile {
            MOBILE_IPHONE_UA
        } else {
            DEFAULT_UA.get().map(|s| s.as_str()).unwrap_or("")
        };
        if !target.is_empty() {
            let h = HSTRING::from(target);
            let _ = s2.SetUserAgent(&h);
        }
    }
}

pub fn pause_download_op(op: &ICoreWebView2DownloadOperation) {
    unsafe {
        let _ = op.Pause();
    }
}

pub fn resume_download_op(op: &ICoreWebView2DownloadOperation) {
    unsafe {
        let _ = op.Resume();
    }
}

pub fn cancel_download_op(op: &ICoreWebView2DownloadOperation) {
    unsafe {
        let _ = op.Cancel();
    }
}

/// Turns SmartScreen off, so that no addresses go to Microsoft. A company policy can overrule it.
/// Don't use the browser switch that disables `msSmartScreenProtection` for this: with that,
/// WebView2 waits forever for a verdict on every program, and the download never finishes.
fn skip_reputation_check(settings: &ICoreWebView2Settings) {
    if let Ok(s8) = settings.cast::<ICoreWebView2Settings8>() {
        unsafe {
            let _ = s8.SetIsReputationCheckingRequired(false);
        }
    }
}

fn configure_content_settings(webview: &ICoreWebView2) {
    unsafe {
        if let Ok(settings) = webview.Settings() {
            let _ = settings.SetAreDefaultContextMenusEnabled(true);
            let _ = settings.SetAreDevToolsEnabled(true);
            let _ = settings.SetIsStatusBarEnabled(false);
            if let Ok(s4) = settings.cast::<ICoreWebView2Settings4>() {
                let _ = s4.SetIsGeneralAutofillEnabled(false);
                let _ = s4.SetIsPasswordAutosaveEnabled(false);
            }
            skip_reputation_check(&settings);
        }
    }
}

pub fn handle_accelerator_key(vk: u16, ctrl: bool, shift: bool, alt: bool) -> bool {
    match (ctrl, shift, alt, vk) {
        (true, false, false, v) if v == VK_T.0 => {
            enqueue_event(AppEvent::NewTab {
                url: NEWTAB_URL.to_string(),
                activate: true,
            });
            true
        }
        (true, true, false, v) if v == VK_T.0 => {
            enqueue_event(AppEvent::ReopenClosedTab);
            true
        }
        (true, false, false, v) if v == VK_N.0 => {
            enqueue_event(AppEvent::NewWindow);
            true
        }
        (true, true, false, v) if v == VK_N.0 => {
            enqueue_event(AppEvent::NewPrivateWindow);
            true
        }
        (true, true, false, v) if v == VK_X.0 => {
            enqueue_event(AppEvent::CloseAllWindows);
            true
        }
        (true, false, false, v) if v == VK_W.0 => {
            enqueue_event(AppEvent::CloseTab(None));
            true
        }
        (true, false, false, v) if v == VK_L.0 => {
            enqueue_event(AppEvent::FocusOmnibox);
            true
        }
        (true, false, false, v) if v == VK_K.0 => {
            enqueue_event(AppEvent::OpenPalette);
            true
        }
        (true, false, false, v) if v == VK_F.0 => {
            enqueue_event(AppEvent::OpenFind);
            true
        }
        (true, false, false, v) if v == VK_D.0 => {
            enqueue_event(AppEvent::ToggleBookmark);
            true
        }
        (true, false, false, v) if v == VK_H.0 => {
            enqueue_event(AppEvent::OpenHistory);
            true
        }
        (true, true, false, v) if v == VK_O.0 => {
            enqueue_event(AppEvent::OpenBookmarks);
            true
        }
        (true, false, false, v) if v == VK_J.0 => {
            enqueue_event(AppEvent::OpenDownloads);
            true
        }
        (true, false, false, v) if v == VK_OEM_COMMA.0 => {
            enqueue_event(AppEvent::OpenSettings);
            true
        }
        (true, false, false, v) if v == VK_OEM_5.0 => {
            enqueue_event(AppEvent::VaultAutofillActive);
            true
        }
        (true, _, false, v) if v == VK_OEM_PLUS.0 || v == VK_ADD.0 => {
            enqueue_event(AppEvent::ZoomDelta(0.1));
            true
        }
        (true, false, false, v) if v == VK_OEM_MINUS.0 || v == VK_SUBTRACT.0 => {
            enqueue_event(AppEvent::ZoomDelta(-0.1));
            true
        }
        (true, false, false, v) if v == VK_0.0 || v == VK_NUMPAD0.0 => {
            enqueue_event(AppEvent::ZoomReset);
            true
        }
        (true, false, false, v) if v == VK_TAB.0 => {
            enqueue_event(AppEvent::CycleTab(1));
            true
        }
        (true, true, false, v) if v == VK_TAB.0 => {
            enqueue_event(AppEvent::CycleTab(-1));
            true
        }
        (true, false, false, v) if v == VK_R.0 => {
            enqueue_event(AppEvent::Reload);
            true
        }
        (false, false, false, v) if v == VK_F2.0 => {
            enqueue_event(AppEvent::FocusOmnibox);
            true
        }
        (false, false, false, v) if v == VK_F5.0 => {
            enqueue_event(AppEvent::Reload);
            true
        }
        (false, false, false, v) if v == VK_F11.0 => {
            enqueue_event(AppEvent::ToggleBrowserFullscreen);
            true
        }
        (false, false, true, v) if v == VK_LEFT.0 => {
            enqueue_event(AppEvent::GoBack);
            true
        }
        (false, false, true, v) if v == VK_RIGHT.0 => {
            enqueue_event(AppEvent::GoForward);
            true
        }
        (true, false, true, v) if (0x31..=0x39).contains(&v) => {
            enqueue_event(AppEvent::SwitchWorkspaceByIndex((v - 0x31) as usize));
            true
        }
        (true, false, true, v) if v == VK_R.0 => {
            enqueue_event(AppEvent::ToggleReaderMode);
            true
        }
        (true, true, false, v) if v == VK_S.0 => {
            enqueue_event(AppEvent::CaptureScreenshot {
                full_page: false,
                save_to_file: false,
            });
            true
        }
        (true, true, false, v) if v == VK_M.0 => {
            enqueue_event(AppEvent::ToggleDeviceEmulation);
            true
        }
        (true, false, true, v) if v == VK_S.0 => {
            enqueue_event(AppEvent::ToggleSplitView);
            true
        }
        (true, false, true, v) if v == VK_P.0 => {
            enqueue_event(AppEvent::TogglePictureInPicture);
            true
        }
        (true, false, true, v) if v == VK_T.0 => {
            enqueue_event(AppEvent::TranslatePage);
            true
        }
        (true, false, true, v) if v == VK_L.0 => {
            enqueue_event(AppEvent::SaveForLater);
            true
        }
        (true, false, true, v) if v == VK_V.0 => {
            enqueue_event(AppEvent::OpenClipboardViewer);
            true
        }
        _ => false,
    }
}

fn should_ignore_altgr(ctrl: bool, rmenu: bool, lmenu: bool) -> bool {
    ctrl && rmenu && !lmenu
}

/// Returns `true` when Windows reports AltGr (Right Alt + synthetic Ctrl, without Left Alt).
pub fn is_altgr_active() -> bool {
    let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) < 0 };
    let rmenu = unsafe { GetKeyState(VK_RMENU.0 as i32) < 0 };
    let lmenu = unsafe { GetKeyState(VK_LMENU.0 as i32) < 0 };
    should_ignore_altgr(ctrl, rmenu, lmenu)
}

fn register_accelerators_for(
    controller: &ICoreWebView2Controller,
    owner_hwnd_cell: Arc<AtomicIsize>,
) {
    let handler = AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
        guard_com_callback("AcceleratorKeyPressedEventHandler", || {
        let owner = HWND(owner_hwnd_cell.load(Ordering::Acquire) as *mut _);
        let _scope = enter_window_scope(owner);
        let Some(args) = args else {
            return Ok(());
        };
        let mut kind = COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN;
        if unsafe { args.KeyEventKind(&mut kind) }.is_err() {
            return Ok(());
        }
        if kind != COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN
            && kind != COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN
        {
            return Ok(());
        }

        let mut vk = 0u32;
        if unsafe { args.VirtualKey(&mut vk) }.is_err() {
            return Ok(());
        }
        let alt_gr = is_altgr_active();
        if alt_gr {
            return Ok(());
        }
        let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) < 0 };
        let shift = unsafe { GetKeyState(VK_SHIFT.0 as i32) < 0 };
        let alt = unsafe { GetKeyState(VK_MENU.0 as i32) < 0 };

        let handled = handle_accelerator_key(vk as u16, ctrl, shift, alt);

        if handled {
            unsafe {
                let _ = args.SetHandled(true);
            }
        }
        Ok(())
            })
    }));

    unsafe {
        let mut token = 0i64;
        let _ = controller.add_AcceleratorKeyPressed(&handler, &mut token);
    }
}

/// Secret prefix that proves a web message came from one of Edgey's own pages. Those pages load
/// through `NavigateToString`, so their URL alone can't tell them apart from a website.
pub fn internal_page_token() -> &'static str {
    static TOKEN: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    TOKEN.get_or_init(|| {
        let mut bytes = [0u8; 32];
        aes_gcm::aead::rand_core::RngCore::fill_bytes(&mut aes_gcm::aead::OsRng, &mut bytes);
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    })
}

fn internal_page_html(html: &str) -> HSTRING {
    HSTRING::from(html.replace("__EDGEY_TOKEN__", internal_page_token()))
}

/// URL of the document that is on screen now, unlike `Tab::url`, which may be a pending address.
pub fn live_source(webview: &ICoreWebView2) -> String {
    let mut pw = windows_core::PWSTR::null();
    if unsafe { webview.Source(&mut pw) }.is_ok() {
        take_pwstr(pw)
    } else {
        String::new()
    }
}

/// A `window.open` or `target=_blank` request waiting for its new tab's webview. The opener is
/// held until this is dropped; if no window was attached by then, `window.open` returns null.
#[derive(Debug)]
pub struct PendingPopup {
    pub uri: String,
    args: webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2NewWindowRequestedEventArgs,
    deferral: webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Deferral,
}

impl PendingPopup {
    /// Hands `webview` to the opener. WebView2 then navigates it, keeping `window.opener` and any
    /// POST body.
    pub fn attach(&self, webview: &ICoreWebView2) -> bool {
        unsafe { self.args.SetNewWindow(webview) }.is_ok()
    }
}

impl Drop for PendingPopup {
    fn drop(&mut self) {
        unsafe {
            let _ = self.deferral.Complete();
        }
    }
}

pub fn navigate_tab(webview: &ICoreWebView2, url: &str) -> bool {
    let res = unsafe {
        if url.eq_ignore_ascii_case(NEWTAB_URL) {
            return true;
        } else if url.eq_ignore_ascii_case(SETTINGS_URL) {
            let html = internal_page_html(SETTINGS_HTML);
            webview.NavigateToString(&html)
        } else if url.eq_ignore_ascii_case(DOWNLOADS_URL) {
            let html = internal_page_html(DOWNLOADS_HTML);
            webview.NavigateToString(&html)
        } else if url.eq_ignore_ascii_case(HISTORY_URL) {
            let html = internal_page_html(HISTORY_HTML);
            webview.NavigateToString(&html)
        } else if url.eq_ignore_ascii_case(BOOKMARKS_URL) {
            let html = internal_page_html(BOOKMARKS_HTML);
            webview.NavigateToString(&html)
        } else if url.eq_ignore_ascii_case(READ_LATER_URL) {
            let html = internal_page_html(READ_LATER_HTML);
            webview.NavigateToString(&html)
        } else if url.eq_ignore_ascii_case(PASSWORDS_URL) {
            let html = internal_page_html(PASSWORDS_HTML);
            webview.NavigateToString(&html)
        } else if url.eq_ignore_ascii_case(EXTENSIONS_URL) {
            let html = internal_page_html(EXTENSIONS_HTML);
            webview.NavigateToString(&html)
        } else if url.eq_ignore_ascii_case(VIEWER_URL) {
            let html = internal_page_html(VIEWER_HTML);
            webview.NavigateToString(&html)
        } else {
            let target = HSTRING::from(url);
            webview.Navigate(&target)
        }
    };
    if let Err(err) = res {
        log_webview_error(&format!("navigate_tab({url}) failed: {err:?}"));
        return !is_webview_dead_hr(err.code().0);
    }
    true
}

/// Adds a command to a right-click menu, unless WebView2 already put one with this name there.
fn add_menu_item(
    env: &ICoreWebView2Environment9,
    items: &ICoreWebView2ContextMenuItemCollection,
    index: u32,
    label: &str,
    owner: &Arc<AtomicIsize>,
    event: AppEvent,
) -> windows_core::Result<()> {
    unsafe {
        let mut count = 0u32;
        items.Count(&mut count)?;
        for i in 0..count {
            let mut pw = windows_core::PWSTR::null();
            if items.GetValueAtIndex(i)?.Label(&mut pw).is_ok()
                && take_pwstr(pw).eq_ignore_ascii_case(label)
            {
                return Ok(());
            }
        }
        let item = env.CreateContextMenuItem(
            &HSTRING::from(label),
            None,
            COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_COMMAND,
        )?;
        let owner = owner.clone();
        let handler = CustomItemSelectedEventHandler::create(Box::new(move |_, _| {
            guard_com_callback("CustomItemSelectedEventHandler", || {
                let owner = HWND(owner.load(Ordering::Acquire) as *mut _);
                enqueue_event_for(owner, event.clone());
                Ok(())
            })
        }));
        let mut token = 0i64;
        item.add_CustomItemSelected(&handler, &mut token)?;
        items.InsertValueAtIndex(index, &item)
    }
}

fn build_https_interstitial_html(original_http: &str) -> String {
    let token = internal_page_token();
    let url_json = serde_json::to_string(original_http)
        .unwrap_or_else(|_| "\"\"".into())
        .replace('&', "\\u0026")
        .replace('<', "\\u003c")
        .replace('>', "\\u003e");
    let escaped = original_http
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;");
    format!(
        r#"<!DOCTYPE html><html lang="en"><head><meta charset="UTF-8"><title>HTTPS Unavailable</title>
<style>
*{{box-sizing:border-box;margin:0;padding:0}}
html,body{{width:100%;height:100%;color-scheme:dark;background:#0c0e13;color:#e6e9ef;font-family:"Segoe UI Variable","Segoe UI",system-ui,sans-serif;display:flex;align-items:center;justify-content:center}}
.card{{max-width:460px;padding:28px;border-radius:8px;background:#161922;border:1px solid rgba(255,255,255,0.1);display:flex;flex-direction:column;gap:14px}}
h1{{font-size:17px;font-weight:600;color:#f8fafc}}
p{{font-size:13px;line-height:1.5;color:#9aa3b2}}
code{{font-family:"Cascadia Mono",Consolas,monospace;font-size:12px;color:#cbd5e1;word-break:break-all}}
.row{{display:flex;gap:10px;margin-top:6px}}
button{{height:34px;padding:0 14px;border-radius:5px;font-family:inherit;font-size:12.5px;cursor:pointer}}
.primary{{border:0;background:#e2e8f0;color:#090a0d;font-weight:600}}
.ghost{{border:1px solid rgba(255,255,255,0.14);background:transparent;color:#cbd5e1}}
</style></head><body><div class="card">
<h1>HTTPS-Only Mode</h1>
<p>Edgey tried upgrading this site to HTTPS, but the secure connection failed:</p>
<code>{escaped}</code>
<p>Proceeding over plain HTTP leaves this connection unencrypted and adds this host to your exception list.</p>
<div class="row">
<button class="ghost" id="backBtn">Go Back</button>
<button class="primary" id="proceedBtn">Proceed over HTTP</button>
</div></div>
<script>
const targetUrl = {url_json};
document.getElementById("backBtn").addEventListener("click", () => {{
  if (history.length > 1) history.back(); else window.close();
}});
document.getElementById("proceedBtn").addEventListener("click", () => {{
  window.chrome?.webview?.postMessage("{token}" + JSON.stringify({{ type: "allow_http_host", url: targetUrl }}));
}});
</script></body></html>"#
    )
}

pub fn show_https_interstitial(webview: &ICoreWebView2, original_http: &str) {
    let html = build_https_interstitial_html(original_http);
    unsafe {
        let h = HSTRING::from(html);
        let _ = webview.NavigateToString(&h);
    }
}

/// Fills the login form, but only while the document is still the one at `page_url`'s origin.
pub fn execute_autofill(webview: &ICoreWebView2, page_url: &str, username: &str, password: &str) {
    let Ok(origin) = url::Url::parse(page_url).map(|u| u.origin().ascii_serialization()) else {
        return;
    };
    let o_json = serde_json::to_string(&origin).unwrap_or_else(|_| "\"\"".into());
    let u_json = serde_json::to_string(username).unwrap_or_else(|_| "\"\"".into());
    let p_json = serde_json::to_string(password).unwrap_or_else(|_| "\"\"".into());
    let script = format!(
        r#"(() => {{
            if (location.origin !== {o_json}) return;
            const isVisibleEditable = (el) => {{
                if (!el || el.tagName !== 'INPUT' || el.disabled || el.readOnly) return false;
                const r = el.getBoundingClientRect();
                return r.width > 0 && r.height > 0;
            }};
            const setVal = (el, val) => {{
                const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set;
                if (setter) setter.call(el, val); else el.value = val;
                el.dispatchEvent(new Event('input', {{ bubbles: true }}));
                el.dispatchEvent(new Event('change', {{ bubbles: true }}));
            }};
            const userVal = {u_json};
            const pw = Array.from(document.querySelectorAll('input[type="password"]')).find(isVisibleEditable);
            const active = document.activeElement;
            const pickUserInput = (scope) => {{
                if (isVisibleEditable(active) && active.type !== 'password' && ['text', 'email', 'tel', ''].includes((active.getAttribute('type') || '').toLowerCase())) {{
                    return active;
                }}
                const cands = Array.from(scope.querySelectorAll('input[type="email"],input[autocomplete~="username"],input[autocomplete~="email"],input[type="text"],input[type="tel"],input:not([type])')).filter(isVisibleEditable);
                return cands.find(el => (el.getAttribute('autocomplete') || '').includes('username') || el.type === 'email' || (el.getAttribute('autocomplete') || '').includes('email')) || cands[0] || null;
            }};
            if (pw) {{
                if (userVal) {{
                    const target = pickUserInput(pw.form || document);
                    if (target) setVal(target, userVal);
                }}
                setVal(pw, {p_json});
            }} else if (userVal) {{
                const target = pickUserInput(document);
                if (target) setVal(target, userVal);
            }}
        }})();"#
    );
    unsafe {
        let h = HSTRING::from(script);
        let _ = webview.ExecuteScript(&h, None);
    }
}

pub fn execute_find_in_page(webview: &ICoreWebView2, query: &str, backwards: bool) {
    let q_json = serde_json::to_string(query).unwrap_or_else(|_| "\"\"".into());
    let dir = if backwards { "true" } else { "false" };
    let script = format!("window.find({q_json}, false, {dir}, true, false, false, false);");
    unsafe {
        let h = HSTRING::from(script);
        let _ = webview.ExecuteScript(&h, None);
    }
}

pub fn set_controller_zoom(controller: &ICoreWebView2Controller, zoom: f64) {
    unsafe {
        let _ = controller.SetZoomFactor(zoom);
    }
}

pub fn suspend_tab_webview(webview: &ICoreWebView2) {
    unsafe {
        if let Ok(w19) = webview.cast::<ICoreWebView2_19>() {
            let _ = w19.SetMemoryUsageTargetLevel(COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW);
        }
        if let Ok(w3) = webview.cast::<ICoreWebView2_3>() {
            let _ = w3.TrySuspend(None);
        }
    }
}

pub fn resume_tab_webview(webview: &ICoreWebView2) {
    unsafe {
        if let Ok(w3) = webview.cast::<ICoreWebView2_3>() {
            let _ = w3.Resume();
        }
        if let Ok(w19) = webview.cast::<ICoreWebView2_19>() {
            let _ = w19.SetMemoryUsageTargetLevel(COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL);
        }
    }
}

/// Safe to call repeatedly. An adopted style sheet works before the page has any elements, and
/// the page's content security policy can't block it.
pub fn inject_cosmetic_css(webview: &ICoreWebView2, css: &str) {
    let css_json = serde_json::to_string(css).unwrap_or_default();
    let script = format!(
        "(() => {{ const css = {css_json}; let c = window.__edgeyCosmetic; if (!c || c.css !== css) {{ if (c) document.adoptedStyleSheets = document.adoptedStyleSheets.filter(s => s !== c.sheet); const sheet = new CSSStyleSheet(); sheet.replaceSync(css); c = {{ css, sheet }}; Object.defineProperty(window, '__edgeyCosmetic', {{ value: c, configurable: true }}); }} if (!document.adoptedStyleSheets.includes(c.sheet)) document.adoptedStyleSheets = [...document.adoptedStyleSheets, c.sheet]; }})();"
    );
    unsafe {
        let h = HSTRING::from(script);
        let _ = webview.ExecuteScript(&h, None);
    }
}

/// How `generic_hide_inject.js` starts its messages.
const PAGE_NAMES_PREFIX: &str = r#"{"type":"page_names","#;

#[derive(serde::Deserialize)]
struct PageNames {
    page: u32,
    classes: Vec<String>,
    ids: Vec<String>,
}

/// Script that hides what the any-site rules say about the names a page reported, if anything.
fn page_names_answer(adblock: &AdblockService, msg: &str, source: &str) -> Option<String> {
    let names: PageNames = serde_json::from_str(msg).ok()?;
    let selectors =
        adblock.generic_hide_selectors(source, &extract_host(source), &names.classes, &names.ids);
    if selectors.is_empty() {
        return None;
    }
    let selectors = serde_json::to_string(&selectors).ok()?;
    Some(format!("window.__edgeyGeneric?.hide({}, {selectors});", names.page))
}

fn answer_page_names(webview: &ICoreWebView2, adblock: &AdblockService, msg: &str, source: &str) {
    if let Some(script) = page_names_answer(adblock, msg, source) {
        inject_cosmetic_script(webview, &script);
    }
}

/// Safe to call repeatedly: the page only looks again for names it hasn't reported yet.
pub fn inject_generic_hiding(webview: &ICoreWebView2) {
    inject_cosmetic_script(webview, GENERIC_HIDE_JS);
}

pub fn inject_cosmetic_script(webview: &ICoreWebView2, script: &str) {
    if script.trim().is_empty() {
        return;
    }
    unsafe {
        let h = HSTRING::from(script);
        let _ = webview.ExecuteScript(&h, None);
    }
}

pub fn set_gestures_enabled(webview: &ICoreWebView2, enabled: bool) {
    let script = format!(
        "window.__edgeyGesturesEnabled = {};",
        if enabled { "true" } else { "false" }
    );
    unsafe {
        let h = HSTRING::from(script);
        let _ = webview.ExecuteScript(&h, None);
    }
}

pub fn inject_user_css(webview: &ICoreWebView2, css: &str) {
    let css_json = serde_json::to_string(css).unwrap_or_default();
    let script = format!(
        "(() => {{ let s = document.getElementById('__edgey_user_css'); if (!s) {{ s = document.createElement('style'); s.id = '__edgey_user_css'; (document.head || document.documentElement).appendChild(s); }} s.textContent = {css_json}; }})();"
    );
    unsafe {
        let h = HSTRING::from(script);
        let _ = webview.ExecuteScript(&h, None);
    }
}

pub fn start_element_zapper(webview: &ICoreWebView2) {
    unsafe {
        let h = HSTRING::from(ZAPPER_JS);
        let _ = webview.ExecuteScript(&h, None);
    }
}

pub fn toggle_reader_mode(webview: &ICoreWebView2) {
    unsafe {
        let h = HSTRING::from(READER_JS);
        let _ = webview.ExecuteScript(&h, None);
    }
}

/// Floats the page's main video in its own window, or closes it. Calls back with `open`, `closed`,
/// `none`, `refused`, or `frame` when a video may sit in a frame from another site.
pub fn toggle_picture_in_picture(webview: &ICoreWebView2, done: impl FnOnce(String) + 'static) {
    // Browsers only open the window right after a click, so this counts as one.
    evaluate_text(webview, PIP_JS, true, done);
}

pub fn read_selected_text(webview: &ICoreWebView2, done: impl FnOnce(String) + 'static) {
    const JS: &str = r#"(() => {
        const read = (w) => {
            const text = String(w.getSelection() || "");
            if (text.trim()) return text;
            for (const f of w.document.querySelectorAll("iframe")) {
                try { const t = read(f.contentWindow); if (t) return t; } catch (_) {}
            }
            return "";
        };
        return read(window).slice(0, 20000);
    })()"#;
    evaluate_text(webview, JS, false, done);
}

/// Runs `script` and returns its text, or an empty string if it failed.
fn evaluate_text(
    webview: &ICoreWebView2,
    script: &str,
    user_gesture: bool,
    done: impl FnOnce(String) + 'static,
) {
    let params = serde_json::json!({
        "expression": script,
        "awaitPromise": true,
        "returnByValue": true,
        "userGesture": user_gesture,
    });
    call_cdp_method(webview, "Runtime.evaluate", &params.to_string(), move |res| {
        let text = res
            .ok()
            .and_then(|v| v["result"]["value"].as_str().map(str::to_string));
        done(text.unwrap_or_default());
    });
}

pub fn clear_origin_site_data(webview: &ICoreWebView2, origin: String) {
    let params = serde_json::json!({
        "origin": origin,
        "storageTypes": "all",
    })
    .to_string();
    let origin_label = origin.clone();
    let handler = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |res, _| {
        guard_com_callback("CallDevToolsProtocolMethodCompletedHandler", || {
        let ok = res.is_ok();
        enqueue_event(AppEvent::SiteDataCleared {
            origin: origin_label.clone(),
            ok,
        });
        Ok(())
            })
    }));
    unsafe {
        let method = HSTRING::from("Storage.clearDataForOrigin");
        let p = HSTRING::from(params);
        let _ = webview.CallDevToolsProtocolMethod(&method, &p, &handler);
    }
}

pub fn capture_tab_preview(webview: &ICoreWebView2, tab_id: u64) {
    let params = serde_json::json!({
        "format": "jpeg",
        "quality": 45,
        "optimizeForSpeed": true,
    })
    .to_string();
    call_cdp_method(webview, "Page.captureScreenshot", &params, move |res| {
        if let Ok(val) = res {
            if let Some(b64) = val.get("data").and_then(|v| v.as_str()) {
                if !b64.is_empty() {
                    enqueue_event(AppEvent::TabPreviewCaptured {
                        tab_id,
                        data_url: format!("data:image/jpeg;base64,{b64}"),
                    });
                }
            }
        }
    });
}

pub fn capture_screenshot(webview: &ICoreWebView2, full_page: bool, save_to_file: bool) {
    let params = serde_json::json!({
        "format": "png",
        "captureBeyondViewport": full_page,
    })
    .to_string();
    let handler = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(
        move |res, result_json| {
        guard_com_callback("CallDevToolsProtocolMethodCompletedHandler", || {
            if res.is_err() {
                enqueue_event(AppEvent::ScreenshotFailed);
                return Ok(());
            }
            let json_str = result_json.to_string();
            let parsed = serde_json::from_str::<serde_json::Value>(&json_str).ok();
            let b64 = parsed
                .as_ref()
                .and_then(|v| v.get("data"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if let Some(png_bytes) = decode_base64(b64) {
                enqueue_event(AppEvent::ScreenshotCaptured {
                    png_bytes,
                    save_to_file,
                });
            } else {
                enqueue_event(AppEvent::ScreenshotFailed);
            }
            Ok(())
                })
    },
    ));
    unsafe {
        let method = HSTRING::from("Page.captureScreenshot");
        let p = HSTRING::from(params);
        let _ = webview.CallDevToolsProtocolMethod(&method, &p, &handler);
    }
}

pub fn call_cdp_method<F>(webview: &ICoreWebView2, method: &str, params_json: &str, on_done: F)
where
    F: FnOnce(Result<serde_json::Value, String>) + 'static,
{
    let method_name = method.to_string();
    let cb = std::sync::Arc::new(std::sync::Mutex::new(Some(on_done)));
    let cb_handler = cb.clone();
    let handler = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(
        move |res, result_json| {
        guard_com_callback("CallDevToolsProtocolMethodCompletedHandler", || {
            let outcome = match res {
                Ok(()) => {
                    let s = result_json.to_string();
                    if s.trim().is_empty() {
                        Ok(serde_json::Value::Null)
                    } else {
                        serde_json::from_str::<serde_json::Value>(&s)
                            .map_err(|e| format!("Invalid CDP JSON for {method_name}: {e}"))
                    }
                }
                Err(e) => Err(format!("CDP {method_name} failed: {e}")),
            };
            if let Ok(mut guard) = cb_handler.lock() {
                if let Some(f) = guard.take() {
                    f(outcome);
                }
            }
            Ok(())
                })
    },
    ));
    unsafe {
        let m = HSTRING::from(method);
        let p = HSTRING::from(params_json);
        if let Err(e) = webview.CallDevToolsProtocolMethod(&m, &p, &handler) {
            if let Ok(mut guard) = cb.lock() {
                if let Some(f) = guard.take() {
                    f(Err(format!("CallDevToolsProtocolMethod({method}) error: {e}")));
                }
            }
        }
    }
}

pub fn fetch_tab_certificate(
    webview: &ICoreWebView2,
    owner_hwnd: HWND,
    tab_id: u64,
    origin: String,
) {
    let owner_raw = owner_hwnd.0 as isize;
    let params = serde_json::json!({ "origin": origin }).to_string();
    let got_cert = Arc::new(AtomicBool::new(false));
    let got_cert_net = got_cert.clone();
    let origin_net = origin.clone();

    call_cdp_method(webview, "Network.getCertificate", &params, move |res| {
        let owner = HWND(owner_raw as *mut _);
        let parsed = res.ok().and_then(|val| {
            let arr = val.get("tableNames")?.as_array()?;
            let chain_der: Vec<Vec<u8>> = arr
                .iter()
                .filter_map(|v| v.as_str())
                .filter_map(decode_base64)
                .collect();
            if chain_der.is_empty() {
                return None;
            }
            crate::cert::parse_der_certificate_chain(&origin_net, &chain_der)
        });
        if let Some(info) = parsed {
            got_cert_net.store(true, Ordering::Release);
            enqueue_event_for(
                owner,
                AppEvent::TabCertificateLoaded {
                    tab_id,
                    origin: origin_net,
                    info: Some(Box::new(info)),
                },
            );
        }
    });

    // Also run a one-shot Security.enable -> Security.visibleSecurityStateChanged -> Security.disable
    // to obtain TLS protocol, cipher, key exchange, and fallback certificate chain.
    let ev_name = HSTRING::from("Security.visibleSecurityStateChanged");
    let receiver = match unsafe { webview.GetDevToolsProtocolEventReceiver(&ev_name) } {
        Ok(r) => r,
        Err(_) => {
            if !got_cert.load(Ordering::Acquire) {
                enqueue_event_for(
                    owner_hwnd,
                    AppEvent::TabCertificateLoaded {
                        tab_id,
                        origin,
                        info: None,
                    },
                );
            }
            return;
        }
    };

    let handled = Rc::new(std::cell::Cell::new(false));
    let cleanup: Rc<
        std::cell::RefCell<
            Option<(
                webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2DevToolsProtocolEventReceiver,
                i64,
                ICoreWebView2,
            )>,
        >,
    > = Rc::new(std::cell::RefCell::new(None));
    let cleanup_cb = cleanup.clone();
    let handled_cb = handled.clone();
    let got_cert_sec = got_cert.clone();
    let origin_sec = origin.clone();

    let handler = DevToolsProtocolEventReceivedEventHandler::create(Box::new(move |_, args| {
        guard_com_callback("DevToolsProtocolEventReceivedEventHandler(Security)", || {
            if handled_cb.replace(true) {
                return Ok(());
            }
            if let Some((rx, tok, wv_disable)) = cleanup_cb.borrow_mut().take() {
                unsafe {
                    let _ = rx.remove_DevToolsProtocolEventReceived(tok);
                    let m_dis = HSTRING::from("Security.disable");
                    let empty = HSTRING::from("{}");
                    let _ = wv_disable.CallDevToolsProtocolMethod(&m_dis, &empty, None);
                }
            }
            let owner = HWND(owner_raw as *mut _);
            let mut tls_protocol = String::new();
            let mut tls_cipher = String::new();
            let mut tls_key_exchange = String::new();
            let mut sec_chain_der: Vec<Vec<u8>> = Vec::new();
            if let Some(args) = args {
                let mut pw = windows_core::PWSTR::null();
                if unsafe { args.ParameterObjectAsJson(&mut pw) }.is_ok() {
                    let json_str = take_pwstr(pw);
                    if let Ok(val) = serde_json::from_str::<serde_json::Value>(&json_str) {
                        if let Some(cs) = val
                            .get("visibleSecurityState")
                            .and_then(|v| v.get("certificateSecurityState"))
                        {
                            tls_protocol = cs
                                .get("protocol")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string();
                            tls_cipher = cs
                                .get("cipher")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string();
                            tls_key_exchange = cs
                                .get("keyExchangeGroup")
                                .and_then(|v| v.as_str())
                                .filter(|s| !s.is_empty())
                                .or_else(|| cs.get("keyExchange").and_then(|v| v.as_str()))
                                .unwrap_or("")
                                .to_string();
                            if let Some(arr) = cs.get("certificate").and_then(|v| v.as_array()) {
                                sec_chain_der = arr
                                    .iter()
                                    .filter_map(|v| v.as_str())
                                    .filter_map(decode_base64)
                                    .collect();
                            }
                        }
                    }
                }
            }
            if !sec_chain_der.is_empty() {
                if let Some(mut info) =
                    crate::cert::parse_der_certificate_chain(&origin_sec, &sec_chain_der)
                {
                    got_cert_sec.store(true, Ordering::Release);
                    info.tls_protocol = tls_protocol;
                    info.tls_cipher = tls_cipher;
                    info.tls_key_exchange = tls_key_exchange;
                    enqueue_event_for(
                        owner,
                        AppEvent::TabCertificateLoaded {
                            tab_id,
                            origin: origin_sec.clone(),
                            info: Some(Box::new(info)),
                        },
                    );
                    return Ok(());
                }
            }
            enqueue_event_for(
                owner,
                AppEvent::TabCertificateTlsUpdated {
                    tab_id,
                    origin: origin_sec.clone(),
                    tls_protocol,
                    tls_cipher,
                    tls_key_exchange,
                    unavailable_if_missing: true,
                },
            );
            Ok(())
        })
    }));

    let mut tok = 0i64;
    if unsafe { receiver.add_DevToolsProtocolEventReceived(&handler, &mut tok) }.is_err() {
        if !got_cert.load(Ordering::Acquire) {
            enqueue_event_for(
                owner_hwnd,
                AppEvent::TabCertificateLoaded {
                    tab_id,
                    origin,
                    info: None,
                },
            );
        }
        return;
    }
    *cleanup.borrow_mut() = Some((receiver, tok, webview.clone()));

    let enable_res = unsafe {
        let m_en = HSTRING::from("Security.enable");
        let empty = HSTRING::from("{}");
        webview.CallDevToolsProtocolMethod(&m_en, &empty, None)
    };
    if enable_res.is_err() {
        if let Some((rx, old_tok, _)) = cleanup.borrow_mut().take() {
            unsafe {
                let _ = rx.remove_DevToolsProtocolEventReceived(old_tok);
            }
        }
        if !got_cert.load(Ordering::Acquire) {
            enqueue_event_for(
                owner_hwnd,
                AppEvent::TabCertificateLoaded {
                    tab_id,
                    origin,
                    info: None,
                },
            );
        }
    }
}

pub fn attach_agent_cdp(webview: &ICoreWebView2, tab_id: u64) {
    unsafe {
        let m_rt = HSTRING::from("Runtime.enable");
        let m_net = HSTRING::from("Network.enable");
        let m_page = HSTRING::from("Page.enable");
        let empty = HSTRING::from("{}");
        let _ = webview.CallDevToolsProtocolMethod(&m_rt, &empty, None);
        let _ = webview.CallDevToolsProtocolMethod(&m_net, &empty, None);
        let _ = webview.CallDevToolsProtocolMethod(&m_page, &empty, None);

        for ev in [
            "Page.javascriptDialogOpening",
            "Page.javascriptDialogClosed",
            "Runtime.consoleAPICalled",
            "Runtime.exceptionThrown",
            "Network.requestWillBeSent",
            "Network.responseReceived",
            "Network.loadingFailed",
            "Input.dragIntercepted",
        ] {
            let ev_name = ev;
            let ev_h = HSTRING::from(ev);
            if let Ok(receiver) = webview.GetDevToolsProtocolEventReceiver(&ev_h) {
                let mut token = 0i64;
                let handler = DevToolsProtocolEventReceivedEventHandler::create(Box::new(
                    move |_wv, args| {
                    guard_com_callback("DevToolsProtocolEventReceivedEventHandler", || {
                        if let Some(args) = args {
                            let mut pw = windows_core::PWSTR::null();
                            if args.ParameterObjectAsJson(&mut pw).is_ok() {
                                let json_str = take_pwstr(pw);
                                if let Ok(payload) = serde_json::from_str::<serde_json::Value>(&json_str) {
                                    enqueue_event(AppEvent::AgentCdpEvent {
                                        tab_id,
                                        event: ev_name,
                                        payload,
                                    });
                                }
                            }
                        }
                        Ok(())
                                        })
                },
                ));
                let _ = receiver.add_DevToolsProtocolEventReceived(&handler, &mut token);
            }
        }
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SavedSessionCookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub path: String,
    pub is_http_only: bool,
    pub is_secure: bool,
    pub same_site: i32,
}

/// Each WebView2 profile has its own file, so an isolated workspace's logins stay in it.
/// `None` is the default profile.
pub fn session_cookies_path(profile: Option<&str>) -> std::path::PathBuf {
    let name = match profile {
        Some(p) => {
            let safe: String = p
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' })
                .collect();
            format!("session_cookies.{safe}.bin")
        }
        None => "session_cookies.bin".to_string(),
    };
    crate::gestures::default_config_dir().join(name)
}

/// Last JSON written per file, to skip unchanged snapshots.
static LAST_SAVED_COOKIE_JSON: std::sync::Mutex<
    std::collections::BTreeMap<std::path::PathBuf, Vec<u8>>,
> = std::sync::Mutex::new(std::collections::BTreeMap::new());

/// WebView2 reports cookies with unspecified `SameSite` as `NONE (0)`, which Chromium rejects
/// on restore when `is_secure` is false. Normalize those to `LAX (1)` to match browser defaults.
pub fn normalize_cookie_same_site(same_site: i32, is_secure: bool) -> i32 {
    if !is_secure && same_site == COREWEBVIEW2_COOKIE_SAME_SITE_KIND_NONE.0 {
        COREWEBVIEW2_COOKIE_SAME_SITE_KIND_LAX.0
    } else {
        same_site
    }
}

fn write_session_cookies_file(profile: Option<&str>, saved: &[SavedSessionCookie]) {
    let target = session_cookies_path(profile);
    let target_exists = target.exists();
    let Ok(json) = serde_json::to_vec(saved) else {
        return;
    };
    if target_exists {
        if let Ok(last) = LAST_SAVED_COOKIE_JSON.lock() {
            if last.get(&target) == Some(&json) {
                return;
            }
        }
    }
    let Ok(blob) = crate::vault::dpapi_protect(&json) else {
        return;
    };
    if let Some(parent) = target.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let tmp = target.with_extension(format!("{}.tmp", std::process::id()));
    if std::fs::write(&tmp, blob).is_err() {
        return;
    }
    let mut renamed = false;
    for attempt in 0..3 {
        if std::fs::rename(&tmp, &target).is_ok() {
            renamed = true;
            break;
        }
        if attempt < 2 {
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
    }
    if renamed {
        if let Ok(mut last) = LAST_SAVED_COOKIE_JSON.lock() {
            last.insert(target, json);
        }
    } else {
        let _ = std::fs::remove_file(&tmp);
    }
}

/// `None` when the list could not be read, so that a failure is not saved as "no cookies".
fn collect_session_cookies(list: &ICoreWebView2CookieList) -> Option<Vec<SavedSessionCookie>> {
    let mut count = 0u32;
    if unsafe { list.Count(&mut count) }.is_err() {
        return None;
    }
    let mut saved: Vec<SavedSessionCookie> = Vec::new();
    for i in 0..count {
        let Ok(cookie) = (unsafe { list.GetValueAtIndex(i) }) else {
            continue;
        };
        let mut is_sess = windows_core::BOOL(0);
        if unsafe { cookie.IsSession(&mut is_sess) }.is_err() || !is_sess.as_bool() {
            continue;
        }
        let mut name_pw = windows_core::PWSTR::null();
        let mut val_pw = windows_core::PWSTR::null();
        let mut dom_pw = windows_core::PWSTR::null();
        let mut path_pw = windows_core::PWSTR::null();
        let mut http_only = windows_core::BOOL(0);
        let mut secure = windows_core::BOOL(0);
        let mut same_site = COREWEBVIEW2_COOKIE_SAME_SITE_KIND(0);

        unsafe {
            if cookie.Name(&mut name_pw).is_err()
                || cookie.Value(&mut val_pw).is_err()
                || cookie.Domain(&mut dom_pw).is_err()
                || cookie.Path(&mut path_pw).is_err()
            {
                continue;
            }
            let _ = cookie.IsHttpOnly(&mut http_only);
            let _ = cookie.IsSecure(&mut secure);
            let _ = cookie.SameSite(&mut same_site);
        }
        let name = take_pwstr(name_pw);
        let value = take_pwstr(val_pw);
        let domain = take_pwstr(dom_pw);
        let path = take_pwstr(path_pw);
        saved.push(SavedSessionCookie {
            name,
            value,
            domain,
            path,
            is_http_only: http_only.as_bool(),
            is_secure: secure.as_bool(),
            same_site: same_site.0,
        });
    }
    Some(saved)
}

/// Restores DPAPI-encrypted session cookies (such as YouTube's `wide=1` Theater mode cookie)
/// before saved tabs start navigating.
pub fn restore_session_cookies(webview: &ICoreWebView2, profile: Option<&str>) {
    let path = session_cookies_path(profile);
    let Ok(blob) = std::fs::read(&path) else {
        return;
    };
    let Ok(plain) = crate::vault::dpapi_unprotect(&blob) else {
        return;
    };
    let Ok(cookies) = serde_json::from_slice::<Vec<SavedSessionCookie>>(&plain) else {
        return;
    };
    let Ok(wv2) = webview.cast::<ICoreWebView2_2>() else {
        return;
    };
    let Ok(cm) = (unsafe { wv2.CookieManager() }) else {
        return;
    };
    for c in cookies {
        if c.name.is_empty() || c.domain.is_empty() {
            continue;
        }
        unsafe {
            let name = HSTRING::from(c.name);
            let value = HSTRING::from(c.value);
            let domain = HSTRING::from(c.domain);
            let path_h = HSTRING::from(if c.path.is_empty() { "/" } else { &c.path });
            if let Ok(cookie) = cm.CreateCookie(&name, &value, &domain, &path_h) {
                let ss = normalize_cookie_same_site(c.same_site, c.is_secure);
                let _ = cookie.SetIsHttpOnly(c.is_http_only);
                let _ = cookie.SetIsSecure(c.is_secure);
                let _ = cookie.SetSameSite(COREWEBVIEW2_COOKIE_SAME_SITE_KIND(ss));
                let _ = cm.AddOrUpdateCookie(&cookie);
            }
        }
    }
}

/// Snapshots all current session cookies (no expiry) asynchronously and saves them encrypted
/// with Windows DPAPI so they persist across restarts.
pub fn snapshot_session_cookies_async(webview: &ICoreWebView2, profile: Option<String>) {
    let Ok(wv2) = webview.cast::<ICoreWebView2_2>() else {
        return;
    };
    let Ok(cm) = (unsafe { wv2.CookieManager() }) else {
        return;
    };
    let handler = GetCookiesCompletedHandler::create(Box::new(move |res, list_opt| {
        guard_com_callback("GetCookiesCompletedHandler", || {
        if res.is_err() {
            return Ok(());
        }
        let Some(list) = list_opt else {
            return Ok(());
        };
        if let Some(saved) = collect_session_cookies(&list) {
            std::thread::spawn(move || {
                write_session_cookies_file(profile.as_deref(), &saved);
            });
        }
        Ok(())
            })
    }));
    unsafe {
        let _ = cm.GetCookies(PCWSTR::null(), &handler);
    }
}

/// Snapshots and writes all current session cookies synchronously, pumping Win32 messages
/// for up to `timeout_ms` so teardown (`WM_CLOSE`) flushes late changes like YouTube `wide=1`.
pub fn snapshot_session_cookies_sync(
    webview: &ICoreWebView2,
    profile: Option<String>,
    timeout_ms: u64,
) {
    let Ok(wv2) = webview.cast::<ICoreWebView2_2>() else {
        return;
    };
    let Ok(cm) = (unsafe { wv2.CookieManager() }) else {
        return;
    };
    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let done_cb = done.clone();
    let handler = GetCookiesCompletedHandler::create(Box::new(move |res, list_opt| {
        guard_com_callback("GetCookiesCompletedHandler", || {
        if res.is_ok() {
            if let Some(list) = list_opt {
                if let Some(saved) = collect_session_cookies(&list) {
                    write_session_cookies_file(profile.as_deref(), &saved);
                }
            }
        }
        done_cb.store(true, std::sync::atomic::Ordering::Release);
        Ok(())
            })
    }));
    if unsafe { cm.GetCookies(PCWSTR::null(), &handler) }.is_err() {
        return;
    }
    let started = std::time::Instant::now();
    let timeout = std::time::Duration::from_millis(timeout_ms);
    let mut msg = MSG::default();
    while !done.load(std::sync::atomic::Ordering::Acquire) && started.elapsed() < timeout {
        let mut pumped = false;
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                pumped = true;
                if msg.message == WM_QUIT {
                    PostQuitMessage(msg.wParam.0 as i32);
                    return;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
                if done.load(std::sync::atomic::Ordering::Acquire) {
                    return;
                }
            }
        }
        if !pumped {
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }
}

const VIDEO_RESUME_JS: &str = r#"(() => {
  if (window.__edgeyVideoResumeInstalled) return;
  window.__edgeyVideoResumeInstalled = true;
  let lastUrl = '';
  let lastSentSec = -1;

  function isAdPlaying() {
    const p = document.querySelector('.html5-video-player');
    return !!(p && p.classList.contains('ad-showing'));
  }

  function findMainVideo() {
    const vids = document.querySelectorAll('video');
    let best = null;
    let bestArea = 0;
    for (const v of vids) {
      const r = v.getBoundingClientRect();
      const area = r.width * r.height;
      if (area > bestArea) {
        bestArea = area;
        best = v;
      }
    }
    return best || vids[0] || null;
  }

  function report(force) {
    try {
      if (!window.chrome || !window.chrome.webview) return;
      if (isAdPlaying()) return;
      const v = findMainVideo();
      if (!v) return;
      const dur = v.duration;
      if (!isFinite(dur) || dur < 30) return;
      const t = Math.floor(v.currentTime || 0);
      const url = location.href;
      if (url !== lastUrl) {
        lastUrl = url;
        lastSentSec = -1;
      }
      if (!force && !v.ended && lastSentSec >= 0 && Math.abs(t - lastSentSec) < 3) return;
      lastSentSec = t;
      window.chrome.webview.postMessage(JSON.stringify({
        type: 'video_progress',
        url,
        time: t,
        duration: Math.floor(dur),
        ended: !!v.ended
      }));
    } catch (_) {}
  }

  function bindEvents(v) {
    if (!v || v.__edgeyResumeBound) return;
    v.__edgeyResumeBound = true;
    v.addEventListener('pause', () => report(true));
    v.addEventListener('seeked', () => report(true));
    v.addEventListener('ended', () => report(true));
  }

  const isYouTube = /(^|\.)youtube\.com$/i.test(location.hostname);
  function readWide() {
    try {
      const m = document.cookie.match(/(?:^|;\s*)wide=([^;]*)/);
      return m ? m[1] : '';
    } catch (_) {
      return '';
    }
  }
  let lastWide = isYouTube ? readWide() : '';
  let dirtyTimer = null;
  function notifyCookiesDirty() {
    if (dirtyTimer) clearTimeout(dirtyTimer);
    dirtyTimer = setTimeout(() => {
      dirtyTimer = null;
      try {
        if (window.chrome && window.chrome.webview) {
          window.chrome.webview.postMessage(JSON.stringify({ type: 'session_cookies_dirty' }));
        }
      } catch (_) {}
    }, 180);
  }
  if (isYouTube) {
    document.addEventListener('click', (e) => {
      const t = e.target;
      if (t && t.closest && t.closest('.ytp-size-button')) {
        notifyCookiesDirty();
      }
    }, true);
    document.addEventListener('keydown', (e) => {
      if (e.ctrlKey || e.altKey || e.metaKey) return;
      if (e.key !== 't' && e.key !== 'T') return;
      const ae = document.activeElement;
      if (ae && (ae.tagName === 'INPUT' || ae.tagName === 'TEXTAREA' || ae.isContentEditable)) return;
      notifyCookiesDirty();
    }, true);
  }

  setInterval(() => {
    if (isYouTube) {
      const w = readWide();
      if (w !== lastWide) {
        lastWide = w;
        notifyCookiesDirty();
      }
    }
    const v = findMainVideo();
    if (v) {
      bindEvents(v);
      if (!v.paused && !v.ended) report(false);
    }
  }, 4000);

  window.addEventListener('pagehide', () => report(true));
  document.addEventListener('visibilitychange', () => {
    if (document.visibilityState === 'hidden') report(true);
  });
})();"#;

pub fn apply_video_resume(webview: &ICoreWebView2, target_secs: i64) {
    if target_secs < 5 {
        return;
    }
    let script = format!(
        r#"(() => {{
  const target = {target_secs};
  const startedAt = Date.now();
  const timer = setInterval(() => {{
    if (Date.now() - startedAt > 8000) {{ clearInterval(timer); return; }}
    const p = document.querySelector('.html5-video-player');
    if (p && p.classList.contains('ad-showing')) return;
    const v = document.querySelector('video');
    if (!v || v.readyState < 1) return;
    if (!isFinite(v.duration) || v.duration <= target + 5) return;
    if (v.currentTime < 4) {{
      try {{ v.currentTime = target; }} catch (_) {{}}
    }}
    clearInterval(timer);
  }}, 250);
}})();"#
    );
    unsafe {
        let h = HSTRING::from(script);
        let _ = webview.ExecuteScript(&h, None);
    }
}

pub fn encode_base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((triple >> 6) & 0x3F) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(triple & 0x3F) as usize] as char
        } else {
            '='
        });
    }
    out
}

pub fn decode_base64(input: &str) -> Option<Vec<u8>> {
    let clean: Vec<u8> = input
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    if clean.is_empty() || !clean.len().is_multiple_of(4) {
        return None;
    }
    let val = |b: u8| -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    };
    let mut out = Vec::with_capacity(clean.len() / 4 * 3);
    for chunk in clean.chunks(4) {
        let a = val(chunk[0])?;
        let b = val(chunk[1])?;
        out.push((a << 2) | (b >> 4));
        if chunk[2] != b'=' {
            let c = val(chunk[2])?;
            out.push((b << 4) | (c >> 2));
            if chunk[3] != b'=' {
                let d = val(chunk[3])?;
                out.push((c << 6) | d);
            }
        }
    }
    Some(out)
}

/// What the downloads page sends along with a file that was dropped on it, to share.
const SHARE_DROP: &str = "share_drop";

/// Where the file that came with a message is. Only WebView2 can tell; the page itself can't.
fn dropped_file(args: &ICoreWebView2WebMessageReceivedEventArgs) -> Option<std::path::PathBuf> {
    unsafe {
        let args = args.cast::<ICoreWebView2WebMessageReceivedEventArgs2>().ok()?;
        let file = args.AdditionalObjects().ok()?.GetValueAtIndex(0).ok()?;
        let mut path = windows_core::PWSTR::null();
        file.cast::<ICoreWebView2File>().ok()?.Path(&mut path).ok()?;
        let path = take_pwstr(path);
        (!path.is_empty()).then(|| path.into())
    }
}

pub fn post_json_to_webview(webview: &ICoreWebView2, json: &str) {
    unsafe {
        let h = HSTRING::from(json);
        let _ = webview.PostWebMessageAsJson(&h);
    }
}

/// How many screen pixels one CSS pixel of the page takes up, from the screen's scaling and the zoom.
pub fn page_scale(controller: &ICoreWebView2Controller) -> f64 {
    let (mut screen, mut zoom) = (1.0, 1.0);
    unsafe {
        if let Ok(c3) = controller.cast::<ICoreWebView2Controller3>() {
            let _ = c3.RasterizationScale(&mut screen);
        }
        let _ = controller.ZoomFactor(&mut zoom);
    }
    let scale = screen * zoom;
    if scale.is_finite() && scale > 0.0 { scale } else { 1.0 }
}

/// The size of the page in CSS pixels, as the page itself measures it.
pub fn page_size(controller: &ICoreWebView2Controller) -> Option<(i32, i32)> {
    let mut rc = RECT::default();
    unsafe { controller.Bounds(&mut rc) }.ok()?;
    let scale = page_scale(controller);
    let css = |px: i32| (f64::from(px) / scale).round() as i32;
    let size = (css(rc.right - rc.left), css(rc.bottom - rc.top));
    (size.0 > 0 && size.1 > 0).then_some(size)
}

pub fn set_controller_bounds(controller: &ICoreWebView2Controller, rect: RECT) -> bool {
    let res = unsafe { controller.SetBounds(rect) };
    if let Err(err) = res {
        if is_webview_dead_hr(err.code().0) {
            log_webview_error(&format!("set_controller_bounds failed: {err:?}"));
            return false;
        }
    }
    true
}

pub fn set_controller_visible(controller: &ICoreWebView2Controller, visible: bool) -> bool {
    let res = unsafe { controller.SetIsVisible(visible) };
    if let Err(err) = res {
        if is_webview_dead_hr(err.code().0) {
            log_webview_error(&format!("set_controller_visible({visible}) failed: {err:?}"));
            return false;
        }
    }
    true
}

/// Sets the colour behind pages that have no background of their own. It is dark while a page
/// loads, to avoid a white flash, and white once a web page's content is there, as sites expect.
pub fn set_page_background(controller: &ICoreWebView2Controller, white: bool) {
    if white {
        set_controller_bg_color(controller, 0xff, 0xff, 0xff);
    } else {
        set_controller_bg_color(controller, 0x0c, 0x0e, 0x13);
    }
}

pub fn set_controller_bg_color(controller: &ICoreWebView2Controller, r: u8, g: u8, b: u8) {
    unsafe {
        if let Ok(c2) = controller.cast::<ICoreWebView2Controller2>() {
            let color = COREWEBVIEW2_COLOR {
                A: 255,
                R: r,
                G: g,
                B: b,
            };
            let _ = c2.SetDefaultBackgroundColor(color);
        }
    }
}

pub fn set_dark_color_scheme(webview: &ICoreWebView2) {
    unsafe {
        if let Ok(w13) = webview.cast::<ICoreWebView2_13>() {
            if let Ok(profile) = w13.Profile() {
                let _ = profile.SetPreferredColorScheme(COREWEBVIEW2_PREFERRED_COLOR_SCHEME_DARK);
            }
        }
    }
}

pub fn set_controller_muted(webview: &ICoreWebView2, muted: bool) {
    unsafe {
        if let Ok(w8) = webview.cast::<ICoreWebView2_8>() {
            let _ = w8.SetIsMuted(muted);
        }
    }
}

pub fn webview_go_back(webview: &ICoreWebView2) -> bool {
    let res = unsafe { webview.GoBack() };
    if let Err(err) = res {
        if is_webview_dead_hr(err.code().0) {
            log_webview_error(&format!("webview_go_back failed: {err:?}"));
            return false;
        }
    }
    true
}

pub fn webview_go_forward(webview: &ICoreWebView2) -> bool {
    let res = unsafe { webview.GoForward() };
    if let Err(err) = res {
        if is_webview_dead_hr(err.code().0) {
            log_webview_error(&format!("webview_go_forward failed: {err:?}"));
            return false;
        }
    }
    true
}

pub fn webview_reload(webview: &ICoreWebView2) -> bool {
    let res = unsafe { webview.Reload() };
    if let Err(err) = res {
        if is_webview_dead_hr(err.code().0) {
            log_webview_error(&format!("webview_reload failed: {err:?}"));
            return false;
        }
    }
    true
}

pub fn webview_stop(webview: &ICoreWebView2) -> bool {
    let res = unsafe { webview.Stop() };
    if let Err(err) = res {
        if is_webview_dead_hr(err.code().0) {
            log_webview_error(&format!("webview_stop failed: {err:?}"));
            return false;
        }
    }
    true
}

pub fn inject_auto_formatter(webview: &ICoreWebView2) {
    let h = HSTRING::from(FORMAT_JS);
    unsafe {
        let _ = webview.ExecuteScript(&h, None);
    }
}

pub fn inject_cws_hook(webview: &ICoreWebView2) {
    let h = HSTRING::from(CWS_INJECT_JS);
    unsafe {
        let _ = webview.ExecuteScript(&h, None);
    }
}

pub fn post_string_to_webview(webview: &ICoreWebView2, text: &str) {
    let h = HSTRING::from(text);
    unsafe {
        let _ = webview.PostWebMessageAsString(&h);
    }
}

pub fn set_split_scroll_sync(webview: &ICoreWebView2, enabled: bool) {
    let script = format!(
        r#"(() => {{
  window.__edgeySplitSyncEnabled = {enabled};
  if (window.__edgeySplitSyncInstalled) return;
  window.__edgeySplitSyncInstalled = true;
  let raf = false;
  window.addEventListener("scroll", () => {{
    if (!window.__edgeySplitSyncEnabled) return;
    if (performance.now() < (window.__edgeySyncLockUntil || 0)) return;
    if (raf) return;
    raf = true;
    requestAnimationFrame(() => {{
      raf = false;
      if (!window.__edgeySplitSyncEnabled) return;
      if (performance.now() < (window.__edgeySyncLockUntil || 0)) return;
      const de = document.documentElement;
      const maxX = Math.max(0, de.scrollWidth - window.innerWidth);
      const maxY = Math.max(0, de.scrollHeight - window.innerHeight);
      const rx = maxX > 0 ? Math.min(1, Math.max(0, window.scrollX / maxX)) : 0;
      const ry = maxY > 0 ? Math.min(1, Math.max(0, window.scrollY / maxY)) : 0;
      try {{
        window.chrome?.webview?.postMessage(JSON.stringify({{ type: "split_scroll_sync", rx, ry }}));
      }} catch (_) {{}}
    }});
  }}, {{ passive: true }});
}})();"#
    );
    let h = HSTRING::from(script);
    unsafe {
        let _ = webview.ExecuteScript(&h, None);
    }
}

pub fn apply_split_scroll_sync(webview: &ICoreWebView2, rx: f64, ry: f64) {
    let rx = rx.clamp(0.0, 1.0);
    let ry = ry.clamp(0.0, 1.0);
    let script = format!(
        r#"(() => {{
  window.__edgeySyncLockUntil = performance.now() + 90;
  const de = document.documentElement;
  const maxX = Math.max(0, de.scrollWidth - window.innerWidth);
  const maxY = Math.max(0, de.scrollHeight - window.innerHeight);
  window.scrollTo({{ left: maxX * {rx}, top: maxY * {ry}, behavior: "instant" }});
}})();"#
    );
    let h = HSTRING::from(script);
    unsafe {
        let _ = webview.ExecuteScript(&h, None);
    }
}

/// Returns `(profile_name, ICoreWebView2Profile7)` for a WebView2 instance.
/// The default profile returns `""`.
pub fn get_webview_profile7(webview: &ICoreWebView2) -> Option<(String, ICoreWebView2Profile7)> {
    unsafe {
        let w13 = webview.cast::<ICoreWebView2_13>().ok()?;
        let profile = w13.Profile().ok()?;
        let mut pw = windows_core::PWSTR::null();
        let name = if profile.ProfileName(&mut pw).is_ok() {
            take_pwstr(pw)
        } else {
            String::new()
        };
        let p7 = profile.cast::<ICoreWebView2Profile7>().ok()?;
        Some((name, p7))
    }
}

pub fn profile_add_extension(
    profile: &ICoreWebView2Profile7,
    owner_hwnd: HWND,
    folder_path: &str,
    desired_enabled: bool,
    lookup_key: String,
) {
    profile_add_extension_with_cb(
        profile,
        owner_hwnd,
        folder_path,
        desired_enabled,
        lookup_key,
        None,
    );
}

fn profile_add_extension_with_cb(
    profile: &ICoreWebView2Profile7,
    owner_hwnd: HWND,
    folder_path: &str,
    desired_enabled: bool,
    lookup_key: String,
    on_done: Option<Arc<dyn Fn() + Send + Sync>>,
) {
    let owner_raw = owner_hwnd.0 as isize;
    let folder_h = HSTRING::from(folder_path);
    let once = OnceCallback::new(on_done);
    let once_sync = once.clone();
    let handler = ProfileAddBrowserExtensionCompletedHandler::create(Box::new(move |hr, ext| {
        guard_com_callback("ProfileAddBrowserExtensionCompletedHandler", || {
        let owner = HWND(owner_raw as *mut _);
        if hr.is_err() {
            enqueue_event_for(
                owner,
                AppEvent::ExtensionRegisteredInProfile {
                    lookup_key,
                    runtime_id: String::new(),
                    ok: false,
                    error: Some(format!("AddBrowserExtension failed: {hr:?}")),
                },
            );
            once.fire();
            return Ok(());
        }
        let Some(ext) = ext else {
            enqueue_event_for(
                owner,
                AppEvent::ExtensionRegisteredInProfile {
                    lookup_key,
                    runtime_id: String::new(),
                    ok: false,
                    error: Some("WebView2 returned no extension handle".to_string()),
                },
            );
            once.fire();
            return Ok(());
        };
        let mut id_pw = windows_core::PWSTR::null();
        let runtime_id = if unsafe { ext.Id(&mut id_pw) }.is_ok() {
            take_pwstr(id_pw)
        } else {
            String::new()
        };
        let mut cur_enabled = windows_core::BOOL(1);
        unsafe {
            let _ = ext.IsEnabled(&mut cur_enabled);
        }
        if cur_enabled.as_bool() != desired_enabled {
            let eh = BrowserExtensionEnableCompletedHandler::create(Box::new(|_| Ok(())));
            unsafe {
                let _ = ext.Enable(desired_enabled, &eh);
            }
        }
        enqueue_event_for(
            owner,
            AppEvent::ExtensionRegisteredInProfile {
                lookup_key,
                runtime_id,
                ok: true,
                error: None,
            },
        );
        once.fire();
        Ok(())
            })
    }));
    let sync_res = unsafe { profile.AddBrowserExtension(&folder_h, &handler) };
    if let Err(err) = sync_res {
        log_webview_error(&format!(
            "AddBrowserExtension sync failed for {folder_path}: {err:?}"
        ));
        once_sync.fire();
    }
}

fn find_extension_in_list(
    list: &ICoreWebView2BrowserExtensionList,
    target_id: &str,
) -> Option<ICoreWebView2BrowserExtension> {
    let mut count = 0u32;
    if unsafe { list.Count(&mut count) }.is_err() {
        return None;
    }
    for i in 0..count {
        if let Ok(ext) = unsafe { list.GetValueAtIndex(i) } {
            let mut pw = windows_core::PWSTR::null();
            if unsafe { ext.Id(&mut pw) }.is_ok() && take_pwstr(pw) == target_id {
                return Some(ext);
            }
        }
    }
    None
}

pub fn profile_set_extension_enabled(
    profile: &ICoreWebView2Profile7,
    runtime_id: &str,
    enabled: bool,
) {
    let target = runtime_id.to_string();
    let handler = ProfileGetBrowserExtensionsCompletedHandler::create(Box::new(move |hr, list| {
        guard_com_callback("ProfileGetBrowserExtensionsCompletedHandler", || {
        if hr.is_err() {
            return Ok(());
        }
        if let Some(ext) = list.and_then(|l| find_extension_in_list(&l, &target)) {
            let eh = BrowserExtensionEnableCompletedHandler::create(Box::new(|_| Ok(())));
            unsafe {
                let _ = ext.Enable(enabled, &eh);
            }
        }
        Ok(())
            })
    }));
    unsafe {
        let _ = profile.GetBrowserExtensions(&handler);
    }
}

struct OnceCallback {
    fired: AtomicBool,
    cb: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl OnceCallback {
    fn new(cb: Option<Arc<dyn Fn() + Send + Sync>>) -> Arc<Self> {
        Arc::new(Self {
            fired: AtomicBool::new(false),
            cb,
        })
    }

    fn fire(&self) {
        if self
            .fired
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            if let Some(ref f) = self.cb {
                f();
            }
        }
    }
}

pub fn profile_remove_extension(
    profile: &ICoreWebView2Profile7,
    runtime_id: &str,
    on_done: Option<Arc<dyn Fn() + Send + Sync>>,
) {
    let target = runtime_id.to_string();
    let once = OnceCallback::new(on_done);
    let once_sync = once.clone();
    let handler = ProfileGetBrowserExtensionsCompletedHandler::create(Box::new(move |hr, list| {
        guard_com_callback("ProfileGetBrowserExtensionsCompletedHandler", || {
            if hr.is_err() {
                log_webview_error(&format!("GetBrowserExtensions failed during remove({target}): {hr:?}"));
                once.fire();
                return Ok(());
            }
            if let Some(ext) = list.and_then(|l| find_extension_in_list(&l, &target)) {
                let once_rm = once.clone();
                let target_rm = target.clone();
                let rh = BrowserExtensionRemoveCompletedHandler::create(Box::new(move |rhr| {
                    guard_com_callback("BrowserExtensionRemoveCompletedHandler", || {
                        if let Err(err) = rhr {
                            log_webview_error(&format!(
                                "BrowserExtension::Remove({target_rm}) failed: {err:?}"
                            ));
                        }
                        once_rm.fire();
                        Ok(())
                    })
                }));
                let sync_rm = unsafe { ext.Remove(&rh) };
                if let Err(err) = sync_rm {
                    log_webview_error(&format!(
                        "BrowserExtension::Remove({target}) sync failed: {err:?}"
                    ));
                    once.fire();
                }
            } else {
                once.fire();
            }
            Ok(())
        })
    }));
    let sync_get = unsafe { profile.GetBrowserExtensions(&handler) };
    if let Err(err) = sync_get {
        log_webview_error(&format!("GetBrowserExtensions sync failed during remove: {err:?}"));
        once_sync.fire();
    }
}

pub fn profile_reinstall_extension(
    profile: &ICoreWebView2Profile7,
    owner_hwnd: HWND,
    runtime_id: String,
    folder_path: String,
    desired_enabled: bool,
    lookup_key: String,
) {
    let p_clone = profile.clone();
    let owner_raw = owner_hwnd.0 as isize;
    let handler = ProfileGetBrowserExtensionsCompletedHandler::create(Box::new(move |hr, list| {
        guard_com_callback("ProfileGetBrowserExtensionsCompletedHandler", || {
        let owner = HWND(owner_raw as *mut _);
        let matched = if hr.is_ok() {
            list.and_then(|l| find_extension_in_list(&l, &runtime_id))
        } else {
            None
        };
        if let Some(ext) = matched {
            let p_after = p_clone.clone();
            let fp = folder_path.clone();
            let lk = lookup_key.clone();
            let rh = BrowserExtensionRemoveCompletedHandler::create(Box::new(move |_| {
                guard_com_callback("BrowserExtensionRemoveCompletedHandler", || {
                profile_add_extension(&p_after, owner, &fp, desired_enabled, lk.clone());
                Ok(())
                            })
            }));
            unsafe {
                let _ = ext.Remove(&rh);
            }
        } else {
            profile_add_extension(&p_clone, owner, &folder_path, desired_enabled, lookup_key);
        }
        Ok(())
            })
    }));
    unsafe {
        let _ = profile.GetBrowserExtensions(&handler);
    }
}

/// Synchronizes a WebView2 profile so its installed extensions match `desired`
/// `(lookup_key, runtime_id, folder_path, enabled)`.
/// When `on_complete` is provided, it runs once after all missing extensions finish registering
/// (or immediately if none needed to be added or enumeration failed).
pub fn profile_sync_extensions(
    profile: &ICoreWebView2Profile7,
    owner_hwnd: HWND,
    desired: Vec<(String, String, String, bool)>,
    on_complete: Option<Box<dyn FnOnce()>>,
) {
    let p_clone = profile.clone();
    let owner_raw = owner_hwnd.0 as isize;
    type OnCompleteSlot = std::rc::Rc<std::cell::RefCell<Option<Box<dyn FnOnce()>>>>;
    let cb_slot: OnCompleteSlot = std::rc::Rc::new(std::cell::RefCell::new(on_complete));
    let cb_sync = cb_slot.clone();
    let fire_cb = move |slot: &OnCompleteSlot| {
        if let Some(f) = slot.borrow_mut().take() {
            f();
        }
    };
    let handler = ProfileGetBrowserExtensionsCompletedHandler::create(Box::new(move |hr, list| {
        guard_com_callback("ProfileGetBrowserExtensionsCompletedHandler", || {
        if hr.is_err() {
            fire_cb(&cb_slot);
            return Ok(());
        }
        let owner = HWND(owner_raw as *mut _);
        let mut installed: std::collections::HashMap<String, (ICoreWebView2BrowserExtension, bool)> =
            std::collections::HashMap::new();
        if let Some(list) = list {
            let mut count = 0u32;
            if unsafe { list.Count(&mut count) }.is_ok() {
                for i in 0..count {
                    if let Ok(ext) = unsafe { list.GetValueAtIndex(i) } {
                        let mut pw = windows_core::PWSTR::null();
                        let id = if unsafe { ext.Id(&mut pw) }.is_ok() {
                            take_pwstr(pw)
                        } else {
                            continue;
                        };
                        let mut en = windows_core::BOOL(1);
                        unsafe {
                            let _ = ext.IsEnabled(&mut en);
                        }
                        installed.insert(id, (ext, en.as_bool()));
                    }
                }
            }
        }

        let desired_ids: std::collections::HashSet<&str> =
            desired.iter().map(|d| d.1.as_str()).collect();
        for (inst_id, (ext, _)) in &installed {
            if !desired_ids.contains(inst_id.as_str()) {
                let rh = BrowserExtensionRemoveCompletedHandler::create(Box::new(|_| Ok(())));
                unsafe {
                    let _ = ext.Remove(&rh);
                }
            }
        }

        let mut to_add: Vec<(String, String, bool)> = Vec::new();
        for (lookup_key, runtime_id, folder_path, want_enabled) in desired {
            if let Some((ext, cur_enabled)) = installed.get(&runtime_id) {
                if *cur_enabled != want_enabled {
                    let eh = BrowserExtensionEnableCompletedHandler::create(Box::new(|_| Ok(())));
                    unsafe {
                        let _ = ext.Enable(want_enabled, &eh);
                    }
                }
            } else {
                to_add.push((lookup_key, folder_path, want_enabled));
            }
        }
        if to_add.is_empty() {
            fire_cb(&cb_slot);
        } else {
            // Note: WebView2 COM callbacks run on the UI STA thread; track remaining adds with Rc<Cell<usize>>.
            let remaining = Arc::new(std::sync::atomic::AtomicUsize::new(to_add.len()));
            let cb_for_adds = cb_slot.clone();
            let done_flag = Arc::new(AtomicBool::new(false));
            // Enqueue a self-owned completion trigger on the owner window if needed, or run directly on STA.
            struct SendSlot(OnCompleteSlot);
            // SAFETY: WebView2 profile callbacks are always invoked on the creating UI STA thread.
            unsafe impl Send for SendSlot {}
            unsafe impl Sync for SendSlot {}
            let send_slot = Arc::new(SendSlot(cb_for_adds));
            let on_each: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
                if remaining.fetch_sub(1, Ordering::AcqRel) == 1
                    && done_flag
                        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                        .is_ok()
                {
                    if let Some(f) = send_slot.0.borrow_mut().take() {
                        f();
                    }
                }
            });
            for (lookup_key, folder_path, want_enabled) in to_add {
                profile_add_extension_with_cb(
                    &p_clone,
                    owner,
                    &folder_path,
                    want_enabled,
                    lookup_key,
                    Some(on_each.clone()),
                );
            }
        }
        Ok(())
            })
    }));
    let sync_res = unsafe { profile.GetBrowserExtensions(&handler) };
    if let Err(err) = sync_res {
        log_webview_error(&format!("profile_sync_extensions GetBrowserExtensions sync failed: {err:?}"));
        if let Some(f) = cb_sync.borrow_mut().take() {
            f();
        }
    }
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtTabSummary {
    pub url: String,
    pub title: String,
    pub active: bool,
    pub pinned: bool,
    pub index: usize,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActiveTabContextForExt {
    pub has_web_view: bool,
    pub url: String,
    pub title: String,
    pub index: usize,
    pub tabs: Vec<ExtTabSummary>,
}

thread_local! {
    static EXT_POPUP_CTX_SCRIPT_ID: std::cell::RefCell<std::collections::HashMap<isize, String>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
}

fn build_ext_active_tab_context_script(active_ctx: &ActiveTabContextForExt) -> String {
    let json = serde_json::to_string(active_ctx).unwrap_or_else(|_| "null".to_string());
    format!(
        "window.__edgeyActiveTabContext = {json};\nif (typeof window.__edgeyPushActiveTabContext === 'function') {{ window.__edgeyPushActiveTabContext(); }}"
    )
}

/// Replaces the preloaded active-tab context script on the extension popup WebView2
/// and navigates to `url` once the preload script is registered.
pub fn navigate_extension_popup_with_context(
    popup_hwnd: HWND,
    webview: &ICoreWebView2,
    url: &str,
    active_ctx: &ActiveTabContextForExt,
) -> bool {
    let key = popup_hwnd.0 as isize;
    let old_id = EXT_POPUP_CTX_SCRIPT_ID.with(|m| m.borrow_mut().remove(&key));
    if let Some(id) = old_id {
        let h = HSTRING::from(id);
        unsafe {
            let _ = webview.RemoveScriptToExecuteOnDocumentCreated(&h);
        }
    }
    let script = build_ext_active_tab_context_script(active_ctx);
    let script_h = HSTRING::from(script);
    let wv_for_nav = webview.clone();
    let url_owned = url.to_string();
    let handler = AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(Box::new(
        move |hr, id_str| {
            guard_com_callback("AddScriptToExecuteOnDocumentCreated(ExtCtx)", || {
                if hr.is_ok() && !id_str.is_empty() {
                    EXT_POPUP_CTX_SCRIPT_ID.with(|m| {
                        m.borrow_mut().insert(key, id_str);
                    });
                }
                let url_h = HSTRING::from(&url_owned);
                unsafe {
                    let _ = wv_for_nav.Navigate(&url_h);
                }
                Ok(())
            })
        },
    ));
    let sync_res = unsafe { webview.AddScriptToExecuteOnDocumentCreated(&script_h, &handler) };
    if let Err(err) = sync_res {
        if is_webview_dead_hr(err.code().0) {
            return false;
        }
        let url_h = HSTRING::from(url);
        let nav_res = unsafe { webview.Navigate(&url_h) };
        if let Err(nerr) = nav_res {
            if is_webview_dead_hr(nerr.code().0) {
                return false;
            }
        }
    }
    true
}

pub fn reset_extension_popup_to_blank(webview: &ICoreWebView2) {
    let blank = HSTRING::from("about:blank");
    unsafe {
        let _ = webview.Navigate(&blank);
    }
}

const EXT_POPUP_RESIZE_JS: &str = r#"(function(){
  if (!location.href.startsWith('chrome-extension://')) return;
  if (location.pathname.endsWith('/edgey_action_trigger.html')) return;
  if (window.__edgeyExtResizeInstalled) return;
  window.__edgeyExtResizeInstalled = true;
  let lastW = 0, lastH = 0, timer = 0;
  function sendSize() {
    timer = 0;
    const de = document.documentElement;
    const b = document.body;
    const w = Math.ceil(Math.max(de ? de.scrollWidth : 0, b ? b.scrollWidth : 0, b ? b.getBoundingClientRect().width : 0));
    const h = Math.ceil(Math.max(de ? de.scrollHeight : 0, b ? b.scrollHeight : 0, b ? b.getBoundingClientRect().height : 0));
    if (w > 20 && h > 20 && (Math.abs(w - lastW) > 1 || Math.abs(h - lastH) > 1)) {
      lastW = w; lastH = h;
      try {
        window.chrome.webview.postMessage(JSON.stringify({ type: 'ext_popup_resize', width: w, height: h }));
      } catch (_) {}
    }
  }
  function schedule() {
    if (!timer) timer = setTimeout(sendSize, 40);
  }
  function attach() {
    if (typeof ResizeObserver !== 'undefined') {
      const ro = new ResizeObserver(schedule);
      if (document.documentElement) ro.observe(document.documentElement);
      if (document.body) ro.observe(document.body);
    }
    if (typeof MutationObserver !== 'undefined' && document.documentElement) {
      new MutationObserver(schedule).observe(document.documentElement, { childList: true, subtree: true, attributes: true });
    }
    schedule();
    setTimeout(sendSize, 180);
  }
  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', attach, { once: true });
  } else {
    attach();
  }
  window.addEventListener('load', schedule);
})();"#;

pub fn create_extension_popup_webview(
    env: &ICoreWebView2Environment,
    popup_hwnd: HWND,
    owner_hwnd: HWND,
    profile_name: Option<String>,
    url: String,
    active_ctx: ActiveTabContextForExt,
    show_visible: bool,
) {
    let owner_raw = owner_hwnd.0 as isize;
    let popup_raw = popup_hwnd.0 as isize;
    let handler = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
        move |result, controller| {
        guard_com_callback("CreateCoreWebView2ControllerCompletedHandler", || {
            let owner = HWND(owner_raw as *mut _);
            let popup = HWND(popup_raw as *mut _);
            let _scope = enter_window_scope(owner);
            if let Err(err) = result {
                let code = err.code().0;
                log_webview_error(&format!(
                    "Extension popup async controller failed: {err:?} (0x{:08X})",
                    code as u32
                ));
                if is_webview_dead_hr(code) {
                    enqueue_event_for(owner, AppEvent::TabControllerFailed { tab_id: 0, hresult: code });
                } else {
                    enqueue_event_for(owner, AppEvent::ExtensionPopupProcessFailed);
                }
                return Ok(());
            }
            let Some(controller) = controller else {
                enqueue_event_for(owner, AppEvent::ExtensionPopupProcessFailed);
                return Ok(());
            };
            let Ok(webview) = (unsafe { controller.CoreWebView2() }) else {
                unsafe {
                    let _ = controller.Close();
                }
                enqueue_event_for(owner, AppEvent::ExtensionPopupProcessFailed);
                return Ok(());
            };
            set_controller_bg_color(&controller, 0x14, 0x17, 0x1e);
            unsafe {
                let mut rc = RECT::default();
                let _ = windows::Win32::UI::WindowsAndMessaging::GetClientRect(popup, &mut rc);
                let _ = controller.SetBounds(rc);
                let _ = controller.SetIsVisible(show_visible);
                if let Ok(settings) = webview.Settings() {
                    skip_reputation_check(&settings);
                }
                let shim_h = HSTRING::from(crate::extensions::EXT_COMPAT_SHIM_JS);
                let _ = webview.AddScriptToExecuteOnDocumentCreated(&shim_h, None);
                let resize_h = HSTRING::from(EXT_POPUP_RESIZE_JS);
                let _ = webview.AddScriptToExecuteOnDocumentCreated(&resize_h, None);
            }

            let mut tok = 0i64;
            let nav_done = NavigationCompletedEventHandler::create(Box::new(|sender, _| {
                guard_com_callback("NavigationCompletedEventHandler", || {
                if let Some(wv) = sender {
                    let js = HSTRING::from(EXT_POPUP_RESIZE_JS);
                    unsafe {
                        let _ = wv.ExecuteScript(&js, None);
                    }
                }
                Ok(())
                            })
            }));
            unsafe {
                let _ = webview.add_NavigationCompleted(&nav_done, &mut tok);
            }

            let msg_handler = WebMessageReceivedEventHandler::create(Box::new(move |_, args| {
                guard_com_callback("WebMessageReceivedEventHandler", || {
                let Some(args) = args else { return Ok(()) };
                let mut pw = windows_core::PWSTR::null();
                if unsafe { args.TryGetWebMessageAsString(&mut pw) }.is_err() {
                    return Ok(());
                }
                let raw = take_pwstr(pw);
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
                    match v.get("type").and_then(|t| t.as_str()) {
                        Some("ext_popup_resize") => {
                            let w = v.get("width").and_then(|x| x.as_f64()).unwrap_or(0.0) as f32;
                            let h = v.get("height").and_then(|x| x.as_f64()).unwrap_or(0.0) as f32;
                            if w.is_finite() && h.is_finite() && w > 20.0 && h > 20.0 {
                                enqueue_event_for(
                                    owner,
                                    AppEvent::ExtensionPopupResize { width: w, height: h },
                                );
                            }
                        }
                        Some("ext_open_tab") => {
                            let target_url = v
                                .get("url")
                                .and_then(|x| x.as_str())
                                .unwrap_or("")
                                .trim()
                                .to_string();
                            let activate = v
                                .get("active")
                                .and_then(|x| x.as_bool())
                                .unwrap_or(true);
                            if !target_url.is_empty() {
                                enqueue_event_for(
                                    owner,
                                    AppEvent::NewTab {
                                        url: target_url,
                                        activate,
                                    },
                                );
                                if activate {
                                    enqueue_event_for(owner, AppEvent::HideExtensionPopup);
                                }
                            }
                        }
                        Some("ext_action_fallback") => {
                            if let Some(ext_id) = v.get("extId").and_then(|x| x.as_str()) {
                                if !ext_id.is_empty() {
                                    enqueue_event_for(
                                        owner,
                                        AppEvent::ExtensionActionFallback {
                                            id: ext_id.to_string(),
                                        },
                                    );
                                }
                            }
                        }
                        _ => {}
                    }
                }
                Ok(())
                            })
            }));
            unsafe {
                let _ = webview.add_WebMessageReceived(&msg_handler, &mut tok);
            }

            let nw_handler = NewWindowRequestedEventHandler::create(Box::new(move |_, args| {
                guard_com_callback("NewWindowRequestedEventHandler", || {
                let Some(args) = args else { return Ok(()) };
                unsafe {
                    let _ = args.SetHandled(true);
                }
                let mut pw = windows_core::PWSTR::null();
                if unsafe { args.Uri(&mut pw) }.is_ok() {
                    let uri = take_pwstr(pw);
                    if !uri.is_empty() {
                        enqueue_event_for(
                            owner,
                            AppEvent::NewTab {
                                url: uri,
                                activate: true,
                            },
                        );
                        enqueue_event_for(owner, AppEvent::HideExtensionPopup);
                    }
                }
                Ok(())
                            })
            }));
            unsafe {
                let _ = webview.add_NewWindowRequested(&nw_handler, &mut tok);
            }

            let key_handler = AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
                guard_com_callback("AcceleratorKeyPressedEventHandler", || {
                let Some(args) = args else { return Ok(()) };
                let mut vk = 0u32;
                let mut kind = COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN;
                unsafe {
                    let _ = args.VirtualKey(&mut vk);
                    let _ = args.KeyEventKind(&mut kind);
                }
                if (kind == COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN
                    || kind == COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN)
                    && vk == VK_ESCAPE.0 as u32
                {
                    unsafe {
                        let _ = args.SetHandled(true);
                    }
                    enqueue_event_for(owner, AppEvent::HideExtensionPopup);
                }
                Ok(())
                            })
            }));
            unsafe {
                let _ = controller.add_AcceleratorKeyPressed(&key_handler, &mut tok);
            }

            let pf_handler = ProcessFailedEventHandler::create(Box::new(move |_, args| {
                guard_com_callback("ProcessFailedEventHandler(ExtPopup)", || {
                    let mut kind = webview2_com::Microsoft::Web::WebView2::Win32::COREWEBVIEW2_PROCESS_FAILED_KIND(0);
                    if let Some(args) = args {
                        unsafe {
                            let _ = args.ProcessFailedKind(&mut kind);
                        }
                    }
                    let mapped = map_process_failed_kind(kind);
                    log_webview_error(&format!("Extension popup ProcessFailed: {mapped:?}"));
                    if mapped == WebViewProcessFailureKind::BrowserProcessExited {
                        enqueue_event_for(
                            owner,
                            AppEvent::WebViewProcessFailed {
                                tab_id: 0,
                                kind: mapped,
                            },
                        );
                    } else {
                        enqueue_event_for(owner, AppEvent::ExtensionPopupProcessFailed);
                    }
                    Ok(())
                })
            }));
            unsafe {
                let _ = webview.add_ProcessFailed(&pf_handler, &mut tok);
            }

            let wcr_handler = WindowCloseRequestedEventHandler::create(Box::new(move |_, _| {
                guard_com_callback("WindowCloseRequestedEventHandler(ExtPopup)", || {
                    enqueue_event_for(owner, AppEvent::ExtensionPopupProcessFailed);
                    Ok(())
                })
            }));
            unsafe {
                let _ = webview.add_WindowCloseRequested(&wcr_handler, &mut tok);
            }

            let _ = navigate_extension_popup_with_context(popup, &webview, &url, &active_ctx);
            enqueue_event_for(
                owner,
                AppEvent::ExtensionPopupReady {
                    controller,
                    webview,
                },
            );
            Ok(())
                })
    },
    ));

    unsafe {
        if let Some(ref pname) = profile_name {
            if !pname.trim().is_empty() {
                if let Ok(env10) = env.cast::<ICoreWebView2Environment10>() {
                    if let Ok(opts) = env10.CreateCoreWebView2ControllerOptions() {
                        let h = HSTRING::from(pname.trim());
                        let _ = opts.SetProfileName(&h);
                        let sync_res = env10.CreateCoreWebView2ControllerWithOptions(
                            popup_hwnd, &opts, &handler,
                        );
                        if let Err(err) = sync_res {
                            let code = err.code().0;
                            log_webview_error(&format!(
                                "Extension popup sync controller (profile) failed: {err:?} (0x{:08X})",
                                code as u32
                            ));
                            if is_webview_dead_hr(code) {
                                enqueue_event_for(
                                    owner_hwnd,
                                    AppEvent::TabControllerFailed { tab_id: 0, hresult: code },
                                );
                            }
                        }
                        return;
                    }
                }
            }
        }
        let sync_res = env.CreateCoreWebView2Controller(popup_hwnd, &handler);
        if let Err(err) = sync_res {
            let code = err.code().0;
            log_webview_error(&format!(
                "Extension popup sync controller failed: {err:?} (0x{:08X})",
                code as u32
            ));
            if is_webview_dead_hr(code) {
                enqueue_event_for(
                    owner_hwnd,
                    AppEvent::TabControllerFailed { tab_id: 0, hresult: code },
                );
            }
        }
    }
}

pub fn inject_recorder(webview: &ICoreWebView2, step_count: usize) {
    let script = format!(
        "{RECORDER_JS}\nif (typeof window.__edgeyStartRecorder === 'function') {{ window.__edgeyStartRecorder({step_count}); }}"
    );
    let h = HSTRING::from(script);
    unsafe {
        let _ = webview.ExecuteScript(&h, None);
    }
}

pub fn update_recorder_count(webview: &ICoreWebView2, step_count: usize) {
    let script = format!(
        "if (typeof window.__edgeyUpdateRecorderCount === 'function') {{ window.__edgeyUpdateRecorderCount({step_count}); }}"
    );
    let h = HSTRING::from(script);
    unsafe {
        let _ = webview.ExecuteScript(&h, None);
    }
}

pub fn stop_recorder(webview: &ICoreWebView2) {
    let h = HSTRING::from(
        "if (typeof window.__edgeyStopRecorder === 'function') { window.__edgeyStopRecorder(); }",
    );
    unsafe {
        let _ = webview.ExecuteScript(&h, None);
    }
}

pub fn set_popup_shield_paused(webview: &ICoreWebView2, paused: bool) {
    let script = format!("window.__edgeyShieldPaused = {paused};");
    let h = HSTRING::from(script);
    unsafe {
        let _ = webview.ExecuteScript(&h, None);
    }
}

pub fn extract_page_text_for_index(webview: &ICoreWebView2) {
    let js = r#"(function(){
        var run = function(){
            try {
                if (location.protocol !== 'http:' && location.protocol !== 'https:') return;
                if (document.querySelector('input[type="password"]')) return;
                var raw = (document.body && document.body.innerText) || '';
                var text = raw.replace(/\s+/g, ' ').trim();
                if (text.length < 40) return;
                if (text.length > 12000) text = text.slice(0, 12000);
                if (window.chrome && window.chrome.webview) {
                    window.chrome.webview.postMessage(JSON.stringify({
                        type: 'index_page_text',
                        url: location.href,
                        title: document.title || '',
                        text: text
                    }));
                }
            } catch (_) {}
        };
        if (typeof window.requestIdleCallback === 'function') {
            window.requestIdleCallback(run, { timeout: 3000 });
        } else {
            setTimeout(run, 1500);
        }
    })();"#;
    let h = HSTRING::from(js);
    unsafe {
        let _ = webview.ExecuteScript(&h, None);
    }
}

fn map_resource_context(ctx: COREWEBVIEW2_WEB_RESOURCE_CONTEXT) -> &'static str {
    match ctx {
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT => "document",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_STYLESHEET => "stylesheet",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_IMAGE => "image",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_MEDIA => "media",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FONT => "font",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_SCRIPT => "script",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_XML_HTTP_REQUEST => "xmlhttprequest",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_WEBSOCKET => "websocket",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_PING => "ping",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_OTHER => "other",
        _ => "other",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_round_trip() {
        let raw = b"Edgey PNG screenshot test bytes! \x00\x01\xff";
        let enc = encode_base64(raw);
        assert_eq!(decode_base64(&enc).as_deref(), Some(raw.as_slice()));
        assert!(decode_base64("abc").is_none());
    }

    #[test]
    fn internal_pages_carry_the_message_token() {
        for html in [
            SETTINGS_HTML,
            DOWNLOADS_HTML,
            HISTORY_HTML,
            BOOKMARKS_HTML,
            PASSWORDS_HTML,
            EXTENSIONS_HTML,
            VIEWER_HTML,
        ] {
            assert_eq!(
                html.matches("postMessage(").count(),
                html.matches("postMessage(\"__EDGEY_TOKEN__\" + ").count()
            );
            assert!(internal_page_html(html).to_string().contains(internal_page_token()));
        }
        assert!(build_https_interstitial_html("http://a.example/").contains(internal_page_token()));
    }

    #[test]
    fn guard_com_callback_catches_panic_and_preserves_ok() {
        assert!(guard_com_callback("test_ok", || Ok(())).is_ok());
        assert!(guard_com_callback("test_panic", || {
            panic!("simulated COM callback panic");
        })
        .is_ok());
    }

    #[test]
    fn altgr_does_not_trigger_ctrl_alt_shortcuts() {
        assert!(should_ignore_altgr(true, true, false));
        assert!(!should_ignore_altgr(true, false, true));
        assert!(!should_ignore_altgr(false, true, false));
    }

    #[test]
    fn page_names_are_answered_with_matching_hide_rules() {
        assert!(GENERIC_HIDE_JS.contains(r#"JSON.stringify({ type: "page_names", page: pageId,"#));
        let svc = AdblockService::new(None);
        let msg = format!(r#"{PAGE_NAMES_PREFIX}"page":7,"classes":["story","ad-banner"],"ids":[]}}"#);
        assert_eq!(
            page_names_answer(&svc, &msg, "https://example.com/").as_deref(),
            Some(r#"window.__edgeyGeneric?.hide(7, [".ad-banner"]);"#)
        );
        assert!(page_names_answer(&svc, &msg, "edgey://settings").is_none());
        let plain = msg.replace("ad-banner", "headline");
        assert!(page_names_answer(&svc, &plain, "https://example.com/").is_none());
        assert!(page_names_answer(&svc, "{}", "https://example.com/").is_none());
    }

    #[test]
    fn normalizes_insecure_none_samesite_to_lax() {
        assert_eq!(
            normalize_cookie_same_site(COREWEBVIEW2_COOKIE_SAME_SITE_KIND_NONE.0, false),
            COREWEBVIEW2_COOKIE_SAME_SITE_KIND_LAX.0
        );
        assert_eq!(
            normalize_cookie_same_site(COREWEBVIEW2_COOKIE_SAME_SITE_KIND_NONE.0, true),
            COREWEBVIEW2_COOKIE_SAME_SITE_KIND_NONE.0
        );
        assert_eq!(
            normalize_cookie_same_site(COREWEBVIEW2_COOKIE_SAME_SITE_KIND_LAX.0, false),
            COREWEBVIEW2_COOKIE_SAME_SITE_KIND_LAX.0
        );
        assert_eq!(normalize_cookie_same_site(2, false), 2);
    }

    #[test]
    fn session_cookies_are_kept_per_profile() {
        let name = |p| session_cookies_path(p).file_name().unwrap().to_string_lossy().into_owned();
        assert_eq!(name(None), "session_cookies.bin");
        assert_eq!(name(Some("ws-2")), "session_cookies.ws-2.bin");
        assert_eq!(name(Some("..\\x")), "session_cookies.___x.bin");
    }

    #[test]
    fn select_recovery_udf_transitions_cleanly() {
        let base = std::path::Path::new("C:\\tmp\\edgey");
        let counter = AtomicU8::new(0);
        // When another Edgey process holds the profile, immediately switch to side-by-side;
        // if that fails too, fall back once to profile_sidebyside_<pid>, then stop.
        let (d, delay) = select_recovery_udf(base, true, false, &counter, 4242);
        assert_eq!(d, Some(base.join("profile_sidebyside")));
        assert_eq!(delay, 0);
        assert_eq!(
            select_recovery_udf(base, true, true, &counter, 4242),
            (Some(base.join("profile_sidebyside_4242")), 0)
        );
        assert_eq!(select_recovery_udf(base, true, true, &counter, 4242), (None, 0));

        // Otherwise retry primary UDF twice with 750ms backoff, then side-by-side_<pid>, then stop
        let c2 = AtomicU8::new(0);
        assert_eq!(
            select_recovery_udf(base, false, false, &c2, 4242),
            (Some(base.join("profile")), 750)
        );
        assert_eq!(
            select_recovery_udf(base, false, false, &c2, 4242),
            (Some(base.join("profile")), 750)
        );
        assert_eq!(
            select_recovery_udf(base, false, false, &c2, 4242),
            (Some(base.join("profile_sidebyside_4242")), 0)
        );
        assert_eq!(select_recovery_udf(base, false, false, &c2, 4242), (None, 0));
    }

    #[test]
    fn auto_dark_preload_script_normalizes_hosts_and_uses_observer() {
        let hosts = vec![
            " Example.COM ".to_string(),
            "example.com".to_string(),
            "".to_string(),
            "news.ycombinator.com".to_string(),
        ];
        let js = build_auto_dark_preload_script(&hosts);
        assert!(js.contains("window.top !== window"));
        assert!(js.contains(r#"["example.com","news.ycombinator.com"]"#));
        assert!(js.contains("MutationObserver"));
        assert!(js.contains("__edgey_auto_dark__"));
        assert!(js.contains("color-scheme: dark !important"));
    }

    #[test]
    #[ignore]
    fn diagnose_extensions_page() {
        use std::cell::RefCell;
        use std::rc::Rc;
        use std::time::{Duration, Instant};
        use webview2_com::ExecuteScriptCompletedHandler;
        use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
        use windows::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, WNDCLASSW,
            WS_OVERLAPPEDWINDOW,
        };
        use windows_core::w;

        fn pump_until(done: &dyn Fn() -> bool, timeout: Duration) {
            let start = Instant::now();
            let mut msg = MSG::default();
            while !done() && start.elapsed() < timeout {
                unsafe {
                    while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }

        fn create_env_sync(dir: &Path, args: &str, enable_ext: bool) -> Result<ICoreWebView2Environment, String> {
            let user_data_h = HSTRING::from(dir.to_string_lossy().as_ref());
            let options = CoreWebView2EnvironmentOptions::default();
            unsafe {
                if !args.is_empty() {
                    options.set_additional_browser_arguments(args.to_string());
                }
                options.set_are_browser_extensions_enabled(enable_ext);
            }
            let out: Rc<RefCell<Option<Result<ICoreWebView2Environment, String>>>> =
                Rc::new(RefCell::new(None));
            let out_cb = out.clone();
            let handler = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(
                move |res, env| {
                    *out_cb.borrow_mut() = Some(match (res, env) {
                        (Ok(()), Some(e)) => Ok(e),
                        (Err(e), _) => Err(format!("async err: {e:?}")),
                        (Ok(()), None) => Err("async ok but env=None".to_string()),
                    });
                    Ok(())
                },
            ));
            let opts_iface = webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2EnvironmentOptions::from(options);
            let sync = unsafe {
                CreateCoreWebView2EnvironmentWithOptions(
                    PCWSTR::null(),
                    &user_data_h,
                    &opts_iface,
                    &handler,
                )
            };
            if let Err(e) = sync {
                return Err(format!("sync err: {e:?}"));
            }
            pump_until(&|| out.borrow().is_some(), Duration::from_secs(12));
            let res = out
                .borrow_mut()
                .take()
                .unwrap_or_else(|| Err("timed out waiting for env".to_string()));
            res
        }

        extern "system" fn diag_wndproc(
            hwnd: HWND,
            msg: u32,
            wparam: windows::Win32::Foundation::WPARAM,
            lparam: windows::Win32::Foundation::LPARAM,
        ) -> windows::Win32::Foundation::LRESULT {
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }

        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let hinst = unsafe { GetModuleHandleW(None).unwrap() };
        let cls = w!("EdgeyDiagHiddenClass");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(diag_wndproc),
            hInstance: hinst.into(),
            lpszClassName: cls,
            ..Default::default()
        };
        unsafe {
            RegisterClassW(&wc);
        }
        let hwnd = unsafe {
            CreateWindowExW(
                Default::default(),
                cls,
                w!("diag"),
                WS_OVERLAPPEDWINDOW,
                0,
                0,
                800,
                600,
                None,
                None,
                Some(hinst.into()),
                None,
            )
            .unwrap()
        };

        let temp_dir = std::env::temp_dir().join(format!("edgey_wv2_diag_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&temp_dir);
        let _ = std::fs::create_dir_all(&temp_dir);

        let args = "--disable-background-networking --disable-component-update --disable-default-apps --disable-domain-reliability --disable-sync --no-default-browser-check --disable-features=msEdgeAutofillServerCommunication,msEdgePasswordManagerUI";
        let env_ext = create_env_sync(&temp_dir, args, true);
        println!("[diag] env(enable_ext=true, args): {:?}", env_ext.as_ref().map(|_| "OK"));
        let env = match env_ext {
            Ok(e) => e,
            Err(err) => {
                println!("[diag] retrying enable_ext=false after: {err}");
                create_env_sync(&temp_dir, args, false).expect("env(enable_ext=false) failed")
            }
        };

        let ctrl_out: Rc<RefCell<Option<Result<ICoreWebView2Controller, String>>>> =
            Rc::new(RefCell::new(None));
        let ctrl_cb = ctrl_out.clone();
        let ch = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(move |res, ctrl| {
            *ctrl_cb.borrow_mut() = Some(match (res, ctrl) {
                (Ok(()), Some(c)) => Ok(c),
                (Err(e), _) => Err(format!("ctrl err: {e:?}")),
                (Ok(()), None) => Err("ctrl ok but None".to_string()),
            });
            Ok(())
        }));
        unsafe {
            env.CreateCoreWebView2Controller(hwnd, &ch).unwrap();
        }
        pump_until(&|| ctrl_out.borrow().is_some(), Duration::from_secs(12));
        let ctrl = ctrl_out.borrow_mut().take().unwrap().expect("create controller failed");
        let wv = unsafe { ctrl.CoreWebView2().unwrap() };
        unsafe {
            let _ = ctrl.SetBounds(RECT { left: 0, top: 0, right: 800, bottom: 600 });
            let _ = ctrl.SetIsVisible(true);
            let _ = wv.AddScriptToExecuteOnDocumentCreated(&HSTRING::from(GESTURE_JS), None);
            let _ = wv.AddScriptToExecuteOnDocumentCreated(&HSTRING::from(POPUP_SHIELD_JS), None);
            let _ = wv.AddScriptToExecuteOnDocumentCreated(&HSTRING::from(AUTOFILL_JS), None);
            let _ = wv.AddScriptToExecuteOnDocumentCreated(&HSTRING::from(VIDEO_RESUME_JS), None);
        }

        let nav_done: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let nav_cb = nav_done.clone();
        let mut tok = 0i64;
        let nh = NavigationCompletedEventHandler::create(Box::new(move |_, args| {
            let mut ok = windows_core::BOOL(0);
            let mut status = Default::default();
            if let Some(a) = args {
                unsafe {
                    let _ = a.IsSuccess(&mut ok);
                    let _ = a.WebErrorStatus(&mut status);
                }
            }
            *nav_cb.borrow_mut() = Some(format!("ok={} status={status:?}", ok.as_bool()));
            Ok(())
        }));
        unsafe {
            wv.add_NavigationCompleted(&nh, &mut tok).unwrap();
        }

        let msgs: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let msgs_cb = msgs.clone();
        let mh = WebMessageReceivedEventHandler::create(Box::new(move |_, args| {
            if let Some(a) = args {
                let mut pw = windows_core::PWSTR::null();
                if unsafe { a.TryGetWebMessageAsString(&mut pw) }.is_ok() {
                    msgs_cb.borrow_mut().push(take_pwstr(pw));
                }
            }
            Ok(())
        }));
        unsafe {
            wv.add_WebMessageReceived(&mh, &mut tok).unwrap();
        }

        let p7 = get_webview_profile7(&wv);
        println!("[diag] profile7: {:?}", p7.as_ref().map(|(n, _)| n));

        navigate_tab(&wv, EXTENSIONS_URL);
        pump_until(&|| nav_done.borrow().is_some(), Duration::from_secs(10));
        println!("[diag] NavigationCompleted: {:?}", *nav_done.borrow());
        println!("[diag] web messages: {:?}", *msgs.borrow());

        let script_out: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let sc_cb = script_out.clone();
        let eh = ExecuteScriptCompletedHandler::create(Box::new(move |hr, json| {
            *sc_cb.borrow_mut() = Some(format!("hr={hr:?} json={json}"));
            Ok(())
        }));
        let probe = HSTRING::from("JSON.stringify({title: document.title, h1: document.querySelector('h1')?.textContent, emptyVis: document.getElementById('empty') ? getComputedStyle(document.getElementById('empty')).display : 'MISSING', bodyLen: document.body?.innerHTML?.length, url: location.href})");
        unsafe {
            let _ = wv.ExecuteScript(&probe, &eh);
        }
        pump_until(&|| script_out.borrow().is_some(), Duration::from_secs(5));
        println!("[diag] DOM probe: {:?}", *script_out.borrow());

        // Also test the exact real-world conflict: enable_ext=false opened FIRST, then enable_ext=true on same dir
        unsafe {
            let _ = ctrl.Close();
        }
        let temp_dir2 = std::env::temp_dir().join(format!("edgey_wv2_diag2_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&temp_dir2);
        let _ = std::fs::create_dir_all(&temp_dir2);
        let first_no_ext = create_env_sync(&temp_dir2, args, false).expect("first no-ext env failed");
        let second_with_ext = create_env_sync(&temp_dir2, args, true);
        println!("[diag] conflict env(enable_ext=true while false open): {:?}", second_with_ext.as_ref().map(|_| "OK"));
        drop(second_with_ext);
        drop(first_no_ext);
        let _ = std::fs::remove_dir_all(&temp_dir2);

        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    #[ignore]
    fn diagnose_child_no_ext_holder() {
        use std::cell::RefCell;
        use std::rc::Rc;
        use std::time::{Duration, Instant};
        use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
        use windows::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, WNDCLASSW,
            WS_OVERLAPPEDWINDOW,
        };
        use windows_core::w;

        fn pump_until(done: &dyn Fn() -> bool, timeout: Duration) {
            let start = Instant::now();
            let mut msg = MSG::default();
            while !done() && start.elapsed() < timeout {
                unsafe {
                    while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }

        extern "system" fn child_wndproc(
            hwnd: HWND,
            msg: u32,
            wparam: windows::Win32::Foundation::WPARAM,
            lparam: windows::Win32::Foundation::LPARAM,
        ) -> windows::Win32::Foundation::LRESULT {
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }

        let udf = std::env::var("EDGEY_DIAG_UDF").expect("EDGEY_DIAG_UDF missing");
        let ready_file = std::env::var("EDGEY_DIAG_READY_FILE").expect("EDGEY_DIAG_READY_FILE missing");
        let stop_file = std::env::var("EDGEY_DIAG_STOP_FILE").expect("EDGEY_DIAG_STOP_FILE missing");

        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let hinst = unsafe { GetModuleHandleW(None).unwrap() };
        let cls = w!("EdgeyDiagChildHolderClass");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(child_wndproc),
            hInstance: hinst.into(),
            lpszClassName: cls,
            ..Default::default()
        };
        unsafe {
            RegisterClassW(&wc);
        }
        let hwnd = unsafe {
            CreateWindowExW(
                Default::default(),
                cls,
                w!("diag-child"),
                WS_OVERLAPPEDWINDOW,
                0,
                0,
                400,
                300,
                None,
                None,
                Some(hinst.into()),
                None,
            )
            .unwrap()
        };

        let args = "--disable-background-networking --disable-component-update --disable-default-apps --disable-domain-reliability --disable-sync --no-default-browser-check --disable-features=msEdgeAutofillServerCommunication,msEdgePasswordManagerUI";
        let options = CoreWebView2EnvironmentOptions::default();
        unsafe {
            options.set_additional_browser_arguments(args.to_string());
            options.set_are_browser_extensions_enabled(false);
        }
        let user_data_h = HSTRING::from(udf.as_str());
        let env_out: Rc<RefCell<Option<Result<ICoreWebView2Environment, String>>>> =
            Rc::new(RefCell::new(None));
        let env_cb = env_out.clone();
        let eh = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |res, env| {
            *env_cb.borrow_mut() = Some(match (res, env) {
                (Ok(()), Some(e)) => Ok(e),
                (Err(e), _) => Err(format!("async env err: {e:?}")),
                (Ok(()), None) => Err("env=None".to_string()),
            });
            Ok(())
        }));
        let opts_iface = webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2EnvironmentOptions::from(options);
        unsafe {
            CreateCoreWebView2EnvironmentWithOptions(PCWSTR::null(), &user_data_h, &opts_iface, &eh)
                .expect("child sync env err");
        }
        pump_until(&|| env_out.borrow().is_some(), Duration::from_secs(12));
        let env = env_out.borrow_mut().take().unwrap().expect("child async env err");

        let ctrl_out: Rc<RefCell<Option<Result<ICoreWebView2Controller, String>>>> =
            Rc::new(RefCell::new(None));
        let ctrl_cb = ctrl_out.clone();
        let ch = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(move |res, ctrl| {
            *ctrl_cb.borrow_mut() = Some(match (res, ctrl) {
                (Ok(()), Some(c)) => Ok(c),
                (Err(e), _) => Err(format!("async ctrl err: {e:?}")),
                (Ok(()), None) => Err("ctrl=None".to_string()),
            });
            Ok(())
        }));
        unsafe {
            env.CreateCoreWebView2Controller(hwnd, &ch).expect("child sync ctrl err");
        }
        pump_until(&|| ctrl_out.borrow().is_some(), Duration::from_secs(12));
        let ctrl = ctrl_out.borrow_mut().take().unwrap().expect("child async ctrl err");
        let wv = unsafe { ctrl.CoreWebView2().unwrap() };
        unsafe {
            let _ = wv.Navigate(&HSTRING::from("about:blank"));
        }

        std::fs::write(&ready_file, "READY").unwrap();
        let stop_path = std::path::PathBuf::from(&stop_file);
        pump_until(&|| stop_path.exists(), Duration::from_secs(25));

        unsafe {
            let _ = ctrl.Close();
            let _ = DestroyWindow(hwnd);
        }
    }

    #[test]
    #[ignore]
    fn diagnose_cross_process_ext_conflict() {
        use std::cell::RefCell;
        use std::rc::Rc;
        use std::time::{Duration, Instant};
        use webview2_com::ExecuteScriptCompletedHandler;
        use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
        use windows::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, WNDCLASSW,
            WS_OVERLAPPEDWINDOW,
        };
        use windows_core::w;

        fn pump_until(done: &dyn Fn() -> bool, timeout: Duration) {
            let start = Instant::now();
            let mut msg = MSG::default();
            while !done() && start.elapsed() < timeout {
                unsafe {
                    while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }

        fn create_env_detailed(
            dir: &Path,
            args: &str,
            enable_ext: bool,
        ) -> Result<ICoreWebView2Environment, String> {
            let user_data_h = HSTRING::from(dir.to_string_lossy().as_ref());
            let options = CoreWebView2EnvironmentOptions::default();
            unsafe {
                if !args.is_empty() {
                    options.set_additional_browser_arguments(args.to_string());
                }
                options.set_are_browser_extensions_enabled(enable_ext);
            }
            let out: Rc<RefCell<Option<Result<ICoreWebView2Environment, String>>>> =
                Rc::new(RefCell::new(None));
            let out_cb = out.clone();
            let handler = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(
                move |res, env| {
                    *out_cb.borrow_mut() = Some(match (res, env) {
                        (Ok(()), Some(e)) => Ok(e),
                        (Err(e), _) => Err(format!("async err: {e:?} (code=0x{:08X})", e.code().0 as u32)),
                        (Ok(()), None) => Err("async ok but env=None".to_string()),
                    });
                    Ok(())
                },
            ));
            let opts_iface = webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2EnvironmentOptions::from(options);
            let sync = unsafe {
                CreateCoreWebView2EnvironmentWithOptions(
                    PCWSTR::null(),
                    &user_data_h,
                    &opts_iface,
                    &handler,
                )
            };
            if let Err(e) = sync {
                return Err(format!("sync err: {e:?} (code=0x{:08X})", e.code().0 as u32));
            }
            pump_until(&|| out.borrow().is_some(), Duration::from_secs(12));
            let res = out
                .borrow_mut()
                .take()
                .unwrap_or_else(|| Err("timed out waiting for env".to_string()));
            res
        }

        fn create_ctrl_detailed(
            env: &ICoreWebView2Environment,
            hwnd: HWND,
        ) -> Result<ICoreWebView2Controller, String> {
            let out: Rc<RefCell<Option<Result<ICoreWebView2Controller, String>>>> =
                Rc::new(RefCell::new(None));
            let out_cb = out.clone();
            let ch = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(move |res, ctrl| {
                *out_cb.borrow_mut() = Some(match (res, ctrl) {
                    (Ok(()), Some(c)) => Ok(c),
                    (Err(e), _) => Err(format!("async err: {e:?} (code=0x{:08X})", e.code().0 as u32)),
                    (Ok(()), None) => Err("async ok but ctrl=None".to_string()),
                });
                Ok(())
            }));
            let sync = unsafe { env.CreateCoreWebView2Controller(hwnd, &ch) };
            if let Err(e) = sync {
                return Err(format!("sync err: {e:?} (code=0x{:08X})", e.code().0 as u32));
            }
            pump_until(&|| out.borrow().is_some(), Duration::from_secs(12));
            let res = out
                .borrow_mut()
                .take()
                .unwrap_or_else(|| Err("timed out waiting for ctrl".to_string()));
            res
        }

        fn probe_ext_page(ctrl: &ICoreWebView2Controller, label: &str) {
            let wv = unsafe { ctrl.CoreWebView2().unwrap() };
            unsafe {
                let _ = ctrl.SetBounds(RECT { left: 0, top: 0, right: 800, bottom: 600 });
                let _ = ctrl.SetIsVisible(true);
            }
            let nav_done: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
            let nav_cb = nav_done.clone();
            let mut tok = 0i64;
            let nh = NavigationCompletedEventHandler::create(Box::new(move |_, args| {
                let mut ok = windows_core::BOOL(0);
                let mut status = Default::default();
                if let Some(a) = args {
                    unsafe {
                        let _ = a.IsSuccess(&mut ok);
                        let _ = a.WebErrorStatus(&mut status);
                    }
                }
                *nav_cb.borrow_mut() = Some(format!("ok={} status={status:?}", ok.as_bool()));
                Ok(())
            }));
            unsafe {
                wv.add_NavigationCompleted(&nh, &mut tok).unwrap();
            }
            navigate_tab(&wv, EXTENSIONS_URL);
            pump_until(&|| nav_done.borrow().is_some(), Duration::from_secs(10));
            println!("[xproc] {label} nav: {:?}", *nav_done.borrow());

            let script_out: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
            let sc_cb = script_out.clone();
            let eh = ExecuteScriptCompletedHandler::create(Box::new(move |hr, json| {
                *sc_cb.borrow_mut() = Some(format!("hr={hr:?} json={json}"));
                Ok(())
            }));
            let probe = HSTRING::from("JSON.stringify({title: document.title, h1: document.querySelector('h1')?.textContent, bodyLen: document.body?.innerHTML?.length})");
            unsafe {
                let _ = wv.ExecuteScript(&probe, &eh);
            }
            pump_until(&|| script_out.borrow().is_some(), Duration::from_secs(5));
            println!("[xproc] {label} DOM: {:?}", *script_out.borrow());
        }

        extern "system" fn parent_wndproc(
            hwnd: HWND,
            msg: u32,
            wparam: windows::Win32::Foundation::WPARAM,
            lparam: windows::Win32::Foundation::LPARAM,
        ) -> windows::Win32::Foundation::LRESULT {
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }

        let base = std::env::temp_dir().join(format!("edgey_xproc_diag_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let udf = base.join("udf");
        std::fs::create_dir_all(&udf).unwrap();
        let ready_file = base.join("ready");
        let stop_file = base.join("stop");

        let exe = std::env::current_exe().unwrap();
        let mut child = std::process::Command::new(&exe)
            .args([
                "--exact",
                "webview::tests::diagnose_child_no_ext_holder",
                "--ignored",
                "--nocapture",
            ])
            .env("EDGEY_DIAG_UDF", &udf)
            .env("EDGEY_DIAG_READY_FILE", &ready_file)
            .env("EDGEY_DIAG_STOP_FILE", &stop_file)
            .spawn()
            .expect("failed to spawn child holder");

        let start = Instant::now();
        while !ready_file.exists() && start.elapsed() < Duration::from_secs(15) {
            if let Ok(Some(st)) = child.try_wait() {
                panic!("child exited early: {st:?}");
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(ready_file.exists(), "child holder did not become ready");
        println!("[xproc] Process A (enable_extensions=false) is holding UDF: {}", udf.display());

        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let hinst = unsafe { GetModuleHandleW(None).unwrap() };
        let cls = w!("EdgeyDiagXProcParentClass");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(parent_wndproc),
            hInstance: hinst.into(),
            lpszClassName: cls,
            ..Default::default()
        };
        unsafe {
            RegisterClassW(&wc);
        }
        let hwnd = unsafe {
            CreateWindowExW(
                Default::default(),
                cls,
                w!("diag-xproc-parent"),
                WS_OVERLAPPEDWINDOW,
                0,
                0,
                800,
                600,
                None,
                None,
                Some(hinst.into()),
                None,
            )
            .unwrap()
        };

        let args = "--disable-background-networking --disable-component-update --disable-default-apps --disable-domain-reliability --disable-sync --no-default-browser-check --disable-features=msEdgeAutofillServerCommunication,msEdgePasswordManagerUI";

        // 1) Process B attempts enable_extensions=true while Process A holds UDF with false
        let env_true = create_env_detailed(&udf, args, true);
        println!("[xproc] Process B env(enable_ext=true): {:?}", env_true.as_ref().map(|_| "OK"));
        if let Ok(ref e) = env_true {
            let ctrl_true = create_ctrl_detailed(e, hwnd);
            println!("[xproc] Process B ctrl(enable_ext=true): {:?}", ctrl_true.as_ref().map(|_| "OK"));
            if let Ok(ref c) = ctrl_true {
                probe_ext_page(c, "ext=true(while A running)");
                unsafe {
                    let _ = c.Close();
                }
            }
        }
        drop(env_true);

        // 2) Process B fallback: enable_extensions=false while Process A is still alive
        let env_false = create_env_detailed(&udf, args, false);
        println!("[xproc] Process B fallback env(enable_ext=false): {:?}", env_false.as_ref().map(|_| "OK"));
        if let Ok(ref e) = env_false {
            let ctrl_false = create_ctrl_detailed(e, hwnd);
            println!("[xproc] Process B fallback ctrl(enable_ext=false): {:?}", ctrl_false.as_ref().map(|_| "OK"));
            if let Ok(ref c) = ctrl_false {
                probe_ext_page(c, "ext=false(while A running)");
                unsafe {
                    let _ = c.Close();
                }
            }
        }
        drop(env_false);

        // 2b) Process B side-by-side on separate udf_alt with enable_extensions=true while Process A still holds udf
        let udf_alt = base.join("udf_alt");
        std::fs::create_dir_all(&udf_alt).unwrap();
        let env_alt = create_env_detailed(&udf_alt, args, true);
        println!("[xproc] Process B udf_alt env(enable_ext=true): {:?}", env_alt.as_ref().map(|_| "OK"));
        let mut alt_ok = false;
        if let Ok(ref e) = env_alt {
            let ctrl_alt = create_ctrl_detailed(e, hwnd);
            println!("[xproc] Process B udf_alt ctrl(enable_ext=true): {:?}", ctrl_alt.as_ref().map(|_| "OK"));
            if let Ok(ref c) = ctrl_alt {
                let wv = unsafe { c.CoreWebView2().unwrap() };
                let p7 = get_webview_profile7(&wv);
                println!("[xproc] Process B udf_alt profile7: {:?}", p7.as_ref().map(|(n, _)| n));
                probe_ext_page(c, "udf_alt ext=true(while A running)");
                alt_ok = p7.is_some();
                unsafe {
                    let _ = c.Close();
                }
            }
        }
        drop(env_alt);

        // 3) Signal Process A to exit and wait
        std::fs::write(&stop_file, "STOP").unwrap();
        let status = child.wait().expect("failed to wait child");
        println!("[xproc] Process A exited: {status:?}");
        std::thread::sleep(Duration::from_millis(100));

        // 4) Relaunch immediately with enable_extensions=true on the same UDF
        let env_after = create_env_detailed(&udf, args, true);
        println!("[xproc] After A exit env(enable_ext=true): {:?}", env_after.as_ref().map(|_| "OK"));
        if let Ok(ref e) = env_after {
            let ctrl_after = create_ctrl_detailed(e, hwnd);
            println!("[xproc] After A exit ctrl(enable_ext=true): {:?}", ctrl_after.as_ref().map(|_| "OK"));
            if let Ok(ref c) = ctrl_after {
                probe_ext_page(c, "ext=true(after A exit)");
                unsafe {
                    let _ = c.Close();
                }
            }
        }
        drop(env_after);

        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        let _ = std::fs::remove_dir_all(&base);
        assert!(alt_ok, "udf_alt side-by-side failed while Process A held udf");
    }

    #[test]
    #[ignore]
    fn diagnose_multiwindow_multitab_spare() {
        use std::cell::RefCell;
        use std::rc::Rc;
        use std::time::{Duration, Instant};
        use webview2_com::ExecuteScriptCompletedHandler;
        use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
        use windows::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, ShowWindow, SW_SHOW,
            WNDCLASSW, WS_CLIPCHILDREN, WS_OVERLAPPEDWINDOW,
        };
        use windows_core::w;

        fn pump_until(done: &dyn Fn() -> bool, timeout: Duration) {
            let start = Instant::now();
            let mut msg = MSG::default();
            while !done() && start.elapsed() < timeout {
                unsafe {
                    while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }

        fn create_env_sync(dir: &Path, args: &str, enable_ext: bool) -> Result<ICoreWebView2Environment, String> {
            let user_data_h = HSTRING::from(dir.to_string_lossy().as_ref());
            let options = CoreWebView2EnvironmentOptions::default();
            unsafe {
                if !args.is_empty() {
                    options.set_additional_browser_arguments(args.to_string());
                }
                options.set_are_browser_extensions_enabled(enable_ext);
            }
            let out: Rc<RefCell<Option<Result<ICoreWebView2Environment, String>>>> =
                Rc::new(RefCell::new(None));
            let out_cb = out.clone();
            let handler = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(
                move |res, env| {
                    *out_cb.borrow_mut() = Some(match (res, env) {
                        (Ok(()), Some(e)) => Ok(e),
                        (Err(e), _) => Err(format!("async err: {e:?}")),
                        (Ok(()), None) => Err("env=None".to_string()),
                    });
                    Ok(())
                },
            ));
            let opts_iface = webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2EnvironmentOptions::from(options);
            let sync = unsafe {
                CreateCoreWebView2EnvironmentWithOptions(PCWSTR::null(), &user_data_h, &opts_iface, &handler)
            };
            if let Err(e) = sync {
                return Err(format!("sync err: {e:?}"));
            }
            pump_until(&|| out.borrow().is_some(), Duration::from_secs(12));
            let res = out
                .borrow_mut()
                .take()
                .unwrap_or_else(|| Err("timed out waiting for env".to_string()));
            res
        }

        fn create_ctrl_raw(env: &ICoreWebView2Environment, hwnd: HWND) -> Result<(ICoreWebView2Controller, ICoreWebView2), String> {
            let out: Rc<RefCell<Option<Result<ICoreWebView2Controller, String>>>> =
                Rc::new(RefCell::new(None));
            let out_cb = out.clone();
            let ch = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(move |res, ctrl| {
                *out_cb.borrow_mut() = Some(match (res, ctrl) {
                    (Ok(()), Some(c)) => Ok(c),
                    (Err(e), _) => Err(format!("ctrl err: {e:?}")),
                    (Ok(()), None) => Err("ctrl=None".to_string()),
                });
                Ok(())
            }));
            unsafe {
                env.CreateCoreWebView2Controller(hwnd, &ch).map_err(|e| format!("sync ctrl err: {e:?}"))?;
            }
            pump_until(&|| out.borrow().is_some(), Duration::from_secs(12));
            let c = out.borrow_mut().take().unwrap_or_else(|| Err("ctrl timeout".to_string()))?;
            let wv = unsafe { c.CoreWebView2().map_err(|e| format!("CoreWebView2 err: {e:?}"))? };
            Ok((c, wv))
        }

        fn wait_nav_and_probe(wv: &ICoreWebView2, label: &str) -> (Option<String>, Option<String>) {
            let nav_done: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
            let nav_cb = nav_done.clone();
            let mut tok = 0i64;
            let nh = NavigationCompletedEventHandler::create(Box::new(move |_, args| {
                let mut ok = windows_core::BOOL(0);
                let mut status = Default::default();
                if let Some(a) = args {
                    unsafe {
                        let _ = a.IsSuccess(&mut ok);
                        let _ = a.WebErrorStatus(&mut status);
                    }
                }
                *nav_cb.borrow_mut() = Some(format!("ok={} status={status:?}", ok.as_bool()));
                Ok(())
            }));
            unsafe {
                wv.add_NavigationCompleted(&nh, &mut tok).unwrap();
            }
            pump_until(&|| nav_done.borrow().is_some(), Duration::from_secs(12));
            let nav_res = nav_done.borrow().clone();
            unsafe {
                let _ = wv.remove_NavigationCompleted(tok);
            }

            let script_out: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
            let sc_cb = script_out.clone();
            let eh = ExecuteScriptCompletedHandler::create(Box::new(move |hr, json| {
                *sc_cb.borrow_mut() = Some(format!("hr={hr:?} json={json}"));
                Ok(())
            }));
            let probe = HSTRING::from("JSON.stringify({title: document.title, h1: document.querySelector('h1')?.textContent, emptyVis: document.getElementById('empty') ? getComputedStyle(document.getElementById('empty')).display : 'MISSING', bodyLen: document.body?.innerHTML?.length, url: location.href})");
            unsafe {
                let _ = wv.ExecuteScript(&probe, &eh);
            }
            pump_until(&|| script_out.borrow().is_some(), Duration::from_secs(5));
            let dom = script_out.borrow().clone();
            println!("[mw] {label}: nav={nav_res:?} dom={dom:?}");
            (nav_res, dom)
        }

        fn ctrl_vis_bounds(ctrl: &ICoreWebView2Controller) -> String {
            let mut vis = windows_core::BOOL(0);
            let mut b = RECT::default();
            unsafe {
                let _ = ctrl.IsVisible(&mut vis);
                let _ = ctrl.Bounds(&mut b);
            }
            format!("vis={} bounds=({},{},{},{})", vis.as_bool(), b.left, b.top, b.right, b.bottom)
        }

        extern "system" fn mw_wndproc(
            hwnd: HWND,
            msg: u32,
            wparam: windows::Win32::Foundation::WPARAM,
            lparam: windows::Win32::Foundation::LPARAM,
        ) -> windows::Win32::Foundation::LRESULT {
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }

        let base = std::env::temp_dir().join(format!("edgey_mw_diag_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let udf = base.join("udf");
        let filters_tmp = base.join("filters");
        std::fs::create_dir_all(&udf).unwrap();
        std::fs::create_dir_all(&filters_tmp).unwrap();

        // Read-only copy of real adblock .txt filter lists if present
        let mut copied_filters = 0usize;
        if let Ok(local_app) = std::env::var("LOCALAPPDATA") {
            let src_filters = Path::new(&local_app).join("Edgey").join("filters");
            if let Ok(entries) = std::fs::read_dir(&src_filters) {
                for ent in entries.flatten() {
                    let p = ent.path();
                    if p.extension().and_then(|e| e.to_str()) == Some("txt") {
                        if let Some(name) = p.file_name() {
                            if std::fs::copy(&p, filters_tmp.join(name)).is_ok() {
                                copied_filters += 1;
                            }
                        }
                    }
                }
            }
        }
        println!("[mw] copied {copied_filters} filter .txt files into temp dir");
        let adblock = if copied_filters > 0 {
            AdblockService::new_async(Some(&filters_tmp), &[], false)
        } else {
            AdblockService::new_async(None, &[], false)
        };

        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let args = "--disable-background-networking --disable-component-update --disable-default-apps --disable-domain-reliability --disable-sync --no-default-browser-check --disable-features=msEdgeAutofillServerCommunication,msEdgePasswordManagerUI";

        let hinst = unsafe { GetModuleHandleW(None).unwrap() };
        let cls = w!("EdgeyDiagMWClass");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(mw_wndproc),
            hInstance: hinst.into(),
            lpszClassName: cls,
            ..Default::default()
        };
        unsafe {
            RegisterClassW(&wc);
        }
        let make_win = |title| unsafe {
            let h = CreateWindowExW(
                Default::default(),
                cls,
                title,
                WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
                -2000,
                -2000,
                1280,
                820,
                None,
                None,
                Some(hinst.into()),
                None,
            )
            .unwrap();
            let _ = ShowWindow(h, SW_SHOW);
            let ov = crate::overlay::create_overlay_window(h).unwrap();
            let ep = crate::overlay::create_ext_popup_window(h).unwrap();
            (h, ov, ep)
        };

        // Simulate upgrading from v1.2.1: open & close an enable_ext=false env first
        let (w_init, ov_init, ep_init) = make_win(w!("mw-init"));
        {
            let e0 = create_env_sync(&udf, args, false).expect("init ext=false env failed");
            let (c0, _wv0) = create_ctrl_raw(&e0, w_init).expect("init ext=false ctrl failed");
            unsafe {
                let _ = c0.Close();
            }
            drop(e0);
        }
        unsafe {
            let _ = DestroyWindow(ep_init);
            let _ = DestroyWindow(ov_init);
            let _ = DestroyWindow(w_init);
        }
        std::thread::sleep(Duration::from_millis(150));
        println!("[mw] simulated v1.2.1 ext=false profile init & close complete");

        let (w1, ov1, ep1) = make_win(w!("mw-win1"));
        let (w2, ov2, ep2) = make_win(w!("mw-win2"));

        let env = create_env_sync(&udf, args, true).expect("mw ext=true env failed");
        println!("[mw] env(enable_ext=true) OK");

        let content_rc = RECT { left: 0, top: 72, right: 1280, bottom: 820 };

        // Tab 1 on Window 1
        let (c1, wv1) = create_ctrl_raw(&env, w1).expect("tab1 ctrl failed");
        attach_webview_handlers(
            &env,
            &c1,
            &wv1,
            Arc::new(AtomicU64::new(1)),
            Arc::new(AtomicIsize::new(w1.0 as isize)),
            Arc::new(std::sync::RwLock::new((String::new(), String::new()))),
            adblock.clone(),
            false,
        );
        println!("[mw] tab1 profile7: {:?}", get_webview_profile7(&wv1).map(|(n, _)| n));
        set_controller_bounds(&c1, content_rc);
        set_controller_visible(&c1, true);
        navigate_tab(&wv1, "https://example.com");
        let (n1, _) = wait_nav_and_probe(&wv1, "tab1(w1,example.com)");
        println!("[mw] tab1 state: {}", ctrl_vis_bounds(&c1));

        // Tab 2 on Window 2
        let (c2, wv2) = create_ctrl_raw(&env, w2).expect("tab2 ctrl failed");
        attach_webview_handlers(
            &env,
            &c2,
            &wv2,
            Arc::new(AtomicU64::new(2)),
            Arc::new(AtomicIsize::new(w2.0 as isize)),
            Arc::new(std::sync::RwLock::new((String::new(), String::new()))),
            adblock.clone(),
            false,
        );
        set_controller_bounds(&c2, content_rc);
        set_controller_visible(&c2, true);
        navigate_tab(&wv2, "https://example.org");
        let (n2, _) = wait_nav_and_probe(&wv2, "tab2(w2,example.org)");
        println!("[mw] tab2 state: {}", ctrl_vis_bounds(&c2));

        // Helper to create & claim a spare manually without needing full AppState window registration
        let make_spare = |host: HWND| -> SpareWebView {
            let (sc, swv) = create_ctrl_raw(&env, host).expect("spare ctrl failed");
            let tid = Arc::new(AtomicU64::new(0));
            let own = Arc::new(AtomicIsize::new(host.0 as isize));
            let cs = Arc::new(std::sync::RwLock::new((String::new(), String::new())));
            attach_webview_handlers(&env, &sc, &swv, tid.clone(), own.clone(), cs.clone(), adblock.clone(), false);
            SpareWebView { controller: sc, webview: swv, tab_id_cell: tid, owner_hwnd_cell: own, cached_source: cs }
        };

        // Tab 3 on Window 1: claimed from SpareWebView -> EXTENSIONS_URL with awaiting_first_load=true
        let spare1 = make_spare(w1);
        let (c3, wv3) = claim_spare_webview(spare1, w1, 3, EXTENSIONS_URL, &[]);
        set_controller_bounds(&c3, content_rc);
        set_controller_visible(&c3, false);
        navigate_tab(&wv3, EXTENSIONS_URL);
        let (n3, d3) = wait_nav_and_probe(&wv3, "tab3(w1,spare,extensions)");
        set_controller_visible(&c3, true);
        println!("[mw] tab3 state: {}", ctrl_vis_bounds(&c3));

        // Tab 4 on Window 2: claimed from SpareWebView created on Window 1 (tests SetParentWindow!)
        let spare2 = make_spare(w1);
        let (c4, wv4) = claim_spare_webview(spare2, w2, 4, SETTINGS_URL, &[]);
        set_controller_bounds(&c4, content_rc);
        set_controller_visible(&c4, false);
        navigate_tab(&wv4, SETTINGS_URL);
        let (n4, d4) = wait_nav_and_probe(&wv4, "tab4(w2,spare_from_w1,settings)");
        set_controller_visible(&c4, true);
        println!("[mw] tab4 state: {}", ctrl_vis_bounds(&c4));

        // Tab 5 on Window 1: direct controller -> EXTENSIONS_URL
        let (c5, wv5) = create_ctrl_raw(&env, w1).expect("tab5 ctrl failed");
        attach_webview_handlers(
            &env,
            &c5,
            &wv5,
            Arc::new(AtomicU64::new(5)),
            Arc::new(AtomicIsize::new(w1.0 as isize)),
            Arc::new(std::sync::RwLock::new((EXTENSIONS_URL.to_string(), String::new()))),
            adblock.clone(),
            false,
        );
        set_controller_bounds(&c5, content_rc);
        set_controller_visible(&c5, false);
        navigate_tab(&wv5, EXTENSIONS_URL);
        let (n5, d5) = wait_nav_and_probe(&wv5, "tab5(w1,direct,extensions)");
        set_controller_visible(&c5, true);
        println!("[mw] tab5 state: {}", ctrl_vis_bounds(&c5));

        // Switch visibility between Tab 1, Tab 3, Tab 5 on Window 1
        set_controller_visible(&c1, true);
        set_controller_visible(&c3, false);
        set_controller_visible(&c5, false);
        println!("[mw] switch->t1: t1={} t3={} t5={}", ctrl_vis_bounds(&c1), ctrl_vis_bounds(&c3), ctrl_vis_bounds(&c5));

        set_controller_visible(&c1, false);
        set_controller_visible(&c3, true);
        set_controller_visible(&c5, false);
        println!("[mw] switch->t3: t1={} t3={} t5={}", ctrl_vis_bounds(&c1), ctrl_vis_bounds(&c3), ctrl_vis_bounds(&c5));

        set_controller_visible(&c1, false);
        set_controller_visible(&c3, false);
        set_controller_visible(&c5, true);
        println!("[mw] switch->t5: t1={} t3={} t5={}", ctrl_vis_bounds(&c1), ctrl_vis_bounds(&c3), ctrl_vis_bounds(&c5));

        // Clean up
        for c in [c1, c2, c3, c4, c5] {
            unsafe {
                let _ = c.Close();
            }
        }
        for (h, ov, ep) in [(w1, ov1, ep1), (w2, ov2, ep2)] {
            unsafe {
                let _ = DestroyWindow(ep);
                let _ = DestroyWindow(ov);
                let _ = DestroyWindow(h);
            }
        }
        drop(env);
        let _ = std::fs::remove_dir_all(&base);

        assert!(n1.as_deref().is_some_and(|s| s.starts_with("ok=true")), "tab1 nav failed: {n1:?}");
        assert!(n2.as_deref().is_some_and(|s| s.starts_with("ok=true")), "tab2 nav failed: {n2:?}");
        assert!(n3.as_deref().is_some_and(|s| s.starts_with("ok=true")), "tab3 nav failed: {n3:?}");
        assert!(d3.as_deref().is_some_and(|s| s.contains("Extensions")), "tab3 dom failed: {d3:?}");
        assert!(n4.as_deref().is_some_and(|s| s.starts_with("ok=true")), "tab4 nav failed: {n4:?}");
        assert!(d4.as_deref().is_some_and(|s| s.contains("Settings")), "tab4 dom failed: {d4:?}");
        assert!(n5.as_deref().is_some_and(|s| s.starts_with("ok=true")), "tab5 nav failed: {n5:?}");
        assert!(d5.as_deref().is_some_and(|s| s.contains("Extensions")), "tab5 dom failed: {d5:?}");
    }

    #[test]
    #[ignore]
    fn diagnose_cws_button_hook() {
        use std::cell::RefCell;
        use std::rc::Rc;
        use std::time::{Duration, Instant};
        use webview2_com::ExecuteScriptCompletedHandler;
        use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
        use windows::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, WNDCLASSW,
            WS_OVERLAPPEDWINDOW,
        };
        use windows_core::w;

        fn pump_until(done: &dyn Fn() -> bool, timeout: Duration) {
            let start = Instant::now();
            let mut msg = MSG::default();
            while !done() && start.elapsed() < timeout {
                unsafe {
                    while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }

        fn pump_for(dur: Duration) {
            let start = Instant::now();
            let mut msg = MSG::default();
            while start.elapsed() < dur {
                unsafe {
                    while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }

        extern "system" fn cws_wndproc(
            hwnd: HWND,
            msg: u32,
            wparam: windows::Win32::Foundation::WPARAM,
            lparam: windows::Win32::Foundation::LPARAM,
        ) -> windows::Win32::Foundation::LRESULT {
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }

        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let hinst = unsafe { GetModuleHandleW(None).unwrap() };
        let cls = w!("EdgeyDiagCwsClass");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(cws_wndproc),
            hInstance: hinst.into(),
            lpszClassName: cls,
            ..Default::default()
        };
        unsafe {
            RegisterClassW(&wc);
        }
        let hwnd = unsafe {
            CreateWindowExW(
                Default::default(),
                cls,
                w!("diag-cws"),
                WS_OVERLAPPEDWINDOW,
                0,
                0,
                1280,
                820,
                None,
                None,
                Some(hinst.into()),
                None,
            )
            .unwrap()
        };

        let temp_dir = std::env::temp_dir().join(format!("edgey_cws_diag_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&temp_dir);
        let _ = std::fs::create_dir_all(&temp_dir);
        let user_data_h = HSTRING::from(temp_dir.to_string_lossy().as_ref());
        let opts = CoreWebView2EnvironmentOptions::default();
        unsafe {
            opts.set_are_browser_extensions_enabled(true);
        }
        let env_out: Rc<RefCell<Option<ICoreWebView2Environment>>> = Rc::new(RefCell::new(None));
        let env_cb = env_out.clone();
        let eh = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |hr, e| {
            assert!(hr.is_ok(), "env err: {hr:?}");
            *env_cb.borrow_mut() = e;
            Ok(())
        }));
        let opts_iface = webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2EnvironmentOptions::from(opts);
        unsafe {
            CreateCoreWebView2EnvironmentWithOptions(PCWSTR::null(), &user_data_h, &opts_iface, &eh)
                .unwrap();
        }
        pump_until(&|| env_out.borrow().is_some(), Duration::from_secs(12));
        let env = env_out.borrow_mut().take().unwrap();

        let ctrl_out: Rc<RefCell<Option<ICoreWebView2Controller>>> = Rc::new(RefCell::new(None));
        let ctrl_cb = ctrl_out.clone();
        let ch = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(move |hr, c| {
            assert!(hr.is_ok(), "ctrl err: {hr:?}");
            *ctrl_cb.borrow_mut() = c;
            Ok(())
        }));
        unsafe {
            env.CreateCoreWebView2Controller(hwnd, &ch).unwrap();
        }
        pump_until(&|| ctrl_out.borrow().is_some(), Duration::from_secs(12));
        let ctrl = ctrl_out.borrow_mut().take().unwrap();
        let wv = unsafe { ctrl.CoreWebView2().unwrap() };
        unsafe {
            let _ = ctrl.SetBounds(RECT { left: 0, top: 0, right: 1280, bottom: 820 });
            let _ = ctrl.SetIsVisible(true);
            let _ = wv.AddScriptToExecuteOnDocumentCreated(&HSTRING::from(CWS_INJECT_JS), None);
        }

        let nav_done: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let nav_cb = nav_done.clone();
        let mut tok = 0i64;
        let nh = NavigationCompletedEventHandler::create(Box::new(move |_, args| {
            let mut ok = windows_core::BOOL(0);
            let mut status = Default::default();
            if let Some(a) = args {
                unsafe {
                    let _ = a.IsSuccess(&mut ok);
                    let _ = a.WebErrorStatus(&mut status);
                }
            }
            *nav_cb.borrow_mut() = Some(format!("ok={} status={status:?}", ok.as_bool()));
            Ok(())
        }));
        unsafe {
            wv.add_NavigationCompleted(&nh, &mut tok).unwrap();
        }

        let msgs: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let msgs_cb = msgs.clone();
        let mh = WebMessageReceivedEventHandler::create(Box::new(move |_, args| {
            if let Some(a) = args {
                let mut pw = windows_core::PWSTR::null();
                if unsafe { a.TryGetWebMessageAsString(&mut pw) }.is_ok() {
                    msgs_cb.borrow_mut().push(take_pwstr(pw));
                }
            }
            Ok(())
        }));
        unsafe {
            wv.add_WebMessageReceived(&mh, &mut tok).unwrap();
        }

        let url = "https://chromewebstore.google.com/detail/ublock-origin-lite/ddkjiahejlhfcafbddmgiahcphecmpfh";
        unsafe {
            let _ = wv.Navigate(&HSTRING::from(url));
        }
        pump_until(&|| nav_done.borrow().is_some(), Duration::from_secs(20));
        println!("[cws] nav: {:?}", *nav_done.borrow());
        pump_for(Duration::from_secs(2));

        // Handle Google EU cookie consent redirect in fresh temp profile
        let consent_out: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let co_cb = consent_out.clone();
        let coh = ExecuteScriptCompletedHandler::create(Box::new(move |hr, json| {
            *co_cb.borrow_mut() = Some(format!("hr={hr:?} json={json}"));
            Ok(())
        }));
        unsafe {
            let _ = wv.ExecuteScript(
                &HSTRING::from("(() => { if (!location.hostname.includes('consent.google.com')) return 'NO_CONSENT'; const b = Array.from(document.querySelectorAll('button')).find(x => /reject all/i.test(x.innerText || '')); if (!b) return 'NO_REJECT_BTN'; b.click(); return 'REJECTED'; })()"),
                &coh,
            );
        }
        pump_until(&|| consent_out.borrow().is_some(), Duration::from_secs(5));
        println!("[cws] consent: {:?}", *consent_out.borrow());
        if consent_out.borrow().as_deref().is_some_and(|s| s.contains("REJECTED")) {
            *nav_done.borrow_mut() = None;
            pump_until(&|| nav_done.borrow().is_some(), Duration::from_secs(20));
            println!("[cws] post-consent nav: {:?}", *nav_done.borrow());
            pump_for(Duration::from_secs(3));
        } else {
            pump_for(Duration::from_secs(1));
        }

        // Probe buttons on the live Chrome Web Store page
        let probe_out: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let pr_cb = probe_out.clone();
        let peh = ExecuteScriptCompletedHandler::create(Box::new(move |hr, json| {
            *pr_cb.borrow_mut() = Some(format!("hr={hr:?} json={json}"));
            Ok(())
        }));
        let probe_js = r#"JSON.stringify({
          url: location.href,
          title: document.title,
          h1: document.querySelector('h1')?.innerText || '',
          hooked: (() => {
            const b = document.querySelector('[data-edgey-cws-btn="1"]');
            if (!b) return null;
            return {
              tag: b.tagName,
              text: (b.innerText || b.textContent || '').trim(),
              aria: b.getAttribute('aria-label'),
              disabled: !!b.disabled,
              ariaDisabled: b.getAttribute('aria-disabled'),
              extId: b.getAttribute('data-edgey-ext-id')
            };
          })(),
          buttons: Array.from(document.querySelectorAll('button, [role="button"], a[role="button"]'))
            .map(b => ({
              tag: b.tagName,
              text: (b.innerText || b.textContent || '').replace(/\s+/g,' ').trim().slice(0,60),
              aria: (b.getAttribute('aria-label') || '').slice(0,60),
              disabled: !!b.disabled,
              ariaDisabled: b.getAttribute('aria-disabled')
            }))
            .filter(x => x.text || x.aria)
            .slice(0, 30)
        })"#;
        unsafe {
            let _ = wv.ExecuteScript(&HSTRING::from(probe_js), &peh);
        }
        pump_until(&|| probe_out.borrow().is_some(), Duration::from_secs(5));
        println!("[cws] probe: {:?}", *probe_out.borrow());

        // Try clicking the hooked button and verify the web message arrives
        let click_out: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let cl_cb = click_out.clone();
        let ceh = ExecuteScriptCompletedHandler::create(Box::new(move |hr, json| {
            *cl_cb.borrow_mut() = Some(format!("hr={hr:?} json={json}"));
            Ok(())
        }));
        unsafe {
            let _ = wv.ExecuteScript(
                &HSTRING::from("(() => { const b = document.querySelector('[data-edgey-cws-btn=\"1\"]'); if (!b) return 'NO_BTN'; b.click(); return 'CLICKED:' + (b.innerText || b.textContent || '').trim(); })()"),
                &ceh,
            );
        }
        pump_until(&|| click_out.borrow().is_some(), Duration::from_secs(5));
        pump_for(Duration::from_millis(400));
        println!("[cws] click: {:?}", *click_out.borrow());
        println!("[cws] msgs: {:?}", *msgs.borrow());

        unsafe {
            let _ = ctrl.Close();
            let _ = DestroyWindow(hwnd);
        }
        drop(env);
        let _ = std::fs::remove_dir_all(&temp_dir);

        let all_msgs = msgs.borrow().join("\n");
        assert!(
            all_msgs.contains("extensions_install_cws")
                && all_msgs.contains("ddkjiahejlhfcafbddmgiahcphecmpfh"),
            "Expected CWS click to post extensions_install_cws, got: {all_msgs}"
        );
    }

    #[test]
    fn https_interstitial_escapes_html_and_script_injection() {
        let payload = "http://evil.example/'</script><img src=x onerror=alert(1)>&\"test";
        let html = build_https_interstitial_html(payload);
        assert!(!html.contains("onclick="));
        assert!(html.contains(r#"id="proceedBtn""#));
        assert!(!html.contains("</script><img"));
        assert!(html.contains("\\u003c/script\\u003e"));
        assert!(html.contains("&#39;&lt;/script&gt;&lt;img"));
    }

    #[test]
    fn is_webview_dead_hr_matches_closed_and_invalid_state_errors() {
        assert!(is_webview_dead_hr(0x8007139Fu32 as i32)); // ERROR_INVALID_STATE
        assert!(is_webview_dead_hr(0x80000013u32 as i32)); // RO_E_CLOSED
        assert!(is_webview_dead_hr(0x800706BAu32 as i32)); // RPC_S_SERVER_UNAVAILABLE
        assert!(is_webview_dead_hr(0x800706BEu32 as i32)); // RPC_S_CALL_FAILED
        assert!(is_webview_dead_hr(0x80010108u32 as i32)); // RPC_E_DISCONNECTED
        assert!(is_webview_dead_hr(0x80070006u32 as i32)); // E_HANDLE
        assert!(!is_webview_dead_hr(0)); // S_OK
        assert!(!is_webview_dead_hr(0x80070057u32 as i32)); // E_INVALIDARG
    }

    #[test]
    fn format_inject_js_supports_json_csv_markdown_and_virtualization() {
        assert!(!FORMAT_JS.is_empty());
        assert!(FORMAT_JS.contains("indexCsvRowsSync"));
        assert!(FORMAT_JS.contains("parseCsvRow"));
        assert!(FORMAT_JS.contains("buildJsonRows"));
        assert!(FORMAT_JS.contains("parseMarkdownBlocks"));
        assert!(FORMAT_JS.contains("BUCKET_SIZE"));
        assert!(FORMAT_JS.contains("MAX_SCROLL_H"));
        assert!(FORMAT_JS.contains("content-visibility: auto"));
    }

    #[test]
    fn cws_inject_js_handles_spa_multiple_mains_and_reentry() {
        assert!(CWS_INJECT_JS.contains("querySelectorAll('main')"));
        assert!(CWS_INJECT_JS.contains("function isVisible("));
        assert!(CWS_INJECT_JS.contains("window.__edgeyCwsSync"));
        assert!(CWS_INJECT_JS.contains("navigatesuccess"));
    }

    #[test]
    fn ext_compat_shim_and_context_script_are_well_formed() {
        let shim = crate::extensions::EXT_COMPAT_SHIM_JS;
        assert!(shim.contains("__edgeyExtShimInstalled"));
        assert!(shim.contains("resolveTabsAndActive"));
        assert!(shim.contains("__edgeyPushActiveTabContext"));
        let ctx = ActiveTabContextForExt {
            has_web_view: true,
            url: "https://example.com/page".to_string(),
            title: "Example Page".to_string(),
            index: 0,
            tabs: vec![ExtTabSummary {
                url: "https://example.com/page".to_string(),
                title: "Example Page".to_string(),
                active: true,
                pinned: false,
                index: 0,
            }],
        };
        let script = build_ext_active_tab_context_script(&ctx);
        assert!(script.contains("\"hasWebView\":true"));
        assert!(script.contains("https://example.com/page"));
    }

    #[test]
    fn downloading_again_saves_files_but_not_a_page_that_took_their_place() {
        let kind = |t: &str| {
            serde_json::json!([
                { "name": "Content-Type", "value": t },
                { "name": "content-disposition", "value": "inline" },
            ])
        };
        let pdf = headers_for_saving(200, &kind("application/pdf"), "Året (1).pdf").unwrap();
        assert_eq!(pdf.len(), 2);
        assert_eq!(pdf[1]["value"], "attachment; filename*=UTF-8''%C3%85ret%20%281%29.pdf");
        assert!(headers_for_saving(404, &kind("application/pdf"), "a.pdf").is_none());
        assert!(headers_for_saving(200, &kind("text/html; charset=utf-8"), "a.pdf").is_none());
        assert!(headers_for_saving(200, &kind("text/html"), "page.html").is_some());
        assert!(headers_for_saving(0, &serde_json::Value::Null, "a.pdf").is_none());
    }

    #[test]
    fn filters_internal_webstore_crx_downloads_only() {
        assert!(is_internal_webstore_crx_download(
            "https://permanently-removed.invalid/?response=redirect&x=id%3Dabc",
            "C:\\Users\\me\\Downloads\\abc.crx"
        ));
        assert!(is_internal_webstore_crx_download(
            "https://clients2.google.com/service/update2/crx",
            "C:\\Users\\me\\AppData\\Local\\Edgey\\profile\\EBWebView\\Webstore Downloads\\hdhinadidafjejdhmfkjgnolgimiaplp_18547.crx"
        ));
        assert!(!is_internal_webstore_crx_download(
            "https://example.com/ext.crx",
            "C:\\Users\\me\\Downloads\\ext.crx"
        ));
        assert!(!is_internal_webstore_crx_download(
            "https://example.com/setup.exe",
            "C:\\Users\\me\\Downloads\\setup.exe"
        ));
    }

    #[test]
    #[ignore = "requires live WebView2 runtime; run with --ignored --nocapture"]
    fn test_extension_page_access_live() {
        use std::cell::RefCell;
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::time::{Duration, Instant};
        use webview2_com::ExecuteScriptCompletedHandler;
        use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
        use windows::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, DispatchMessageW, PeekMessageW, RegisterClassW,
            ShowWindow, TranslateMessage, MSG, PM_REMOVE, SW_SHOW, WNDCLASSW, WS_CLIPCHILDREN,
            WS_OVERLAPPEDWINDOW,
        };
        use windows_core::w;

        fn pump_until(pred: &dyn Fn() -> bool, timeout: Duration) -> bool {
            let start = Instant::now();
            let mut msg = MSG::default();
            while start.elapsed() < timeout {
                while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
                    unsafe {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
                if pred() {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            pred()
        }

        fn pump_for(dur: Duration) {
            let start = Instant::now();
            let mut msg = MSG::default();
            while start.elapsed() < dur {
                while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
                    unsafe {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }

        fn create_env(udf: &Path) -> ICoreWebView2Environment {
            let opts = CoreWebView2EnvironmentOptions::default();
            unsafe {
                opts.set_are_browser_extensions_enabled(true);
            }
            let out: Rc<RefCell<Option<ICoreWebView2Environment>>> = Rc::new(RefCell::new(None));
            let cb = out.clone();
            let eh = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |hr, e| {
                assert!(hr.is_ok(), "env err: {hr:?}");
                *cb.borrow_mut() = e;
                Ok(())
            }));
            let opts_iface = webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2EnvironmentOptions::from(opts);
            unsafe {
                CreateCoreWebView2EnvironmentWithOptions(
                    PCWSTR::null(),
                    &HSTRING::from(udf.to_string_lossy().as_ref()),
                    &opts_iface,
                    &eh,
                )
                .unwrap();
            }
            pump_until(&|| out.borrow().is_some(), Duration::from_secs(12));
            let env_val = out.borrow_mut().take().expect("env creation timed out");
            env_val
        }

        fn create_ctrl(env: &ICoreWebView2Environment, hwnd: HWND) -> (ICoreWebView2Controller, ICoreWebView2) {
            let out: Rc<RefCell<Option<ICoreWebView2Controller>>> = Rc::new(RefCell::new(None));
            let cb = out.clone();
            let ch = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(move |hr, c| {
                assert!(hr.is_ok(), "ctrl err: {hr:?}");
                *cb.borrow_mut() = c;
                Ok(())
            }));
            unsafe {
                env.CreateCoreWebView2Controller(hwnd, &ch).unwrap();
            }
            pump_until(&|| out.borrow().is_some(), Duration::from_secs(12));
            let ctrl = out.borrow_mut().take().expect("ctrl creation timed out");
            let wv = unsafe { ctrl.CoreWebView2().unwrap() };
            (ctrl, wv)
        }

        // Tiny local HTTP server so the test does not depend on external internet access.
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind local http");
        let port = listener.local_addr().unwrap().port();
        let server_url = format!("http://127.0.0.1:{port}/hello");
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut s = stream;
                let mut buf = [0u8; 1024];
                let _ = s.read(&mut buf);
                let body = "<!doctype html><html><head><title>Edgey Live Test Page</title></head><body><h1 id=\"hdr\">Original</h1></body></html>";
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(resp.as_bytes());
            }
        });

        let base = std::env::temp_dir().join(format!("edgey_ext_live_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let udf = base.join("udf");
        let ext_dir = base.join("ext");
        std::fs::create_dir_all(&udf).unwrap();
        std::fs::create_dir_all(&ext_dir).unwrap();

        std::fs::write(
            ext_dir.join("manifest.json"),
            r#"{
  "manifest_version": 3,
  "name": "Edgey Compat Probe",
  "version": "1.0.0",
  "permissions": ["activeTab", "scripting"],
  "background": { "service_worker": "bg.js" },
  "action": { "default_popup": "popup.html" }
}"#,
        )
        .unwrap();

        std::fs::write(
            ext_dir.join("bg.js"),
            r#"
chrome.runtime.onMessage.addListener((msg, _sender, sendResponse) => {
  if (msg && msg.type === 'sw_probe') {
    chrome.tabs.query({ active: true, currentWindow: true }, (tabs) => {
      sendResponse({ tabs: (tabs || []).map(t => ({ id: t.id, url: t.url, title: t.title, active: t.active })) });
    });
    return true;
  }
  return false;
});
chrome.action.onClicked.addListener((tab) => {
  if (tab && tab.id) {
    chrome.scripting.executeScript({
      target: { tabId: tab.id },
      func: () => { document.body.setAttribute('data-action-clicked', '1'); }
    });
  }
});
"#,
        )
        .unwrap();

        std::fs::write(
            ext_dir.join("popup.html"),
            r#"<!doctype html><html><head><meta charset="utf-8"><script src="popup.js"></script></head><body>Probe</body></html>"#,
        )
        .unwrap();

        std::fs::write(
            ext_dir.join("popup.js"),
            r#"
window.__probeResult = { stage: 'start' };
(async () => {
  try {
    const tabs = await new Promise((resolve) => chrome.tabs.query({ active: true, currentWindow: true }, resolve));
    const active = tabs && tabs[0];
    if (!active) {
      window.__probeResult = { stage: 'no_active', tabs };
      return;
    }
    const execRes = await chrome.scripting.executeScript({
      target: { tabId: active.id },
      func: () => {
        document.body.setAttribute('data-popup-injected', '1');
        return document.title;
      }
    });
    const swRes = await new Promise((resolve) => {
      chrome.runtime.sendMessage({ type: 'sw_probe' }, (resp) => resolve({ resp, err: chrome.runtime.lastError && chrome.runtime.lastError.message }));
    });
    window.__probeResult = {
      stage: 'done',
      popupTab: { id: active.id, url: active.url, title: active.title, active: active.active },
      execResult: execRes && execRes[0] && execRes[0].result,
      swRes
    };
  } catch (e) {
    window.__probeResult = { stage: 'error', error: String(e && e.stack || e) };
  }
})();
"#,
        )
        .unwrap();

        let patched = crate::extensions::apply_webview2_compat_patches(&ext_dir).unwrap();
        assert!(patched, "expected compat patches to modify temp extension");

        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        extern "system" fn test_wndproc(
            hwnd: HWND,
            msg: u32,
            wparam: windows::Win32::Foundation::WPARAM,
            lparam: windows::Win32::Foundation::LPARAM,
        ) -> windows::Win32::Foundation::LRESULT {
            unsafe { windows::Win32::UI::WindowsAndMessaging::DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        let hinst = unsafe { GetModuleHandleW(None).unwrap() };
        let cls = w!("EdgeyExtLiveTestWnd");
        unsafe {
            let wc = WNDCLASSW {
                lpfnWndProc: Some(test_wndproc),
                hInstance: hinst.into(),
                lpszClassName: cls,
                ..Default::default()
            };
            RegisterClassW(&wc);
        }
        let page_hwnd = unsafe {
            CreateWindowExW(
                Default::default(),
                cls,
                w!("ext-live-page"),
                WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
                -2000,
                -2000,
                800,
                600,
                None,
                None,
                Some(hinst.into()),
                None,
            )
            .unwrap()
        };
        let popup_hwnd = unsafe {
            CreateWindowExW(
                Default::default(),
                cls,
                w!("ext-live-popup"),
                WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
                -2000,
                -2000,
                400,
                300,
                None,
                None,
                Some(hinst.into()),
                None,
            )
            .unwrap()
        };
        unsafe {
            let _ = ShowWindow(page_hwnd, SW_SHOW);
            let _ = ShowWindow(popup_hwnd, SW_SHOW);
        }

        let env = create_env(&udf);
        let (page_ctrl, page_wv) = create_ctrl(&env, page_hwnd);
        let (popup_ctrl, popup_wv) = create_ctrl(&env, popup_hwnd);
        unsafe {
            let _ = page_ctrl.SetBounds(RECT { left: 0, top: 0, right: 800, bottom: 600 });
            let _ = page_ctrl.SetIsVisible(true);
            let _ = popup_ctrl.SetBounds(RECT { left: 0, top: 0, right: 400, bottom: 300 });
            let _ = popup_ctrl.SetIsVisible(true);
        }

        // Load patched extension into profile
        let (_pname, profile7) = get_webview_profile7(&page_wv).expect("profile7 missing");
        let ext_id_out: Rc<RefCell<Option<Result<String, String>>>> = Rc::new(RefCell::new(None));
        let ext_id_cb = ext_id_out.clone();
        let add_h = ProfileAddBrowserExtensionCompletedHandler::create(Box::new(move |hr, ext| {
            if let Err(e) = hr {
                *ext_id_cb.borrow_mut() = Some(Err(format!("{e:?}")));
            } else if let Some(ext) = ext {
                let mut pw = windows_core::PWSTR::null();
                let id = if unsafe { ext.Id(&mut pw) }.is_ok() {
                    take_pwstr(pw)
                } else {
                    String::new()
                };
                *ext_id_cb.borrow_mut() = Some(Ok(id));
            } else {
                *ext_id_cb.borrow_mut() = Some(Err("no ext".to_string()));
            }
            Ok(())
        }));
        unsafe {
            profile7
                .AddBrowserExtension(&HSTRING::from(ext_dir.to_string_lossy().as_ref()), &add_h)
                .unwrap();
        }
        pump_until(&|| ext_id_out.borrow().is_some(), Duration::from_secs(12));
        let ext_id = ext_id_out
            .borrow()
            .clone()
            .expect("AddBrowserExtension timed out")
            .expect("AddBrowserExtension failed");
        println!("[ext-live] installed id={ext_id}");

        // Navigate page WebView2 to local HTTP test server
        let nav_done: Rc<RefCell<bool>> = Rc::new(RefCell::new(false));
        let nav_cb = nav_done.clone();
        let mut tok = 0i64;
        let nh = NavigationCompletedEventHandler::create(Box::new(move |_, _| {
            *nav_cb.borrow_mut() = true;
            Ok(())
        }));
        unsafe {
            page_wv.add_NavigationCompleted(&nh, &mut tok).unwrap();
            page_wv.Navigate(&HSTRING::from(&server_url)).unwrap();
        }
        pump_until(&|| *nav_done.borrow(), Duration::from_secs(10));
        pump_for(Duration::from_millis(500));

        let ctx = ActiveTabContextForExt {
            has_web_view: true,
            url: server_url.clone(),
            title: "Edgey Live Test Page".to_string(),
            index: 0,
            tabs: vec![ExtTabSummary {
                url: server_url.clone(),
                title: "Edgey Live Test Page".to_string(),
                active: true,
                pinned: false,
                index: 0,
            }],
        };

        // Install shim preload on popup WebView2 and navigate to popup.html with context
        unsafe {
            let shim_h = HSTRING::from(crate::extensions::EXT_COMPAT_SHIM_JS);
            popup_wv.AddScriptToExecuteOnDocumentCreated(&shim_h, None).unwrap();
        }
        let popup_url = format!("chrome-extension://{ext_id}/popup.html");
        assert!(navigate_extension_popup_with_context(popup_hwnd, &popup_wv, &popup_url, &ctx));

        let eval_str = |wv: &ICoreWebView2, js: &str| -> String {
            let out: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
            let cb = out.clone();
            let h = ExecuteScriptCompletedHandler::create(Box::new(move |_, json| {
                *cb.borrow_mut() = Some(json);
                Ok(())
            }));
            unsafe {
                let _ = wv.ExecuteScript(&HSTRING::from(js), &h);
            }
            pump_until(&|| out.borrow().is_some(), Duration::from_secs(5));
            let res = out.borrow().clone().unwrap_or_default();
            res
        };

        let mut probe_json = String::new();
        for _ in 0..40 {
            pump_for(Duration::from_millis(200));
            probe_json = eval_str(&popup_wv, "JSON.stringify(window.__probeResult || null)");
            if probe_json.contains("\\\"stage\\\":\\\"done\\\"")
                || probe_json.contains("\\\"stage\\\":\\\"error\\\"")
                || probe_json.contains("\\\"stage\\\":\\\"no_active\\\"")
            {
                break;
            }
        }
        println!("[ext-live] popup probe={probe_json}");
        let page_marker_popup = eval_str(&page_wv, "document.body.getAttribute('data-popup-injected')");
        println!("[ext-live] page data-popup-injected={page_marker_popup}");

        // Now trigger action.onClicked via edgey_action_trigger.html
        let trigger_url = format!("chrome-extension://{ext_id}/edgey_action_trigger.html?extId={ext_id}");
        assert!(navigate_extension_popup_with_context(popup_hwnd, &popup_wv, &trigger_url, &ctx));
        let mut page_marker_action = String::new();
        for _ in 0..30 {
            pump_for(Duration::from_millis(200));
            page_marker_action = eval_str(&page_wv, "document.body.getAttribute('data-action-clicked')");
            if page_marker_action == "\"1\"" {
                break;
            }
        }
        println!("[ext-live] page data-action-clicked={page_marker_action}");

        unsafe {
            let _ = popup_ctrl.Close();
            let _ = page_ctrl.Close();
            let _ = DestroyWindow(popup_hwnd);
            let _ = DestroyWindow(page_hwnd);
        }
        drop(env);
        let _ = std::fs::remove_dir_all(&base);

        assert!(
            probe_json.contains(&server_url),
            "expected popup chrome.tabs.query to return {server_url}, got {probe_json}"
        );
        assert!(
            probe_json.contains("Edgey Live Test Page"),
            "expected popup chrome.scripting.executeScript to read document.title, got {probe_json}"
        );
        assert_eq!(page_marker_popup, "\"1\"", "expected popup executeScript DOM marker on page");
        assert_eq!(page_marker_action, "\"1\"", "expected action.onClicked DOM marker on page");
    }
}
