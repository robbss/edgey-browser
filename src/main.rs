#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod adblock;
mod app;
mod config;
mod default_browser;
mod gestures;
mod importer;
mod omnibox;
mod overlay;
mod storage;
mod updater;
mod vault;
mod webview;
mod window;

fn main() {
    velopack::VelopackApp::build()
        .set_auto_apply_on_startup(false)
        .run();

    let mut is_private = false;
    let mut force_new_window = false;
    let mut restore_window_id: Option<String> = None;
    let mut url_arg: Option<String> = None;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--private" {
            is_private = true;
        } else if arg == "--new-window" {
            force_new_window = true;
        } else if arg == "--restore-window" {
            if let Some(id) = args.next() {
                restore_window_id = Some(id);
            }
        } else if arg.starts_with("--") {
            // Ignore Velopack or other internal CLI flags so they aren't opened as URLs.
        } else if url_arg.is_none() {
            url_arg = Some(arg);
        }
    }

    let has_explicit_url = url_arg.is_some();
    let initial_url = url_arg
        .map(|arg| omnibox::resolve_input(&arg))
        .unwrap_or_else(|| omnibox::NEWTAB_URL.to_string());

    let launch = window::WindowLaunchConfig {
        initial_url,
        has_explicit_url,
        is_private,
        force_new_window,
        restore_window_id,
    };

    if let Err(err) = window::run(launch) {
        eprintln!("[edgey] Fatal error: {err:?}");
        std::process::exit(1);
    }
}
