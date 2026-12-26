use super::*;

pub(super) fn build_brand_menu_view(
    st: &AppState,
    show_workspaces: bool,
    slide_t: f32,
    slide_from: f32,
    slide_to: f32,
    slide_started_at: Option<Instant>,
) -> crate::overlay_ui::OverlayViewData {
    let workspaces: Vec<crate::overlay_ui::BrandWorkspaceItem> = st
        .workspaces
        .iter()
        .map(|w| {
            let tab_count = st.tabs.iter().filter(|t| t.workspace_id == w.id).count();
            crate::overlay_ui::BrandWorkspaceItem {
                id: w.id,
                name: w.name.clone(),
                isolated: w.isolated,
                tab_count,
            }
        })
        .collect();
    crate::overlay_ui::OverlayViewData::BrandMenu {
        version: env!("CARGO_PKG_VERSION").to_string(),
        is_private: st.is_private,
        active_workspace_id: st.active_workspace_id,
        show_workspaces,
        slide_t,
        slide_from,
        slide_to,
        slide_started_at,
        workspaces,
    }
}

pub(super) fn push_brand_menu_refresh(state_rc: &Rc<RefCell<AppState>>, show_workspaces: bool) {
    let ov_hwnd = {
        let mut st = state_rc.borrow_mut();
        if st.overlay_mode != OverlayMode::BrandMenu {
            return;
        }
        let (cur_t, from, to, started) = match &st.overlay_ui.view {
            crate::overlay_ui::OverlayViewData::BrandMenu {
                slide_t,
                slide_from,
                slide_to,
                slide_started_at,
                ..
            } => (*slide_t, *slide_from, *slide_to, *slide_started_at),
            _ => {
                let t = if show_workspaces { 1.0 } else { 0.0 };
                (t, t, t, None)
            }
        };
        st.overlay_ui.view = build_brand_menu_view(&st, show_workspaces, cur_t, from, to, started);
        st.overlay_hwnd
    };
    unsafe {
        let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(ov_hwnd), None, false);
    }
}

pub(super) fn show_brand_menu(state_rc: &Rc<RefCell<AppState>>, x_dip: f32, y_dip: f32) {
    if state_rc.borrow().overlay_mode == OverlayMode::BrandMenu {
        hide_overlay_if_open(state_rc);
        return;
    }
    let (ov_hwnd, rect) = {
        let mut st = state_rc.borrow_mut();
        st.workspaces = st.storage.list_workspaces();
        st.overlay_mode = OverlayMode::BrandMenu;
        st.overlay_opened_at = Instant::now();
        st.overlay_items.clear();
        st.overlay_selected = 0;

        let mut rc = RECT::default();
        unsafe {
            let _ = GetClientRect(st.hwnd, &mut rc);
        }
        let client_w = (rc.right - rc.left).max(400);
        let client_h = (rc.bottom - rc.top).max(300);
        let scale = (st.dpi.max(96) as f32) / 96.0;
        let w_px = (296.0 * scale).round() as i32;
        let h_px = (436.0 * scale).round() as i32;
        let x_local = (x_dip * scale)
            .round()
            .clamp(6.0, (client_w - w_px - 6).max(6) as f32) as i32;
        let y_local = (y_dip * scale)
            .round()
            .clamp(6.0, (client_h - h_px - 6).max(6) as f32) as i32;
        let mut pt = POINT {
            x: x_local,
            y: y_local,
        };
        unsafe {
            let _ = ClientToScreen(st.hwnd, &mut pt);
        }
        let rect = RECT {
            left: pt.x,
            top: pt.y,
            right: pt.x + w_px,
            bottom: pt.y + h_px,
        };
        st.chrome_ui.blur_all_inputs();
        st.overlay_ui.view = build_brand_menu_view(&st, false, 0.0, 0.0, 0.0, None);
        st.overlay_ui.hover = None;
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::KillTimer(Some(st.hwnd), 103);
            let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(st.hwnd), None, false);
        }
        (st.overlay_hwnd, rect)
    };
    show_command_palette(ov_hwnd, rect);
}


pub(super) fn top_blocked_domains(tab: &Tab, limit: usize) -> Vec<(String, u32)> {
    let mut list: Vec<(String, u32)> = tab
        .blocked_domains
        .iter()
        .filter(|(d, c)| !d.is_empty() && **c > 0)
        .map(|(d, c)| (d.clone(), *c))
        .collect();
    list.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    list.truncate(limit);
    list
}

pub(super) fn compute_shield_menu_height_dip(row_count: usize, domain_count: usize) -> f32 {
    let breakdown_h = if row_count == 0 {
        38.0
    } else {
        10.0 + row_count as f32 * 26.0 + 8.0
    };
    let domains_h = if domain_count == 0 {
        11.0
    } else {
        6.0 + 20.0 + domain_count as f32 * 24.0 + 11.0
    };
    // header(54) + breakdown + domains + 2 buttons(70) + footer(8 + 28 + 12)
    54.0 + breakdown_h + domains_h + 70.0 + 48.0
}

pub(super) fn build_shield_menu_view(st: &AppState) -> (crate::overlay_ui::OverlayViewData, usize, usize) {
    let tab_opt = st
        .tabs
        .iter()
        .find(|t| t.id == st.active_tab_id)
        .or_else(|| st.tabs.first());
    let (host, total_blocked, rows, top_domains, site_enabled, tab_paused) = if let Some(tab) = tab_opt {
        let host = if tab.url.starts_with("http://") || tab.url.starts_with("https://") {
            extract_host(&tab.url)
        } else {
            String::new()
        };
        let site_enabled = host.is_empty() || st.adblock.is_host_enabled(&host);
        let tab_paused = st.adblock.is_tab_paused(tab.id);
        let rows = tab.blocked_breakdown.non_zero_rows();
        let top_domains = top_blocked_domains(tab, 4);
        (host, tab.blocked_count, rows, top_domains, site_enabled, tab_paused)
    } else {
        (String::new(), 0, Vec::new(), Vec::new(), true, false)
    };
    let row_count = rows.len();
    let domain_count = top_domains.len();
    (
        crate::overlay_ui::OverlayViewData::ShieldMenu {
            host,
            total_blocked,
            rows,
            top_domains,
            site_enabled,
            tab_paused,
        },
        row_count,
        domain_count,
    )
}

pub(super) fn show_shield_menu(state_rc: &Rc<RefCell<AppState>>, anchor_right_dip: f32) {
    if state_rc.borrow().overlay_mode == OverlayMode::ShieldMenu {
        hide_overlay_if_open(state_rc);
        return;
    }
    hide_extension_popup(state_rc);
    let (ov_hwnd, rect) = {
        let mut st = state_rc.borrow_mut();
        st.overlay_mode = OverlayMode::ShieldMenu;
        st.overlay_opened_at = Instant::now();
        st.overlay_items.clear();
        st.overlay_selected = 0;

        let (view, row_count, domain_count) = build_shield_menu_view(&st);
        let mut rc = RECT::default();
        unsafe {
            let _ = GetClientRect(st.hwnd, &mut rc);
        }
        let client_w = (rc.right - rc.left).max(400);
        let client_h = (rc.bottom - rc.top).max(300);
        let scale = (st.dpi.max(96) as f32) / 96.0;
        let client_h_dip = (client_h as f32) / scale;
        let w_dip = 296.0_f32;
        let h_dip = compute_shield_menu_height_dip(row_count, domain_count)
            .min((client_h_dip - 84.0).max(200.0));
        let w_px = (w_dip * scale).round() as i32;
        let h_px = (h_dip * scale).round() as i32;
        let x_local = ((anchor_right_dip * scale).round() as i32 - w_px)
            .clamp(6, (client_w - w_px - 6).max(6));
        let y_local = (68.0 * scale).round() as i32;
        let mut pt = POINT {
            x: x_local,
            y: y_local.clamp(6, (client_h - h_px - 6).max(6)),
        };
        unsafe {
            let _ = ClientToScreen(st.hwnd, &mut pt);
        }
        let rect = RECT {
            left: pt.x,
            top: pt.y,
            right: pt.x + w_px,
            bottom: pt.y + h_px,
        };
        st.chrome_ui.blur_all_inputs();
        st.overlay_ui.view = view;
        st.overlay_ui.hover = None;
        (st.overlay_hwnd, rect)
    };
    show_command_palette(ov_hwnd, rect);
}

pub(super) fn refresh_shield_menu_if_open(state_rc: &Rc<RefCell<AppState>>) {
    let update = {
        let Ok(mut st) = state_rc.try_borrow_mut() else {
            return;
        };
        if st.overlay_mode != OverlayMode::ShieldMenu {
            return;
        }
        let (view, row_count, domain_count) = build_shield_menu_view(&st);
        let scale = (st.dpi.max(96) as f32) / 96.0;
        let w_px = (296.0_f32 * scale).round() as i32;
        let h_px = (compute_shield_menu_height_dip(row_count, domain_count) * scale).round() as i32;
        st.overlay_ui.view = view;
        (st.overlay_hwnd, w_px, h_px)
    };
    let (ov_hwnd, w_px, h_px) = update;
    unsafe {
        let mut wr = RECT::default();
        if windows::Win32::UI::WindowsAndMessaging::GetWindowRect(ov_hwnd, &mut wr).is_ok()
            && (wr.bottom - wr.top) != h_px
        {
            let _ = windows::Win32::UI::WindowsAndMessaging::SetWindowPos(
                ov_hwnd,
                None,
                0,
                0,
                w_px,
                h_px,
                windows::Win32::UI::WindowsAndMessaging::SWP_NOMOVE
                    | windows::Win32::UI::WindowsAndMessaging::SWP_NOZORDER
                    | windows::Win32::UI::WindowsAndMessaging::SWP_NOACTIVATE,
            );
        }
        let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(ov_hwnd), None, false);
    }
}

/// True when `mode` closed a moment ago because its own toolbar button was clicked. Clicking
/// the button takes the focus from the panel, which closes it before the click is handled.
pub(super) fn just_closed(state_rc: &Rc<RefCell<AppState>>, mode: OverlayMode) -> bool {
    state_rc
        .borrow_mut()
        .panel_just_closed
        .take()
        .is_some_and(|(m, at)| m == mode && at.elapsed() < std::time::Duration::from_millis(250))
}

const DOWNLOADS_MENU_FIRST_LOOK: std::time::Duration = std::time::Duration::from_secs(5);
const DOWNLOADS_MENU_AFTER_POINTER: std::time::Duration = std::time::Duration::from_secs(2);
const DOWNLOAD_STALLED: std::time::Duration = std::time::Duration::from_secs(3);
const DOWNLOAD_DONE_SHOWN: std::time::Duration = std::time::Duration::from_secs(4);

fn show_downloads_menu(state_rc: &Rc<RefCell<AppState>>, by_itself: bool) {
    let (ov_hwnd, rect) = {
        let mut st = state_rc.borrow_mut();
        let rows = crate::download_menu::rows(&list_downloads(&st), unix_timestamp_now());
        let mut rc = RECT::default();
        let mut pt = POINT::default();
        unsafe {
            let _ = GetClientRect(st.hwnd, &mut rc);
            let _ = ClientToScreen(st.hwnd, &mut pt);
        }
        let scale = (st.dpi.max(96) as f32) / 96.0;
        let w_px = (crate::download_menu::WIDTH * scale).round() as i32;
        let h_px = (crate::download_menu::height(&rows) * scale).round() as i32;
        let left = pt.x + (rc.right - w_px - (8.0 * scale).round() as i32).max(6);
        let top = pt.y + (68.0 * scale).round() as i32;
        st.overlay_mode = OverlayMode::DownloadsMenu;
        st.overlay_opened_at = Instant::now();
        st.overlay_items.clear();
        st.overlay_selected = 0;
        st.overlay_ui.view = crate::overlay_ui::OverlayViewData::DownloadsMenu { rows, scroll_y: 0.0 };
        st.overlay_ui.hover = None;
        st.downloads_menu_close_at = by_itself.then(|| Instant::now() + DOWNLOADS_MENU_FIRST_LOOK);
        if !by_itself {
            st.chrome_ui.blur_all_inputs();
            // The user is looking at the list, so the button need not point to a failure any more.
            if st.download_outcome.is_some_and(|(ok, _)| !ok) {
                st.download_outcome = None;
            }
        }
        let rect = RECT { left, top, right: left + w_px, bottom: top + h_px };
        (st.overlay_hwnd, rect)
    };
    if by_itself {
        // Leaves the focus where it is, in the page or in the address bar.
        crate::overlay::show_omnibox_dropdown(ov_hwnd, rect);
    } else {
        show_command_palette(ov_hwnd, rect);
    }
    push_chrome_state(state_rc);
}

pub(super) fn toggle_downloads_menu(state_rc: &Rc<RefCell<AppState>>) {
    if state_rc.borrow().overlay_mode == OverlayMode::DownloadsMenu {
        hide_overlay_if_open(state_rc);
        push_chrome_state(state_rc);
        return;
    }
    hide_extension_popup(state_rc);
    show_downloads_menu(state_rc, false);
}

/// Shows the list for a few seconds when a download starts, unless something else is open or the
/// window is not the one in use.
pub(super) fn open_downloads_menu_briefly(state_rc: &Rc<RefCell<AppState>>) {
    let show = {
        let mut st = state_rc.borrow_mut();
        if st.overlay_mode == OverlayMode::DownloadsMenu {
            if st.downloads_menu_close_at.is_some() {
                st.downloads_menu_close_at = Some(Instant::now() + DOWNLOADS_MENU_FIRST_LOOK);
            }
            return;
        }
        let on_downloads_page = st
            .tabs
            .iter()
            .any(|t| t.id == st.active_tab_id && t.url == DOWNLOADS_URL);
        st.overlay_mode == OverlayMode::Hidden
            && !st.ext_popup_visible
            && !on_downloads_page
            && effective_chrome_height_dip(&st) > 0.0
            && unsafe { GetForegroundWindow() } == st.hwnd
    };
    if show {
        show_downloads_menu(state_rc, true);
    }
}

pub(super) fn refresh_downloads_menu_if_open(state_rc: &Rc<RefCell<AppState>>) {
    let (ov_hwnd, w_px, h_px) = {
        let Ok(mut st) = state_rc.try_borrow_mut() else {
            return;
        };
        if st.overlay_mode != OverlayMode::DownloadsMenu {
            return;
        }
        let rows = crate::download_menu::rows(&list_downloads(&st), unix_timestamp_now());
        let scale = (st.dpi.max(96) as f32) / 96.0;
        let h = crate::download_menu::height(&rows);
        let old_scroll = match &st.overlay_ui.view {
            crate::overlay_ui::OverlayViewData::DownloadsMenu { scroll_y, .. } => *scroll_y,
            _ => 0.0,
        };
        let scroll_y = old_scroll.min(crate::download_menu::max_scroll(&rows, h));
        st.overlay_ui.view = crate::overlay_ui::OverlayViewData::DownloadsMenu { rows, scroll_y };
        let w_px = (crate::download_menu::WIDTH * scale).round() as i32;
        (st.overlay_hwnd, w_px, (h * scale).round() as i32)
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindowRect, SetWindowPos, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER,
    };
    unsafe {
        let mut wr = RECT::default();
        if GetWindowRect(ov_hwnd, &mut wr).is_ok() && wr.bottom - wr.top != h_px {
            let flags = SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE;
            let _ = SetWindowPos(ov_hwnd, None, 0, 0, w_px, h_px, flags);
        }
        let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(ov_hwnd), None, false);
    }
}

/// Runs a few times a second. Returns true when the toolbar needs repainting.
pub fn tick_downloads(st: &mut AppState) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, GetWindowRect};
    if let Some(close_at) = st.downloads_menu_close_at {
        let (mut pt, mut wr) = (POINT::default(), RECT::default());
        let known = unsafe {
            GetCursorPos(&mut pt).is_ok() && GetWindowRect(st.overlay_hwnd, &mut wr).is_ok()
        };
        let pointed_at = known
            && (wr.left..wr.right).contains(&pt.x)
            && (wr.top..wr.bottom).contains(&pt.y);
        if pointed_at {
            st.downloads_menu_close_at =
                Some(close_at.max(Instant::now() + DOWNLOADS_MENU_AFTER_POINTER));
        } else if Instant::now() >= close_at {
            st.downloads_menu_close_at = None;
            enqueue_event(AppEvent::HideOverlay);
        }
    }
    // WebView2 has all of the file but doesn't call it finished: it wants to know whether to keep
    // it, and deletes it at the end of the session without an answer. It does that for programs
    // from a site that is new to it, which the user needs no question about. But when SmartScreen
    // is on after all (by policy) and couldn't confirm the file, the user decides.
    for dl in &st.downloads {
        if !matches!(dl.status.as_str(), "Downloading" | "Paused") {
            continue;
        }
        let Some(op) = st.download_ops.get(&dl.id) else {
            continue;
        };
        let (received, total) = crate::webview::download_op_bytes(op);
        let all_received = received > 0 && (total <= 0 || received == total);
        let path = std::path::Path::new(&dl.path);
        if !all_received || !crate::downloads::has_arrived(path, received as u64) {
            continue;
        }
        if !crate::downloads::checked_by_smartscreen(path) {
            enqueue_event(AppEvent::DownloadKeep(dl.id));
        } else {
            enqueue_event(AppEvent::DownloadUpdated {
                id: dl.id,
                received_bytes: received as u64,
                total_bytes: received as u64,
                status: crate::download_menu::UNCONFIRMED.to_string(),
                error: "",
                resumable: true,
            });
        }
    }
    // No news for a while means that nothing is arriving, so the last speed no longer holds.
    let mut stalled = false;
    for dl in &mut st.downloads {
        if dl.speed_bps > 0 && dl.last_speed_at.is_some_and(|at| at.elapsed() >= DOWNLOAD_STALLED) {
            dl.speed_bps = 0;
            stalled = true;
        }
    }
    if stalled {
        enqueue_event(AppEvent::DownloadsReady);
    }
    let done = st
        .download_outcome
        .is_some_and(|(ok, at)| ok && at.elapsed() >= DOWNLOAD_DONE_SHOWN);
    if done {
        st.download_outcome = None;
    }
    done
}

pub(super) fn run_download_action(
    state_rc: &Rc<RefCell<AppState>>,
    action: crate::download_menu::DownloadAction,
) {
    use crate::download_menu::{DownloadAction, DownloadRef};
    // The click gave the list the focus, so from now on it closes when it loses that.
    state_rc.borrow_mut().downloads_menu_close_at = None;
    match action {
        DownloadAction::OpenFolder => {
            handle_event(state_rc, AppEvent::SidebarRevealDownload(String::new()));
        }
        DownloadAction::ShowAll => {
            hide_overlay_if_open(state_rc);
            handle_event(state_rc, AppEvent::OpenDownloads);
        }
        DownloadAction::Clear => {
            handle_event(state_rc, AppEvent::DownloadsClearCompleted);
        }
        DownloadAction::Open { path, .. } => {
            hide_overlay_if_open(state_rc);
            handle_event(state_rc, AppEvent::DownloadOpenFile(path));
        }
        DownloadAction::Keep(id) => {
            handle_event(state_rc, AppEvent::DownloadKeep(id));
        }
        DownloadAction::StopSharing(id) => {
            handle_event(state_rc, AppEvent::ShareStop(id));
        }
        DownloadAction::Reveal(path) => {
            handle_event(state_rc, AppEvent::SidebarRevealDownload(path));
        }
        DownloadAction::Pause(DownloadRef::Live(id)) => {
            handle_event(state_rc, AppEvent::DownloadPause(id));
        }
        DownloadAction::Pause(DownloadRef::Torrent(id)) => {
            handle_event(state_rc, AppEvent::TorrentPause(id));
        }
        DownloadAction::Resume(DownloadRef::Live(id)) => {
            handle_event(state_rc, AppEvent::DownloadResume(id));
        }
        DownloadAction::Resume(DownloadRef::Torrent(id)) => {
            handle_event(state_rc, AppEvent::TorrentResume(id));
        }
        DownloadAction::Remove(DownloadRef::Live(id)) => {
            handle_event(state_rc, AppEvent::DownloadCancel(id));
        }
        DownloadAction::Remove(DownloadRef::Torrent(id)) => {
            handle_event(state_rc, AppEvent::TorrentRemove { id, delete_files: false });
        }
        DownloadAction::Remove(DownloadRef::History(id)) => {
            handle_event(state_rc, AppEvent::DownloadsRemoveHistory(id));
        }
        DownloadAction::Retry { target, url } => {
            let resumable = match target {
                DownloadRef::Live(id) if state_rc.borrow().download_ops.contains_key(&id) => Some(id),
                _ => None,
            };
            if let Some(id) = resumable {
                handle_event(state_rc, AppEvent::DownloadResume(id));
            } else if url.starts_with("http://") || url.starts_with("https://") {
                handle_event(state_rc, AppEvent::NewTab { url, activate: true });
            }
        }
        DownloadAction::Pause(DownloadRef::History(_))
        | DownloadAction::Resume(DownloadRef::History(_)) => {}
    }
}

pub(super) fn build_site_info_view(st: &AppState) -> (crate::overlay_ui::OverlayViewData, bool, bool) {
    let tab_opt = st
        .tabs
        .iter()
        .find(|t| t.id == st.active_tab_id)
        .or_else(|| st.tabs.first());
    let (host, scheme, is_https_exception, auto_dark, disable_js, mobile_ua, zoom_pct, has_custom_css) =
        if let Some(tab) = tab_opt {
            let scheme = if tab.url.starts_with("https://") {
                "https"
            } else if tab.url.starts_with("http://") {
                "http"
            } else {
                "internal"
            };
            let host = if scheme == "https" || scheme == "http" {
                extract_host(&tab.url)
            } else {
                String::new()
            };
            let is_exc = !host.is_empty()
                && st
                    .config
                    .https_exceptions
                    .iter()
                    .any(|h| h.eq_ignore_ascii_case(&host));
            let pref = if !host.is_empty() {
                st.site_prefs(&host)
            } else {
                None
            };
            let auto_dark = pref.as_ref().is_some_and(|p| p.auto_dark);
            let disable_js = pref.as_ref().is_some_and(|p| p.disable_js);
            let has_css = pref.as_ref().is_some_and(|p| !p.custom_css.trim().is_empty());
            let zoom_pct = (tab.zoom_factor * 100.0).round() as u32;
            (host, scheme.to_string(), is_exc, auto_dark, disable_js, tab.mobile_ua, zoom_pct, has_css)
        } else {
            (String::new(), "internal".to_string(), false, false, false, false, 100, false)
        };
    let has_host = !host.is_empty();
    let is_https = scheme == "https";
    (
        crate::overlay_ui::OverlayViewData::SiteInfoMenu {
            host,
            scheme,
            is_https_exception,
            https_only_enabled: st.config.https_only,
            auto_dark,
            disable_js,
            mobile_ua,
            zoom_pct,
            has_custom_css,
            page: st.site_info_page,
            permissions: st.site_info_permissions.clone(),
            cert_status: st.site_info_cert_status.clone(),
        },
        has_host,
        is_https,
    )
}

fn compute_site_info_rect(
    hwnd: HWND,
    dpi: u32,
    anchor_left_dip: f32,
    has_host: bool,
    is_https: bool,
    page: SiteInfoPage,
    cert_status: &crate::cert::SiteCertStatus,
) -> RECT {
    let mut rc = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut rc);
    }
    let client_w = (rc.right - rc.left).max(400);
    let client_h = (rc.bottom - rc.top).max(300);
    let scale = (dpi.max(96) as f32) / 96.0;
    let show_cert = page == SiteInfoPage::Certificate;
    let w_dip = if show_cert { 360.0_f32 } else { 304.0_f32 };
    let h_dip = if page == SiteInfoPage::Permissions {
        94.0 + 34.0 * crate::permissions::PANEL_KINDS as f32
    } else if show_cert {
        match cert_status {
            crate::cert::SiteCertStatus::Loaded(_) => 420.0,
            _ => 176.0,
        }
    } else if !has_host {
        102.0
    } else if is_https {
        344.0
    } else {
        292.0
    };
    let w_px = (w_dip * scale).round() as i32;
    let h_px = (h_dip * scale).round() as i32;
    let x_local = (anchor_left_dip * scale)
        .round()
        .clamp(6.0, (client_w - w_px - 6).max(6) as f32) as i32;
    let y_local = (68.0 * scale).round() as i32;
    let mut pt = POINT {
        x: x_local,
        y: y_local.clamp(6, (client_h - h_px - 6).max(6)),
    };
    unsafe {
        let _ = ClientToScreen(hwnd, &mut pt);
    }
    RECT {
        left: pt.x,
        top: pt.y,
        right: pt.x + w_px,
        bottom: pt.y + h_px,
    }
}

pub(super) fn show_site_info_menu(state_rc: &Rc<RefCell<AppState>>, anchor_left_dip: f32) {
    if state_rc.borrow().overlay_mode == OverlayMode::SiteInfoMenu {
        hide_overlay_if_open(state_rc);
        return;
    }
    hide_extension_popup(state_rc);
    let (ov_hwnd, rect, fetch_job) = {
        let mut st = state_rc.borrow_mut();
        st.overlay_mode = OverlayMode::SiteInfoMenu;
        st.overlay_opened_at = Instant::now();
        st.overlay_items.clear();
        st.overlay_selected = 0;
        st.site_info_anchor_left_dip = anchor_left_dip;
        st.site_info_page = SiteInfoPage::Main;
        st.site_info_permissions = None;

        let active_id = st.active_tab_id;
        let owner_hwnd = st.hwnd;
        let (new_status, fetch_job) = if let Some(tab) = st.tabs.iter().find(|t| t.id == active_id) {
            if let Some(origin) = crate::cert::extract_https_origin(&tab.url) {
                if let Some(ref ci) = tab.cert_info {
                    if ci.origin.eq_ignore_ascii_case(&origin) {
                        let status = crate::cert::SiteCertStatus::Loaded(Box::new(ci.clone()));
                        let job = if ci.tls_protocol.is_empty() {
                            tab.webview
                                .clone()
                                .map(|wv| (wv, owner_hwnd, active_id, origin))
                        } else {
                            None
                        };
                        (status, job)
                    } else {
                        (
                            crate::cert::SiteCertStatus::Loading,
                            tab.webview
                                .clone()
                                .map(|wv| (wv, owner_hwnd, active_id, origin)),
                        )
                    }
                } else {
                    (
                        crate::cert::SiteCertStatus::Loading,
                        tab.webview
                            .clone()
                            .map(|wv| (wv, owner_hwnd, active_id, origin)),
                    )
                }
            } else {
                (crate::cert::SiteCertStatus::NotApplicable, None)
            }
        } else {
            (crate::cert::SiteCertStatus::NotApplicable, None)
        };
        st.site_info_cert_status = new_status;

        let (view, has_host, is_https) = build_site_info_view(&st);
        let rect = compute_site_info_rect(
            st.hwnd,
            st.dpi,
            anchor_left_dip,
            has_host,
            is_https,
            SiteInfoPage::Main,
            &st.site_info_cert_status,
        );
        st.chrome_ui.blur_all_inputs();
        st.overlay_ui.view = view;
        st.overlay_ui.hover = None;
        (st.overlay_hwnd, rect, fetch_job)
    };
    show_command_palette(ov_hwnd, rect);
    if let Some((wv, owner_hwnd, tab_id, origin)) = fetch_job {
        crate::webview::fetch_tab_certificate(&wv, owner_hwnd, tab_id, origin);
    }
    load_site_permissions(state_rc);
}

/// Loads what the active tab's site may use, for the site info panel.
pub(super) fn load_site_permissions(state_rc: &Rc<RefCell<AppState>>) {
    let (owner, tab_id, wv) = {
        let st = state_rc.borrow();
        let tab = st.tabs.iter().find(|t| t.id == st.active_tab_id);
        let Some((id, wv)) = tab.and_then(|t| Some((t.id, t.webview.clone()?))) else {
            return;
        };
        (st.hwnd, id, wv)
    };
    crate::permissions::list(&wv, move |items| {
        enqueue_event_for(owner, AppEvent::SitePermissionsLoaded { tab_id, items });
    });
}

pub(super) fn set_site_info_page(state_rc: &Rc<RefCell<AppState>>, page: SiteInfoPage) {
    let (ov_hwnd, rect) = {
        let mut st = state_rc.borrow_mut();
        if st.overlay_mode != OverlayMode::SiteInfoMenu {
            return;
        }
        st.site_info_page = page;
        let (view, has_host, is_https) = build_site_info_view(&st);
        let rect = compute_site_info_rect(
            st.hwnd,
            st.dpi,
            st.site_info_anchor_left_dip,
            has_host,
            is_https,
            page,
            &st.site_info_cert_status,
        );
        st.overlay_ui.view = view;
        st.overlay_ui.hover = None;
        (st.overlay_hwnd, rect)
    };
    show_command_palette(ov_hwnd, rect);
}

pub(super) fn refresh_site_info_if_open(state_rc: &Rc<RefCell<AppState>>) {
    let resize_opt = {
        let Ok(mut st) = state_rc.try_borrow_mut() else {
            return;
        };
        if st.overlay_mode != OverlayMode::SiteInfoMenu {
            return;
        }
        let (view, has_host, is_https) = build_site_info_view(&st);
        let rect = compute_site_info_rect(
            st.hwnd,
            st.dpi,
            st.site_info_anchor_left_dip,
            has_host,
            is_https,
            st.site_info_page,
            &st.site_info_cert_status,
        );
        st.overlay_ui.view = view;
        Some((st.overlay_hwnd, rect))
    };
    if let Some((ov_hwnd, rect)) = resize_opt {
        show_command_palette(ov_hwnd, rect);
    }
}

pub(super) fn persist_adblock_paused_hosts_across_windows(state_rc: &Rc<RefCell<AppState>>) {
    let paused = {
        let mut st = state_rc.borrow_mut();
        let list = st.adblock.paused_hosts();
        st.config.adblock_paused_hosts = list.clone();
        st.config.save(&st.config_path);
        list
    };
    for w in all_window_states() {
        if let Ok(mut s) = w.try_borrow_mut() {
            s.config.adblock_paused_hosts = paused.clone();
        }
    }
}


pub(super) fn collect_known_url_candidates(st: &AppState, query: &str) -> Vec<String> {
    let mut cands = st.storage.autocomplete_url_candidates(query, 40);
    for tile in st.storage.list_speed_dial() {
        if !cands.contains(&tile.url) {
            cands.push(tile.url);
        }
    }
    for tab in &st.tabs {
        if !is_internal_url(&tab.url) && !cands.contains(&tab.url) {
            cands.push(tab.url.clone());
        }
    }
    cands
}

pub(super) fn build_omnibox_entries(
    st: &AppState,
    query: &str,
    allow_autocomplete: bool,
) -> (
    Vec<OverlayItemDto>,
    Vec<OverlayAction>,
    Option<(String, String)>,
) {
    let mut dtos = Vec::new();
    let mut actions = Vec::new();
    let mut inline_match: Option<(String, String)> = None;
    let trimmed = query.trim();

    if !trimmed.is_empty() {
        if let Some((engine, q, url)) = match_keyword_preview(trimmed, &st.search_keywords) {
            dtos.push(OverlayItemDto {
                kind: "Keyword",
                title: format!("{engine}: {}", if q.is_empty() { "…" } else { &q }),
                sub: url.clone(),
            });
            actions.push(OverlayAction::Navigate(url));
        } else {
            if allow_autocomplete && !query.chars().any(char::is_whitespace) {
                let cands = collect_known_url_candidates(st, query);
                inline_match = find_inline_autocomplete(query, &cands);
            }
            if let Some((ref inline_full, ref nav_url)) = inline_match {
                dtos.push(OverlayItemDto {
                    kind: "URL",
                    title: inline_full.clone(),
                    sub: nav_url.clone(),
                });
                actions.push(OverlayAction::Navigate(nav_url.clone()));
                if !is_direct_url(trimmed) {
                    let search_url = google_search_url(trimmed);
                    dtos.push(OverlayItemDto {
                        kind: "Google",
                        title: format!("Search Google for \"{trimmed}\""),
                        sub: "google.com".to_string(),
                    });
                    actions.push(OverlayAction::Navigate(search_url));
                }
            } else if is_direct_url(trimmed) {
                let url = resolve_input_with_keywords(trimmed, &st.search_keywords);
                dtos.push(OverlayItemDto {
                    kind: "URL",
                    title: trimmed.to_string(),
                    sub: url.clone(),
                });
                actions.push(OverlayAction::Navigate(url));
            } else {
                let url = google_search_url(trimmed);
                dtos.push(OverlayItemDto {
                    kind: "Google",
                    title: format!("Search Google for \"{trimmed}\""),
                    sub: "google.com".to_string(),
                });
                actions.push(OverlayAction::Navigate(url));
            }
        }
    }

    let already_has_url = |actions: &[OverlayAction], target: &str| {
        actions.iter().any(|a| match a {
            OverlayAction::Navigate(u) => u.eq_ignore_ascii_case(target),
            _ => false,
        })
    };

    let lq = trimmed.to_ascii_lowercase();
    for tab in &st.tabs {
        if actions.len() >= 8 {
            break;
        }
        if lq.is_empty()
            || tab.title.to_ascii_lowercase().contains(&lq)
            || tab.url.to_ascii_lowercase().contains(&lq)
        {
            if tab.id == st.active_tab_id && lq.is_empty() {
                continue;
            }
            dtos.push(OverlayItemDto {
                kind: "Tab",
                title: tab.title.clone(),
                sub: tab.url.clone(),
            });
            actions.push(OverlayAction::SwitchTab(tab.id));
        }
    }

    for bm in st.storage.search_bookmarks(trimmed, 4) {
        if actions.len() >= 8 {
            break;
        }
        if already_has_url(&actions, &bm.url) {
            continue;
        }
        dtos.push(OverlayItemDto {
            kind: "Bookmark",
            title: bm.title,
            sub: bm.url.clone(),
        });
        actions.push(OverlayAction::Navigate(bm.url));
    }

    for hist in st.storage.search_history(trimmed, 5) {
        if actions.len() >= 8 {
            break;
        }
        if already_has_url(&actions, &hist.url) {
            continue;
        }
        dtos.push(OverlayItemDto {
            kind: "History",
            title: hist.title,
            sub: hist.url.clone(),
        });
        actions.push(OverlayAction::Navigate(hist.url));
    }

    if !lq.is_empty() {
        for tile in st.storage.list_speed_dial() {
            if actions.len() >= 8 {
                break;
            }
            if (tile.title.to_ascii_lowercase().contains(&lq)
                || tile.url.to_ascii_lowercase().contains(&lq))
                && !already_has_url(&actions, &tile.url)
            {
                dtos.push(OverlayItemDto {
                    kind: "Bookmark",
                    title: tile.title,
                    sub: tile.url.clone(),
                });
                actions.push(OverlayAction::Navigate(tile.url));
            }
        }
    }

    (dtos, actions, inline_match)
}

/// Palette entries for the Settings page: title, words to match, and where to go in
/// `settings.html` ("category" or "category/setting").
type SettingsLink = (&'static str, &'static str, &'static str);

const SETTINGS_CATEGORIES: &[SettingsLink] = &[
    ("General", "Default browser, animations, updates", "general"),
    ("Tabs and workspaces", "Tab sleep and unloading, separate logins", "tabs"),
    ("Search", "Search keywords for the address bar", "search"),
    ("Sites", "Permissions, zoom, dark mode, JavaScript and custom CSS per site", "sites"),
    ("Downloads", "Save location, torrent sharing and speed limits", "downloads"),
    ("Privacy and security", "HTTPS, secure DNS, tracking in links", "privacy"),
    ("Ad blocking", "Filter lists, cookie banners, exceptions, hidden elements", "adblock"),
    ("Passwords", "Windows Hello, automatic lock, CSV import", "passwords"),
    ("Gestures and macros", "Mouse gestures, macros, recorded flows", "gestures"),
    ("AI apps", "Connect Claude Code, Cursor and VS Code", "agents"),
    ("Import, backup and sync", "Bookmarks, passwords, your setup, other PCs", "import"),
];

const SETTINGS_ITEMS: &[SettingsLink] = &[
    ("Default browser", "Open links from other apps in Edgey", "general/default-browser"),
    ("Animations", "Full, reduced or off (motion)", "general/animations"),
    ("Updates", "Version and release notes", "general/updates"),
    ("Put unused tabs to sleep", "Suspend idle tabs (hibernation)", "tabs/sleep"),
    ("Unload unused tabs", "Discard idle tabs to free memory (hibernation)", "tabs/unload"),
    ("Separate logins for workspaces", "Isolated cookies and storage", "tabs/separate-logins"),
    ("Search keywords", "Address bar shortcuts for searching a site", "search/keywords"),
    ("Saved site settings", "Zoom, dark mode, JavaScript off", "sites/saved"),
    ("Custom CSS", "Change how a site looks", "sites/css"),
    ("Site permissions", "Sites allowed or blocked: camera, microphone, location", "sites/permissions"),
    ("What sites may ask for", "Block camera, microphone, location or notification questions", "sites/ask"),
    ("Translate into", "Language for page and text translation", "sites/translate"),
    ("Format JSON, CSV and Markdown", "Viewer for raw files", "sites/format-files"),
    ("Save location for downloads", "Folder", "downloads/folder"),
    ("Ask where to save each file", "Save as window for downloads", "downloads/ask"),
    ("Torrent save location", "Folder", "downloads/torrent-folder"),
    ("When a torrent finishes", "Seeding: stop or keep sharing", "downloads/torrent-sharing"),
    ("Torrent download speed limit", "Bandwidth", "downloads/torrent-download-limit"),
    ("Torrent upload speed limit", "Bandwidth", "downloads/torrent-upload-limit"),
    ("Connections per torrent", "Peers", "downloads/torrent-connections"),
    ("Always use HTTPS", "HTTPS-only mode", "privacy/https"),
    ("Sites allowed without HTTPS", "HTTPS-only exceptions", "privacy/https-exceptions"),
    ("Secure DNS", "DNS-over-HTTPS (DoH): Cloudflare, Quad9, Mullvad", "privacy/dns"),
    ("Remove tracking from links", "Strip utm, fbclid, gclid", "privacy/tracking"),
    ("Block cookie banners", "Cookie consent popups (GDPR)", "adblock/cookie-banners"),
    ("Filter lists", "Update EasyList, EasyPrivacy, uBlock", "adblock/filters"),
    ("Sites with ad blocking paused", "Resume blocking on a site", "adblock/paused-sites"),
    ("Allowed domains", "Ad blocking exceptions", "adblock/allowed-domains"),
    ("Hidden elements", "Element zapper rules", "adblock/hidden-elements"),
    ("Ask for Windows Hello", "PIN, face or fingerprint for passwords", "passwords/windows-hello"),
    ("Lock passwords automatically", "Vault auto-lock", "passwords/auto-lock"),
    ("Import passwords", "From a Chrome, Edge or Opera CSV file", "passwords/csv"),
    ("Use mouse gestures", "Turn right-click gestures on or off", "gestures/enabled"),
    ("Edit gestures", "Right-click drag movements and actions", "gestures/mappings"),
    ("Macros", "Create, edit and run (automation)", "gestures/macros"),
    ("Recorded flows", "Record and replay actions (automation)", "gestures/flows"),
    ("Connect AI apps", "Claude Code, Cursor, VS Code (MCP agents)", "agents/connect"),
    ("What AI apps can do", "Browse and click, only look, or off", "agents/access"),
    ("Tabs AI apps can use", "Stop sharing tabs", "agents/tabs"),
    ("Let AI apps run JavaScript", "eval_js", "agents/advanced"),
    ("Let AI apps open local files", "file:// addresses", "agents/advanced"),
    ("Import bookmarks", "From Chrome, Edge or Opera", "import/bookmarks"),
    ("Export your setup", "Back up settings, gestures, macros and bookmarks", "import/export"),
    ("Restore a setup", "Load an exported backup file", "import/restore"),
    ("Sync between your PCs", "Encrypted, through a folder such as OneDrive", "import/sync"),
];

fn settings_commands(
    links: &'static [SettingsLink],
) -> impl Iterator<Item = (String, String, OverlayAction)> {
    links.iter().map(|&(title, sub, target)| {
        (
            format!("Settings: {title}"),
            sub.to_string(),
            OverlayAction::OpenSettingsSection(target),
        )
    })
}

pub(super) fn build_palette_entries_ex(
    st: &AppState,
    query: &str,
) -> (Vec<OverlayItemDto>, Vec<OverlayAction>, String) {
    let mut dtos = Vec::new();
    let mut actions = Vec::new();
    let mut first_swatch = String::new();
    let trimmed = query.trim();
    let lq = trimmed.to_ascii_lowercase();

    // Inline calculator / unit / timezone / color / currency converter row at index 0
    if let Some((calc_display, calc_copy)) = eval_calculator(trimmed) {
        dtos.push(OverlayItemDto {
            kind: "Calc",
            title: calc_display,
            sub: format!("{trimmed} · Enter to copy result"),
        });
        actions.push(OverlayAction::CopyText(calc_copy));
    } else if let Some(conv) =
        crate::converter::evaluate_conversion(trimmed, Some(&st.fx_rates))
    {
        first_swatch = conv.swatch;
        dtos.push(OverlayItemDto {
            kind: conv.kind,
            title: conv.title,
            sub: conv.sub,
        });
        actions.push(OverlayAction::CopyText(conv.copy_value));
    }

    // Collect scored entries when searching (audio, open tabs, commands)
    let mut merged: Vec<(i32, OverlayItemDto, OverlayAction)> = Vec::new();

    // Background audio controls across all workspaces
    for tab in st.tabs.iter().filter(|t| t.is_playing_audio || t.is_muted) {
        let verb = if tab.is_muted { "Unmute" } else { "Mute" };
        let label = format!("{verb} Audio: {}", tab.title);
        let ws_note = if tab.workspace_id != st.active_workspace_id {
            st.workspaces
                .iter()
                .find(|w| w.id == tab.workspace_id)
                .map(|w| format!(" · {}", w.name))
                .unwrap_or_default()
        } else {
            String::new()
        };
        if lq.is_empty() {
            dtos.push(OverlayItemDto {
                kind: "Audio",
                title: label,
                sub: format!("{}{ws_note}", tab.url),
            });
            actions.push(OverlayAction::ToggleMuteTab(tab.id));
        } else if let Some(score) = fuzzy_score(&lq, &label) {
            merged.push((
                score,
                OverlayItemDto {
                    kind: "Audio",
                    title: label,
                    sub: format!("{}{ws_note}", tab.url),
                },
                OverlayAction::ToggleMuteTab(tab.id),
            ));
        }
    }

    // Collect scored open tabs (when searching, merge with audio & commands by score)
    if lq.is_empty() {
        let mut ordered_tabs: Vec<(i32, &Tab)> = st
            .tabs
            .iter()
            .map(|tab| {
                let score = if tab.workspace_id == st.active_workspace_id {
                    10
                } else {
                    0
                };
                (score, tab)
            })
            .collect();
        ordered_tabs.sort_by(|a, b| b.0.cmp(&a.0));
        for (_, tab) in ordered_tabs {
            let ws_note = if tab.workspace_id != st.active_workspace_id {
                st.workspaces
                    .iter()
                    .find(|w| w.id == tab.workspace_id)
                    .map(|w| format!(" · {}", w.name))
                    .unwrap_or_default()
            } else {
                String::new()
            };
            dtos.push(OverlayItemDto {
                kind: "Tab",
                title: tab.title.clone(),
                sub: format!("{}{ws_note}", tab.url),
            });
            actions.push(OverlayAction::SwitchTab(tab.id));
        }
    } else {
        for tab in &st.tabs {
            let s_title = fuzzy_score(&lq, &tab.title);
            let s_url = fuzzy_score(&lq, &tab.url).map(|s| {
                if s >= 1000 {
                    s - 250
                } else {
                    (s / 2).min(250)
                }
            });
            let best = match (s_title, s_url) {
                (Some(a), Some(b)) => Some(a.max(b)),
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b),
                (None, None) => None,
            };
            if let Some(base_score) = best {
                let tie = if tab.workspace_id == st.active_workspace_id {
                    55
                } else {
                    40
                };
                let ws_note = if tab.workspace_id != st.active_workspace_id {
                    st.workspaces
                        .iter()
                        .find(|w| w.id == tab.workspace_id)
                        .map(|w| format!(" · {}", w.name))
                        .unwrap_or_default()
                } else {
                    String::new()
                };
                merged.push((
                    base_score + tie,
                    OverlayItemDto {
                        kind: "Tab",
                        title: tab.title.clone(),
                        sub: format!("{}{ws_note}", tab.url),
                    },
                    OverlayAction::SwitchTab(tab.id),
                ));
            }
        }
    }

    let closed_count = st.storage.closed_tab_count();
    let active_tab = st.tabs.iter().find(|t| t.id == st.active_tab_id);
    let bookmark_label = active_tab
        .filter(|t| st.storage.is_bookmarked(&t.url))
        .map(|_| "Remove Bookmark for Current Page")
        .unwrap_or("Bookmark Current Page (Ctrl+D)");
    let pin_label = active_tab
        .filter(|t| t.pinned)
        .map(|_| "Unpin Current Tab")
        .unwrap_or("Pin Current Tab");
    let reopen_sub = format!("Restore from persistent stack ({closed_count} saved) · Ctrl+Shift+T");
    let https_label = if st.config.https_only {
        "Disable HTTPS-Only Mode"
    } else {
        "Enable HTTPS-Only Mode"
    };
    let doh_sub = format!(
        "Current: {} (restart Edgey after changing)",
        st.config.doh_preset.display_name()
    );

    let mut cmds: Vec<(String, String, OverlayAction)> = vec![
        ("Settings".to_string(), "Open or search all settings (Ctrl+,)".to_string(), OverlayAction::OpenSettings),
        ("New Tab".to_string(), "Open Speed Dial (Ctrl+T / Gesture: D)".to_string(), OverlayAction::NewTab),
        ("New Window".to_string(), "Open a new browser window (Ctrl+N)".to_string(), OverlayAction::NewWindow),
        ("New Private Window".to_string(), "Ephemeral InPrivate browsing (Ctrl+Shift+N)".to_string(), OverlayAction::NewPrivateWindow),
        ("Close All Windows".to_string(), "Save all open windows & exit Edgey (Ctrl+Shift+X)".to_string(), OverlayAction::CloseAllWindows),
        ("Close Current Tab".to_string(), "Close active tab (Ctrl+W / Gesture: DR)".to_string(), OverlayAction::CloseTab),
        ("Reopen Closed Tab".to_string(), reopen_sub, OverlayAction::ReopenClosedTab),
        (pin_label.to_string(), "Right-click any tab to toggle pin".to_string(), OverlayAction::TogglePinActive),
        ("Find in Page".to_string(), "Search text on current page (Ctrl+F)".to_string(), OverlayAction::OpenFind),
        ("Open History".to_string(), "Full browsing history page (Ctrl+H)".to_string(), OverlayAction::OpenHistory),
        ("Open Bookmarks".to_string(), "Full bookmarks manager (Ctrl+Shift+O)".to_string(), OverlayAction::OpenBookmarks),
        ("Save Page for Later".to_string(), "Keep a copy to read offline (Ctrl+Alt+L)".to_string(), OverlayAction::SaveForLater),
        ("Open Read Later".to_string(), "Articles you saved to read offline".to_string(), OverlayAction::OpenReadLater(None)),
        ("Picture-in-Picture".to_string(), "Float the video on top of other windows, or close it (Ctrl+Alt+P)".to_string(), OverlayAction::TogglePictureInPicture),
        ("Translate Page".to_string(), "Sends this address to Google Translate (Ctrl+Alt+T)".to_string(), OverlayAction::TranslatePage),
        ("Translate Selected Text".to_string(), "Sends the selected text to Google Translate".to_string(), OverlayAction::TranslateSelection),
        ("Open Passwords".to_string(), "Local password vault (Windows Hello)".to_string(), OverlayAction::OpenPasswords),
        ("Manage Extensions".to_string(), "Install & manage Chrome extensions".to_string(), OverlayAction::OpenExtensions),
        ("Toggle Reader Mode".to_string(), "Distraction-free reading view (Ctrl+Alt+R)".to_string(), OverlayAction::ToggleReaderMode),
        ("Element Zapper".to_string(), "Pick & permanently hide any page element (right-click Shield)".to_string(), OverlayAction::StartElementZapper),
        ("Per-Site Custom CSS".to_string(), "Edit user CSS stylesheet for current host".to_string(), OverlayAction::OpenSiteCssForCurrentHost),
        ("Clear Site Data for This Domain".to_string(), "Clear cookies, storage & cache for current origin".to_string(), OverlayAction::ClearSiteDataActive),
        ("Screenshot: Copy Visible Area".to_string(), "Capture viewport PNG to clipboard (Ctrl+Shift+S)".to_string(), OverlayAction::CaptureScreenshot { full_page: false, save_to_file: false }),
        ("Screenshot: Copy & Save Visible Area".to_string(), "Save PNG to Pictures\\Edgey and copy".to_string(), OverlayAction::CaptureScreenshot { full_page: false, save_to_file: true }),
        ("Screenshot: Copy & Save Full Page".to_string(), "Capture entire scrolling page to Pictures\\Edgey".to_string(), OverlayAction::CaptureScreenshot { full_page: true, save_to_file: true }),
        ("Generate Strong Password".to_string(), "20-char random password copied to clipboard".to_string(), OverlayAction::GeneratePasswordCopy(false)),
        ("Generate Memorable Passphrase".to_string(), "4-word + 2-digit passphrase copied to clipboard".to_string(), OverlayAction::GeneratePasswordCopy(true)),
        ("New Workspace…".to_string(), "Create an isolated tab workspace".to_string(), OverlayAction::PromptNewWorkspace),
        ("Rename Active Workspace…".to_string(), "Rename current workspace".to_string(), OverlayAction::PromptRenameWorkspace),
        ("Hibernate Idle Tabs".to_string(), "Soft-sleep inactive background tabs to free RAM".to_string(), OverlayAction::HibernateIdleTabs),
        (bookmark_label.to_string(), "Add or remove bookmark for this page".to_string(), OverlayAction::ToggleBookmark),
        ("Toggle Adblock for This Site".to_string(), "Pause or resume ad blocking on this site".to_string(), OverlayAction::ToggleShield),
        ("Lock Password Vault".to_string(), "Wipe unlocked master key from memory".to_string(), OverlayAction::LockVault),
        (https_label.to_string(), "Auto-upgrade HTTP navigations to HTTPS".to_string(), OverlayAction::ToggleHttpsOnly),
        ("Cycle DNS-over-HTTPS Provider".to_string(), doh_sub, OverlayAction::CycleDohPreset),
        ("Reload Page".to_string(), "Refresh active tab (Ctrl+R / Gesture: UD)".to_string(), OverlayAction::Reload),
        ("Open config.toml".to_string(), "Edit settings file directly".to_string(), OverlayAction::OpenConfigToml),
        ("Open gestures.toml".to_string(), "Edit gesture bindings file directly".to_string(), OverlayAction::OpenGesturesConfig),
        ("Toggle Auto-Dark Mode for This Site".to_string(), "Smart dark filter for light websites".to_string(), OverlayAction::ToggleSiteAutoDark),
        ("Toggle JavaScript for This Site".to_string(), "Disable or re-enable scripts on current host".to_string(), OverlayAction::ToggleSiteDisableJs),
        ("Toggle Mobile / Desktop View".to_string(), "Switch User-Agent for current tab".to_string(), OverlayAction::ToggleMobileUa),
        ("Auto-Refresh Tab…".to_string(), "Reload current tab every N seconds".to_string(), OverlayAction::PromptAutoRefresh),
        ("Stop Auto-Refresh".to_string(), "Disable auto-refresh on current tab".to_string(), OverlayAction::StopAutoRefresh),
        ("QR Code for Current Tab".to_string(), "Show scannable QR code to open on phone".to_string(), OverlayAction::ShowQrCode),
        ("Add Magnet / Torrent Link…".to_string(), "Download via built-in BitTorrent client".to_string(), OverlayAction::PromptAddTorrent),
        ("Open Downloads".to_string(), "Downloads & BitTorrent manager (Ctrl+J)".to_string(), OverlayAction::OpenDownloadsPanel),
        ("Check for Updates".to_string(), "Check GitHub Releases (robbss/edgey-browser) for updates".to_string(), OverlayAction::CheckForUpdates),
        ("Set Edgey as Default Browser".to_string(), "Register Edgey and open Windows Default Apps".to_string(), OverlayAction::RegisterDefaultBrowser),
        ("Share Current Tab with AI Agent".to_string(), "Toggle AI Agent access for the active tab".to_string(), OverlayAction::ToggleShareTabWithAgent(st.active_tab_id)),
        (
            if st.agent_paused { "Resume AI Agent".to_string() } else { "Pause AI Agent".to_string() },
            "Pause or resume incoming MCP tool calls".to_string(),
            OverlayAction::ToggleAgentPaused,
        ),
        ("Revoke All AI Agent Tabs".to_string(), "Remove AI Agent access from every tab".to_string(), OverlayAction::RevokeAllAgentTabs),
        ("Clear Browsing History".to_string(), "Delete all browsing history".to_string(), OverlayAction::ClearHistory),
    ];

    cmds.splice(1..1, settings_commands(SETTINGS_CATEGORIES));
    if !lq.is_empty() {
        cmds.extend(settings_commands(SETTINGS_ITEMS));
    }

    if let crate::updater::UpdateStatus::ReadyToRestart { version, .. } = &st.update_status {
        cmds.insert(
            0,
            (
                format!("Update & Restart to Edgey v{version}"),
                "Install downloaded update and reopen all windows".to_string(),
                OverlayAction::ApplyUpdateAndRestart,
            ),
        );
    }

    for (idx, ws) in st.workspaces.iter().enumerate() {
        let count = st.tabs.iter().filter(|t| t.workspace_id == ws.id).count();
        let shortcut = if idx < 9 {
            format!(" · Ctrl+Alt+{}", idx + 1)
        } else {
            String::new()
        };
        let iso = if ws.isolated { " · Isolated" } else { "" };
        cmds.push((
            format!("Switch to Workspace: {}", ws.name),
            format!("{count} tabs{shortcut}{iso}"),
            OverlayAction::SwitchWorkspace(ws.id),
        ));
    }

    if let Some(cur_ws) = st.workspaces.iter().find(|w| w.id == st.active_workspace_id) {
        let title = if cur_ws.isolated {
            format!("Disable Isolated Profile for \"{}\"", cur_ws.name)
        } else {
            format!("Isolate Cookies & Logins for \"{}\"", cur_ws.name)
        };
        cmds.push((
            title,
            "Per-workspace WebView2 cookie container".to_string(),
            OverlayAction::ToggleWorkspaceIsolation(cur_ws.id),
        ));
    }

    // #11 Zero-DevTools Viewport & Network HUD
    cmds.push((
        "Clipboard Viewer: Inspect Clipboard Data (Ctrl+Alt+V)".to_string(),
        "Open copied JSON, CSV, Markdown, JWT, or Base64 in an instant viewer tab".to_string(),
        OverlayAction::OpenClipboardViewer,
    ));
    let active_tab_for_cmp = st.active_tab_id;
    cmds.push((
        "Session Compare: Compare Page as Guest (Split View)".to_string(),
        "Open this URL side-by-side in an isolated InPrivate session with synced scrolling".to_string(),
        OverlayAction::CompareSessionAsGuest(active_tab_for_cmp),
    ));
    for ws in &st.workspaces {
        if ws.isolated && ws.id != st.active_workspace_id {
            cmds.push((
                format!("Session Compare: Compare with Workspace \"{}\"", ws.name),
                "Open this URL side-by-side under that isolated workspace profile".to_string(),
                OverlayAction::CompareSessionWithWorkspace {
                    tab_id: active_tab_for_cmp,
                    workspace_id: ws.id,
                },
            ));
        }
    }
    cmds.push((
        "Split View: Open / Toggle Side-by-Side (Ctrl+Alt+S)".to_string(),
        "Tile two tabs side by side with a draggable divider".to_string(),
        OverlayAction::ToggleSplitView,
    ));
    if let Some(sv) = st.split_view {
        cmds.push((
            if sv.sync_scroll {
                "Split View: Disable Synchronized Scrolling".to_string()
            } else {
                "Split View: Enable Synchronized Scrolling".to_string()
            },
            "Mirror scroll position between left and right Split View panes".to_string(),
            OverlayAction::ToggleSplitScrollSync,
        ));
        cmds.push((
            "Split View: Swap Left / Right Panes".to_string(),
            "Swap the two tabs in Split View".to_string(),
            OverlayAction::SwapSplitPanes,
        ));
        cmds.push((
            "Split View: Reset Divider (50/50)".to_string(),
            "Center the Split View divider".to_string(),
            OverlayAction::ResetSplitRatio,
        ));
        cmds.push((
            "Split View: Exit".to_string(),
            "Return to single-tab view".to_string(),
            OverlayAction::ExitSplitView,
        ));
    }
    cmds.push((
        "Toggle Device Emulation (Ctrl+Shift+M)".to_string(),
        "Show or hide Chrome-style device emulation toolbar".to_string(),
        OverlayAction::ToggleDeviceEmulation,
    ));
    for vp in crate::devtools::ViewportPreset::ALL {
        cmds.push((
            format!("Viewport: {}", vp.display_label()),
            "Emulate device viewport on active tab".to_string(),
            OverlayAction::SetTabViewport(Some(*vp)),
        ));
    }
    cmds.push((
        "Viewport: Reset (Responsive)".to_string(),
        "Clear viewport emulation on active tab".to_string(),
        OverlayAction::SetTabViewport(None),
    ));
    for np in crate::devtools::NetworkPreset::ALL {
        cmds.push((
            format!("Network: {}", np.display_label()),
            "Throttle network conditions on active tab".to_string(),
            OverlayAction::SetTabNetwork(Some(*np)),
        ));
    }
    cmds.push((
        "Network: Online (No Throttling)".to_string(),
        "Disable network throttling on active tab".to_string(),
        OverlayAction::SetTabNetwork(None),
    ));
    let cache_label = st
        .tabs
        .iter()
        .find(|t| t.id == st.active_tab_id)
        .map(|t| {
            if t.dev_state.disable_cache {
                "Dev: Re-Enable Cache for Tab"
            } else {
                "Dev: Disable Cache for Tab"
            }
        })
        .unwrap_or("Dev: Toggle Disable Cache for Tab");
    cmds.push((
        cache_label.to_string(),
        "Bypass HTTP cache on active tab via CDP".to_string(),
        OverlayAction::ToggleTabDisableCache,
    ));
    cmds.push((
        "Viewport: Rotate Portrait / Landscape".to_string(),
        "Rotate emulated phone or tablet viewport".to_string(),
        OverlayAction::ToggleTabViewportRotate,
    ));
    cmds.push((
        "Viewport: Cycle Zoom Scale (Fit / 100% / 75% / 50%)".to_string(),
        "Adjust Device Studio viewport scale".to_string(),
        OverlayAction::CycleTabViewportScale,
    ));
    cmds.push((
        "Viewport: Toggle Device Frame Bezel".to_string(),
        "Show or hide hardware bezel frame".to_string(),
        OverlayAction::ToggleTabViewportFrame,
    ));
    cmds.push((
        "Dev: Reset All Overrides on Tab".to_string(),
        "Reset viewport, network throttling, and cache".to_string(),
        OverlayAction::ResetTabDevOverrides,
    ));

    // #10 Teach-by-Example Macro Recorder
    if let Some(ref rec) = st.recording {
        cmds.push((
            format!("Stop Recording & Save Flow ({} steps)", rec.steps.len()),
            "Stop capturing actions and save or copy for Claude".to_string(),
            OverlayAction::StopRecordingAndPrompt,
        ));
    } else {
        cmds.push((
            "Record Actions on This Tab".to_string(),
            "Capture clicks, fills, and selects to replay or share with Claude".to_string(),
            OverlayAction::StartRecording,
        ));
    }
    for flow in st.storage.list_recorded_flows().into_iter().take(12) {
        cmds.push((
            format!("Replay Flow: {}", flow.name),
            format!("{} steps · run locally on active tab", flow.step_count),
            OverlayAction::ReplayRecordedFlow(flow.id),
        ));
        cmds.push((
            format!("Copy Flow for Claude: {}", flow.name),
            format!("{} steps · ready-made edgey_batch prompt", flow.step_count),
            OverlayAction::CopyRecordedFlowForClaude(flow.id),
        ));
    }

    // #6 One-Click Browser Macros
    for m in &st.macros.macros {
        cmds.push((
            format!("Macro: {}", m.name),
            m.summary(),
            OverlayAction::RunMacro(m.id.clone()),
        ));
    }
    cmds.push((
        "Open macros.toml".to_string(),
        "Edit one-click browser macros directly".to_string(),
        OverlayAction::OpenMacrosToml,
    ));

    let dup_ids = find_duplicate_tab_ids(&st.tabs, st.active_workspace_id, st.active_tab_id);
    if dup_ids.is_empty() {
        cmds.push((
            "Close Duplicate Tabs".to_string(),
            "No duplicate tabs in active workspace".to_string(),
            OverlayAction::CloseDuplicateTabs,
        ));
    } else {
        let mut hosts: Vec<String> = Vec::new();
        for &did in &dup_ids {
            if let Some(t) = st.tabs.iter().find(|t| t.id == did) {
                let h = crate::omnibox::extract_host(&t.url);
                let label = if h.is_empty() { t.url.clone() } else { h };
                if !hosts.contains(&label) {
                    hosts.push(label);
                }
                if hosts.len() >= 3 {
                    break;
                }
            }
        }
        let n = dup_ids.len();
        let suffix = if n == 1 { "" } else { "s" };
        cmds.push((
            format!("Close Duplicate Tabs ({n} duplicate{suffix})"),
            format!("Dedupe active workspace · {}", hosts.join(", ")),
            OverlayAction::CloseDuplicateTabs,
        ));
    }

    if let Some(ref blocked_url) = st
        .tabs
        .iter()
        .find(|t| t.id == st.active_tab_id)
        .and_then(|t| t.last_blocked_popup.clone())
    {
        cmds.insert(
            0,
            (
                "Allow Last Blocked Popup".to_string(),
                blocked_url.clone(),
                OverlayAction::AllowLastBlockedPopup,
            ),
        );
    }

    if lq.is_empty() {
        for (title, sub, act) in cmds {
            dtos.push(OverlayItemDto {
                kind: "Cmd",
                title,
                sub,
            });
            actions.push(act);
        }
    } else {
        for (title, sub, act) in cmds {
            let s_title = fuzzy_score(&lq, &title);
            let s_sub = substring_score(&lq, &sub).map(|s| s / 2);
            let best = match (s_title, s_sub) {
                (Some(a), Some(b)) => Some(a.max(b)),
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b),
                (None, None) => None,
            };
            if let Some(score) = best {
                merged.push((
                    score,
                    OverlayItemDto {
                        kind: "Cmd",
                        title,
                        sub,
                    },
                    act,
                ));
            }
        }
        merged.sort_by(|a, b| b.0.cmp(&a.0));
        for (_, dto, act) in merged {
            dtos.push(dto);
            actions.push(act);
        }
    }

    for bm in st.storage.search_bookmarks(trimmed, 4) {
        dtos.push(OverlayItemDto {
            kind: "Bookmark",
            title: bm.title,
            sub: bm.url.clone(),
        });
        actions.push(OverlayAction::Navigate(bm.url));
    }

    if !trimmed.is_empty() {
        for article in st.storage.list_articles(trimmed, 4) {
            dtos.push(OverlayItemDto {
                kind: "Saved",
                title: article.title,
                sub: article.url.clone(),
            });
            actions.push(OverlayAction::OpenReadLater(Some(article.url)));
        }

        let mut seen_hist = std::collections::HashSet::new();
        for hist in st.storage.search_history(trimmed, 4) {
            seen_hist.insert(hist.url.clone());
            dtos.push(OverlayItemDto {
                kind: "History",
                title: hist.title,
                sub: hist.url.clone(),
            });
            actions.push(OverlayAction::Navigate(hist.url));
        }

        if trimmed.len() >= 3 {
            for hit in st.storage.search_page_text(trimmed, 4) {
                if seen_hist.insert(hit.url.clone()) {
                    let host = extract_host(&hit.url);
                    dtos.push(OverlayItemDto {
                        kind: "Page Text",
                        title: hit.title,
                        sub: format!("{host} · {}", hit.snippet),
                    });
                    actions.push(OverlayAction::Navigate(hit.url));
                }
            }
        }

        if is_direct_url(trimmed) {
            let url = resolve_input_with_keywords(trimmed, &st.search_keywords);
            dtos.push(OverlayItemDto {
                kind: "URL",
                title: trimmed.to_string(),
                sub: url.clone(),
            });
            actions.push(OverlayAction::Navigate(url));
        }

        let url = google_search_url(trimmed);
        dtos.push(OverlayItemDto {
            kind: "Google",
            title: format!("Search Google for \"{trimmed}\""),
            sub: "Default search engine · google.com".to_string(),
        });
        actions.push(OverlayAction::Navigate(url));
    }

    (dtos, actions, first_swatch)
}

pub(super) fn show_find_overlay(state_rc: &Rc<RefCell<AppState>>) {
    let (ov_hwnd, rect) = {
        let mut st = state_rc.borrow_mut();
        let was_find = st.overlay_mode == OverlayMode::Find;
        st.overlay_mode = OverlayMode::Find;
        st.overlay_opened_at = Instant::now();
        let mut rc = RECT::default();
        unsafe {
            let _ = GetClientRect(st.hwnd, &mut rc);
        }
        let client_w = (rc.right - rc.left).max(400);
        let scale = (st.dpi.max(96) as f32) / 96.0;
        let w_px = (316.0 * scale).round() as i32;
        let h_px = (42.0 * scale).round() as i32;
        let mut pt = POINT {
            x: (client_w - w_px - (14.0 * scale).round() as i32).max(8),
            y: ((CHROME_HEIGHT_DIP + 6.0) * scale).round() as i32,
        };
        unsafe {
            let _ = ClientToScreen(st.hwnd, &mut pt);
        }
        let rect = RECT {
            left: pt.x,
            top: pt.y,
            right: pt.x + w_px,
            bottom: pt.y + h_px,
        };
        if !was_find || !matches!(st.overlay_ui.view, crate::overlay_ui::OverlayViewData::Find { .. }) {
            let mut input = crate::d2d::NativeTextInput::new("Find in page…");
            input.focused = true;
            input.caret_visible = true;
            st.overlay_ui.view = crate::overlay_ui::OverlayViewData::Find { input };
        }
        st.overlay_ui.hover = None;
        (st.overlay_hwnd, rect)
    };
    show_command_palette(ov_hwnd, rect);
}

pub(super) fn show_save_login_overlay(state_rc: &Rc<RefCell<AppState>>, origin: &str, username: &str) {
    let (ov_hwnd, rect) = {
        let mut st = state_rc.borrow_mut();
        st.overlay_mode = OverlayMode::SaveLogin;
        st.overlay_opened_at = Instant::now();
        let mut rc = RECT::default();
        unsafe {
            let _ = GetClientRect(st.hwnd, &mut rc);
        }
        let client_w = (rc.right - rc.left).max(400);
        let scale = (st.dpi.max(96) as f32) / 96.0;
        let w_px = (340.0 * scale).round() as i32;
        let h_px = (126.0 * scale).round() as i32;
        let mut pt = POINT {
            x: (client_w - w_px - (12.0 * scale).round() as i32).max(8),
            y: ((CHROME_HEIGHT_DIP + 6.0) * scale).round() as i32,
        };
        unsafe {
            let _ = ClientToScreen(st.hwnd, &mut pt);
        }
        let rect = RECT {
            left: pt.x,
            top: pt.y,
            right: pt.x + w_px,
            bottom: pt.y + h_px,
        };
        let host = origin
            .trim_start_matches("https://")
            .trim_start_matches("http://");
        let title = format!("Save login for {host}?");
        let sub = if username.is_empty() {
            "Save to your password vault.".to_string()
        } else {
            format!("Username: {username}")
        };
        st.overlay_ui.view = crate::overlay_ui::OverlayViewData::SaveLogin { title, sub };
        st.overlay_ui.hover = None;
        (st.overlay_hwnd, rect)
    };
    show_omnibox_dropdown(ov_hwnd, rect);
}

pub(super) fn show_or_update_omnibox_overlay(
    state_rc: &Rc<RefCell<AppState>>,
    query: String,
    left_dip: f32,
    width_dip: f32,
    allow_autocomplete: bool,
) {
    let (ov_hwnd, main_hwnd, rect, repaint_main) = {
        let mut st = state_rc.borrow_mut();
        st.omnibox_rect_dip = Some((left_dip, width_dip, CHROME_HEIGHT_DIP));
        if query.trim().is_empty() {
            st.overlay_mode = OverlayMode::Hidden;
            st.active_menu_kind = ActiveMenuKind::None;
            st.overlay_items.clear();
            st.overlay_ui.view = crate::overlay_ui::OverlayViewData::None;
            st.overlay_ui.hover = None;
            st.overlay_ui.hit_boxes.clear();
            return hide_overlay(st.overlay_hwnd);
        }
        let (dtos, actions, inline_match) =
            build_omnibox_entries(&st, &query, allow_autocomplete);
        if dtos.is_empty() {
            st.overlay_mode = OverlayMode::Hidden;
            st.active_menu_kind = ActiveMenuKind::None;
            st.overlay_items.clear();
            st.overlay_ui.view = crate::overlay_ui::OverlayViewData::None;
            st.overlay_ui.hover = None;
            st.overlay_ui.hit_boxes.clear();
            return hide_overlay(st.overlay_hwnd);
        }
        let animate_open = st.overlay_mode != OverlayMode::Omnibox;
        st.overlay_mode = OverlayMode::Omnibox;
        if animate_open {
            st.overlay_opened_at = Instant::now();
        }
        st.overlay_query = query.clone();
        st.overlay_allow_autocomplete = allow_autocomplete;
        st.overlay_selected = 0;
        st.overlay_items = actions;
        let mut repaint_main = false;
        if let Some((inline_full, _)) = inline_match {
            if st
                .chrome_ui
                .omnibox
                .apply_inline_autocomplete(&query, &inline_full)
            {
                repaint_main = true;
            }
        }
        let scale = (st.dpi.max(96) as f32) / 96.0;
        let h_px = ((dtos.len() as f32 * 44.0 + 10.0) * scale).round() as i32;
        let mut pt = POINT {
            x: (left_dip * scale).round() as i32,
            y: ((CHROME_HEIGHT_DIP + 2.0) * scale).round() as i32,
        };
        unsafe {
            let _ = ClientToScreen(st.hwnd, &mut pt);
        }
        let w_px = (width_dip.max(320.0) * scale).round() as i32;
        let rect = RECT {
            left: pt.x,
            top: pt.y,
            right: pt.x + w_px,
            bottom: pt.y + h_px,
        };
        st.overlay_ui.view = crate::overlay_ui::OverlayViewData::List {
            kind: crate::overlay_ui::OverlayListKind::Omnibox,
            items: dtos,
            selected: 0,
            scroll_y: 0.0,
            first_swatch: String::new(),
            input: None,
            tab_previews: Vec::new(),
            palette_filter: crate::overlay_ui::PaletteFilter::All,
            palette_counts: [0; 5],
        };
        st.overlay_ui.hover = None;
        (st.overlay_hwnd, st.hwnd, rect, repaint_main)
    };

    if repaint_main {
        unsafe {
            let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(main_hwnd), None, false);
        }
    }
    show_omnibox_dropdown(ov_hwnd, rect);
}

pub(super) fn build_palette_tab_preview(st: &AppState, tab: &Tab) -> crate::overlay_ui::PaletteTabPreview {
    let ws_name = st
        .workspaces
        .iter()
        .find(|w| w.id == tab.workspace_id)
        .map(|w| w.name.clone())
        .unwrap_or_default();
    crate::overlay_ui::PaletteTabPreview {
        title: tab.title.clone(),
        host: extract_host(&tab.url),
        workspace_name: ws_name,
        preview_data_url: tab.preview_data_url.clone().unwrap_or_default(),
        favicon_uri: tab.favicon_uri.clone(),
        is_active: tab.id == st.active_tab_id,
        is_audio: tab.is_playing_audio,
        is_muted: tab.is_muted,
        is_pinned: tab.pinned,
        is_sleeping: tab.sleep_state != TabSleepState::Active,
    }
}

pub(super) fn compute_palette_counts(st: &AppState) -> [usize; 5] {
    let all = st.tabs.len();
    let audio = st
        .tabs
        .iter()
        .filter(|t| t.is_playing_audio || t.is_muted)
        .count();
    let pinned = st.tabs.iter().filter(|t| t.pinned).count();
    let sleeping = st
        .tabs
        .iter()
        .filter(|t| t.sleep_state != TabSleepState::Active)
        .count();
    [all, all, audio, pinned, sleeping]
}

pub(super) fn show_or_update_palette(state_rc: &Rc<RefCell<AppState>>, query: String, focus_input: bool) {
    let (ov_hwnd, rect) = {
        let mut st = state_rc.borrow_mut();
        let active_filter = st.palette_filter;
        let palette_counts = compute_palette_counts(&st);
        let (dtos, actions, first_swatch) = if active_filter == crate::overlay_ui::PaletteFilter::All {
            build_palette_entries_ex(&st, &query)
        } else {
            let lq = query.trim().to_ascii_lowercase();
            let mut scored: Vec<(i32, OverlayItemDto, OverlayAction)> = Vec::new();
            for tab in &st.tabs {
                let matches_filter = match active_filter {
                    crate::overlay_ui::PaletteFilter::All | crate::overlay_ui::PaletteFilter::Tabs => true,
                    crate::overlay_ui::PaletteFilter::Audio => tab.is_playing_audio || tab.is_muted,
                    crate::overlay_ui::PaletteFilter::Pinned => tab.pinned,
                    crate::overlay_ui::PaletteFilter::Sleeping => tab.sleep_state != TabSleepState::Active,
                };
                if !matches_filter {
                    continue;
                }
                let score = if lq.is_empty() {
                    if tab.workspace_id == st.active_workspace_id { 10 } else { 0 }
                } else {
                    let s_t = fuzzy_score(&lq, &tab.title);
                    let s_u = fuzzy_score(&lq, &tab.url).map(|s| if s >= 1000 { s - 250 } else { (s / 2).min(250) });
                    match (s_t, s_u) {
                        (Some(a), Some(b)) => a.max(b),
                        (Some(a), None) => a,
                        (None, Some(b)) => b,
                        (None, None) => continue,
                    }
                };
                let ws_note = if tab.workspace_id != st.active_workspace_id {
                    st.workspaces
                        .iter()
                        .find(|w| w.id == tab.workspace_id)
                        .map(|w| format!(" · {}", w.name))
                        .unwrap_or_default()
                } else {
                    String::new()
                };
                scored.push((
                    score,
                    OverlayItemDto {
                        kind: "Tab",
                        title: tab.title.clone(),
                        sub: format!("{}{ws_note}", tab.url),
                    },
                    OverlayAction::SwitchTab(tab.id),
                ));
            }
            scored.sort_by(|a, b| b.0.cmp(&a.0));
            let mut d = Vec::with_capacity(scored.len());
            let mut a = Vec::with_capacity(scored.len());
            for (_, dto, act) in scored {
                d.push(dto);
                a.push(act);
            }
            (d, a, String::new())
        };
        let tab_previews: Vec<Option<crate::overlay_ui::PaletteTabPreview>> = actions
            .iter()
            .map(|act| match act {
                OverlayAction::SwitchTab(id) | OverlayAction::ToggleMuteTab(id) => st
                    .tabs
                    .iter()
                    .find(|t| t.id == *id)
                    .map(|t| build_palette_tab_preview(&st, t)),
                _ => None,
            })
            .collect();
        let animate_open = st.overlay_mode != OverlayMode::Palette;
        st.overlay_mode = OverlayMode::Palette;
        if animate_open {
            st.overlay_opened_at = Instant::now();
        }
        st.overlay_query = query.clone();
        st.overlay_selected = 0;
        st.overlay_items = actions;

        let mut rc = RECT::default();
        unsafe {
            let _ = GetClientRect(st.hwnd, &mut rc);
        }
        let client_w = (rc.right - rc.left).max(400);
        let client_h = (rc.bottom - rc.top).max(320);
        let scale = (st.dpi.max(96) as f32) / 96.0;
        let w_px = ((680.0 * scale).round() as i32).min(client_w - 48).max(320);
        let h_px = ((420.0 * scale).round() as i32).min(client_h - 108).max(220);
        let x_local = (client_w - w_px) / 2;
        let y_local = (88.0 * scale).round() as i32;
        let mut pt = POINT {
            x: x_local,
            y: y_local,
        };
        unsafe {
            let _ = ClientToScreen(st.hwnd, &mut pt);
        }
        let rect = RECT {
            left: pt.x,
            top: pt.y,
            right: pt.x + w_px,
            bottom: pt.y + h_px,
        };
        let existing_input = if !focus_input {
            if let crate::overlay_ui::OverlayViewData::List {
                kind: crate::overlay_ui::OverlayListKind::Palette,
                input: Some(inp),
                ..
            } = &mut st.overlay_ui.view
            {
                Some(inp.clone())
            } else {
                None
            }
        } else {
            None
        };
        let input = existing_input.unwrap_or_else(|| {
            let mut inp = crate::d2d::NativeTextInput::new(
                "Search tabs, history, workspaces, commands…",
            );
            inp.set_text(&query);
            inp.focused = true;
            inp.caret_visible = true;
            inp
        });
        st.chrome_ui.blur_all_inputs();
        st.overlay_ui.view = crate::overlay_ui::OverlayViewData::List {
            kind: crate::overlay_ui::OverlayListKind::Palette,
            items: dtos,
            selected: 0,
            scroll_y: 0.0,
            first_swatch,
            input: Some(input),
            tab_previews,
            palette_filter: active_filter,
            palette_counts,
        };
        st.overlay_ui.hover = None;
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::KillTimer(Some(st.hwnd), 103);
            let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(st.hwnd), None, false);
        }
        (st.overlay_hwnd, rect)
    };

    show_command_palette(ov_hwnd, rect);
}

pub(super) fn execute_overlay_action(
    state_rc: &Rc<RefCell<AppState>>,
    action: OverlayAction,
    new_tab: bool,
    background: bool,
) {
    match action {
        OverlayAction::Navigate(url) => {
            if new_tab {
                handle_event(
                    state_rc,
                    AppEvent::NewTab {
                        url,
                        activate: !background,
                    },
                );
            } else {
                handle_event(state_rc, AppEvent::NavigateInput(url));
            }
        }
        OverlayAction::SwitchTab(id) => handle_event(state_rc, AppEvent::SwitchTab(id)),
        OverlayAction::NewTab => handle_event(
            state_rc,
            AppEvent::NewTab {
                url: NEWTAB_URL.to_string(),
                activate: true,
            },
        ),
        OverlayAction::NewWindow => handle_event(state_rc, AppEvent::NewWindow),
        OverlayAction::NewPrivateWindow => handle_event(state_rc, AppEvent::NewPrivateWindow),
        OverlayAction::CloseAllWindows => handle_event(state_rc, AppEvent::CloseAllWindows),
        OverlayAction::CloseTab => handle_event(state_rc, AppEvent::CloseTab(None)),
        OverlayAction::ReopenClosedTab => handle_event(state_rc, AppEvent::ReopenClosedTab),
        OverlayAction::ToggleBookmark => handle_event(state_rc, AppEvent::ToggleBookmark),
        OverlayAction::ToggleShield => handle_event(state_rc, AppEvent::ToggleShield),
        OverlayAction::OpenHistory => handle_event(state_rc, AppEvent::OpenHistory),
        OverlayAction::OpenBookmarks => handle_event(state_rc, AppEvent::OpenBookmarks),
        OverlayAction::OpenReadLater(url) => handle_event(state_rc, AppEvent::OpenReadLater(url)),
        OverlayAction::SaveForLater => handle_event(state_rc, AppEvent::SaveForLater),
        OverlayAction::TogglePictureInPicture => {
            handle_event(state_rc, AppEvent::TogglePictureInPicture)
        }
        OverlayAction::TranslatePage => handle_event(state_rc, AppEvent::TranslatePage),
        OverlayAction::TranslateSelection => {
            handle_event(state_rc, AppEvent::TranslateText(None))
        }
        OverlayAction::OpenPasswords => handle_event(state_rc, AppEvent::OpenPasswords),
        OverlayAction::OpenExtensions => handle_event(state_rc, AppEvent::OpenExtensions),
        OverlayAction::TogglePinActive => {
            let id = state_rc.borrow().active_tab_id;
            handle_event(state_rc, AppEvent::TogglePin(id));
        }
        OverlayAction::OpenSettings => handle_event(state_rc, AppEvent::OpenSettings),
        OverlayAction::OpenSettingsSection(sec) => {
            handle_event(state_rc, AppEvent::OpenSettingsSection(sec.to_string()));
        }
        OverlayAction::CloseDuplicateTabs => {
            handle_event(state_rc, AppEvent::CloseDuplicateTabs);
        }
        OverlayAction::OpenFind => handle_event(state_rc, AppEvent::OpenFind),
        OverlayAction::HibernateIdleTabs => handle_event(state_rc, AppEvent::HibernateIdleTabs),
        OverlayAction::LockVault => handle_event(state_rc, AppEvent::VaultLock),
        OverlayAction::ToggleHttpsOnly => {
            let enabled = {
                let mut st = state_rc.borrow_mut();
                st.config.https_only = !st.config.https_only;
                st.config.save(&st.config_path);
                st.config.https_only
            };
            sync_settings_across_windows(state_rc);
            push_toast(
                state_rc,
                if enabled {
                    "HTTPS-Only enabled"
                } else {
                    "HTTPS-Only disabled"
                },
            );
            broadcast_settings_state(state_rc);
        }
        OverlayAction::CycleDohPreset => {
            let name = {
                let mut st = state_rc.borrow_mut();
                st.config.doh_preset = st.config.doh_preset.next();
                st.config.save(&st.config_path);
                st.config.doh_preset.display_name()
            };
            sync_settings_across_windows(state_rc);
            push_toast(state_rc, &format!("DoH: {name} (restart to apply)"));
            broadcast_settings_state(state_rc);
        }
        OverlayAction::Reload => handle_event(state_rc, AppEvent::Reload),
        OverlayAction::ClearHistory => {
            state_rc.borrow().storage.clear_history();
            push_history_state(state_rc);
            broadcast_speed_dial(state_rc);
            push_toast(state_rc, "History cleared");
        }
        OverlayAction::OpenGesturesConfig => {
            let path = default_gestures_path();
            let _ = Command::new("notepad.exe").arg(path).spawn();
        }
        OverlayAction::OpenConfigToml => {
            let path = state_rc.borrow().config_path.clone();
            let _ = Command::new("notepad.exe").arg(path).spawn();
        }
        OverlayAction::FillVaultCredential(id) => {
            if state_rc.borrow().vault.is_unlocked() {
                handle_event(state_rc, AppEvent::VaultFillId(id));
            } else {
                handle_event(
                    state_rc,
                    AppEvent::VaultUnlockRequest(PendingVaultAction::FillCredential(id)),
                );
            }
        }
        OverlayAction::MoveTabToWorkspace(tab_id, ws_id) => {
            handle_event(
                state_rc,
                AppEvent::MoveTabToWorkspace {
                    tab_id,
                    workspace_id: ws_id,
                },
            );
        }
        OverlayAction::MoveTabToNewWindow(tab_id) => {
            handle_event(state_rc, AppEvent::MoveTabToNewWindow(tab_id));
        }
        OverlayAction::DuplicateTab(id) => handle_event(state_rc, AppEvent::DuplicateTab(id)),
        OverlayAction::ToggleMuteTab(id) => handle_event(state_rc, AppEvent::ToggleMute(id)),
        OverlayAction::HibernateTab(id) => handle_event(state_rc, AppEvent::HibernateTab(id)),
        OverlayAction::CopyText(text) => handle_event(state_rc, AppEvent::CopyText(text)),
        OverlayAction::CloseOtherTabs(id) => handle_event(state_rc, AppEvent::CloseOtherTabs(id)),
        OverlayAction::CloseTabsToRight(id) => {
            handle_event(state_rc, AppEvent::CloseTabsToRight(id))
        }
        OverlayAction::CloseSpecificTab(id) => {
            handle_event(state_rc, AppEvent::CloseTab(Some(id)))
        }
        OverlayAction::PinSpecificTab(id) => handle_event(state_rc, AppEvent::TogglePin(id)),
        OverlayAction::SwitchWorkspace(id) => handle_event(state_rc, AppEvent::SwitchWorkspace(id)),
        OverlayAction::PromptNewWorkspace => {
            show_prompt_overlay(state_rc, "New Workspace", "new_workspace", "");
        }
        OverlayAction::PromptRenameWorkspace => {
            let cur_name = {
                let st = state_rc.borrow();
                st.workspaces
                    .iter()
                    .find(|w| w.id == st.active_workspace_id)
                    .map(|w| w.name.clone())
                    .unwrap_or_default()
            };
            show_prompt_overlay(state_rc, "Rename Workspace", "rename_workspace", &cur_name);
        }
        OverlayAction::GenerateAndFillPassword => {
            let pw = generate_password(20, false);
            copy_secret_to_clipboard(&pw);
            if let Some(wv) = active_webview(state_rc) {
                execute_autofill(&wv, &crate::webview::live_source(&wv), "", &pw);
            }
            push_toast(state_rc, "Generated & copied password");
        }
        OverlayAction::GeneratePasswordCopy(passphrase) => {
            handle_event(state_rc, AppEvent::VaultGeneratePassword { passphrase });
        }
        OverlayAction::StartElementZapper => {
            handle_event(state_rc, AppEvent::StartElementZapper);
        }
        OverlayAction::OpenSiteCssForCurrentHost => {
            handle_event(state_rc, AppEvent::OpenSiteCssForCurrentHost);
        }
        OverlayAction::ClearSiteDataActive => {
            handle_event(state_rc, AppEvent::ClearSiteDataActive);
        }
        OverlayAction::ToggleReaderMode => {
            handle_event(state_rc, AppEvent::ToggleReaderMode);
        }
        OverlayAction::CaptureScreenshot {
            full_page,
            save_to_file,
        } => {
            handle_event(
                state_rc,
                AppEvent::CaptureScreenshot {
                    full_page,
                    save_to_file,
                },
            );
        }
        OverlayAction::ApplyUpdateAndRestart => {
            handle_event(state_rc, AppEvent::ApplyUpdateAndRestart);
        }
        OverlayAction::PromptNewTabGroup(tab_id) => {
            show_prompt_overlay(state_rc, "New Tab Group", &format!("new_tab_group:{tab_id}"), "");
        }
        OverlayAction::CheckForUpdates => {
            handle_event(state_rc, AppEvent::CheckForUpdates { manual: true });
        }
        OverlayAction::RegisterDefaultBrowser => {
            handle_event(state_rc, AppEvent::RegisterDefaultBrowser);
        }
        OverlayAction::ToggleShareTabWithAgent(tid) => {
            handle_event(state_rc, AppEvent::ToggleShareTabWithAgent(tid));
        }
        OverlayAction::ToggleAgentViewOnly(tid) => {
            handle_event(state_rc, AppEvent::ToggleAgentViewOnly(tid));
        }
        OverlayAction::ShowAgentHandover(tid) => {
            handle_event(state_rc, AppEvent::SwitchTab(tid));
        }
        OverlayAction::ToggleAgentPaused => {
            handle_event(state_rc, AppEvent::ToggleAgentPaused);
        }
        OverlayAction::RevokeAllAgentTabs => {
            handle_event(state_rc, AppEvent::RevokeAllAgentTabs);
        }
        OverlayAction::OpenAgentSettings => {
            handle_event(state_rc, AppEvent::OpenSettingsSection("agents".to_string()));
        }
        OverlayAction::PromptRenameTabGroup(gid) => {
            let cur = state_rc
                .borrow()
                .tab_groups
                .iter()
                .find(|g| g.id == gid)
                .map(|g| g.name.clone())
                .unwrap_or_default();
            show_prompt_overlay(state_rc, "Rename Tab Group", &format!("rename_tab_group:{gid}"), &cur);
        }
        OverlayAction::CycleTabGroupColor(gid) => {
            handle_event(state_rc, AppEvent::CycleTabGroupColor(gid));
        }
        OverlayAction::ToggleTabGroupCollapse(gid) => {
            handle_event(state_rc, AppEvent::ToggleTabGroupCollapse(gid));
        }
        OverlayAction::SetTabGroup(tid, gid) => {
            handle_event(state_rc, AppEvent::SetTabGroup { tab_id: tid, group_id: gid });
        }
        OverlayAction::CloseTabGroup(gid) => {
            handle_event(state_rc, AppEvent::CloseTabGroup(gid));
        }
        OverlayAction::ToggleSiteAutoDark => {
            handle_event(state_rc, AppEvent::ToggleSiteAutoDark);
        }
        OverlayAction::ToggleSiteDisableJs => {
            handle_event(state_rc, AppEvent::ToggleSiteDisableJs);
        }
        OverlayAction::ToggleMobileUa => {
            handle_event(state_rc, AppEvent::ToggleMobileUa);
        }
        OverlayAction::PromptAutoRefresh => {
            show_prompt_overlay(state_rc, "Auto-Refresh Interval (seconds, min 5)", "auto_refresh_secs", "30");
        }
        OverlayAction::StopAutoRefresh => {
            handle_event(state_rc, AppEvent::SetAutoRefresh(None));
        }
        OverlayAction::ShowQrCode => {
            handle_event(state_rc, AppEvent::ShowQrCode);
        }
        OverlayAction::PromptAddTorrent => {
            show_prompt_overlay(state_rc, "Add Magnet or .torrent Path/URL", "add_torrent", "");
        }
        OverlayAction::OpenDownloadsPanel => {
            handle_event(state_rc, AppEvent::OpenDownloads);
        }
        OverlayAction::ToggleWorkspaceIsolation(ws_id) => {
            handle_event(state_rc, AppEvent::ToggleWorkspaceIsolation(ws_id));
        }
        OverlayAction::ToggleDeviceEmulation => {
            handle_event(state_rc, AppEvent::ToggleDeviceEmulation);
        }
        OverlayAction::SetTabViewport(vp) => {
            handle_event(state_rc, AppEvent::SetTabViewport(vp));
        }
        OverlayAction::SetTabViewportScale(mode) => {
            handle_event(state_rc, AppEvent::SetTabViewportScale(mode));
        }
        OverlayAction::SetTabDpr(dpr) => {
            handle_event(state_rc, AppEvent::SetTabDpr(dpr));
        }
        OverlayAction::SetTabNetwork(np) => {
            handle_event(state_rc, AppEvent::SetTabNetwork(np));
        }
        OverlayAction::ToggleTabViewportRotate => {
            handle_event(state_rc, AppEvent::ToggleTabViewportRotate);
        }
        OverlayAction::CycleTabViewportScale => {
            handle_event(state_rc, AppEvent::CycleTabViewportScale);
        }
        OverlayAction::ToggleTabViewportFrame => {
            handle_event(state_rc, AppEvent::ToggleTabViewportFrame);
        }
        OverlayAction::ToggleTabTouchEmulation => {
            handle_event(state_rc, AppEvent::ToggleTabTouchEmulation);
        }
        OverlayAction::CycleTabColorScheme => {
            handle_event(state_rc, AppEvent::CycleTabColorScheme);
        }
        OverlayAction::CycleTabCpuThrottle => {
            handle_event(state_rc, AppEvent::CycleTabCpuThrottle);
        }
        OverlayAction::ToggleTabDisableCache => {
            handle_event(state_rc, AppEvent::ToggleTabDisableCache);
        }
        OverlayAction::ResetTabDevOverrides => {
            handle_event(state_rc, AppEvent::ResetTabDevOverrides);
        }
        OverlayAction::ToggleSplitView => {
            handle_event(state_rc, AppEvent::ToggleSplitView);
        }
        OverlayAction::SplitWithTab(tid) => {
            handle_event(state_rc, AppEvent::SplitWithTab(tid));
        }
        OverlayAction::SwapSplitPanes => {
            handle_event(state_rc, AppEvent::SwapSplitPanes);
        }
        OverlayAction::ResetSplitRatio => {
            handle_event(state_rc, AppEvent::ResetSplitRatio);
        }
        OverlayAction::ExitSplitView => {
            handle_event(state_rc, AppEvent::ExitSplitView);
        }
        OverlayAction::CompareSessionAsGuest(tid) => {
            handle_event(state_rc, AppEvent::CompareSessionAsGuest(tid));
        }
        OverlayAction::CompareSessionWithWorkspace {
            tab_id,
            workspace_id,
        } => {
            handle_event(
                state_rc,
                AppEvent::CompareSessionWithWorkspace {
                    tab_id,
                    workspace_id,
                },
            );
        }
        OverlayAction::ToggleSplitScrollSync => {
            handle_event(state_rc, AppEvent::ToggleSplitScrollSync);
        }
        OverlayAction::OpenClipboardViewer => {
            handle_event(state_rc, AppEvent::OpenClipboardViewer);
        }
        OverlayAction::StartRecording => {
            handle_event(state_rc, AppEvent::StartRecording);
        }
        OverlayAction::StopRecordingAndPrompt => {
            handle_event(state_rc, AppEvent::StopRecordingAndPrompt);
        }
        OverlayAction::ReplayRecordedFlow(id) => {
            handle_event(state_rc, AppEvent::ReplayRecordedFlow(id));
        }
        OverlayAction::CopyRecordedFlowForClaude(id) => {
            handle_event(state_rc, AppEvent::CopyRecordedFlowForClaude(id));
        }
        OverlayAction::RunMacro(id) => {
            handle_event(state_rc, AppEvent::RunMacro(id));
        }
        OverlayAction::OpenMacrosToml => {
            handle_event(state_rc, AppEvent::OpenMacrosToml);
        }
        OverlayAction::AllowLastBlockedPopup => {
            handle_event(state_rc, AppEvent::AllowLastBlockedPopup);
        }
    }
}


pub(super) fn build_dev_more_menu_items(
    dev: &crate::devtools::TabDevState,
) -> (Vec<OverlayItemDto>, Vec<OverlayAction>) {
    let touch_on = dev.effective_touch();
    let dtos = vec![
        OverlayItemDto {
            kind: "Frame",
            title: format!(
                "Show device frame: {}",
                if dev.show_device_frame { "On" } else { "Off" }
            ),
            sub: String::new(),
        },
        OverlayItemDto {
            kind: "Touch",
            title: format!("Touch emulation: {}", if touch_on { "On" } else { "Off" }),
            sub: String::new(),
        },
        OverlayItemDto {
            kind: "Media",
            title: format!("Color scheme: {}", dev.color_scheme.label()),
            sub: String::new(),
        },
        OverlayItemDto {
            kind: "CPU",
            title: format!("CPU throttling: {}x", dev.cpu_throttle.max(1)),
            sub: String::new(),
        },
        OverlayItemDto {
            kind: "Cache",
            title: format!(
                "Disable HTTP cache: {}",
                if dev.disable_cache { "On" } else { "Off" }
            ),
            sub: String::new(),
        },
        OverlayItemDto {
            kind: "Shot",
            title: "Capture viewport screenshot".to_string(),
            sub: String::new(),
        },
        OverlayItemDto {
            kind: "Shot",
            title: "Capture full page screenshot".to_string(),
            sub: String::new(),
        },
        OverlayItemDto {
            kind: "Reset",
            title: "Reset all dev overrides".to_string(),
            sub: String::new(),
        },
    ];
    let actions = vec![
        OverlayAction::ToggleTabViewportFrame,
        OverlayAction::ToggleTabTouchEmulation,
        OverlayAction::CycleTabColorScheme,
        OverlayAction::CycleTabCpuThrottle,
        OverlayAction::ToggleTabDisableCache,
        OverlayAction::CaptureScreenshot {
            full_page: false,
            save_to_file: false,
        },
        OverlayAction::CaptureScreenshot {
            full_page: true,
            save_to_file: false,
        },
        OverlayAction::ResetTabDevOverrides,
    ];
    (dtos, actions)
}

pub(super) fn build_dev_hud_menu_items(
    dev: &crate::devtools::TabDevState,
) -> (Vec<OverlayItemDto>, Vec<OverlayAction>) {
    let mut dtos = Vec::new();
    let mut actions = Vec::new();

    for vp in crate::devtools::ViewportPreset::ALL {
        let active = if dev.viewport == Some(*vp) { "● " } else { "" };
        dtos.push(OverlayItemDto {
            kind: "Viewport",
            title: format!("{active}{}", vp.display_label()),
            sub: String::new(),
        });
        actions.push(OverlayAction::SetTabViewport(Some(*vp)));
    }
    dtos.push(OverlayItemDto {
        kind: "Viewport",
        title: format!(
            "{}Reset Viewport (Responsive)",
            if dev.viewport.is_none() { "● " } else { "" }
        ),
        sub: String::new(),
    });
    actions.push(OverlayAction::SetTabViewport(None));

    if let Some(vp) = dev.viewport {
        if vp.frame_kind() != crate::devtools::DeviceFrameKind::Monitor {
            dtos.push(OverlayItemDto {
                kind: "Studio",
                title: if dev.viewport_rotated {
                    "Rotate to Portrait".to_string()
                } else {
                    "Rotate to Landscape".to_string()
                },
                sub: String::new(),
            });
            actions.push(OverlayAction::ToggleTabViewportRotate);
        }
        dtos.push(OverlayItemDto {
            kind: "Studio",
            title: format!("Scale: {} (cycle)", dev.viewport_scale_mode.label()),
            sub: String::new(),
        });
        actions.push(OverlayAction::CycleTabViewportScale);
        dtos.push(OverlayItemDto {
            kind: "Studio",
            title: format!(
                "{}Device Frame Bezel",
                if dev.show_device_frame { "✓ " } else { "" }
            ),
            sub: String::new(),
        });
        actions.push(OverlayAction::ToggleTabViewportFrame);
    }

    for np in crate::devtools::NetworkPreset::ALL {
        let active = if dev.network == Some(*np) { "● " } else { "" };
        dtos.push(OverlayItemDto {
            kind: "Network",
            title: format!("{active}{}", np.display_label()),
            sub: String::new(),
        });
        actions.push(OverlayAction::SetTabNetwork(Some(*np)));
    }
    dtos.push(OverlayItemDto {
        kind: "Network",
        title: format!(
            "{}Online (No Throttling)",
            if dev.network.is_none() { "● " } else { "" }
        ),
        sub: String::new(),
    });
    actions.push(OverlayAction::SetTabNetwork(None));

    dtos.push(OverlayItemDto {
        kind: "Cache",
        title: format!(
            "{}Disable Cache",
            if dev.disable_cache { "✓ " } else { "" }
        ),
        sub: String::new(),
    });
    actions.push(OverlayAction::ToggleTabDisableCache);

    if dev.is_active() {
        dtos.push(OverlayItemDto {
            kind: "Reset",
            title: "Reset All Dev Overrides".to_string(),
            sub: String::new(),
        });
        actions.push(OverlayAction::ResetTabDevOverrides);
    }
    (dtos, actions)
}

pub(super) fn show_dev_more_menu(state_rc: &Rc<RefCell<AppState>>, x_dip: f32, y_dip: f32) {
    let (dtos, actions) = {
        let st = state_rc.borrow();
        let dev = st
            .tabs
            .iter()
            .find(|t| t.id == st.active_tab_id)
            .map(|t| t.dev_state.clone())
            .unwrap_or_default();
        build_dev_more_menu_items(&dev)
    };
    show_context_menu_overlay(state_rc, x_dip, y_dip, dtos, actions);
    state_rc.borrow_mut().active_menu_kind = ActiveMenuKind::DevMore;
}

pub(super) fn show_dev_hud_menu(state_rc: &Rc<RefCell<AppState>>, x_dip: f32, y_dip: f32) {
    let (dtos, actions) = {
        let st = state_rc.borrow();
        let dev = st
            .tabs
            .iter()
            .find(|t| t.id == st.active_tab_id)
            .map(|t| t.dev_state.clone())
            .unwrap_or_default();
        build_dev_hud_menu_items(&dev)
    };
    show_context_menu_overlay(state_rc, x_dip, y_dip, dtos, actions);
    state_rc.borrow_mut().active_menu_kind = ActiveMenuKind::DevHud;
}

pub(super) fn refresh_active_dev_menu_overlay(state_rc: &Rc<RefCell<AppState>>, selected_index: usize) {
    let ov_hwnd = {
        let mut st = state_rc.borrow_mut();
        if st.overlay_mode != OverlayMode::Menu {
            return;
        }
        let kind = st.active_menu_kind;
        if kind == ActiveMenuKind::None {
            return;
        }
        let dev = st
            .tabs
            .iter()
            .find(|t| t.id == st.active_tab_id)
            .map(|t| t.dev_state.clone())
            .unwrap_or_default();
        let (dtos, actions) = match kind {
            ActiveMenuKind::DevMore => build_dev_more_menu_items(&dev),
            ActiveMenuKind::DevHud => build_dev_hud_menu_items(&dev),
            ActiveMenuKind::None => return,
        };
        let sel = selected_index.min(dtos.len().saturating_sub(1));
        st.overlay_items = actions;
        st.overlay_selected = sel;
        let prev_scroll = match &st.overlay_ui.view {
            crate::overlay_ui::OverlayViewData::List { scroll_y, .. } => *scroll_y,
            _ => 0.0,
        };
        st.overlay_ui.view = crate::overlay_ui::OverlayViewData::List {
            kind: crate::overlay_ui::OverlayListKind::Menu,
            items: dtos,
            selected: sel,
            scroll_y: prev_scroll,
            first_swatch: String::new(),
            input: None,
            tab_previews: Vec::new(),
            palette_filter: crate::overlay_ui::PaletteFilter::All,
            palette_counts: [0; 5],
        };
        st.overlay_hwnd
    };
    unsafe {
        let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(ov_hwnd), None, false);
    }
}


pub(super) fn show_context_menu_overlay(
    state_rc: &Rc<RefCell<AppState>>,
    x_dip: f32,
    y_dip: f32,
    dtos: Vec<OverlayItemDto>,
    actions: Vec<OverlayAction>,
) {
    if dtos.is_empty() {
        return;
    }
    let (ov_hwnd, rect) = {
        let mut st = state_rc.borrow_mut();
        st.overlay_mode = OverlayMode::Menu;
        st.active_menu_kind = ActiveMenuKind::None;
        st.overlay_opened_at = Instant::now();
        st.overlay_query.clear();
        st.overlay_selected = 0;
        st.overlay_items = actions;

        let mut rc = RECT::default();
        unsafe {
            let _ = GetClientRect(st.hwnd, &mut rc);
        }
        let client_w = (rc.right - rc.left).max(400);
        let client_h = (rc.bottom - rc.top).max(300);
        let scale = (st.dpi.max(96) as f32) / 96.0;
        let w_px = (256.0 * scale).round() as i32;
        let h_px = ((dtos.len() as f32 * 34.0 + 10.0) * scale).round() as i32;
        let x_local = (x_dip * scale)
            .round()
            .clamp(6.0, (client_w - w_px - 6).max(6) as f32) as i32;
        let y_local = (y_dip * scale)
            .round()
            .clamp(6.0, (client_h - h_px - 6).max(6) as f32) as i32;
        let mut pt = POINT {
            x: x_local,
            y: y_local,
        };
        unsafe {
            let _ = ClientToScreen(st.hwnd, &mut pt);
        }
        let rect = RECT {
            left: pt.x,
            top: pt.y,
            right: pt.x + w_px,
            bottom: pt.y + h_px,
        };
        st.overlay_ui.view = crate::overlay_ui::OverlayViewData::List {
            kind: crate::overlay_ui::OverlayListKind::Menu,
            items: dtos,
            selected: 0,
            scroll_y: 0.0,
            first_swatch: String::new(),
            input: None,
            tab_previews: Vec::new(),
            palette_filter: crate::overlay_ui::PaletteFilter::All,
            palette_counts: [0; 5],
        };
        st.overlay_ui.hover = None;
        (st.overlay_hwnd, rect)
    };
    show_command_palette(ov_hwnd, rect);
}

pub(super) fn show_prompt_overlay(
    state_rc: &Rc<RefCell<AppState>>,
    title: &str,
    action: &str,
    initial: &str,
) {
    let (ov_hwnd, rect) = {
        let mut st = state_rc.borrow_mut();
        st.overlay_mode = OverlayMode::Prompt;
        st.overlay_opened_at = Instant::now();
        st.overlay_query = initial.to_string();
        st.overlay_items.clear();

        let mut rc = RECT::default();
        unsafe {
            let _ = GetClientRect(st.hwnd, &mut rc);
        }
        let client_w = (rc.right - rc.left).max(400);
        let scale = (st.dpi.max(96) as f32) / 96.0;
        let w_px = (320.0 * scale).round() as i32;
        let h_px = (118.0 * scale).round() as i32;
        let mut pt = POINT {
            x: (client_w - w_px) / 2,
            y: (96.0 * scale).round() as i32,
        };
        unsafe {
            let _ = ClientToScreen(st.hwnd, &mut pt);
        }
        let rect = RECT {
            left: pt.x,
            top: pt.y,
            right: pt.x + w_px,
            bottom: pt.y + h_px,
        };
        let mut input = crate::d2d::NativeTextInput::new("");
        input.set_text(initial);
        input.select_all();
        input.focused = true;
        input.caret_visible = true;
        st.overlay_ui.view = crate::overlay_ui::OverlayViewData::Prompt {
            title: title.to_string(),
            action: action.to_string(),
            input,
        };
        st.overlay_ui.hover = None;
        (st.overlay_hwnd, rect)
    };
    show_command_palette(ov_hwnd, rect);
}

pub(super) fn show_tab_context_menu(state_rc: &Rc<RefCell<AppState>>, tab_id: u64, x_dip: f32, y_dip: f32) {
    let (dtos, actions) = {
        let st = state_rc.borrow();
        let Some(tab) = st.tabs.iter().find(|t| t.id == tab_id) else {
            return;
        };
        let mut dtos = Vec::new();
        let mut actions = Vec::new();

        dtos.push(OverlayItemDto {
            kind: "",
            title: if tab.pinned {
                "Unpin Tab".to_string()
            } else {
                "Pin Tab".to_string()
            },
            sub: String::new(),
        });
        actions.push(OverlayAction::PinSpecificTab(tab_id));

        dtos.push(OverlayItemDto {
            kind: "",
            title: "Duplicate Tab".to_string(),
            sub: String::new(),
        });
        actions.push(OverlayAction::DuplicateTab(tab_id));

        dtos.push(OverlayItemDto {
            kind: "",
            title: if tab.is_muted {
                "Unmute Tab".to_string()
            } else {
                "Mute Tab".to_string()
            },
            sub: String::new(),
        });
        actions.push(OverlayAction::ToggleMuteTab(tab_id));

        for ws in &st.workspaces {
            if ws.id != tab.workspace_id {
                dtos.push(OverlayItemDto {
                    kind: "Move",
                    title: format!("Move to {}", ws.name),
                    sub: String::new(),
                });
                actions.push(OverlayAction::MoveTabToWorkspace(tab_id, ws.id));
            }
        }

        dtos.push(OverlayItemDto {
            kind: "Window",
            title: "Move Tab to New Window".to_string(),
            sub: String::new(),
        });
        actions.push(OverlayAction::MoveTabToNewWindow(tab_id));

        dtos.push(OverlayItemDto {
            kind: "Group",
            title: "Add to New Group…".to_string(),
            sub: String::new(),
        });
        actions.push(OverlayAction::PromptNewTabGroup(tab_id));

        for g in &st.tab_groups {
            if g.id != tab.group_id {
                dtos.push(OverlayItemDto {
                    kind: "Group",
                    title: format!("Add to Group: {}", g.name),
                    sub: String::new(),
                });
                actions.push(OverlayAction::SetTabGroup(tab_id, g.id));
            }
        }
        if tab.group_id != 0 {
            dtos.push(OverlayItemDto {
                kind: "",
                title: "Remove from Group".to_string(),
                sub: String::new(),
            });
            actions.push(OverlayAction::SetTabGroup(tab_id, 0));
        }

        if tab.id != st.active_tab_id {
            dtos.push(OverlayItemDto {
                kind: "Split",
                title: "Split View with This Tab".to_string(),
                sub: String::new(),
            });
            actions.push(OverlayAction::SplitWithTab(tab_id));
            dtos.push(OverlayItemDto {
                kind: "",
                title: "Hibernate Tab".to_string(),
                sub: String::new(),
            });
            actions.push(OverlayAction::HibernateTab(tab_id));
        } else if st.split_view.is_none() {
            dtos.push(OverlayItemDto {
                kind: "Split",
                title: "Open in Split View".to_string(),
                sub: String::new(),
            });
            actions.push(OverlayAction::ToggleSplitView);
        }
        dtos.push(OverlayItemDto {
            kind: "Split",
            title: "Compare as Guest (Split View)".to_string(),
            sub: String::new(),
        });
        actions.push(OverlayAction::CompareSessionAsGuest(tab_id));
        if let Some(sv) = st.split_view {
            if sv.left_tab_id == tab_id || sv.right_tab_id == tab_id {
                dtos.push(OverlayItemDto {
                    kind: "Split",
                    title: if sv.sync_scroll {
                        "Disable Scroll Sync".to_string()
                    } else {
                        "Enable Scroll Sync".to_string()
                    },
                    sub: String::new(),
                });
                actions.push(OverlayAction::ToggleSplitScrollSync);
            }
        }
        if st
            .split_view
            .is_some_and(|sv| sv.left_tab_id == tab_id || sv.right_tab_id == tab_id)
        {
            dtos.push(OverlayItemDto {
                kind: "Split",
                title: "Swap Split Panes".to_string(),
                sub: String::new(),
            });
            actions.push(OverlayAction::SwapSplitPanes);
            dtos.push(OverlayItemDto {
                kind: "Split",
                title: "Exit Split View".to_string(),
                sub: String::new(),
            });
            actions.push(OverlayAction::ExitSplitView);
        }

        if !tab.url.starts_with("edgey://") {
            dtos.push(OverlayItemDto {
                kind: "AI",
                title: if tab.agent_accessible {
                    "Revoke AI Agent Access".to_string()
                } else {
                    "Share Tab with AI Agent".to_string()
                },
                sub: String::new(),
            });
            actions.push(OverlayAction::ToggleShareTabWithAgent(tab_id));
            dtos.push(view_only_item(tab));
            actions.push(OverlayAction::ToggleAgentViewOnly(tab_id));
        }

        let copy_url = if st.config.strip_tracking_params {
            strip_tracking_params(&tab.url).unwrap_or_else(|| tab.url.clone())
        } else {
            tab.url.clone()
        };
        dtos.push(OverlayItemDto {
            kind: "",
            title: "Copy URL".to_string(),
            sub: String::new(),
        });
        actions.push(OverlayAction::CopyText(copy_url));

        dtos.push(OverlayItemDto {
            kind: "",
            title: "Close Other Tabs".to_string(),
            sub: String::new(),
        });
        actions.push(OverlayAction::CloseOtherTabs(tab_id));

        dtos.push(OverlayItemDto {
            kind: "",
            title: "Close Tabs to Right".to_string(),
            sub: String::new(),
        });
        actions.push(OverlayAction::CloseTabsToRight(tab_id));

        if !tab.pinned {
            dtos.push(OverlayItemDto {
                kind: "Ctrl+W",
                title: "Close Tab".to_string(),
                sub: String::new(),
            });
            actions.push(OverlayAction::CloseSpecificTab(tab_id));
        }

        (dtos, actions)
    };
    show_context_menu_overlay(state_rc, x_dip, y_dip, dtos, actions);
}

pub(super) fn show_autofill_overlay(
    state_rc: &Rc<RefCell<AppState>>,
    tab_id: u64,
    left_css: f32,
    top_css: f32,
    width_css: f32,
    bottom_css: f32,
    is_password: bool,
) {
    let (ov_hwnd, rect) = {
        let mut st = state_rc.borrow_mut();
        if st.is_private || tab_id != st.active_tab_id {
            return;
        }
        if matches!(
            st.overlay_mode,
            OverlayMode::Palette | OverlayMode::Find | OverlayMode::SaveLogin | OverlayMode::Omnibox
        ) {
            return;
        }
        let Some((origin, zoom)) = st
            .tabs
            .iter()
            .find(|t| t.id == tab_id)
            .and_then(|t| normalize_origin(&t.url).map(|o| (o, t.zoom_factor as f32)))
        else {
            return;
        };

        let recs = st.storage.find_vault_credentials_for_site(&origin);
        if recs.is_empty() && !is_password {
            if st.overlay_mode == OverlayMode::Autofill {
                st.overlay_mode = OverlayMode::Hidden;
                st.overlay_items.clear();
                st.overlay_selected = 0;
                st.overlay_ui.view = crate::overlay_ui::OverlayViewData::None;
                st.overlay_ui.hover = None;
                st.overlay_ui.hit_boxes.clear();
                hide_overlay(st.overlay_hwnd);
            }
            return;
        }

        let mut dtos = Vec::new();
        let mut actions = Vec::new();
        for r in recs.into_iter().take(5) {
            let host = r
                .origin
                .trim_start_matches("https://")
                .trim_start_matches("http://");
            dtos.push(OverlayItemDto {
                kind: "Fill",
                title: if r.username.is_empty() {
                    "(saved login)".to_string()
                } else {
                    r.username
                },
                sub: format!("Autofill login · {host}"),
            });
            actions.push(OverlayAction::FillVaultCredential(r.id));
        }

        if is_password {
            dtos.push(OverlayItemDto {
                kind: "Gen",
                title: "Generate strong password".to_string(),
                sub: "20-char random · fills & copies to clipboard".to_string(),
            });
            actions.push(OverlayAction::GenerateAndFillPassword);
        }

        let animate_open = st.overlay_mode != OverlayMode::Autofill;
        st.overlay_mode = OverlayMode::Autofill;
        if animate_open {
            st.overlay_opened_at = Instant::now();
        }
        st.overlay_query.clear();
        st.overlay_selected = 0;
        st.overlay_items = actions;

        let mut rc = RECT::default();
        unsafe {
            let _ = GetClientRect(st.hwnd, &mut rc);
        }
        let client_w = (rc.right - rc.left).max(400);
        let client_h = (rc.bottom - rc.top).max(300);
        let scale = (st.dpi.max(96) as f32) / 96.0;
        let stage_origin = active_device_stage_layout(&st, client_w, client_h)
            .map(|l| (l.viewport_px.0, l.viewport_px.1))
            .unwrap_or_else(|| {
                let chrome_px = (effective_chrome_height_dip(&st) * scale).round() as i32;
                (0, chrome_px)
            });
        let w_px = ((width_css * zoom).clamp(240.0, 380.0) * scale).round() as i32;
        let h_px = ((dtos.len() as f32 * 44.0 + 10.0) * scale).round() as i32;
        let x_local = (stage_origin.0 as f32 + left_css * zoom * scale)
            .round()
            .clamp(8.0, (client_w - w_px - 8).max(8) as f32) as i32;
        let y_below = stage_origin.1 + ((bottom_css * zoom + 4.0) * scale).round() as i32;
        let y_above = stage_origin.1 + (top_css * zoom * scale).round() as i32
            - h_px
            - (4.0 * scale).round() as i32;
        let y_local = if y_below + h_px <= client_h - 8 {
            y_below
        } else {
            y_above.max(stage_origin.1 + 4)
        };

        let mut pt = POINT {
            x: x_local,
            y: y_local,
        };
        unsafe {
            let _ = ClientToScreen(st.hwnd, &mut pt);
        }
        let rect = RECT {
            left: pt.x,
            top: pt.y,
            right: pt.x + w_px,
            bottom: pt.y + h_px,
        };
        st.overlay_ui.view = crate::overlay_ui::OverlayViewData::List {
            kind: crate::overlay_ui::OverlayListKind::Autofill,
            items: dtos,
            selected: 0,
            scroll_y: 0.0,
            first_swatch: String::new(),
            input: None,
            tab_previews: Vec::new(),
            palette_filter: crate::overlay_ui::PaletteFilter::All,
            palette_counts: [0; 5],
        };
        st.overlay_ui.hover = None;
        (st.overlay_hwnd, rect)
    };

    show_omnibox_dropdown(ov_hwnd, rect);
}


pub(super) fn show_qr_overlay(state_rc: &Rc<RefCell<AppState>>) {
    let (ov_hwnd, rect) = {
        let mut st = state_rc.borrow_mut();
        let url = st
            .tabs
            .iter()
            .find(|t| t.id == st.active_tab_id)
            .map(|t| t.url.clone())
            .unwrap_or_default();
        if url.is_empty() || url.starts_with("edgey://") {
            drop(st);
            push_toast(state_rc, "Open a website first to generate a QR code");
            return;
        }
        let Ok(code) = qrcode::QrCode::new(url.as_bytes()) else {
            return;
        };
        let grid_size = code.width();
        let modules: Vec<bool> = code
            .to_colors()
            .into_iter()
            .map(|c| c == qrcode::Color::Dark)
            .collect();
        st.overlay_mode = OverlayMode::QrCode;
        st.overlay_opened_at = Instant::now();
        st.overlay_items.clear();
        let mut rc = RECT::default();
        unsafe {
            let _ = GetClientRect(st.hwnd, &mut rc);
        }
        let client_w = (rc.right - rc.left).max(400);
        let scale = (st.dpi.max(96) as f32) / 96.0;
        let w_px = (280.0 * scale).round() as i32;
        let h_px = (330.0 * scale).round() as i32;
        let mut pt = POINT {
            x: (client_w - w_px) / 2,
            y: (96.0 * scale).round() as i32,
        };
        unsafe {
            let _ = ClientToScreen(st.hwnd, &mut pt);
        }
        let rect = RECT {
            left: pt.x,
            top: pt.y,
            right: pt.x + w_px,
            bottom: pt.y + h_px,
        };
        st.overlay_ui.view = crate::overlay_ui::OverlayViewData::QrCode {
            title: "Scan QR Code".to_string(),
            url,
            grid_size,
            modules,
        };
        st.overlay_ui.hover = None;
        (st.overlay_hwnd, rect)
    };
    show_command_palette(ov_hwnd, rect);
}

pub(super) fn show_group_menu(state_rc: &Rc<RefCell<AppState>>, gid: i64, x_dip: f32, y_dip: f32) {
    let (dtos, actions) = {
        let st = state_rc.borrow();
        let Some(g) = st.tab_groups.iter().find(|g| g.id == gid) else {
            return;
        };
        let dtos = vec![
            OverlayItemDto {
                kind: "",
                title: if g.collapsed { "Expand Group".into() } else { "Collapse Group".into() },
                sub: String::new(),
            },
            OverlayItemDto {
                kind: "",
                title: "Rename Group…".into(),
                sub: String::new(),
            },
            OverlayItemDto {
                kind: "",
                title: format!("Cycle Color ({})", g.color),
                sub: String::new(),
            },
            OverlayItemDto {
                kind: "",
                title: "Close Group Tabs".into(),
                sub: String::new(),
            },
        ];
        let actions = vec![
            OverlayAction::ToggleTabGroupCollapse(gid),
            OverlayAction::PromptRenameTabGroup(gid),
            OverlayAction::CycleTabGroupColor(gid),
            OverlayAction::CloseTabGroup(gid),
        ];
        (dtos, actions)
    };
    show_context_menu_overlay(state_rc, x_dip, y_dip, dtos, actions);
}


pub(super) fn maybe_capture_tab_preview(state_rc: &Rc<RefCell<AppState>>, tab_id: u64, min_age_secs: u64) {
    let target = {
        let Ok(st) = state_rc.try_borrow() else {
            return;
        };
        st.tabs.iter().find(|t| t.id == tab_id).and_then(|t| {
            if t.awaiting_first_load || t.sleep_state != TabSleepState::Active {
                return None;
            }
            let stale = t
                .preview_captured_at
                .map(|at| at.elapsed().as_secs() >= min_age_secs)
                .unwrap_or(true);
            if !stale {
                return None;
            }
            t.webview.clone()
        })
    };
    if let Some(wv) = target {
        crate::webview::capture_tab_preview(&wv, tab_id);
    }
}

pub(super) fn show_tab_preview_overlay(
    state_rc: &Rc<RefCell<AppState>>,
    tab_id: u64,
    x_dip: f32,
    width_dip: f32,
) {
    let (ov_hwnd, rect) = {
        let mut st = state_rc.borrow_mut();
        if !matches!(st.overlay_mode, OverlayMode::Hidden | OverlayMode::TabPreview) {
            return;
        }
        let Some(tab) = st.tabs.iter().find(|t| t.id == tab_id) else {
            return;
        };
        let title = if tab.title.trim().is_empty() {
            default_title_for_url(&tab.url)
        } else {
            tab.title.clone()
        };
        let host = {
            let h = extract_host(&tab.url);
            if h.is_empty() {
                tab.url.clone()
            } else {
                h
            }
        };
        let image = tab.preview_data_url.clone().unwrap_or_default();
        let has_image = !image.is_empty();
        let animate_open = st.overlay_mode != OverlayMode::TabPreview;
        st.overlay_mode = OverlayMode::TabPreview;
        st.preview_tab_id = Some(tab_id);
        st.preview_anchor_dip = Some((x_dip, width_dip));
        if animate_open {
            st.overlay_opened_at = Instant::now();
        }

        let mut rc = RECT::default();
        unsafe {
            let _ = GetClientRect(st.hwnd, &mut rc);
        }
        let client_w = (rc.right - rc.left).max(400);
        let scale = (st.dpi.max(96) as f32) / 96.0;
        let card_w_px = (268.0 * scale).round() as i32;
        let card_h_dip = if has_image { 198.0 } else { 62.0 };
        let card_h_px = (card_h_dip * scale).round() as i32;
        let x_local = (x_dip * scale)
            .round()
            .clamp(6.0, (client_w - card_w_px - 6).max(6) as f32) as i32;
        let y_local = (40.0 * scale).round() as i32;
        let mut pt = POINT {
            x: x_local,
            y: y_local,
        };
        unsafe {
            let _ = ClientToScreen(st.hwnd, &mut pt);
        }
        let rect = RECT {
            left: pt.x,
            top: pt.y,
            right: pt.x + card_w_px,
            bottom: pt.y + card_h_px,
        };
        st.overlay_ui.view = crate::overlay_ui::OverlayViewData::TabPreview {
            title,
            host,
            image_data_uri: image,
        };
        st.overlay_ui.hover = None;
        (st.overlay_hwnd, rect)
    };
    show_omnibox_dropdown(ov_hwnd, rect);
}


/// The menu item that lets agents only look at the tab, or use it again.
fn view_only_item(tab: &Tab) -> OverlayItemDto {
    OverlayItemDto {
        kind: "AI",
        title: match (tab.agent_accessible, tab.agent_view_only) {
            (false, _) => "Share Tab for Looking Only",
            (true, false) => "Let AI Agent Only Look",
            (true, true) => "Let AI Agent Browse and Click",
        }
        .to_string(),
        sub: String::new(),
    }
}

pub(super) fn show_agent_pill_menu(state_rc: &Rc<RefCell<AppState>>, x_dip: f32, y_dip: f32) {
    let (dtos, actions) = {
        let st = state_rc.borrow();
        let mut dtos = Vec::new();
        let mut actions = Vec::new();

        if let Some(asked) = st.tabs.iter().find(|t| t.agent_handover.is_some() && t.id != st.active_tab_id) {
            dtos.push(OverlayItemDto {
                kind: "Tab",
                title: "Show the Tab That Needs You".to_string(),
                sub: String::new(),
            });
            actions.push(OverlayAction::ShowAgentHandover(asked.id));
        }

        dtos.push(OverlayItemDto {
            kind: if st.agent_paused { "Resume" } else { "Pause" },
            title: if st.agent_paused {
                "Resume AI Agent".to_string()
            } else {
                "Pause AI Agent".to_string()
            },
            sub: String::new(),
        });
        actions.push(OverlayAction::ToggleAgentPaused);

        if let Some(active) = st.tabs.iter().find(|t| t.id == st.active_tab_id) {
            if !active.url.starts_with("edgey://") {
                dtos.push(OverlayItemDto {
                    kind: "Tab",
                    title: if active.agent_accessible {
                        "Revoke Active Tab Access".to_string()
                    } else {
                        "Share Active Tab with AI Agent".to_string()
                    },
                    sub: String::new(),
                });
                actions.push(OverlayAction::ToggleShareTabWithAgent(active.id));
                dtos.push(view_only_item(active));
                actions.push(OverlayAction::ToggleAgentViewOnly(active.id));
            }
        }

        dtos.push(OverlayItemDto {
            kind: "",
            title: "Revoke All AI Agent Tabs".to_string(),
            sub: String::new(),
        });
        actions.push(OverlayAction::RevokeAllAgentTabs);

        dtos.push(OverlayItemDto {
            kind: "",
            title: "AI Agent Settings".to_string(),
            sub: String::new(),
        });
        actions.push(OverlayAction::OpenAgentSettings);

        (dtos, actions)
    };
    show_context_menu_overlay(state_rc, x_dip, y_dip, dtos, actions);
}


pub(super) fn action_keeps_menu_open(act: &OverlayAction, kind: ActiveMenuKind) -> bool {
    if kind == ActiveMenuKind::None {
        return false;
    }
    matches!(
        act,
        OverlayAction::ToggleTabViewportFrame
            | OverlayAction::ToggleTabTouchEmulation
            | OverlayAction::CycleTabColorScheme
            | OverlayAction::CycleTabCpuThrottle
            | OverlayAction::ToggleTabDisableCache
            | OverlayAction::CycleTabViewportScale
            | OverlayAction::ToggleTabViewportRotate
    )
}

pub(super) fn action_transitions_overlay(act: &OverlayAction) -> bool {
    matches!(
        act,
        OverlayAction::PromptNewWorkspace
            | OverlayAction::PromptRenameWorkspace
            | OverlayAction::PromptNewTabGroup(_)
            | OverlayAction::PromptRenameTabGroup(_)
            | OverlayAction::PromptAutoRefresh
            | OverlayAction::PromptAddTorrent
            | OverlayAction::StopRecordingAndPrompt
            | OverlayAction::ShowQrCode
            | OverlayAction::OpenFind
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_links_match_the_settings_page() {
        let page = include_str!("../../assets/settings.html");
        let section = |key: &str| {
            let start = page.find(&format!("id=\"sec-{key}\""))?;
            let len = page[start..].find("</section>")?;
            Some(&page[start..start + len])
        };
        for (_, _, target) in SETTINGS_CATEGORIES {
            assert!(section(target).is_some(), "{target}");
            assert!(page.contains(&format!("data-sec=\"{target}\"")), "{target}");
        }
        for (_, _, target) in SETTINGS_ITEMS {
            let (sec, key) = target.split_once('/').unwrap();
            let body = section(sec).unwrap_or_else(|| panic!("{target}"));
            assert!(body.contains(&format!("data-setting=\"{key}\"")), "{target}");
        }
    }
}
