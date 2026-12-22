use super::*;

pub fn hide_extension_popup(state_rc: &Rc<RefCell<AppState>>) {
    let (popup_hwnd, was_visible, wv_opt) = {
        let mut st = state_rc.borrow_mut();
        let vis = st.ext_popup_visible;
        st.ext_popup_visible = false;
        st.ext_popup_ext_id = None;
        (st.ext_popup_hwnd, vis, st.ext_popup_webview.clone())
    };
    crate::overlay::hide_ext_popup_window(popup_hwnd);
    if was_visible {
        if let Some(wv) = wv_opt {
            crate::webview::reset_extension_popup_to_blank(&wv);
        }
        push_chrome_state(state_rc);
    }
}

pub(super) fn build_active_tab_context_for_ext(st: &AppState) -> crate::webview::ActiveTabContextForExt {
    let active_tab = st.tabs.iter().find(|t| t.id == st.active_tab_id);
    let active_profile = active_tab.and_then(|t| t.profile_name.as_deref());
    let mut tabs = Vec::new();
    let mut active_index = 0usize;
    let mut active_url = String::new();
    let mut active_title = String::new();
    let mut has_web_view = false;

    for t in &st.tabs {
        if t.profile_name.as_deref() != active_profile {
            continue;
        }
        if t.webview.is_none() || t.url == NEWTAB_URL {
            continue;
        }
        let idx = tabs.len();
        let is_active = t.id == st.active_tab_id;
        if is_active {
            has_web_view = true;
            active_index = idx;
            active_url = t.url.clone();
            active_title = t.title.clone();
        }
        tabs.push(crate::webview::ExtTabSummary {
            url: t.url.clone(),
            title: t.title.clone(),
            active: is_active,
            pinned: t.pinned,
            index: idx,
        });
    }

    crate::webview::ActiveTabContextForExt {
        has_web_view,
        url: active_url,
        title: active_title,
        index: active_index,
        tabs,
    }
}

pub(super) fn compute_ext_popup_screen_rect(
    hwnd: HWND,
    dpi: u32,
    anchor_right_dip: f32,
    popup_w_dip: f32,
    popup_h_dip: f32,
) -> RECT {
    let mut rc = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut rc);
    }
    let scale = (dpi.max(96) as f32) / 96.0;
    let client_w_dip = ((rc.right - rc.left).max(400) as f32) / scale;
    let client_h_dip = ((rc.bottom - rc.top).max(300) as f32) / scale;
    let w_dip = popup_w_dip.clamp(220.0, (client_w_dip - 16.0).clamp(220.0, 620.0));
    let h_dip = popup_h_dip.clamp(120.0, (client_h_dip - 84.0).clamp(120.0, 620.0));
    let right_dip = if anchor_right_dip > 0.0 {
        anchor_right_dip
    } else {
        client_w_dip - 14.0
    };
    let x_dip = (right_dip - w_dip).clamp(6.0, (client_w_dip - w_dip - 6.0).max(6.0));
    let y_dip = 68.0_f32.clamp(6.0, (client_h_dip - h_dip - 6.0).max(6.0));
    let mut pt = POINT {
        x: (x_dip * scale).round() as i32,
        y: (y_dip * scale).round() as i32,
    };
    unsafe {
        let _ = ClientToScreen(hwnd, &mut pt);
    }
    RECT {
        left: pt.x,
        top: pt.y,
        right: pt.x + (w_dip * scale).round() as i32,
        bottom: pt.y + (h_dip * scale).round() as i32,
    }
}

pub(super) fn is_cws_url(url: &str) -> bool {
    let host = extract_host(url).to_ascii_lowercase();
    host == "chromewebstore.google.com"
        || (host == "chrome.google.com" && url.to_ascii_lowercase().contains("/webstore"))
}

pub(super) fn build_cws_extensions_state_json(st: &AppState) -> String {
    let mut installed_ids: Vec<String> = Vec::new();
    for e in &st.extensions {
        if !e.id.is_empty() && !installed_ids.contains(&e.id) {
            installed_ids.push(e.id.clone());
        }
        if let Some(sid) = e.source.store_id() {
            if !installed_ids.iter().any(|x| x.eq_ignore_ascii_case(sid)) {
                installed_ids.push(sid.to_string());
            }
        }
    }
    let installing_ids: Vec<String> = st.installing_cws_ids.iter().cloned().collect();
    serde_json::json!({
        "type": "cwsExtensionsState",
        "installedIds": installed_ids,
        "installingIds": installing_ids,
    })
    .to_string()
}

pub(super) fn push_cws_extensions_state_to_tab(state_rc: &Rc<RefCell<AppState>>, tab_id: u64) {
    let pair = {
        let st = state_rc.borrow();
        st.tabs
            .iter()
            .find(|t| t.id == tab_id)
            .and_then(|t| t.webview.clone())
            .map(|wv| (wv, build_cws_extensions_state_json(&st)))
    };
    if let Some((wv, payload)) = pair {
        post_json_to_webview(&wv, &payload);
    }
}

pub(super) fn push_cws_extensions_state_to_window(state_rc: &Rc<RefCell<AppState>>) {
    let (targets, payload) = {
        let st = state_rc.borrow();
        let targets: Vec<ICoreWebView2> = st
            .tabs
            .iter()
            .filter(|t| is_cws_url(&t.url))
            .filter_map(|t| t.webview.clone())
            .collect();
        if targets.is_empty() {
            return;
        }
        (targets, build_cws_extensions_state_json(&st))
    };
    for wv in targets {
        post_json_to_webview(&wv, &payload);
    }
}

pub(super) fn push_extensions_state_to_tab_or_all(state_rc: &Rc<RefCell<AppState>>) {
    let (targets, payload) = {
        let st = state_rc.borrow();
        let targets: Vec<ICoreWebView2> = st
            .tabs
            .iter()
            .filter(|t| t.url == EXTENSIONS_URL)
            .filter_map(|t| t.webview.clone())
            .collect();
        if targets.is_empty() {
            return;
        }
        let json = serde_json::json!({
            "type": "extensionsState",
            "extensions": st.extensions,
            "lastUpdateCheck": st.extensions_last_update_check,
            "runtimeEnabled": crate::webview::extensions_runtime_enabled(),
        })
        .to_string();
        (targets, json)
    };
    for wv in targets {
        post_json_to_webview(&wv, &payload);
    }
}

pub(super) fn broadcast_extensions_status(ok: bool, message: &str) {
    let payload = serde_json::json!({
        "type": "extensionsStatus",
        "ok": ok,
        "message": message,
    })
    .to_string();
    for win_rc in all_window_states() {
        let Ok(targets): Result<Vec<ICoreWebView2>, _> = win_rc.try_borrow().map(|st| {
            st.tabs
                .iter()
                .filter(|t| t.url == EXTENSIONS_URL)
                .filter_map(|t| t.webview.clone())
                .collect()
        }) else {
            continue;
        };
        for wv in targets {
            post_json_to_webview(&wv, &payload);
        }
    }
}

pub(super) fn build_extensions_menu_view(st: &AppState) -> crate::overlay_ui::OverlayViewData {
    let items = st
        .extensions
        .iter()
        .map(|e| crate::overlay_ui::OverlayExtItem {
            id: e.id.clone(),
            name: e.name.clone(),
            version: e.version.clone(),
            enabled: e.enabled,
            pinned: e.pinned,
            has_popup: e.popup_path.is_some(),
            has_options: e.options_path.is_some(),
            icon_data_uri: e.icon_data_uri.clone(),
        })
        .collect();
    crate::overlay_ui::OverlayViewData::ExtensionsMenu {
        items,
        scroll_y: 0.0,
    }
}

pub(super) fn show_extensions_menu(state_rc: &Rc<RefCell<AppState>>, anchor_right_dip: f32) {
    if state_rc.borrow().is_private {
        return;
    }
    if state_rc.borrow().overlay_mode == OverlayMode::ExtensionsMenu {
        hide_overlay_if_open(state_rc);
        return;
    }
    hide_extension_popup(state_rc);
    let (ov_hwnd, rect) = {
        let mut st = state_rc.borrow_mut();
        st.overlay_mode = OverlayMode::ExtensionsMenu;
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
        let w_dip = 308.0_f32;
        let h_dip = if st.extensions.is_empty() {
            138.0
        } else {
            (54.0 + st.extensions.len() as f32 * 40.0).min(420.0)
        };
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
        st.overlay_ui.view = build_extensions_menu_view(&st);
        st.overlay_ui.hover = None;
        (st.overlay_hwnd, rect)
    };
    show_command_palette(ov_hwnd, rect);
}


pub(super) fn collect_synced_ext_profiles_across_windows(
) -> Vec<webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Profile7> {
    let mut profs = Vec::new();
    for w in all_window_states() {
        if let Ok(st) = w.try_borrow() {
            if !st.is_private {
                for p in st.synced_ext_profiles.values() {
                    profs.push(p.clone());
                }
            }
        }
    }
    profs
}

pub(super) fn save_and_sync_extensions_across_windows(
    source_rc: &Rc<RefCell<AppState>>,
    sync_profiles: bool,
) {
    let (meta_path, reg, list_clone, installing_clone) = {
        let st = source_rc.borrow();
        let reg = crate::extensions::ExtensionsRegistry {
            extensions: st.extensions.clone(),
            last_update_check_unix: st.extensions_last_update_check,
        };
        (
            st.extensions_meta_path.clone(),
            reg,
            st.extensions.clone(),
            st.installing_cws_ids.clone(),
        )
    };
    crate::extensions::save_registry(&meta_path, &reg);

    for win_rc in all_window_states() {
        let (is_priv, owner_hwnd, profiles, refresh_ov) = {
            let Ok(mut st) = win_rc.try_borrow_mut() else {
                continue;
            };
            st.extensions = list_clone.clone();
            st.extensions_last_update_check = reg.last_update_check_unix;
            st.installing_cws_ids = installing_clone.clone();
            let refresh_ov = st.overlay_mode == OverlayMode::ExtensionsMenu;
            if refresh_ov {
                st.overlay_ui.view = build_extensions_menu_view(&st);
            }
            let profs: Vec<(String, webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Profile7)> =
                if sync_profiles && !st.is_private {
                    st.synced_ext_profiles
                        .iter()
                        .map(|(k, v)| (k.clone(), v.clone()))
                        .collect()
                } else {
                    Vec::new()
                };
            (st.is_private, st.hwnd, profs, refresh_ov)
        };
        if !is_priv {
            push_extensions_state_to_tab_or_all(&win_rc);
            push_cws_extensions_state_to_window(&win_rc);
            push_chrome_state(&win_rc);
            if refresh_ov {
                if let Ok(ov) = win_rc.try_borrow().map(|s| s.overlay_hwnd) {
                    unsafe {
                        let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(ov), None, false);
                    }
                }
            }
            if sync_profiles {
                let desired: Vec<(String, String, String, bool)> = list_clone
                    .iter()
                    .map(|e| (e.lookup_key(), e.id.clone(), e.path.clone(), e.enabled))
                    .collect();
                for (_pname, p7) in profiles {
                    crate::webview::profile_sync_extensions(&p7, owner_hwnd, desired.clone(), None);
                }
            }
        }
    }
}

