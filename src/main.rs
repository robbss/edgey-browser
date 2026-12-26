#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod adblock;
mod agent;
mod ai_apps;
mod app;
mod backup;
mod cert;
mod chrome_ui;
mod config;
mod converter;
mod d2d;
mod default_browser;
mod devtools;
mod extensions;
mod gestures;
mod importer;
mod macros;
mod omnibox;
mod overlay;
mod overlay_ui;
mod permissions;
mod read_later;
mod share;
mod speed_dial_ui;
mod storage;
mod sync;
mod download_menu;
mod downloads;
mod toast;
mod torrent;
mod translate;
mod updater;
mod vault;
mod webview;
mod window;

fn main() {
    if std::env::args().skip(1).any(|a| a == "--mcp") {
        agent::run_mcp_stdio();
        return;
    }

    std::panic::set_hook(Box::new(|info| {
        let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "non-string panic payload".to_string()
        };
        let location = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "unknown location".to_string());
        let thread = std::thread::current();
        let tname = thread.name().unwrap_or("unnamed");
        let bt = std::backtrace::Backtrace::force_capture();
        webview::log_webview_error(&format!(
            "PANIC on thread '{tname}' at {location}: {payload}\n{bt}"
        ));
    }));

    velopack::VelopackApp::build()
        .set_auto_apply_on_startup(false)
        .on_after_install_fast_callback(|_| {
            let _ = default_browser::force_register_hkcu();
        })
        .on_after_update_fast_callback(|_| {
            let _ = default_browser::force_register_hkcu();
        })
        .on_before_uninstall_fast_callback(|_| {
            default_browser::unregister_default_browser_hkcu();
        })
        .run();

    let mut is_private = false;
    let mut force_new_window = false;
    let mut register_only = false;
    let mut restore_window_id: Option<String> = None;
    let mut initial_pos: Option<(i32, i32)> = None;
    let mut url_arg: Option<String> = None;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--private" {
            is_private = true;
        } else if arg == "--new-window" {
            force_new_window = true;
        } else if arg == "--register-default-browser" {
            register_only = true;
        } else if arg == "--restore-window" {
            if let Some(id) = args.next() {
                restore_window_id = Some(id);
            }
        } else if arg == "--pos" {
            if let Some(val) = args.next() {
                if let Some((xs, ys)) = val.split_once(',') {
                    if let (Ok(x), Ok(y)) = (xs.trim().parse::<i32>(), ys.trim().parse::<i32>()) {
                        initial_pos = Some((x, y));
                    }
                }
            }
        } else if arg.starts_with("--") {
            // Ignore Velopack or other internal CLI flags so they aren't opened as URLs.
        } else if url_arg.is_none() {
            url_arg = Some(arg);
        }
    }

    if register_only {
        let _ = default_browser::force_register_hkcu();
        return;
    }

    if !is_private {
        let _ = default_browser::ensure_registered_hkcu();
    }

    let has_explicit_url = url_arg.is_some();
    let initial_url = url_arg
        .map(|arg| omnibox::resolve_input(&arg))
        .unwrap_or_else(|| omnibox::NEWTAB_URL.to_string());

    if !is_private && restore_window_id.is_none() && initial_pos.is_none() {
        if has_explicit_url && !force_new_window {
            if window::try_forward_url_to_running_window(&initial_url) {
                return;
            }
        } else if !has_explicit_url && window::try_forward_new_window_to_running_window() {
            return;
        }
    }

    let launch = window::WindowLaunchConfig {
        initial_url,
        has_explicit_url,
        is_private,
        force_new_window,
        restore_window_id,
        initial_pos,
    };

    if let Err(err) = window::run(launch) {
        eprintln!("[edgey] Fatal error: {err:?}");
        std::process::exit(1);
    }
    // The windows are closed and everything is saved. A normal exit would now let go of Direct2D
    // and WebView2 while Windows is already shutting the process down, where they crash or hang.
    unsafe {
        use windows::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
        let _ = TerminateProcess(GetCurrentProcess(), 0);
    }
}
