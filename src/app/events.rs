use super::*;

pub(super) fn handle_event(state_rc: &Rc<RefCell<AppState>>, event: AppEvent) {
    match event {
        AppEvent::SpareWebViewReady(spare) => {
            let spare_wv = spare.webview.clone();
            let old = SPARE_POOL.with(|p| {
                let mut g = p.borrow_mut();
                g.1 = false;
                g.0.replace(spare)
            });
            if let Some(prev) = old {
                unsafe {
                    let _ = prev.controller.Close();
                }
            }
            if !state_rc.borrow().is_private && crate::webview::extensions_runtime_enabled() {
                if let Some((pname, profile7)) = crate::webview::get_webview_profile7(&spare_wv) {
                    let sync_args = {
                        let mut st = state_rc.borrow_mut();
                        if !st.synced_ext_profiles.contains_key(&pname) && !st.extensions.is_empty() {
                            st.synced_ext_profiles
                                .insert(pname, profile7.clone());
                            let desired: Vec<(String, String, String, bool)> = st
                                .extensions
                                .iter()
                                .map(|e| (e.lookup_key(), e.id.clone(), e.path.clone(), e.enabled))
                                .collect();
                            Some((st.hwnd, desired))
                        } else {
                            None
                        }
                    };
                    if let Some((owner_hwnd, desired)) = sync_args {
                        crate::webview::profile_sync_extensions(&profile7, owner_hwnd, desired, None);
                    }
                }
            }
        }

        AppEvent::SpareWebViewFailed { hresult } => {
            SPARE_POOL.with(|p| {
                p.borrow_mut().1 = false;
            });
            if hresult != 0 {
                handle_controller_failure(state_rc, None, hresult);
            }
        }

        AppEvent::TabControllerFailed { tab_id, hresult } => {
            handle_controller_failure(state_rc, Some(tab_id), hresult);
        }

        AppEvent::RetryWebViewEnvironment {
            user_data_dir,
            args,
            enable_extensions,
            retry_without_args,
        } => {
            let hwnd = state_rc.borrow().hwnd;
            crate::webview::create_webview_environment_attempt(
                hwnd,
                user_data_dir,
                args,
                enable_extensions,
                retry_without_args,
            );
        }

        AppEvent::EnvironmentReady(env) => {
            mark_env_recovery_finished();
            set_shared_env(env.clone());
            let mut pending_magnet: Option<String> = None;
            let (active_to_load, split_other_to_load, was_empty) = {
                let mut st = state_rc.borrow_mut();
                if st.environment.is_some() {
                    return;
                }
                st.environment = Some(env.clone());

                if !st.tabs.is_empty() {
                    let existing_active = if st.tabs.iter().any(|t| t.id == st.active_tab_id) {
                        st.active_tab_id
                    } else {
                        st.tabs[0].id
                    };
                    let split_other = st.split_view.and_then(|sv| {
                        let other = if sv.left_tab_id == existing_active {
                            sv.right_tab_id
                        } else if sv.right_tab_id == existing_active {
                            sv.left_tab_id
                        } else {
                            0
                        };
                        if other != 0 && st.tabs.iter().any(|t| t.id == other) {
                            Some(other)
                        } else {
                            None
                        }
                    });
                    (existing_active, split_other, false)
                } else {
                    let restored = if st.restore_existing_session
                        && st.save_session_enabled
                        && !st.is_private
                        && !st.window_id.is_empty()
                    {
                        st.storage.load_window_tabs(&st.window_id)
                    } else {
                        Vec::new()
                    };

                    if !restored.is_empty() {
                        let mut chosen_active = 0u64;
                        for saved in restored {
                            let id = next_tab_id_global();
                            let title = if saved.title.is_empty() {
                                default_title_for_url(&saved.url)
                            } else {
                                saved.title
                            };
                            if saved.is_active {
                                chosen_active = id;
                            }
                            let ws_id = if st.workspaces.iter().any(|w| w.id == saved.workspace_id) {
                                saved.workspace_id
                            } else {
                                st.active_workspace_id
                            };
                            let mut t = make_tab(id, ws_id, saved.url, title, saved.is_pinned);
                            let host = extract_host(&t.url);
                            if !host.is_empty() {
                                if let Some(cached) = st.storage.get_host_favicon(&host) {
                                    t.favicon_uri = cached;
                                }
                            }
                            if st.tab_groups.iter().any(|g| g.id == saved.group_id) {
                                t.group_id = saved.group_id;
                            }
                            st.tabs.push(t);
                        }
                        sort_pinned_tabs(&mut st.tabs);
                        if chosen_active == 0 {
                            chosen_active = st
                                .tabs
                                .iter()
                                .find(|t| t.workspace_id == st.active_workspace_id)
                                .map(|t| t.id)
                                .unwrap_or(st.tabs[0].id);
                        }
                        if let Some(ws_id) = st.tabs.iter().find(|t| t.id == chosen_active).map(|t| t.workspace_id) {
                            st.active_workspace_id = ws_id;
                        }
                        if st.open_initial_url_after_restore {
                            if crate::torrent::is_magnet_url(&st.initial_url) {
                                pending_magnet = Some(st.initial_url.clone());
                            } else {
                                let id = next_tab_id_global();
                                let url = st.initial_url.clone();
                                let title = default_title_for_url(&url);
                                let ws_id = st.active_workspace_id;
                                st.tabs.push(make_tab(id, ws_id, url, title, false));
                                chosen_active = id;
                            }
                        }
                        st.active_tab_id = chosen_active;
                        record_tab_active(&mut st.tab_mru, chosen_active);
                        (chosen_active, None, true)
                    } else {
                        let id = next_tab_id_global();
                        let url = st.initial_url.clone();
                        let title = default_title_for_url(&url);
                        let ws_id = st.active_workspace_id;
                        st.tabs.push(make_tab(id, ws_id, url, title, false));
                        st.active_tab_id = id;
                        record_tab_active(&mut st.tab_mru, id);
                        (id, None, true)
                    }
                }
            };

            layout_webviews(state_rc);
            ensure_tab_loaded(state_rc, active_to_load);
            if let Some(other_id) = split_other_to_load {
                ensure_tab_loaded(state_rc, other_id);
            }
            let active_is_newtab = state_rc
                .borrow()
                .tabs
                .iter()
                .find(|t| t.id == active_to_load)
                .is_some_and(|t| t.url == NEWTAB_URL);
            if active_is_newtab {
                refresh_speed_dial_cache(state_rc);
                focus_omnibox_if_idle(state_rc);
            }
            if let Some(magnet) = pending_magnet {
                handle_event(state_rc, AppEvent::AddTorrentSource(magnet));
            }
            if was_empty && crate::webview::is_using_alt_udf() {
                push_toast(
                    state_rc,
                    "Running side-by-side with another Edgey instance (separate profile)",
                );
            } else if !was_empty {
                push_toast(state_rc, "WebView2 engine recovered");
            }
            save_session_now(state_rc);
            push_chrome_state(state_rc);
            if was_empty {
                let (is_private, should_check) = {
                    let st = state_rc.borrow();
                    (
                        st.is_private,
                        !st.is_private && crate::window::is_primary_normal_edgey_window(st.hwnd),
                    )
                };
                if !is_private {
                    crate::agent::start_agent_pipe_server();
                }
                if should_check {
                    start_sync(state_rc);
                    let (filters_dir, adblock, last_fx, ext_dir, ext_cws, ext_last_chk) = {
                        let mut st = state_rc.borrow_mut();
                        st.last_update_check = Instant::now();
                        st.last_filter_check = Instant::now();
                        st.last_ext_update_poll = Instant::now();
                        let ts = st.storage.load_fx_rates().map(|(_, ts)| ts).unwrap_or(0);
                        let cws: Vec<(String, String)> = st
                            .extensions
                            .iter()
                            .filter_map(|e| {
                                e.source
                                    .store_id()
                                    .map(|sid| (sid.to_string(), e.version.clone()))
                            })
                            .collect();
                        (
                            st.filters_dir.clone(),
                            st.adblock.clone(),
                            ts,
                            st.extensions_dir.clone(),
                            cws,
                            st.extensions_last_update_check,
                        )
                    };
                    crate::updater::check_for_updates_async(false, 4);
                    crate::adblock::maybe_update_filters_async(filters_dir, adblock, 3);
                    crate::converter::refresh_fx_rates_async(last_fx);
                    crate::extensions::maybe_update_extensions_async(
                        ext_dir,
                        ext_cws,
                        ext_last_chk,
                        15,
                        false,
                    );
                }
            }
            let own_hwnd = state_rc.borrow().hwnd;
            crate::window::schedule_spare_prewarm(own_hwnd);
            for other_rc in all_window_states() {
                let Ok((other_hwnd, needs_env)) = other_rc
                    .try_borrow()
                    .map(|s| (s.hwnd, s.environment.is_none()))
                else {
                    continue;
                };
                if other_hwnd.0 != own_hwnd.0 && needs_env {
                    enqueue_event_for(other_hwnd, AppEvent::EnvironmentReady(env.clone()));
                }
            }
        }

        AppEvent::WebViewEnvironmentFailed { hresult } => {
            mark_env_recovery_finished();
            push_toast(
                state_rc,
                &format!(
                    "WebView2 engine failed to start (0x{:08X}) — click Reload to retry",
                    hresult as u32
                ),
            );
        }

        AppEvent::WebViewBrowserProcessExited {
            is_normal_exit,
            browser_pid,
        } => {
            recover_browser_process_exit(
                state_rc,
                &format!("BrowserProcessExited (normal={is_normal_exit}, pid={browser_pid})"),
                false,
            );
        }

        AppEvent::WebViewProcessFailed { tab_id, kind } => match kind {
            crate::webview::WebViewProcessFailureKind::BrowserProcessExited => {
                recover_browser_process_exit(
                    state_rc,
                    &format!("ProcessFailed::BrowserProcessExited (tab={tab_id})"),
                    false,
                );
            }
            crate::webview::WebViewProcessFailureKind::RenderProcessExited
            | crate::webview::WebViewProcessFailureKind::RenderProcessUnresponsive => {
                if tab_id == 0 {
                    close_spare_webview();
                    handle_event(state_rc, AppEvent::ExtensionPopupProcessFailed);
                } else {
                    let is_active = state_rc.borrow().active_tab_id == tab_id;
                    recover_single_tab(state_rc, tab_id, &format!("ProcessFailed::{kind:?}"), false);
                    if is_active {
                        push_toast(state_rc, "Tab process crashed — reloading");
                    }
                }
            }
            crate::webview::WebViewProcessFailureKind::FrameRenderProcessExited => {
                if tab_id != 0 {
                    let (wv_opt, is_active) = {
                        let st = state_rc.borrow();
                        let wv = st
                            .tabs
                            .iter()
                            .find(|t| t.id == tab_id)
                            .and_then(|t| t.webview.clone());
                        (wv, st.active_tab_id == tab_id)
                    };
                    if let Some(wv) = wv_opt {
                        if !crate::webview::is_webview_alive(&wv) {
                            recover_single_tab(
                                state_rc,
                                tab_id,
                                "FrameRenderProcessExited with dead WebView2",
                                false,
                            );
                        } else if is_active && !webview_reload(&wv) {
                            recover_single_tab(
                                state_rc,
                                tab_id,
                                "FrameRenderProcessExited reload failed",
                                false,
                            );
                        }
                    }
                }
            }
            crate::webview::WebViewProcessFailureKind::Other(_) => {}
        },

        AppEvent::WebViewWindowCloseRequested { tab_id } => {
            let (is_ext, ctrl_to_close, needs_recover) = {
                let mut st = state_rc.borrow_mut();
                let Some(tab) = st.tabs.iter_mut().find(|t| t.id == tab_id) else {
                    return;
                };
                if tab.opened_as_popup {
                    // Sign-in popups close themselves when they are done.
                    drop(st);
                    handle_event(state_rc, AppEvent::CloseTab(Some(tab_id)));
                    return;
                }
                if tab
                    .url
                    .trim()
                    .to_ascii_lowercase()
                    .starts_with("chrome-extension://")
                {
                    tab.url = NEWTAB_URL.to_string();
                    tab.title = default_title_for_url(NEWTAB_URL);
                    tab.favicon_uri.clear();
                    tab.is_loading = false;
                    tab.is_creating = false;
                    tab.creating_since = None;
                    tab.awaiting_first_load = false;
                    tab.can_go_back = false;
                    tab.can_go_forward = false;
                    tab.webview = None;
                    let c = tab.controller.take();
                    (true, c, false)
                } else {
                    let dead = tab
                        .controller
                        .as_ref()
                        .is_some_and(|c| !crate::webview::is_controller_alive(c));
                    (false, None, dead)
                }
            };
            if let Some(ctrl) = ctrl_to_close {
                unsafe {
                    let _ = ctrl.Close();
                }
            }
            if is_ext {
                refresh_speed_dial_cache(state_rc);
                layout_webviews(state_rc);
                push_chrome_state(state_rc);
            } else if needs_recover {
                recover_single_tab(
                    state_rc,
                    tab_id,
                    "WindowCloseRequested with dead controller",
                    false,
                );
            }
        }

        AppEvent::RecoverDeadTab { tab_id } => {
            recover_single_tab(state_rc, tab_id, "detected dead WebView2 controller", false);
        }

        AppEvent::ExtensionPopupProcessFailed => {
            let (old_ctrl, ph, was_visible) = {
                let mut st = state_rc.borrow_mut();
                let c = st.ext_popup_controller.take();
                st.ext_popup_webview = None;
                let vis = st.ext_popup_visible;
                st.ext_popup_visible = false;
                st.ext_popup_ext_id = None;
                (c, st.ext_popup_hwnd, vis)
            };
            if !ph.0.is_null() {
                crate::overlay::hide_ext_popup_window(ph);
            }
            if let Some(ctrl) = old_ctrl {
                unsafe {
                    let _ = ctrl.Close();
                }
            }
            if was_visible {
                push_chrome_state(state_rc);
            }
        }

        AppEvent::TabReady {
            tab_id,
            controller,
            webview,
        } => {
            let wv_for_nav = webview.clone();
            let popup;
            // The tab's profile, or `None` for a guest tab, which gets no saved cookies.
            let restore_profile: Option<Option<String>>;
            let (activate, awaiting_first_load, attach_agent, dev_to_apply, restore_cookies, nav_url) = {
                let mut st = state_rc.borrow_mut();
                let (attach, dev_opt, current_url) = if let Some(tab) = st.tabs.iter_mut().find(|t| t.id == tab_id) {
                    let cur_url = tab.url.clone();
                    popup = tab.pending_popup.take();
                    restore_profile = (!tab.is_guest()).then(|| tab.profile_name.clone());
                    tab.controller = Some(controller);
                    tab.webview = Some(webview);
                    tab.agent_awake = None;
                    tab.is_creating = false;
                    tab.creating_since = None;
                    // Internal edgey:// pages already render on dark #0c0e13 controller background,
                    // so keep them visible immediately to prevent ever getting stuck hidden.
                    tab.awaiting_first_load = false;
                    tab.sleep_state = TabSleepState::Active;
                    let should_attach = tab.agent_accessible && !tab.agent_cdp_attached;
                    if should_attach {
                        tab.agent_cdp_attached = true;
                    }
                    let dev = if tab.dev_state.is_active() {
                        Some(tab.dev_state.clone())
                    } else {
                        None
                    };
                    (should_attach, dev, cur_url)
                } else {
                    drop(st);
                    unsafe {
                        let _ = controller.Close();
                    }
                    return;
                };
                let do_restore = !st.is_private
                    && restore_profile.as_ref().is_some_and(claim_cookie_restore);
                (st.active_tab_id == tab_id, false, attach, dev_opt, do_restore, current_url)
            };
            if restore_cookies {
                let profile = restore_profile.flatten();
                crate::webview::restore_session_cookies(&wv_for_nav, profile.as_deref());
            }
            type PendingExtSync = (
                webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Profile7,
                HWND,
                Vec<(String, String, String, bool)>,
            );
            let mut defer_nav_until_ext_sync: Option<PendingExtSync> = None;
            if !state_rc.borrow().is_private && crate::webview::extensions_runtime_enabled() {
                if let Some((pname, profile7)) = crate::webview::get_webview_profile7(&wv_for_nav) {
                    let sync_args = {
                        let mut st = state_rc.borrow_mut();
                        if !st.synced_ext_profiles.contains_key(&pname) {
                            st.synced_ext_profiles
                                .insert(pname.clone(), profile7.clone());
                            let desired: Vec<(String, String, String, bool)> = st
                                .extensions
                                .iter()
                                .map(|e| (e.lookup_key(), e.id.clone(), e.path.clone(), e.enabled))
                                .collect();
                            Some((st.hwnd, pname, desired))
                        } else {
                            None
                        }
                    };
                    if let Some((owner_hwnd, _pname, desired)) = sync_args {
                        if !desired.is_empty() {
                            defer_nav_until_ext_sync = Some((profile7, owner_hwnd, desired));
                        }
                    }
                }
            }
            if attach_agent {
                crate::webview::attach_agent_cdp(&wv_for_nav, tab_id);
            }
            if let Some(dev) = dev_to_apply {
                let scale = {
                    let st = state_rc.borrow();
                    let mut rc = RECT::default();
                    unsafe {
                        let _ = GetClientRect(st.hwnd, &mut rc);
                    }
                    active_device_stage_layout(&st, (rc.right - rc.left).max(1), (rc.bottom - rc.top).max(1))
                        .map(|l| l.render_scale)
                        .unwrap_or(1.0)
                };
                if let Some(tab) = state_rc.borrow_mut().tabs.iter_mut().find(|t| t.id == tab_id) {
                    tab.last_applied_cdp_scale = scale;
                }
                apply_tab_dev_overrides(&wv_for_nav, &dev, scale);
            }
            resolve_pending_agent_tab_waits(state_rc, tab_id, None);
            let popup_attached = popup.as_ref().is_some_and(|p| p.attach(&wv_for_nav));
            let nav_url = popup
                .as_ref()
                .map(|p| p.uri.clone())
                .filter(|u| !u.is_empty())
                .unwrap_or(nav_url);
            drop(popup);
            if popup_attached {
                // WebView2 loads the popup's page itself, with the opener attached. A blank popup
                // is filled in by its opener and never reports loading, so make it white now.
                handle_event(state_rc, AppEvent::TabPageBackground { tab_id, loaded: true });
            } else if let Some((profile7, owner_hwnd, desired)) = defer_nav_until_ext_sync {
                let wv_cb = wv_for_nav.clone();
                let url_cb = nav_url.clone();
                let owner_raw = owner_hwnd.0 as isize;
                crate::webview::profile_sync_extensions(
                    &profile7,
                    owner_hwnd,
                    desired,
                    Some(Box::new(move || {
                        if !crate::webview::is_webview_alive(&wv_cb) {
                            enqueue_event_for(
                                HWND(owner_raw as *mut _),
                                AppEvent::RecoverDeadTab { tab_id },
                            );
                            return;
                        }
                        if !crate::webview::navigate_tab(&wv_cb, &url_cb) {
                            enqueue_event_for(
                                HWND(owner_raw as *mut _),
                                AppEvent::RecoverDeadTab { tab_id },
                            );
                        }
                    })),
                );
            } else if !crate::webview::navigate_tab(&wv_for_nav, &nav_url) {
                recover_single_tab(
                    state_rc,
                    tab_id,
                    "TabReady navigate failed with dead WebView2",
                    false,
                );
                return;
            }
            layout_webviews(state_rc);
            if activate && !awaiting_first_load {
                let st = state_rc.borrow();
                if let Some(ctrl) = st
                    .tabs
                    .iter()
                    .find(|t| t.id == tab_id)
                    .and_then(|t| t.controller.as_ref())
                {
                    unsafe {
                        let _ = ctrl.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
                    }
                }
            }
            push_chrome_state(state_rc);
            push_history_state(state_rc);
            save_session_now(state_rc);
        }

        AppEvent::NewTab { url, activate } => {
            hide_overlay_if_open(state_rc);
            if crate::torrent::is_magnet_url(&url) {
                // The link may come from a page (gesture or context menu), so ask first.
                handle_event(state_rc, AppEvent::ConfirmTorrent(url));
                return;
            }
            let (tab_id, focus_url_bar, outgoing_id) = {
                let mut st = state_rc.borrow_mut();
                let prev_id = if activate && st.active_tab_id > 0 {
                    Some(st.active_tab_id)
                } else {
                    None
                };
                let resolved = resolve_input_with_keywords(&url, &st.search_keywords);
                let focus_url = activate && resolved == NEWTAB_URL;
                let id = next_tab_id_global();
                let title = default_title_for_url(&resolved);
                let ws_id = st.active_workspace_id;
                st.tabs.push(make_tab(id, ws_id, resolved, title, false));
                if activate {
                    st.active_tab_id = id;
                    st.tab_close_mode = TabCloseMode::History;
                    record_tab_active(&mut st.tab_mru, id);
                    st.speed_dial_ui.dismiss_transient_overlays();
                }
                (id, focus_url, prev_id)
            };
            if let Some(prev_id) = outgoing_id {
                maybe_capture_tab_preview(state_rc, prev_id, 2);
            }
            ensure_tab_loaded(state_rc, tab_id);
            if activate {
                layout_webviews(state_rc);
                update_pdf_mouse_hook(state_rc);
            }
            push_chrome_state(state_rc);
            if focus_url_bar {
                refresh_speed_dial_cache(state_rc);
                handle_event(state_rc, AppEvent::FocusOmnibox);
            }
            push_history_state(state_rc);
            save_session_now(state_rc);
        }

        AppEvent::PopupRequested {
            opener_tab_id,
            popup,
            activate,
        } => {
            let (tab_id, activate, outgoing_id) = {
                let mut st = state_rc.borrow_mut();
                let Some((ws_id, session_override, for_agent, (viewport, view_only, in_background))) = st
                    .tabs
                    .iter()
                    .find(|t| t.id == opener_tab_id)
                    .map(|t| (t.workspace_id, t.session_override.clone(), opens_tabs_for_agent(t), (t.agent_viewport, t.agent_view_only, t.agent_in_background)))
                else {
                    return;
                };
                let activate = activate
                    && ws_id == st.active_workspace_id
                    // The user went elsewhere while the agent works on.
                    && (!for_agent || is_tab_on_screen(&st, opener_tab_id));
                let prev_id = (activate && st.active_tab_id > 0).then_some(st.active_tab_id);
                let id = next_tab_id_global();
                // The address stays blank until the page itself commits.
                let blank = "about:blank".to_string();
                let title = default_title_for_url(&blank);
                let mut tab = make_tab(id, ws_id, blank, title, false);
                tab.session_override = session_override;
                tab.pending_popup = Some(popup);
                tab.opened_as_popup = true;
                if for_agent {
                    tab.agent_accessible = true;
                    tab.agent_owned = true;
                    tab.agent_viewport = viewport;
                    tab.agent_view_only = view_only;
                    tab.agent_in_background = in_background;
                    tab.agent_opener = Some(opener_tab_id);
                    let opened = serde_json::json!({ "tab_id": id, "url": tab.pending_popup.as_ref().map(|p| p.uri.clone()) });
                    if let Some(opener) = st.tabs.iter_mut().find(|t| t.id == opener_tab_id) {
                        opener.agent_opened.push(opened);
                    }
                    if activate {
                        // The user keeps watching the agent.
                        st.agent_last_tab = Some((id, Instant::now()));
                    }
                }
                st.tabs.push(tab);
                if activate {
                    st.active_tab_id = id;
                    st.tab_close_mode = TabCloseMode::History;
                    record_tab_active(&mut st.tab_mru, id);
                    st.speed_dial_ui.dismiss_transient_overlays();
                }
                (id, activate, prev_id)
            };
            if activate {
                hide_overlay_if_open(state_rc);
            }
            if let Some(prev_id) = outgoing_id {
                maybe_capture_tab_preview(state_rc, prev_id, 2);
            }
            ensure_tab_loaded(state_rc, tab_id);
            if activate {
                layout_webviews(state_rc);
                update_pdf_mouse_hook(state_rc);
            }
            push_chrome_state(state_rc);
            push_history_state(state_rc);
            save_session_now(state_rc);
        }

        AppEvent::NewWindow => {
            hide_overlay_if_open(state_rc);
            let _ = crate::window::open_in_process_window(crate::window::WindowLaunchConfig {
                initial_url: NEWTAB_URL.to_string(),
                has_explicit_url: false,
                is_private: false,
                force_new_window: true,
                restore_window_id: None,
                initial_pos: None,
            });
        }

        AppEvent::NewPrivateWindow => {
            hide_overlay_if_open(state_rc);
            let _ = crate::window::open_in_process_window(crate::window::WindowLaunchConfig {
                initial_url: NEWTAB_URL.to_string(),
                has_explicit_url: false,
                is_private: true,
                force_new_window: true,
                restore_window_id: None,
                initial_pos: None,
            });
        }

        AppEvent::CloseAllWindows => {
            hide_overlay_if_open(state_rc);
            let hwnd = state_rc.borrow().hwnd;
            crate::window::broadcast_exit_all(hwnd);
        }

        AppEvent::MoveTabToNewWindow(tab_id) => {
            hide_overlay_if_open(state_rc);
            let url = {
                let st = state_rc.borrow();
                st.tabs
                    .iter()
                    .find(|t| t.id == tab_id)
                    .map(|t| (t.url.clone(), st.is_private || t.is_guest()))
            };
            if let Some((url, is_private)) = url {
                let has_explicit = url != NEWTAB_URL;
                let _ = crate::window::open_in_process_window(crate::window::WindowLaunchConfig {
                    initial_url: url,
                    has_explicit_url: has_explicit,
                    is_private,
                    force_new_window: true,
                    restore_window_id: None,
                    initial_pos: None,
                });
                handle_event(state_rc, AppEvent::CloseTab(Some(tab_id)));
            }
        }

        AppEvent::CloseTab(opt_id) => {
            hide_overlay_if_open(state_rc);
            let (need_switch_load, spawned_newtab, removed_ctrl) = {
                let mut st = state_rc.borrow_mut();
                let target_id = opt_id.unwrap_or(st.active_tab_id);
                let Some(idx) = st.tabs.iter().position(|t| t.id == target_id) else {
                    return;
                };
                if st.tabs.len() <= 1 {
                    if st.tabs[idx].url == NEWTAB_URL {
                        return;
                    }
                    if st.html_fullscreen_tab_id == Some(target_id) {
                        st.html_fullscreen_tab_id = None;
                    }
                    if st
                        .split_view
                        .is_some_and(|sv| sv.left_tab_id == target_id || sv.right_tab_id == target_id)
                    {
                        st.split_view = None;
                    }
                    let removed = st.tabs.remove(idx);
                    st.adblock.clear_tab_pause(target_id);
                    st.tab_mru.retain(|&id| id != target_id);
                    let removed_ws = removed.workspace_id;
                    if !st.is_private && !removed.is_guest() && removed.url != NEWTAB_URL {
                        st.storage.push_closed_tab(&removed.url, &removed.title);
                    }
                    let id = next_tab_id_global();
                    st.tabs.push(make_tab(
                        id,
                        removed_ws,
                        NEWTAB_URL.to_string(),
                        default_title_for_url(NEWTAB_URL),
                        false,
                    ));
                    st.active_tab_id = id;
                    record_tab_active(&mut st.tab_mru, id);
                    st.speed_dial_ui.dismiss_transient_overlays();
                    (Some(id), true, removed.controller)
                } else {
                    if st.html_fullscreen_tab_id == Some(target_id) {
                        st.html_fullscreen_tab_id = None;
                    }
                    if st
                        .split_view
                        .is_some_and(|sv| sv.left_tab_id == target_id || sv.right_tab_id == target_id)
                    {
                        st.split_view = None;
                    }
                    let removed_ws = st.tabs[idx].workspace_id;
                    let closed_ws_idx = st
                        .tabs
                        .iter()
                        .filter(|t| t.workspace_id == removed_ws)
                        .position(|t| t.id == target_id)
                        .unwrap_or(0);
                    let removed = st.tabs.remove(idx);
                    st.adblock.clear_tab_pause(target_id);
                    st.tab_mru.retain(|&id| id != target_id);
                    if !st.is_private && !removed.is_guest() && removed.url != NEWTAB_URL {
                        st.storage.push_closed_tab(&removed.url, &removed.title);
                    }
                    if st.active_tab_id == target_id {
                        let same_ws_ids: Vec<u64> = st
                            .tabs
                            .iter()
                            .filter(|t| t.workspace_id == removed_ws)
                            .map(|t| t.id)
                            .collect();
                        let (next_id, made_newtab) = if let Some(id) =
                            pick_next_active_tab_with_mode(
                                &same_ws_ids,
                                closed_ws_idx,
                                &st.tab_mru,
                                st.tab_close_mode,
                            ) {
                            (id, false)
                        } else {
                            // Keep user in their workspace by spawning a fresh Speed Dial tab
                            let id = next_tab_id_global();
                            st.tabs.push(make_tab(
                                id,
                                removed_ws,
                                NEWTAB_URL.to_string(),
                                default_title_for_url(NEWTAB_URL),
                                false,
                            ));
                            (id, true)
                        };
                        st.active_tab_id = next_id;
                        record_tab_active(&mut st.tab_mru, next_id);
                        st.speed_dial_ui.dismiss_transient_overlays();
                        if let Some(t) = st.tabs.iter_mut().find(|t| t.id == next_id) {
                            t.last_active_at = Instant::now();
                            if t.sleep_state == TabSleepState::SoftSleeping {
                                if let Some(ref wv) = t.webview {
                                    resume_tab_webview(wv);
                                }
                                t.sleep_state = TabSleepState::Active;
                            } else if t.sleep_state == TabSleepState::DeepDiscarded {
                                t.sleep_state = TabSleepState::Active;
                            }
                        }
                        (Some(next_id), made_newtab, removed.controller)
                    } else {
                        (None, false, removed.controller)
                    }
                }
            };
            if let Some(ctrl) = removed_ctrl {
                unsafe {
                    let _ = ctrl.Close();
                }
            }

            if let Some(id) = need_switch_load {
                ensure_tab_loaded(state_rc, id);
            }
            sync_fullscreen_state(state_rc);
            update_pdf_mouse_hook(state_rc);
            if need_switch_load.is_some() && !spawned_newtab {
                focus_active_webview(state_rc);
            }
            push_chrome_state(state_rc);
            refresh_speed_dial_cache(state_rc);
            if spawned_newtab {
                handle_event(state_rc, AppEvent::FocusOmnibox);
            }
            push_history_state(state_rc);
            save_session_now(state_rc);
        }

        AppEvent::ReopenClosedTab => {
            if state_rc.borrow().is_private {
                return;
            }
            let popped = state_rc.borrow().storage.pop_closed_tab();
            if let Some(closed) = popped {
                enqueue_event(AppEvent::NewTab {
                    url: closed.url,
                    activate: true,
                });
            }
        }

        AppEvent::SwitchTab(tab_id) => {
            hide_overlay_if_open(state_rc);
            let outgoing_id = {
                let st = state_rc.borrow();
                if st.active_tab_id != tab_id && st.active_tab_id > 0 {
                    Some(st.active_tab_id)
                } else {
                    None
                }
            };
            if let Some(prev_id) = outgoing_id {
                maybe_capture_tab_preview(state_rc, prev_id, 2);
            }
            let (changed, to_resume) = {
                let mut st = state_rc.borrow_mut();
                if let Some(target_ws) = st.tabs.iter().find(|t| t.id == tab_id).map(|t| t.workspace_id) {
                    if st.active_tab_id != tab_id || st.active_workspace_id != target_ws {
                        st.active_workspace_id = target_ws;
                        st.active_tab_id = tab_id;
                        st.tab_close_mode = TabCloseMode::History;
                        record_tab_active(&mut st.tab_mru, tab_id);
                        st.speed_dial_ui.dismiss_transient_overlays();
                        let resume_wv = if let Some(tab) = st.tabs.iter_mut().find(|t| t.id == tab_id) {
                            tab.last_active_at = Instant::now();
                            match tab.sleep_state {
                                TabSleepState::SoftSleeping => {
                                    tab.sleep_state = TabSleepState::Active;
                                    tab.webview.clone()
                                }
                                TabSleepState::DeepDiscarded => {
                                    tab.sleep_state = TabSleepState::Active;
                                    None
                                }
                                TabSleepState::Active => None,
                            }
                        } else {
                            None
                        };
                        (true, resume_wv)
                    } else {
                        (false, None)
                    }
                } else {
                    (false, None)
                }
            };
            if changed {
                if let Some(wv) = to_resume {
                    resume_tab_webview(&wv);
                }
                ensure_tab_loaded(state_rc, tab_id);
                let is_nt = state_rc
                    .borrow()
                    .tabs
                    .iter()
                    .any(|t| t.id == tab_id && t.url == NEWTAB_URL);
                if is_nt {
                    refresh_speed_dial_cache(state_rc);
                }
                sync_fullscreen_state(state_rc);
                update_pdf_mouse_hook(state_rc);
                focus_active_webview(state_rc);
                push_chrome_state(state_rc);
                push_history_state(state_rc);
                save_session_now(state_rc);
            }
        }

        AppEvent::CycleTab(delta) => {
            let next_id = {
                let st = state_rc.borrow();
                let ws_tabs: Vec<u64> = st
                    .tabs
                    .iter()
                    .filter(|t| t.workspace_id == st.active_workspace_id)
                    .map(|t| t.id)
                    .collect();
                if ws_tabs.len() <= 1 {
                    return;
                }
                let cur = ws_tabs
                    .iter()
                    .position(|&id| id == st.active_tab_id)
                    .unwrap_or(0) as isize;
                let len = ws_tabs.len() as isize;
                let idx = (cur + delta).rem_euclid(len) as usize;
                ws_tabs[idx]
            };
            handle_event(state_rc, AppEvent::SwitchTab(next_id));
            state_rc.borrow_mut().tab_close_mode = TabCloseMode::Simple;
        }

        AppEvent::TogglePin(tab_id) => {
            {
                let mut st = state_rc.borrow_mut();
                if let Some(tab) = st.tabs.iter_mut().find(|t| t.id == tab_id) {
                    tab.pinned = !tab.pinned;
                }
                sort_pinned_tabs(&mut st.tabs);
            }
            push_chrome_state(state_rc);
            save_session_now(state_rc);
        }

        AppEvent::OpenSettings => {
            open_or_focus_internal_tab(state_rc, SETTINGS_URL);
        }

        AppEvent::OpenHistory => {
            open_or_focus_internal_tab(state_rc, HISTORY_URL);
        }

        AppEvent::OpenBookmarks => {
            open_or_focus_internal_tab(state_rc, BOOKMARKS_URL);
        }

        AppEvent::OpenReadLater(article) => {
            hide_overlay_if_open(state_rc);
            state_rc.borrow_mut().read_later_open = article;
            open_or_focus_internal_tab(state_rc, READ_LATER_URL);
            push_read_later_changed(state_rc);
        }

        AppEvent::OpenPasswords => {
            open_or_focus_internal_tab(state_rc, PASSWORDS_URL);
        }

        AppEvent::OpenExtensions => {
            hide_overlay_if_open(state_rc);
            hide_extension_popup(state_rc);
            open_or_focus_internal_tab(state_rc, EXTENSIONS_URL);
        }

        AppEvent::OpenChromeWebStore => {
            hide_overlay_if_open(state_rc);
            hide_extension_popup(state_rc);
            handle_event(
                state_rc,
                AppEvent::NewTab {
                    url: "https://chromewebstore.google.com/".to_string(),
                    activate: true,
                },
            );
        }

        AppEvent::ExtensionCwsGetState { tab_id } => {
            push_cws_extensions_state_to_tab(state_rc, tab_id);
        }

        AppEvent::ToggleExtensionsMenu { anchor_right_dip } => {
            if just_closed(state_rc, OverlayMode::ExtensionsMenu) {
                return;
            }
            show_extensions_menu(state_rc, anchor_right_dip);
        }

        AppEvent::ExtensionGetState => {
            push_extensions_state_to_tab_or_all(state_rc);
        }

        AppEvent::ExtensionInstallFromCws { input } => {
            if state_rc.borrow().is_private {
                push_toast(state_rc, "Extensions are disabled in Private windows");
                return;
            }
            let Some(store_id) = crate::extensions::extract_cws_extension_id(&input) else {
                broadcast_extensions_status(
                    false,
                    "Enter a valid Chrome Web Store URL or 32-character extension ID.",
                );
                push_toast(state_rc, "Invalid Chrome Web Store URL/ID");
                return;
            };
            let ext_dir = {
                let mut st = state_rc.borrow_mut();
                st.installing_cws_ids.insert(store_id.clone());
                st.extensions_dir.clone()
            };
            save_and_sync_extensions_across_windows(state_rc, false);
            push_toast(state_rc, "Downloading extension…");
            crate::extensions::download_cws_extension_async(ext_dir, store_id, false, true);
        }

        AppEvent::ExtensionPickUnpacked => {
            if state_rc.borrow().is_private {
                return;
            }
            let owner = state_rc.borrow().hwnd;
            let Some(folder) = crate::downloads::pick_folder(owner, "Select Unpacked Extension Folder", None) else {
                return;
            };
            match crate::extensions::parse_extension_manifest(&folder) {
                Ok(manifest) => {
                    handle_event(
                        state_rc,
                        AppEvent::ExtensionPackageReady {
                            store_id: None,
                            dir: folder,
                            manifest,
                            source: crate::extensions::ExtensionSource::Unpacked,
                            is_update: false,
                            manual: true,
                        },
                    );
                }
                Err(err) => {
                    broadcast_extensions_status(false, &err);
                    push_toast(state_rc, &err);
                }
            }
        }

        AppEvent::ExtensionPickArchive => {
            if state_rc.borrow().is_private {
                return;
            }
            let (owner, ext_dir) = {
                let st = state_rc.borrow();
                (st.hwnd, st.extensions_dir.clone())
            };
            let Some(archive) = crate::extensions::pick_extension_archive_file(owner) else {
                return;
            };
            push_toast(state_rc, "Unpacking extension archive…");
            crate::extensions::unpack_local_archive_async(ext_dir, archive);
        }

        AppEvent::ExtensionPackageReady {
            store_id,
            dir,
            manifest,
            source,
            is_update,
            manual,
        } => {
            let now = unix_timestamp_now();
            let dir_str = dir.to_string_lossy().to_string();
            let ext_name = manifest.name.clone();
            let ext_ver = manifest.version.clone();
            let (lookup_key, ext_id, enabled_state, profiles_for_reinstall, owner_hwnd) = {
                let mut st = state_rc.borrow_mut();
                if let Some(ref sid) = store_id {
                    st.installing_cws_ids.remove(sid);
                }
                let existing_idx = st.extensions.iter().position(|e| {
                    if let Some(ref sid) = store_id {
                        e.source.store_id() == Some(sid.as_str()) || e.id == *sid
                    } else {
                        e.path.eq_ignore_ascii_case(&dir_str)
                    }
                });
                let (lookup_key, ext_id, enabled_state) = if let Some(idx) = existing_idx {
                    let e = &mut st.extensions[idx];
                    e.path = dir_str.clone();
                    e.name = manifest.name;
                    e.version = manifest.version;
                    e.description = manifest.description;
                    e.popup_path = manifest.popup_path;
                    e.options_path = manifest.options_path;
                    e.has_background = manifest.has_background;
                    e.icon_data_uri = manifest.icon_data_uri;
                    e.manifest_version = manifest.manifest_version;
                    e.updated_at = now;
                    e.last_error = None;
                    (e.lookup_key(), e.id.clone(), e.enabled)
                } else {
                    let initial_id = store_id
                        .clone()
                        .unwrap_or_else(|| format!("pending_{}", now));
                    let rec = crate::extensions::ExtensionRecord {
                        id: initial_id,
                        path: dir_str.clone(),
                        source,
                        name: manifest.name,
                        version: manifest.version,
                        description: manifest.description,
                        enabled: true,
                        pinned: true,
                        popup_path: manifest.popup_path,
                        options_path: manifest.options_path,
                        has_background: manifest.has_background,
                        icon_data_uri: manifest.icon_data_uri,
                        manifest_version: manifest.manifest_version,
                        installed_at: now,
                        updated_at: now,
                        last_error: None,
                    };
                    let meta = (rec.lookup_key(), rec.id.clone(), rec.enabled);
                    st.extensions.push(rec);
                    meta
                };
                let profs = if is_update {
                    st.synced_ext_profiles
                        .iter()
                        .map(|(k, v)| (k.clone(), v.clone()))
                        .collect()
                } else {
                    Vec::new()
                };
                (lookup_key, ext_id, enabled_state, profs, st.hwnd)
            };
            save_and_sync_extensions_across_windows(state_rc, !is_update);
            if is_update {
                for (_pname, p7) in profiles_for_reinstall {
                    crate::webview::profile_reinstall_extension(
                        &p7,
                        owner_hwnd,
                        ext_id.clone(),
                        dir_str.clone(),
                        enabled_state,
                        lookup_key.clone(),
                    );
                }
            }
            if manual || is_update {
                let msg = if is_update {
                    format!("Updated {ext_name} to v{ext_ver}")
                } else {
                    format!("Installed {ext_name} v{ext_ver}")
                };
                broadcast_extensions_status(true, &msg);
                push_toast(state_rc, &msg);
            }
        }

        AppEvent::ExtensionInstallFailed {
            store_id,
            label,
            error,
            manual,
        } => {
            if let Some(ref sid) = store_id {
                state_rc.borrow_mut().installing_cws_ids.remove(sid);
                save_and_sync_extensions_across_windows(state_rc, false);
            }
            if manual {
                let msg = format!("Could not install {label}: {error}");
                broadcast_extensions_status(false, &msg);
                push_toast(state_rc, &format!("Install failed: {error}"));
            }
        }

        AppEvent::ExtensionsUpdateCheckFinished {
            checked,
            updated,
            manual,
        } => {
            state_rc.borrow_mut().extensions_last_update_check = crate::extensions::unix_now_secs();
            save_and_sync_extensions_across_windows(state_rc, false);
            if manual {
                let msg = if updated > 0 {
                    format!("Updated {updated} of {checked} extension(s)")
                } else if checked == 0 {
                    "No Chrome Web Store extensions to check".to_string()
                } else {
                    format!("All {checked} extension(s) are up to date")
                };
                broadcast_extensions_status(true, &msg);
                push_toast(state_rc, &msg);
            }
        }

        AppEvent::ExtensionRegisteredInProfile {
            lookup_key,
            runtime_id,
            ok,
            error,
        } => {
            let changed = {
                let mut st = state_rc.borrow_mut();
                if let Some(ext) = st.extensions.iter_mut().find(|e| e.lookup_key() == lookup_key) {
                    if ok && !runtime_id.is_empty() {
                        let was_diff = ext.id != runtime_id || ext.last_error.is_some();
                        ext.id = runtime_id;
                        ext.last_error = None;
                        was_diff
                    } else if let Some(err) = error {
                        ext.last_error = Some(err);
                        true
                    } else {
                        false
                    }
                } else {
                    false
                }
            };
            if changed {
                save_and_sync_extensions_across_windows(state_rc, false);
            }
        }

        AppEvent::ExtensionSetEnabled { id, enabled } => {
            let popup_to_hide = {
                let mut st = state_rc.borrow_mut();
                let Some(ext) = st.extensions.iter_mut().find(|e| e.id == id) else {
                    return;
                };
                ext.enabled = enabled;
                if !enabled && st.ext_popup_ext_id.as_deref() == Some(id.as_str()) {
                    st.ext_popup_visible = false;
                    st.ext_popup_ext_id = None;
                    Some(st.ext_popup_hwnd)
                } else {
                    None
                }
            };
            if let Some(ph) = popup_to_hide {
                crate::overlay::hide_ext_popup_window(ph);
            }
            for p7 in collect_synced_ext_profiles_across_windows() {
                crate::webview::profile_set_extension_enabled(&p7, &id, enabled);
            }
            save_and_sync_extensions_across_windows(state_rc, false);
        }

        AppEvent::ExtensionToggleEnabledFromMenu { id } => {
            let want = state_rc
                .borrow()
                .extensions
                .iter()
                .find(|e| e.id == id)
                .map(|e| !e.enabled);
            if let Some(enabled) = want {
                handle_event(state_rc, AppEvent::ExtensionSetEnabled { id, enabled });
            }
        }

        AppEvent::ExtensionTogglePin { id } => {
            let found = {
                let mut st = state_rc.borrow_mut();
                if let Some(ext) = st.extensions.iter_mut().find(|e| e.id == id) {
                    ext.pinned = !ext.pinned;
                    true
                } else {
                    false
                }
            };
            if found {
                save_and_sync_extensions_across_windows(state_rc, false);
            }
        }

        AppEvent::ExtensionRemove { id } => {
            let (removed, ext_root) = {
                let mut st = state_rc.borrow_mut();
                let root = st.extensions_dir.clone();
                if let Some(idx) = st
                    .extensions
                    .iter()
                    .position(|e| e.id == id || e.source.store_id() == Some(id.as_str()))
                {
                    (Some(st.extensions.remove(idx)), root)
                } else {
                    (None, root)
                }
            };
            if let Some(rec) = removed {
                let store_id = rec.source.store_id().map(str::to_string);
                let mut ctrls_to_close: Vec<ICoreWebView2Controller> = Vec::new();
                let mut popups_to_hide: Vec<HWND> = Vec::new();
                let mut affected_windows: Vec<Rc<RefCell<AppState>>> = Vec::new();
                for win_rc in all_window_states() {
                    let mut touched_tabs = false;
                    if let Ok(mut s) = win_rc.try_borrow_mut() {
                        if let Some(ctrl) = s.ext_popup_controller.take() {
                            ctrls_to_close.push(ctrl);
                        }
                        s.ext_popup_webview = None;
                        s.ext_popup_visible = false;
                        s.ext_popup_ext_id = None;
                        if !s.ext_popup_hwnd.0.is_null() {
                            popups_to_hide.push(s.ext_popup_hwnd);
                        }
                        for tab in &mut s.tabs {
                            let matches_id = is_extension_url_for_id(&tab.url, &rec.id)
                                || store_id
                                    .as_deref()
                                    .is_some_and(|sid| is_extension_url_for_id(&tab.url, sid));
                            if matches_id {
                                tab.url = NEWTAB_URL.to_string();
                                tab.title = default_title_for_url(NEWTAB_URL);
                                tab.favicon_uri.clear();
                                tab.is_loading = false;
                                tab.is_creating = false;
                                tab.creating_since = None;
                                tab.awaiting_first_load = false;
                                tab.can_go_back = false;
                                tab.can_go_forward = false;
                                tab.webview = None;
                                if let Some(ctrl) = tab.controller.take() {
                                    ctrls_to_close.push(ctrl);
                                }
                                touched_tabs = true;
                            }
                        }
                    }
                    if touched_tabs {
                        affected_windows.push(win_rc);
                    }
                }
                for ph in popups_to_hide {
                    crate::overlay::hide_ext_popup_window(ph);
                }
                for ctrl in ctrls_to_close {
                    unsafe {
                        let _ = ctrl.Close();
                    }
                }
                for win_rc in affected_windows {
                    refresh_speed_dial_cache(&win_rc);
                    layout_webviews(&win_rc);
                    push_chrome_state(&win_rc);
                }

                let profs = collect_synced_ext_profiles_across_windows();
                let p = PathBuf::from(&rec.path);
                let delete_dir = if p.starts_with(&ext_root) {
                    Some(p)
                } else {
                    None
                };
                let spawn_delete = |dir: PathBuf| {
                    std::thread::spawn(move || {
                        std::thread::sleep(std::time::Duration::from_millis(200));
                        for _ in 0..5 {
                            if !dir.exists() || std::fs::remove_dir_all(&dir).is_ok() {
                                break;
                            }
                            std::thread::sleep(std::time::Duration::from_millis(250));
                        }
                    });
                };
                if profs.is_empty() {
                    if let Some(dir) = delete_dir {
                        spawn_delete(dir);
                    }
                } else {
                    let remaining = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(profs.len()));
                    let dir_for_cb = delete_dir;
                    let on_done: std::sync::Arc<dyn Fn() + Send + Sync> = std::sync::Arc::new(move || {
                        if remaining.fetch_sub(1, Ordering::AcqRel) == 1 {
                            if let Some(dir) = dir_for_cb.clone() {
                                std::thread::spawn(move || {
                                    std::thread::sleep(std::time::Duration::from_millis(200));
                                    for _ in 0..5 {
                                        if !dir.exists() || std::fs::remove_dir_all(&dir).is_ok() {
                                            break;
                                        }
                                        std::thread::sleep(std::time::Duration::from_millis(250));
                                    }
                                });
                            }
                        }
                    });
                    for p7 in profs {
                        crate::webview::profile_remove_extension(
                            &p7,
                            &rec.id,
                            Some(on_done.clone()),
                        );
                    }
                }
                save_and_sync_extensions_across_windows(state_rc, false);
                broadcast_extensions_status(true, &format!("Removed {}", rec.name));
                push_toast(state_rc, &format!("Removed {}", rec.name));
            }
        }

        AppEvent::ExtensionReload { id } => {
            let mut popup_ctrls: Vec<ICoreWebView2Controller> = Vec::new();
            let mut popup_hwnds: Vec<HWND> = Vec::new();
            for win_rc in all_window_states() {
                if let Ok(mut s) = win_rc.try_borrow_mut() {
                    if let Some(ctrl) = s.ext_popup_controller.take() {
                        popup_ctrls.push(ctrl);
                    }
                    s.ext_popup_webview = None;
                    s.ext_popup_visible = false;
                    s.ext_popup_ext_id = None;
                    if !s.ext_popup_hwnd.0.is_null() {
                        popup_hwnds.push(s.ext_popup_hwnd);
                    }
                }
            }
            for ph in popup_hwnds {
                crate::overlay::hide_ext_popup_window(ph);
            }
            for ctrl in popup_ctrls {
                unsafe {
                    let _ = ctrl.Close();
                }
            }
            let info = {
                let st = state_rc.borrow();
                st.extensions.iter().find(|e| e.id == id).map(|e| {
                    (
                        e.path.clone(),
                        e.enabled,
                        e.lookup_key(),
                        st.hwnd,
                        st.extensions_dir.clone(),
                        !matches!(e.source, crate::extensions::ExtensionSource::Unpacked),
                        st.synced_ext_profiles
                            .iter()
                            .map(|(k, v)| (k.clone(), v.clone()))
                            .collect::<Vec<_>>(),
                    )
                })
            };
            let Some((path_str, enabled, lookup_key, owner_hwnd, ext_root, is_managed, profs)) = info else {
                return;
            };
            let path_obj = std::path::Path::new(&path_str);
            if is_managed && path_obj.starts_with(&ext_root) {
                let _ = crate::extensions::apply_webview2_compat_patches(path_obj);
            }
            match crate::extensions::parse_extension_manifest(path_obj) {
                Ok(manifest) => {
                    let name = manifest.name.clone();
                    {
                        let mut st = state_rc.borrow_mut();
                        if let Some(e) = st.extensions.iter_mut().find(|x| x.id == id) {
                            e.name = manifest.name;
                            e.version = manifest.version;
                            e.description = manifest.description;
                            e.popup_path = manifest.popup_path;
                            e.options_path = manifest.options_path;
                            e.has_background = manifest.has_background;
                            e.icon_data_uri = manifest.icon_data_uri;
                            e.manifest_version = manifest.manifest_version;
                            e.updated_at = unix_timestamp_now();
                            e.last_error = None;
                        }
                    }
                    save_and_sync_extensions_across_windows(state_rc, false);
                    for (_pname, p7) in profs {
                        crate::webview::profile_reinstall_extension(
                            &p7,
                            owner_hwnd,
                            id.clone(),
                            path_str.clone(),
                            enabled,
                            lookup_key.clone(),
                        );
                    }
                    broadcast_extensions_status(true, &format!("Reloaded {name}"));
                    push_toast(state_rc, &format!("Reloaded {name}"));
                }
                Err(err) => {
                    broadcast_extensions_status(false, &err);
                    push_toast(state_rc, &format!("Reload failed: {err}"));
                }
            }
        }

        AppEvent::ExtensionOpenOptions { id } => {
            hide_overlay_if_open(state_rc);
            hide_extension_popup(state_rc);
            let url = state_rc
                .borrow()
                .extensions
                .iter()
                .find(|e| e.id == id)
                .and_then(|e| {
                    e.options_path
                        .as_deref()
                        .map(|p| format!("chrome-extension://{}/{}", e.id, p))
                });
            if let Some(u) = url {
                handle_event(state_rc, AppEvent::NewTab { url: u, activate: true });
            }
        }

        AppEvent::ExtensionCheckUpdates { manual } => {
            let (ext_dir, cws, last_chk) = {
                let st = state_rc.borrow();
                let list: Vec<(String, String)> = st
                    .extensions
                    .iter()
                    .filter_map(|e| {
                        e.source
                            .store_id()
                            .map(|sid| (sid.to_string(), e.version.clone()))
                    })
                    .collect();
                (
                    st.extensions_dir.clone(),
                    list,
                    st.extensions_last_update_check,
                )
            };
            crate::extensions::maybe_update_extensions_async(ext_dir, cws, last_chk, 0, manual);
        }

        AppEvent::ActivateExtensionAction {
            id,
            anchor_right_dip,
        } => {
            hide_overlay_if_open(state_rc);
            let toggle_close = {
                let st = state_rc.borrow();
                st.ext_popup_visible && st.ext_popup_ext_id.as_deref() == Some(id.as_str())
            };
            if toggle_close {
                hide_extension_popup(state_rc);
                return;
            }
            let (popup_url, trigger_url, options_url, is_enabled, active_profile, active_ctx, env_opt, popup_hwnd, need_recreate, existing_wv, existing_ctrl, owner_hwnd, dpi) = {
                let st = state_rc.borrow();
                if st.is_private {
                    return;
                }
                let Some(ext) = st.extensions.iter().find(|e| e.id == id) else {
                    return;
                };
                let popup_url = ext
                    .popup_path
                    .as_deref()
                    .map(|p| format!("chrome-extension://{}/{}", ext.id, p));
                let is_managed = !matches!(ext.source, crate::extensions::ExtensionSource::Unpacked);
                let has_trigger = is_managed
                    && std::path::Path::new(&ext.path)
                        .join("edgey_action_trigger.html")
                        .is_file();
                let trigger_url = if has_trigger {
                    Some(format!(
                        "chrome-extension://{}/edgey_action_trigger.html?extId={}",
                        ext.id, ext.id
                    ))
                } else {
                    None
                };
                let options_url = ext
                    .options_path
                    .as_deref()
                    .map(|p| format!("chrome-extension://{}/{}", ext.id, p));
                let active_prof = st
                    .tabs
                    .iter()
                    .find(|t| t.id == st.active_tab_id)
                    .and_then(|t| t.profile_name.clone());
                let active_ctx = build_active_tab_context_for_ext(&st);
                let need_recreate = st.ext_popup_webview.is_none()
                    || st.ext_popup_profile != active_prof
                    || !st
                        .ext_popup_controller
                        .as_ref()
                        .is_some_and(crate::webview::is_controller_alive)
                    || !st
                        .ext_popup_webview
                        .as_ref()
                        .is_some_and(crate::webview::is_webview_alive);
                (
                    popup_url,
                    trigger_url,
                    options_url,
                    ext.enabled,
                    active_prof,
                    active_ctx,
                    st.environment.clone(),
                    st.ext_popup_hwnd,
                    need_recreate,
                    st.ext_popup_webview.clone(),
                    st.ext_popup_controller.clone(),
                    st.hwnd,
                    st.dpi,
                )
            };
            if !is_enabled {
                handle_event(state_rc, AppEvent::OpenExtensions);
                return;
            }
            let (url, show_visible) = if let Some(u) = popup_url {
                (u, true)
            } else if let Some(tu) = trigger_url {
                (tu, false)
            } else {
                if let Some(opt_u) = options_url {
                    handle_event(state_rc, AppEvent::NewTab { url: opt_u, activate: true });
                } else {
                    handle_event(state_rc, AppEvent::OpenExtensions);
                }
                return;
            };
            if popup_hwnd.0.is_null() {
                return;
            }
            let (init_w, init_h) = (360.0_f32, 420.0_f32);
            let rect = compute_ext_popup_screen_rect(owner_hwnd, dpi, anchor_right_dip, init_w, init_h);
            let old_ctrl = {
                let mut st = state_rc.borrow_mut();
                if show_visible {
                    st.ext_popup_ext_id = Some(id);
                    st.ext_popup_anchor_right_dip = anchor_right_dip;
                    st.ext_popup_size_dip = (init_w, init_h);
                    st.ext_popup_visible = true;
                    st.ext_popup_opened_at = Instant::now();
                } else {
                    st.ext_popup_ext_id = None;
                    st.ext_popup_visible = false;
                }
                if need_recreate {
                    let prev = st.ext_popup_controller.take();
                    st.ext_popup_webview = None;
                    st.ext_popup_profile = active_profile.clone();
                    prev
                } else {
                    None
                }
            };
            if let Some(ctrl) = old_ctrl {
                unsafe {
                    let _ = ctrl.Close();
                }
            }
            if show_visible {
                crate::overlay::show_ext_popup_window(popup_hwnd, rect);
            } else {
                crate::overlay::hide_ext_popup_window(popup_hwnd);
                if let Some(ref ctrl) = existing_ctrl {
                    unsafe {
                        let _ = ctrl.SetIsVisible(false);
                    }
                }
            }
            if need_recreate {
                if let Some(env) = env_opt {
                    crate::webview::create_extension_popup_webview(
                        &env,
                        popup_hwnd,
                        owner_hwnd,
                        active_profile,
                        url,
                        active_ctx,
                        show_visible,
                    );
                } else {
                    recover_browser_process_exit(
                        state_rc,
                        "extension popup requested with no environment",
                        true,
                    );
                    return;
                }
            } else if let Some(wv) = existing_wv {
                if show_visible {
                    if let Some(ref ctrl) = existing_ctrl {
                        unsafe {
                            let _ = ctrl.SetIsVisible(true);
                        }
                    }
                }
                if !crate::webview::navigate_extension_popup_with_context(
                    popup_hwnd,
                    &wv,
                    &url,
                    &active_ctx,
                ) {
                    let dead_ctrl = {
                        let mut st = state_rc.borrow_mut();
                        st.ext_popup_webview = None;
                        st.ext_popup_controller.take()
                    };
                    if let Some(ctrl) = dead_ctrl {
                        unsafe {
                            let _ = ctrl.Close();
                        }
                    }
                    if let Some(env) = env_opt {
                        crate::webview::create_extension_popup_webview(
                            &env,
                            popup_hwnd,
                            owner_hwnd,
                            active_profile,
                            url,
                            active_ctx,
                            show_visible,
                        );
                    } else {
                        recover_browser_process_exit(
                            state_rc,
                            "extension popup navigate hit dead WebView2 with no environment",
                            true,
                        );
                        return;
                    }
                }
            }
            push_chrome_state(state_rc);
        }

        AppEvent::ExtensionActionFallback { id } => {
            let options_url = state_rc
                .borrow()
                .extensions
                .iter()
                .find(|e| e.id == id)
                .and_then(|e| {
                    e.options_path
                        .as_deref()
                        .map(|p| format!("chrome-extension://{}/{}", e.id, p))
                });
            if let Some(opt_u) = options_url {
                handle_event(
                    state_rc,
                    AppEvent::NewTab {
                        url: opt_u,
                        activate: true,
                    },
                );
            } else {
                handle_event(state_rc, AppEvent::OpenExtensions);
            }
        }

        AppEvent::ExtensionPopupReady {
            controller,
            webview,
        } => {
            let (popup_hwnd, visible) = {
                let mut st = state_rc.borrow_mut();
                st.ext_popup_controller = Some(controller.clone());
                st.ext_popup_webview = Some(webview);
                (st.ext_popup_hwnd, st.ext_popup_visible)
            };
            let mut rc = RECT::default();
            unsafe {
                let _ = GetClientRect(popup_hwnd, &mut rc);
                let _ = controller.SetBounds(rc);
                let _ = controller.SetIsVisible(visible);
            }
        }

        AppEvent::ExtensionPopupResize { width, height } => {
            let (visible, popup_hwnd, rect) = {
                let mut st = state_rc.borrow_mut();
                if !st.ext_popup_visible {
                    return;
                }
                st.ext_popup_size_dip = (width, height);
                let r = compute_ext_popup_screen_rect(
                    st.hwnd,
                    st.dpi,
                    st.ext_popup_anchor_right_dip,
                    width,
                    height,
                );
                (st.ext_popup_visible, st.ext_popup_hwnd, r)
            };
            if visible {
                crate::overlay::show_ext_popup_window(popup_hwnd, rect);
            }
        }

        AppEvent::HideExtensionPopup => {
            let opened_at = state_rc.borrow().ext_popup_opened_at;
            if opened_at.elapsed() >= std::time::Duration::from_millis(160) {
                hide_extension_popup(state_rc);
            }
        }

        AppEvent::OpenBrandMenu { x, y } => {
            show_brand_menu(state_rc, x, y);
        }

        AppEvent::NavigateInput(raw) => {
            hide_overlay_if_open(state_rc);
            state_rc.borrow_mut().speed_dial_ui.dismiss_transient_overlays();
            if crate::torrent::is_magnet_url(&raw) {
                handle_event(state_rc, AppEvent::AddTorrentSource(raw));
                return;
            }
            let (wv_opt, old_ctrl_to_close, target, active_id, env_is_none) = {
                let mut st = state_rc.borrow_mut();
                let env_none = st.environment.is_none();
                let target = resolve_input_with_keywords(&raw, &st.search_keywords);
                let active_id = st.active_tab_id;
                let Some(tab) = st.tabs.iter_mut().find(|t| t.id == active_id) else {
                    return;
                };
                tab.url = target.clone();
                tab.favicon_uri.clear();
                tab.upgraded_from_http = None;
                if target != VIEWER_URL {
                    tab.viewer_payload = None;
                }
                let new_origin = crate::cert::extract_https_origin(&target);
                if tab
                    .cert_info
                    .as_ref()
                    .is_some_and(|ci| new_origin.as_deref() != Some(ci.origin.as_str()))
                {
                    tab.cert_info = None;
                }
                tab.last_active_at = Instant::now();
                if target == NEWTAB_URL {
                    tab.title = default_title_for_url(&target);
                    tab.blocked_count = 0;
                    tab.blocked_breakdown.clear();
                    tab.blocked_domains.clear();
                    tab.is_loading = false;
                    tab.is_creating = false;
                    tab.creating_since = None;
                    tab.can_go_back = false;
                    tab.can_go_forward = false;
                    tab.awaiting_first_load = false;
                    tab.webview = None;
                    let old_ctrl = tab.controller.take();
                    (None, old_ctrl, target, active_id, env_none)
                } else {
                    if is_internal_url(&target) {
                        tab.title = default_title_for_url(&target);
                        tab.blocked_count = 0;
                        tab.blocked_breakdown.clear();
                        tab.blocked_domains.clear();
                    }
                    let stuck = tab.webview.is_none()
                        && tab.is_creating
                        && (tab.controller.is_none()
                            || tab
                                .creating_since
                                .is_some_and(|t| t.elapsed() >= std::time::Duration::from_secs(2)));
                    if stuck {
                        tab.is_creating = false;
                        tab.creating_since = None;
                    }
                    (tab.webview.clone(), None, target, active_id, env_none)
                }
            };
            if let Some(ctrl) = old_ctrl_to_close {
                unsafe {
                    let _ = ctrl.Close();
                }
            }
            if target == NEWTAB_URL {
                refresh_speed_dial_cache(state_rc);
                layout_webviews(state_rc);
            } else if let Some(wv) = wv_opt {
                if !crate::webview::navigate_tab(&wv, &target) {
                    recover_single_tab(
                        state_rc,
                        active_id,
                        "NavigateInput hit dead WebView2",
                        true,
                    );
                }
            } else if env_is_none {
                recover_browser_process_exit(
                    state_rc,
                    "NavigateInput with no WebView2 environment",
                    true,
                );
            } else {
                ensure_tab_loaded(state_rc, active_id);
                layout_webviews(state_rc);
            }
            push_chrome_state(state_rc);
            push_history_state(state_rc);
            save_session_now(state_rc);
        }

        AppEvent::GoBack => {
            let active_id = state_rc.borrow().active_tab_id;
            if let Some(wv) = active_webview(state_rc) {
                if !webview_go_back(&wv) {
                    recover_single_tab(state_rc, active_id, "GoBack hit dead WebView2", true);
                }
            }
        }

        AppEvent::GoForward => {
            let active_id = state_rc.borrow().active_tab_id;
            if let Some(wv) = active_webview(state_rc) {
                if !webview_go_forward(&wv) {
                    recover_single_tab(state_rc, active_id, "GoForward hit dead WebView2", true);
                }
            }
        }

        AppEvent::ReloadOrStop => {
            let info = {
                let st = state_rc.borrow();
                let active_id = st.active_tab_id;
                let has_env = st.environment.is_some();
                st.tabs
                    .iter()
                    .find(|t| t.id == active_id)
                    .map(|t| (active_id, t.webview.clone(), t.is_loading, t.url.clone(), has_env))
            };
            if let Some((active_id, wv_opt, loading, url, has_env)) = info {
                if url == NEWTAB_URL {
                    refresh_speed_dial_cache(state_rc);
                } else if let Some(wv) = wv_opt {
                    let ok = if loading {
                        webview_stop(&wv)
                    } else if url.starts_with("edgey://") {
                        crate::webview::navigate_tab(&wv, &url)
                    } else {
                        webview_reload(&wv)
                    };
                    if !ok {
                        recover_single_tab(
                            state_rc,
                            active_id,
                            "ReloadOrStop hit dead WebView2",
                            true,
                        );
                    }
                } else {
                    let stale_ctrl = {
                        let mut st = state_rc.borrow_mut();
                        st.tabs.iter_mut().find(|t| t.id == active_id).and_then(|t| {
                            t.is_creating = false;
                            t.creating_since = None;
                            t.sleep_state = TabSleepState::Active;
                            t.controller.take()
                        })
                    };
                    if let Some(ctrl) = stale_ctrl {
                        unsafe {
                            let _ = ctrl.Close();
                        }
                    }
                    if !has_env {
                        recover_browser_process_exit(
                            state_rc,
                            "ReloadOrStop with no WebView2 environment",
                            true,
                        );
                    } else {
                        ensure_tab_loaded(state_rc, active_id);
                        layout_webviews(state_rc);
                        push_chrome_state(state_rc);
                    }
                }
            }
        }

        AppEvent::Reload => {
            let info = {
                let st = state_rc.borrow();
                let active_id = st.active_tab_id;
                let has_env = st.environment.is_some();
                st.tabs
                    .iter()
                    .find(|t| t.id == active_id)
                    .map(|t| (active_id, t.webview.clone(), t.url.clone(), has_env))
            };
            if let Some((active_id, wv_opt, url, has_env)) = info {
                if url == NEWTAB_URL {
                    refresh_speed_dial_cache(state_rc);
                } else if let Some(wv) = wv_opt {
                    let ok = if url.starts_with("edgey://") {
                        crate::webview::navigate_tab(&wv, &url)
                    } else {
                        webview_reload(&wv)
                    };
                    if !ok {
                        recover_single_tab(state_rc, active_id, "Reload hit dead WebView2", true);
                    }
                } else {
                    let stale_ctrl = {
                        let mut st = state_rc.borrow_mut();
                        st.tabs.iter_mut().find(|t| t.id == active_id).and_then(|t| {
                            t.is_creating = false;
                            t.creating_since = None;
                            t.sleep_state = TabSleepState::Active;
                            t.controller.take()
                        })
                    };
                    if let Some(ctrl) = stale_ctrl {
                        unsafe {
                            let _ = ctrl.Close();
                        }
                    }
                    if !has_env {
                        recover_browser_process_exit(
                            state_rc,
                            "Reload with no WebView2 environment",
                            true,
                        );
                    } else {
                        ensure_tab_loaded(state_rc, active_id);
                        layout_webviews(state_rc);
                        push_chrome_state(state_rc);
                    }
                }
            }
        }

        AppEvent::Stop => {
            let active_id = state_rc.borrow().active_tab_id;
            if let Some(wv) = active_webview(state_rc) {
                if !webview_stop(&wv) {
                    recover_single_tab(state_rc, active_id, "Stop hit dead WebView2", true);
                }
            }
        }

        AppEvent::ToggleDownloadsMenu => {
            if !just_closed(state_rc, OverlayMode::DownloadsMenu) {
                toggle_downloads_menu(state_rc);
            }
        }

        AppEvent::DownloadMenu(action) => run_download_action(state_rc, action),

        AppEvent::ToggleShieldMenu { anchor_right_dip } => {
            if just_closed(state_rc, OverlayMode::ShieldMenu) {
                return;
            }
            show_shield_menu(state_rc, anchor_right_dip);
        }

        AppEvent::ToggleSiteInfoMenu { anchor_left_dip } => {
            if just_closed(state_rc, OverlayMode::SiteInfoMenu) {
                return;
            }
            show_site_info_menu(state_rc, anchor_left_dip);
        }

        AppEvent::SiteInfoShowPage(page) => {
            set_site_info_page(state_rc, page);
        }

        AppEvent::SiteInfoSetPermission { kind, state } => {
            let target = {
                let st = state_rc.borrow();
                st.tabs
                    .iter()
                    .find(|t| t.id == st.active_tab_id)
                    .and_then(|t| Some((t.webview.clone()?, crate::permissions::origin_of(&t.url)?, st.hwnd, t.id)))
            };
            if let Some((wv, origin, owner, tab_id)) = target {
                let list_from = wv.clone();
                crate::permissions::set(&wv, &origin, kind, state, move |_| {
                    crate::permissions::list(&list_from, move |items| {
                        enqueue_event_for(owner, AppEvent::SitePermissionsLoaded { tab_id, items });
                    });
                });
            }
        }

        AppEvent::SitePermissionsLoaded { tab_id, items } => {
            {
                let mut st = state_rc.borrow_mut();
                let origin = st
                    .tabs
                    .iter()
                    .find(|t| t.id == tab_id && t.id == st.active_tab_id)
                    .and_then(|t| crate::permissions::origin_of(&t.url));
                if let Some(origin) = origin {
                    st.site_info_permissions =
                        Some(items.into_iter().filter(|p| p.origin == origin).collect());
                }
            }
            refresh_site_info_if_open(state_rc);
            push_site_permissions(state_rc);
        }

        AppEvent::SettingsSetPermission { tab_id, origin, kind, state } => {
            let target = {
                let st = state_rc.borrow();
                st.tabs
                    .iter()
                    .find(|t| t.id == tab_id)
                    .and_then(|t| Some((t.webview.clone()?, st.hwnd)))
            };
            if let Some((wv, owner)) = target {
                crate::permissions::set(&wv, &origin, &kind, state, move |_| {
                    enqueue_event_for(owner, AppEvent::SettingsLoadPermissions);
                });
            }
        }

        AppEvent::SettingsLoadPermissions => push_site_permissions(state_rc),

        AppEvent::SettingsSetPermissionBlocked { kind, blocked } => {
            {
                let mut st = state_rc.borrow_mut();
                st.config.blocked_permissions.retain(|k| *k != kind);
                if blocked && crate::permissions::KINDS.iter().any(|k| k.0 == kind) {
                    st.config.blocked_permissions.push(kind);
                }
                st.config.save(&st.config_path);
            }
            sync_settings_across_windows(state_rc);
            broadcast_settings_state(state_rc);
        }

        AppEvent::SiteInfoCopyCertFingerprint => {
            let fp = {
                let st = state_rc.borrow();
                match &st.site_info_cert_status {
                    crate::cert::SiteCertStatus::Loaded(ci) if !ci.sha256_fingerprint.is_empty() => {
                        Some(ci.sha256_fingerprint.clone())
                    }
                    _ => None,
                }
            };
            if let Some(fp) = fp {
                copy_to_clipboard(&fp);
                push_toast(state_rc, "Copied SHA-256 fingerprint");
            }
        }

        AppEvent::SiteInfoCopyCertPem => {
            let pem = {
                let st = state_rc.borrow();
                match &st.site_info_cert_status {
                    crate::cert::SiteCertStatus::Loaded(ci) if !ci.chain_der.is_empty() => {
                        Some(crate::cert::format_pem_chain(&ci.chain_der))
                    }
                    _ => None,
                }
            };
            if let Some(pem) = pem {
                copy_to_clipboard(&pem);
                push_toast(state_rc, "Copied certificate PEM");
            }
        }

        AppEvent::SiteInfoOpenSystemCertViewer => {
            let info = {
                let st = state_rc.borrow();
                match &st.site_info_cert_status {
                    crate::cert::SiteCertStatus::Loaded(ci) if !ci.chain_der.is_empty() => {
                        Some((ci.subject_cn.clone(), ci.chain_der.clone()))
                    }
                    _ => None,
                }
            };
            if let Some((title, chain_der)) = info {
                hide_overlay_if_open(state_rc);
                crate::cert::open_windows_cert_dialog(title, chain_der);
            }
        }

        AppEvent::TabCertificateLoaded {
            tab_id,
            origin,
            info,
        } => {
            let mut need_refresh = false;
            {
                let mut st = state_rc.borrow_mut();
                if let Some(mut new_ci) = info.map(|b| *b) {
                    if let Some(tab) = st.tabs.iter_mut().find(|t| t.id == tab_id) {
                        if let Some(ref prev) = tab.cert_info {
                            if prev.origin.eq_ignore_ascii_case(&origin) {
                                if new_ci.tls_protocol.is_empty() {
                                    new_ci.tls_protocol = prev.tls_protocol.clone();
                                }
                                if new_ci.tls_cipher.is_empty() {
                                    new_ci.tls_cipher = prev.tls_cipher.clone();
                                }
                                if new_ci.tls_key_exchange.is_empty() {
                                    new_ci.tls_key_exchange = prev.tls_key_exchange.clone();
                                }
                            }
                        }
                        tab.cert_info = Some(new_ci.clone());
                    }
                    if st.active_tab_id == tab_id && st.overlay_mode == OverlayMode::SiteInfoMenu {
                        let cur_matches = st
                            .tabs
                            .iter()
                            .find(|t| t.id == tab_id)
                            .and_then(|t| crate::cert::extract_https_origin(&t.url))
                            .is_some_and(|o| o.eq_ignore_ascii_case(&origin));
                        if cur_matches {
                            st.site_info_cert_status =
                                crate::cert::SiteCertStatus::Loaded(Box::new(new_ci));
                            need_refresh = true;
                        }
                    }
                } else if st.active_tab_id == tab_id
                    && st.overlay_mode == OverlayMode::SiteInfoMenu
                    && matches!(st.site_info_cert_status, crate::cert::SiteCertStatus::Loading)
                {
                    st.site_info_cert_status =
                        crate::cert::SiteCertStatus::Unavailable("Certificate unavailable".to_string());
                    need_refresh = true;
                }
            }
            if need_refresh {
                refresh_site_info_if_open(state_rc);
            }
        }

        AppEvent::TabCertificateTlsUpdated {
            tab_id,
            origin,
            tls_protocol,
            tls_cipher,
            tls_key_exchange,
            unavailable_if_missing,
        } => {
            let mut need_refresh = false;
            {
                let mut st = state_rc.borrow_mut();
                let updated_ci = if let Some(tab) = st.tabs.iter_mut().find(|t| t.id == tab_id) {
                    if let Some(ref mut ci) = tab.cert_info {
                        if ci.origin.eq_ignore_ascii_case(&origin) {
                            if !tls_protocol.is_empty() {
                                ci.tls_protocol = tls_protocol;
                            }
                            if !tls_cipher.is_empty() {
                                ci.tls_cipher = tls_cipher;
                            }
                            if !tls_key_exchange.is_empty() {
                                ci.tls_key_exchange = tls_key_exchange;
                            }
                            Some(ci.clone())
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                } else {
                    None
                };
                if st.active_tab_id == tab_id && st.overlay_mode == OverlayMode::SiteInfoMenu {
                    if let Some(ci) = updated_ci {
                        st.site_info_cert_status =
                            crate::cert::SiteCertStatus::Loaded(Box::new(ci));
                        need_refresh = true;
                    } else if unavailable_if_missing
                        && matches!(st.site_info_cert_status, crate::cert::SiteCertStatus::Loading)
                    {
                        st.site_info_cert_status = crate::cert::SiteCertStatus::Unavailable(
                            "Certificate details unavailable".to_string(),
                        );
                        need_refresh = true;
                    }
                }
            }
            if need_refresh {
                refresh_site_info_if_open(state_rc);
            }
        }

        AppEvent::ToggleSiteHttpsException => {
            let info = {
                let mut st = state_rc.borrow_mut();
                let host = st
                    .tabs
                    .iter()
                    .find(|t| t.id == st.active_tab_id)
                    .filter(|t| t.url.starts_with("http://") || t.url.starts_with("https://"))
                    .map(|t| extract_host(&t.url))
                    .unwrap_or_default();
                if host.is_empty() {
                    None
                } else {
                    let allowed_http = st.config.toggle_https_exception(&host);
                    let list = st.config.https_exceptions.clone();
                    st.config.save(&st.config_path);
                    Some((host, allowed_http, list))
                }
            };
            if let Some((host, allowed_http, list)) = info {
                for w in all_window_states() {
                    if let Ok(mut s) = w.try_borrow_mut() {
                        s.config.https_exceptions = list.clone();
                    }
                }
                push_toast(
                    state_rc,
                    &if allowed_http {
                        format!("Allowed HTTP on {host}")
                    } else {
                        format!("HTTPS-Only restored for {host}")
                    },
                );
                broadcast_settings_state(state_rc);
                refresh_site_info_if_open(state_rc);
            }
        }

        AppEvent::ShieldAllowDomain(domain) => {
            hide_overlay_if_open(state_rc);
            let wv_opt = {
                let mut st = state_rc.borrow_mut();
                let allowed = st.adblock.allow_domain(&domain);
                if allowed.is_none() {
                    return;
                }
                let active_id = st.active_tab_id;
                let wv = st.tabs.iter_mut().find(|t| t.id == active_id).and_then(|t| {
                    t.blocked_domains.remove(&domain.to_ascii_lowercase());
                    if t.url.starts_with("http://") || t.url.starts_with("https://") {
                        t.webview.clone()
                    } else {
                        None
                    }
                });
                wv
            };
            if let Some(wv) = wv_opt {
                webview_reload(&wv);
            }
            push_toast(state_rc, &format!("Allowed {domain}"));
            push_chrome_state(state_rc);
            broadcast_settings_state(state_rc);
        }

        AppEvent::OpenAdblockSettings => {
            handle_event(state_rc, AppEvent::OpenSettingsSection("adblock".to_string()));
        }

        AppEvent::OpenSettingsSection(section) => {
            hide_overlay_if_open(state_rc);
            // A page that is already open is told directly; a new one asks once it has loaded.
            let open_page = {
                let mut st = state_rc.borrow_mut();
                let open_page = st
                    .tabs
                    .iter()
                    .find(|t| t.url == SETTINGS_URL)
                    .and_then(|t| t.webview.clone());
                st.pending_settings_section = open_page.is_none().then(|| section.clone());
                open_page
            };
            open_or_focus_internal_tab(state_rc, SETTINGS_URL);
            if let Some(wv) = open_page {
                let json = serde_json::json!({
                    "type": "open_settings_section",
                    "section": section,
                })
                .to_string();
                post_json_to_webview(&wv, &json);
            }
        }

        AppEvent::CloseDuplicateTabs => {
            hide_overlay_if_open(state_rc);
            let dup_ids = {
                let st = state_rc.borrow();
                find_duplicate_tab_ids(&st.tabs, st.active_workspace_id, st.active_tab_id)
            };
            if dup_ids.is_empty() {
                push_toast(state_rc, "No duplicate tabs in active workspace");
                return;
            }
            let count = dup_ids.len();
            for id in dup_ids {
                handle_event(state_rc, AppEvent::CloseTab(Some(id)));
            }
            let suffix = if count == 1 { "" } else { "s" };
            push_toast(state_rc, &format!("Closed {count} duplicate tab{suffix}"));
        }

        AppEvent::SettingsSetGesturesEnabled(enabled) => {
            {
                let mut st = state_rc.borrow_mut();
                st.config.gestures_enabled = enabled;
                st.config.save(&st.config_path);
            }
            let mut webviews: Vec<ICoreWebView2> = Vec::new();
            for w in all_window_states() {
                if let Ok(mut s) = w.try_borrow_mut() {
                    s.config.gestures_enabled = enabled;
                    for t in &s.tabs {
                        if let Some(ref wv) = t.webview {
                            webviews.push(wv.clone());
                        }
                    }
                }
            }
            for wv in webviews {
                crate::webview::set_gestures_enabled(&wv, enabled);
            }
            broadcast_settings_state(state_rc);
            push_toast(
                state_rc,
                if enabled {
                    "Mouse gestures enabled"
                } else {
                    "Mouse gestures disabled"
                },
            );
        }

        AppEvent::SettingsSetCookieBanners(enabled) => {
            let (filters_dir, adblock) = {
                let mut st = state_rc.borrow_mut();
                st.config.adblock_block_cookie_banners = enabled;
                st.config.save(&st.config_path);
                st.adblock.set_cookie_banners_enabled(enabled);
                (st.filters_dir.clone(), st.adblock.clone())
            };
            for w in all_window_states() {
                if let Ok(mut s) = w.try_borrow_mut() {
                    s.config.adblock_block_cookie_banners = enabled;
                }
            }
            let missing = crate::adblock::COOKIE_FILTER_LISTS.iter().any(|(name, _)| {
                std::fs::metadata(filters_dir.join(name))
                    .map(|m| m.len() == 0)
                    .unwrap_or(true)
            });
            if enabled && missing {
                download_easylist_async(filters_dir, adblock, true);
            } else {
                adblock.reload_async();
            }
            broadcast_settings_state(state_rc);
        }

        AppEvent::SettingsRemoveAllowedDomain(domain) => {
            state_rc.borrow().adblock.remove_allowed_domain(&domain);
            broadcast_settings_state(state_rc);
        }

        AppEvent::ToggleShield => {
            hide_overlay_if_open(state_rc);
            let tab_only = {
                let st = state_rc.borrow();
                let host = st
                    .tabs
                    .iter()
                    .find(|t| t.id == st.active_tab_id)
                    .map(|t| extract_host(&t.url))
                    .unwrap_or_default();
                // A host that is already stored as paused can be resumed without a new trace.
                in_private_context(&st) && !host.is_empty() && st.adblock.is_host_enabled(&host)
            };
            if tab_only {
                // Pausing a site stores its host, so private browsing pauses just this tab.
                handle_event(state_rc, AppEvent::ToggleShieldForTab);
                return;
            }
            let wv_sync = {
                let st = state_rc.borrow();
                let active = st.tabs.iter().find(|t| t.id == st.active_tab_id);
                if let Some(tab) = active {
                    let host = extract_host(&tab.url);
                    if !host.is_empty() {
                        let enabled = st.adblock.toggle_host(&host);
                        let paused = !st.adblock.is_enabled_for(tab.id, &host);
                        Some((tab.webview.clone(), host, enabled, paused))
                    } else {
                        None
                    }
                } else {
                    None
                }
            };
            if let Some((wv_opt, host, enabled, paused)) = wv_sync {
                persist_adblock_paused_hosts_across_windows(state_rc);
                if let Some(wv) = wv_opt {
                    crate::webview::set_popup_shield_paused(&wv, paused);
                    webview_reload(&wv);
                }
                if enabled {
                    push_toast(state_rc, &format!("Adblock resumed for {host}"));
                } else {
                    push_toast(state_rc, &format!("Adblock paused for {host}"));
                }
            }
            push_chrome_state(state_rc);
            broadcast_settings_state(state_rc);
        }

        AppEvent::ToggleShieldForTab => {
            hide_overlay_if_open(state_rc);
            let wv_sync = {
                let st = state_rc.borrow();
                st.tabs.iter().find(|t| t.id == st.active_tab_id).map(|tab| {
                    let host = extract_host(&tab.url);
                    let enabled = st.adblock.toggle_tab(tab.id);
                    let paused = !st.adblock.is_enabled_for(tab.id, &host);
                    let is_http = tab.url.starts_with("http://") || tab.url.starts_with("https://");
                    (tab.webview.clone(), is_http, enabled, paused)
                })
            };
            if let Some((wv_opt, is_http, enabled, paused)) = wv_sync {
                if let Some(wv) = wv_opt {
                    crate::webview::set_popup_shield_paused(&wv, paused);
                    if is_http {
                        webview_reload(&wv);
                    }
                }
                if enabled {
                    push_toast(state_rc, "Adblock resumed for this tab");
                } else {
                    push_toast(state_rc, "Adblock paused for this tab");
                }
            }
            push_chrome_state(state_rc);
        }

        AppEvent::ToggleMute(tab_id) => {
            let target = {
                let mut st = state_rc.borrow_mut();
                st.tabs.iter_mut().find(|t| t.id == tab_id).map(|t| {
                    t.is_muted = !t.is_muted;
                    (t.webview.clone(), t.is_muted)
                })
            };
            if let Some((Some(wv), muted)) = target {
                set_controller_muted(&wv, muted);
            }
            push_chrome_state(state_rc);
        }

        AppEvent::ToggleBookmark => {
            let msg = {
                let st = state_rc.borrow();
                let Some(tab) = st.tabs.iter().find(|t| t.id == st.active_tab_id) else {
                    return;
                };
                if !tab.url.starts_with("http://") && !tab.url.starts_with("https://") {
                    None
                } else if st.storage.toggle_bookmark(&tab.url, &tab.title) {
                    Some("Bookmarked")
                } else {
                    Some("Bookmark removed")
                }
            };
            if let Some(text) = msg {
                push_toast(state_rc, text);
                push_bookmarks_state(state_rc);
            }
        }

        AppEvent::OpenFind => {
            show_find_overlay(state_rc);
        }

        AppEvent::FindQuery { query, backwards } => {
            if let Some(wv) = active_webview(state_rc) {
                execute_find_in_page(&wv, &query, backwards);
            }
        }

        AppEvent::ZoomDelta(delta) => {
            let res = {
                let mut st = state_rc.borrow_mut();
                let active_id = st.active_tab_id;
                let info = st.tabs.iter_mut().find(|t| t.id == active_id).and_then(|t| {
                    let next = ((t.zoom_factor + delta) * 10.0).round() / 10.0;
                    t.zoom_factor = next.clamp(0.5, 3.0);
                    let host = if !t.is_guest()
                        && (t.url.starts_with("http://") || t.url.starts_with("https://"))
                    {
                        extract_host(&t.url)
                    } else {
                        String::new()
                    };
                    t.controller.clone().map(|c| (c, t.zoom_factor, host))
                });
                if let Some((_, z, ref host)) = info {
                    if !host.is_empty() && !st.is_private {
                        st.storage.set_site_zoom(host, z);
                    }
                }
                info
            };
            if let Some((ctrl, z, _)) = res {
                set_controller_zoom(&ctrl, z);
                push_toast(state_rc, &format!("Zoom {}%", (z * 100.0).round() as i32));
            }
            refresh_site_info_if_open(state_rc);
        }

        AppEvent::ZoomReset => {
            let res = {
                let mut st = state_rc.borrow_mut();
                let active_id = st.active_tab_id;
                let info = st.tabs.iter_mut().find(|t| t.id == active_id).and_then(|t| {
                    t.zoom_factor = 1.0;
                    let host = if !t.is_guest()
                        && (t.url.starts_with("http://") || t.url.starts_with("https://"))
                    {
                        extract_host(&t.url)
                    } else {
                        String::new()
                    };
                    t.controller.clone().map(|c| (c, host))
                });
                if let Some((_, ref host)) = info {
                    if !host.is_empty() && !st.is_private {
                        st.storage.set_site_zoom(host, 1.0);
                    }
                }
                info
            };
            if let Some((ctrl, _)) = res {
                set_controller_zoom(&ctrl, 1.0);
                push_toast(state_rc, "Zoom 100%");
            }
            refresh_site_info_if_open(state_rc);
        }

        // --- Internal Pages ---
        AppEvent::HistoryReady => {
            push_history_state(state_rc);
        }

        AppEvent::HistoryDeleteUrl(url) => {
            state_rc.borrow().storage.delete_history_url(&url);
            push_history_state(state_rc);
        }

        AppEvent::HistoryClearAll => {
            state_rc.borrow().storage.clear_history();
            push_history_state(state_rc);
            broadcast_speed_dial(state_rc);
            push_toast(state_rc, "History cleared");
        }

        AppEvent::BookmarksReady => {
            push_bookmarks_state(state_rc);
        }

        AppEvent::BookmarksUpsert { url, title, folder } => {
            state_rc.borrow().storage.upsert_bookmark(&url, &title, &folder);
            push_bookmarks_state(state_rc);
        }

        AppEvent::BookmarksDeleteUrl(url) => {
            state_rc.borrow().storage.delete_bookmark_url(&url);
            push_bookmarks_state(state_rc);
        }

        AppEvent::SaveForLater => {
            let target = active_site_url(state_rc).and_then(|_| {
                let st = state_rc.borrow();
                let tab = st.tabs.iter().find(|t| t.id == st.active_tab_id)?;
                Some((tab.webview.clone()?, st.hwnd, tab.id))
            });
            let Some((wv, owner, tab_id)) = target else {
                push_toast(state_rc, "Only web pages can be saved for later");
                return;
            };
            push_toast(state_rc, "Saving this page…");
            crate::read_later::capture(&wv, move |res| {
                enqueue_event_for(
                    owner,
                    AppEvent::SavedForLater {
                        tab_id,
                        result: res.map(Box::new),
                    },
                );
            });
        }

        AppEvent::SavedForLater { tab_id, result } => {
            let is_site = |url: &str| url.starts_with("http://") || url.starts_with("https://");
            let saved = result.and_then(|a| {
                if !is_site(&a.url) {
                    return Err("The page changed".to_string());
                }
                state_rc.borrow().storage.save_article(&a)?;
                Ok(a.text.chars().count())
            });
            match saved {
                Ok(chars) => {
                    let text = if chars < 200 {
                        "Saved, but this page has almost no text to read"
                    } else {
                        "Saved for later"
                    };
                    push_toast_with_action(state_rc, text, Some("Open"), Some("read_later"));
                    push_read_later_changed(state_rc);
                }
                Err(e) => {
                    crate::webview::log_webview_error(&format!("Save for later, tab {tab_id}: {e}"));
                    push_toast(state_rc, "This page could not be saved");
                }
            }
        }

        AppEvent::ReadLaterList { tab_id, query } => {
            let (wv, payload) = {
                let mut st = state_rc.borrow_mut();
                let Some(wv) = st
                    .tabs
                    .iter()
                    .find(|t| t.id == tab_id && t.url == READ_LATER_URL)
                    .and_then(|t| t.webview.clone())
                else {
                    return;
                };
                let open = st.read_later_open.take();
                let payload = serde_json::json!({
                    "type": "read_later_list",
                    "items": st.storage.list_articles(&query, 1000),
                    "query": query,
                    "open": open,
                    "motionMode": st.config.motion_mode.as_str(),
                });
                (wv, payload.to_string())
            };
            post_json_to_webview(&wv, &payload);
        }

        AppEvent::ReadLaterGet { tab_id, url } => {
            let (wv, payload) = {
                let st = state_rc.borrow();
                let wv = st
                    .tabs
                    .iter()
                    .find(|t| t.id == tab_id && t.url == READ_LATER_URL)
                    .and_then(|t| t.webview.clone());
                let (Some(wv), Some((html, images))) = (wv, st.storage.article_content(&url)) else {
                    return;
                };
                let payload = serde_json::json!({
                    "type": "read_later_article",
                    "url": url,
                    "html": html,
                    "images": images,
                });
                (wv, payload.to_string())
            };
            post_json_to_webview(&wv, &payload);
        }

        AppEvent::ReadLaterDelete(url) => {
            state_rc.borrow().storage.delete_article(&url);
            push_read_later_changed(state_rc);
        }

        AppEvent::ReadLaterSetRead { url, read } => {
            state_rc.borrow().storage.set_article_read(&url, read);
            push_read_later_changed(state_rc);
        }

        AppEvent::TogglePictureInPicture => {
            let target = {
                let st = state_rc.borrow();
                // A floating video is closed from any tab.
                st.tabs
                    .iter()
                    .find(|t| t.in_pip && t.webview.is_some())
                    .or_else(|| st.tabs.iter().find(|t| t.id == st.active_tab_id))
                    .and_then(|t| Some((t.webview.clone()?, t.id, st.hwnd)))
            };
            let Some((wv, tab_id, owner)) = target else {
                push_toast(state_rc, "There is no video on this page");
                return;
            };
            crate::webview::toggle_picture_in_picture(&wv, move |result| {
                enqueue_event_for(owner, AppEvent::PictureInPictureDone { tab_id, result });
            });
        }

        AppEvent::PictureInPictureDone { tab_id, result } => {
            let message = match result.as_str() {
                "open" | "closed" => {
                    let open = result == "open";
                    handle_event(state_rc, AppEvent::PictureInPictureChanged { tab_id, open });
                    return;
                }
                "frame" => "Right-click the video and pick Picture in picture",
                "refused" => "This video can't float",
                _ => "There is no video on this page",
            };
            push_toast(state_rc, message);
        }

        AppEvent::PictureInPictureChanged { tab_id, open } => {
            let mut st = state_rc.borrow_mut();
            if let Some(tab) = st.tabs.iter_mut().find(|t| t.id == tab_id) {
                tab.in_pip = open;
            }
        }

        AppEvent::TranslatePage => {
            let language = {
                let st = state_rc.borrow();
                crate::translate::target_language(&st.config.translate_language)
            };
            let url = active_site_url(state_rc).unwrap_or_default();
            match crate::translate::page_url(&url, &language) {
                Ok(url) => handle_event(state_rc, AppEvent::NewTab { url, activate: true }),
                Err(message) => push_toast(state_rc, message),
            }
        }

        AppEvent::TranslateText(Some(text)) => {
            if text.trim().is_empty() {
                push_toast(state_rc, "Select some text to translate first");
                return;
            }
            let (url, shortened) = {
                let st = state_rc.borrow();
                let language = crate::translate::target_language(&st.config.translate_language);
                crate::translate::text_url(&text, &language)
            };
            handle_event(state_rc, AppEvent::NewTab { url, activate: true });
            if shortened {
                push_toast(state_rc, "Only the start of the text fits in a translation");
            }
        }

        AppEvent::TranslateText(None) => {
            let target = active_webview(state_rc).map(|wv| (wv, state_rc.borrow().hwnd));
            let Some((wv, owner)) = target else {
                push_toast(state_rc, "Select some text to translate first");
                return;
            };
            crate::webview::read_selected_text(&wv, move |text| {
                enqueue_event_for(owner, AppEvent::TranslateText(Some(text)));
            });
        }

        AppEvent::SettingsSetTranslateLanguage(language) => {
            if !language.chars().all(|c| c.is_ascii_alphabetic() || c == '-') || language.len() > 8 {
                return;
            }
            {
                let mut st = state_rc.borrow_mut();
                st.config.translate_language = language;
                st.config.save(&st.config_path);
            }
            sync_settings_across_windows(state_rc);
            broadcast_settings_state(state_rc);
        }

        AppEvent::PasswordsReady => {
            push_passwords_state(state_rc);
        }

        AppEvent::SidebarRevealDownload(path) => {
            use std::os::windows::process::CommandExt;
            let fallback = crate::downloads::options().dir;
            match resolve_explorer_reveal_target(&path, &fallback) {
                Some(ExplorerRevealTarget::SelectFile(p)) => {
                    let clean = p.to_string_lossy().replace('"', "");
                    let _ = Command::new("explorer.exe")
                        .raw_arg(format!("/select,\"{clean}\""))
                        .spawn();
                }
                Some(ExplorerRevealTarget::OpenDir(dir)) => {
                    let _ = Command::new("explorer.exe").arg(&dir).spawn();
                }
                None => {}
            }
        }

        // --- Settings ---
        AppEvent::SettingsReady => {
            broadcast_settings_state(state_rc);
            push_site_permissions(state_rc);
            let pending_css = {
                let mut st = state_rc.borrow_mut();
                st.pending_settings_css_host.take().map(|host| {
                    let css = st
                        .storage
                        .get_site_prefs(&host)
                        .map(|p| p.custom_css)
                        .unwrap_or_default();
                    let targets: Vec<ICoreWebView2> = st
                        .tabs
                        .iter()
                        .filter(|t| t.url == SETTINGS_URL)
                        .filter_map(|t| t.webview.clone())
                        .collect();
                    (host, css, targets)
                })
            };
            if let Some((host, css, targets)) = pending_css {
                if let Ok(json) = serde_json::to_string(&serde_json::json!({
                    "type": "open_site_css",
                    "host": host,
                    "css": css,
                })) {
                    for wv in targets {
                        post_json_to_webview(&wv, &json);
                    }
                }
            }
            let pending_sec = {
                let mut st = state_rc.borrow_mut();
                st.pending_settings_section.take().map(|sec| {
                    let targets: Vec<ICoreWebView2> = st
                        .tabs
                        .iter()
                        .filter(|t| t.url == SETTINGS_URL)
                        .filter_map(|t| t.webview.clone())
                        .collect();
                    (sec, targets)
                })
            };
            if let Some((sec, targets)) = pending_sec {
                if let Ok(json) = serde_json::to_string(&serde_json::json!({
                    "type": "open_settings_section",
                    "section": sec,
                })) {
                    for wv in targets {
                        post_json_to_webview(&wv, &json);
                    }
                }
            }
        }

        AppEvent::SettingsSaveDownloads {
            ask,
            torrent_down_kbps,
            torrent_up_kbps,
            torrent_seeding,
            torrent_peers,
        } => {
            {
                let mut st = state_rc.borrow_mut();
                st.config.download_ask = ask;
                st.config.torrent_down_kbps = torrent_down_kbps;
                st.config.torrent_up_kbps = torrent_up_kbps;
                st.config.torrent_seeding = torrent_seeding;
                st.config.torrent_peers = torrent_peers;
                st.config.save(&st.config_path);
            }
            sync_settings_across_windows(state_rc);
            broadcast_settings_state(state_rc);
            push_downloads_state(state_rc);
        }

        AppEvent::SettingsPickFolder { torrents } => {
            let owner = state_rc.borrow().hwnd;
            let now = crate::downloads::options();
            let (title, start) = if torrents {
                ("Save torrents in", now.torrent_dir)
            } else {
                ("Save downloads in", now.dir)
            };
            if let Some(dir) = crate::downloads::pick_folder(owner, title, Some(&start)) {
                save_download_folder(state_rc, torrents, dir.to_string_lossy().into_owned());
            }
        }

        AppEvent::SettingsPickSyncFolder { tab_id } => {
            let owner = state_rc.borrow().hwnd;
            let start = std::env::var_os("OneDrive").map(PathBuf::from);
            let title = "Folder that all your PCs share";
            if let Some(dir) = crate::downloads::pick_folder(owner, title, start.as_deref()) {
                post_to_tab(
                    state_rc,
                    tab_id,
                    &serde_json::json!({
                        "type": "sync_folder",
                        "folder": dir.to_string_lossy(),
                        "used": crate::sync::has_sync_files(&dir),
                    }),
                );
            }
        }

        AppEvent::SettingsSuggestPassphrase { tab_id } => {
            post_to_tab(
                state_rc,
                tab_id,
                &serde_json::json!({
                    "type": "sync_passphrase",
                    "text": crate::sync::suggest_passphrase(),
                }),
            );
        }

        AppEvent::SettingsTurnOnSync { folder, passphrase } => {
            crate::sync::turn_on(sync_paths(), PathBuf::from(folder), passphrase);
            broadcast_settings_state(state_rc);
        }

        AppEvent::SettingsTurnOffSync => {
            crate::sync::turn_off(&state_rc.borrow().storage);
            broadcast_settings_state(state_rc);
        }

        AppEvent::SettingsSyncNow => {
            start_sync(state_rc);
            broadcast_settings_state(state_rc);
        }

        AppEvent::SyncFinished(result) => finish_sync(state_rc, result),

        AppEvent::SettingsResetFolder { torrents } => {
            save_download_folder(state_rc, torrents, String::new());
        }

        AppEvent::SettingsSaveConfig {
            https_only,
            doh_preset,
            doh_custom_url,
            soft_min,
            deep_min,
            require_hello,
            auto_lock_min,
            motion_mode,
            strip_tracking_params,
        } => {
            {
                let mut st = state_rc.borrow_mut();
                st.config.https_only = https_only;
                st.config.doh_preset = doh_preset;
                st.config.doh_custom_url = doh_custom_url;
                st.config.hibernation_soft_minutes = soft_min;
                st.config.hibernation_deep_minutes = deep_min;
                st.config.vault_require_windows_hello = require_hello;
                st.config.vault_auto_lock_minutes = auto_lock_min;
                st.config.motion_mode = motion_mode;
                st.config.strip_tracking_params = strip_tracking_params;
                st.config.save(&st.config_path);
            }
            sync_settings_across_windows(state_rc);
            broadcast_settings_state(state_rc);
            push_chrome_state(state_rc);
            push_history_state(state_rc);
            push_bookmarks_state(state_rc);
            push_passwords_state(state_rc);
            broadcast_speed_dial(state_rc);
            push_downloads_state(state_rc);
        }

        AppEvent::SettingsRemoveHttpsException(host) => {
            {
                let mut st = state_rc.borrow_mut();
                st.config
                    .https_exceptions
                    .retain(|h| !h.eq_ignore_ascii_case(&host));
                st.config.save(&st.config_path);
            }
            sync_settings_across_windows(state_rc);
            broadcast_settings_state(state_rc);
        }

        AppEvent::SettingsSaveGestures(gestures) => {
            {
                let mut st = state_rc.borrow_mut();
                st.gestures = gestures;
                st.gestures.save(&default_gestures_path());
            }
            sync_settings_across_windows(state_rc);
            broadcast_settings_state(state_rc);
        }

        AppEvent::SettingsResetGestures => {
            {
                let mut st = state_rc.borrow_mut();
                st.gestures = GestureConfig::default();
                st.gestures.save(&default_gestures_path());
            }
            sync_settings_across_windows(state_rc);
            broadcast_settings_state(state_rc);
        }

        AppEvent::SettingsUpsertKeyword {
            keyword,
            name,
            url_template,
        } => {
            {
                let mut st = state_rc.borrow_mut();
                st.storage
                    .upsert_search_keyword(&keyword, &name, &url_template);
                st.search_keywords = st.storage.list_search_keywords();
            }
            broadcast_settings_state(state_rc);
        }

        AppEvent::SettingsDeleteKeyword(keyword) => {
            {
                let mut st = state_rc.borrow_mut();
                st.storage.delete_search_keyword(&keyword);
                st.search_keywords = st.storage.list_search_keywords();
            }
            broadcast_settings_state(state_rc);
        }

        AppEvent::SettingsResumeHost(host) => {
            {
                let st = state_rc.borrow();
                if !st.adblock.is_host_enabled(&host) {
                    st.adblock.toggle_host(&host);
                }
            }
            persist_adblock_paused_hosts_across_windows(state_rc);
            push_chrome_state(state_rc);
            broadcast_settings_state(state_rc);
        }

        AppEvent::SettingsUpdateFilters => {
            let (dir, adblock) = {
                let st = state_rc.borrow();
                (st.filters_dir.clone(), st.adblock.clone())
            };
            download_easylist_async(dir, adblock, true);
        }

        AppEvent::AdblockListsDownloaded {
            ok,
            message,
            manual,
        } => {
            if ok {
                state_rc.borrow().adblock.apply_pending_engine_now();
            }
            broadcast_settings_state(state_rc);
            if manual || ok {
                broadcast_settings_status(state_rc, "adblockStatus", &message);
            }
        }

        AppEvent::SettingsImportBookmarks(browser_id) => {
            let Some(path) = find_bookmarks_path(&browser_id) else {
                broadcast_settings_status(state_rc, "importBmStatus", "Bookmark file not found.");
                return;
            };
            let Ok(text) = std::fs::read_to_string(&path) else {
                broadcast_settings_status(state_rc, "importBmStatus", "Could not read bookmarks.");
                return;
            };
            let entries = parse_chromium_bookmarks_json(&text);
            let mut added = 0usize;
            {
                let st = state_rc.borrow();
                for (title, url) in entries {
                    if st.storage.import_bookmark(&url, &title) {
                        added += 1;
                    }
                }
            }
            push_bookmarks_state(state_rc);
            broadcast_settings_status(
                state_rc,
                "importBmStatus",
                &format!("Imported {added} new bookmark(s)."),
            );
        }

        AppEvent::SettingsImportCsv(csv) => {
            let unlocked = state_rc.borrow().vault.is_unlocked();
            if !unlocked {
                handle_event(
                    state_rc,
                    AppEvent::VaultUnlockRequest(PendingVaultAction::ImportCsv(csv)),
                );
                return;
            }
            let entries = parse_passwords_csv(&csv);
            let mut imported = 0usize;
            {
                let mut st = state_rc.borrow_mut();
                st.vault.touch();
                for (url, user, pass) in entries {
                    if let Some(origin) = normalize_origin(&url) {
                        if let Ok((n, ct)) = st.vault.encrypt_password(&origin, &user, &pass) {
                            st.storage.upsert_vault_credential(&origin, &user, &n, &ct);
                            imported += 1;
                        }
                    }
                }
            }
            push_bookmarks_state(state_rc);
            push_passwords_state(state_rc);
            broadcast_settings_status(
                state_rc,
                "importPwStatus",
                &format!("Imported {imported} login(s)."),
            );
        }

        // --- Vault ---
        AppEvent::VaultUnlockRequest(pending_action) => {
            let require_hello = state_rc.borrow().config.vault_require_windows_hello
                && pending_action.requires_windows_hello();
            if require_hello {
                request_windows_hello_async(
                    "Unlock Edgey Password Manager".to_string(),
                    pending_action,
                );
            } else {
                handle_event(
                    state_rc,
                    AppEvent::VaultAuthCompleted {
                        ok: true,
                        pending_action,
                    },
                );
            }
        }

        AppEvent::VaultAuthCompleted { ok, pending_action } => {
            if !ok {
                push_toast(state_rc, "Vault unlock canceled");
                return;
            }
            let unlock_manager = pending_action.unlocks_manager();
            let res = {
                let mut st = state_rc.borrow_mut();
                let AppState {
                    ref mut vault,
                    ref storage,
                    ..
                } = *st;
                if unlock_manager {
                    vault.unlock_manager_with_dpapi(storage)
                } else {
                    vault.unlock_with_dpapi(storage)
                }
            };
            if let Err(err) = res {
                push_toast(state_rc, &format!("Vault error: {err}"));
                return;
            }
            if unlock_manager {
                push_passwords_state(state_rc);
            }
            match pending_action {
                PendingVaultAction::JustUnlock => push_toast(state_rc, "Vault unlocked"),
                PendingVaultAction::AutofillActive => {
                    handle_event(state_rc, AppEvent::VaultAutofillActive)
                }
                PendingVaultAction::FillCredential(id) => {
                    handle_event(state_rc, AppEvent::VaultFillId(id))
                }
                PendingVaultAction::SavePendingLogin => {
                    handle_event(state_rc, AppEvent::SaveLoginConfirm)
                }
                PendingVaultAction::ImportCsv(csv) => {
                    handle_event(state_rc, AppEvent::SettingsImportCsv(csv))
                }
            }
        }

        AppEvent::VaultLock => {
            state_rc.borrow_mut().vault.lock();
            push_passwords_state(state_rc);
            for w in all_window_states() {
                if Rc::ptr_eq(&w, state_rc) {
                    continue;
                }
                if let Ok(mut s) = w.try_borrow_mut() {
                    s.vault.lock();
                } else {
                    continue;
                }
                push_passwords_state(&w);
            }
            push_toast(state_rc, "Vault locked");
        }

        AppEvent::VaultAdd {
            origin,
            username,
            password,
        } => {
            let Some(norm) = normalize_origin(&origin) else {
                push_toast(state_rc, "Invalid site URL");
                return;
            };
            let res = {
                let mut st = state_rc.borrow_mut();
                if !st.vault.is_manager_unlocked() {
                    Err("Vault is locked".to_string())
                } else {
                    st.vault.touch();
                    st.vault
                        .encrypt_password(&norm, &username, &password)
                        .map(|(n, ct)| st.storage.upsert_vault_credential(&norm, &username, &n, &ct))
                }
            };
            match res {
                Ok(()) => {
                    push_passwords_state(state_rc);
                    push_toast(state_rc, "Login saved");
                }
                Err(e) => push_toast(state_rc, &e),
            }
        }

        AppEvent::VaultFillId(id) => {
            let fill = {
                let mut st = state_rc.borrow_mut();
                if !st.vault.is_unlocked() {
                    return;
                }
                st.vault.touch();
                let active_wv = st
                    .tabs
                    .iter()
                    .find(|t| t.id == st.active_tab_id)
                    .and_then(|t| t.webview.clone())
                    .and_then(|wv| {
                        let page_url = crate::webview::live_source(&wv);
                        normalize_origin(&page_url).map(|o| (o, wv, page_url))
                    });
                let rec = st
                    .storage
                    .list_vault_credentials()
                    .into_iter()
                    .find(|r| r.id == id);
                match (active_wv, rec) {
                    (Some((active_origin, wv, page_url)), Some(r))
                        if origins_match_site(&active_origin, &r.origin) =>
                    {
                        st.vault
                            .decrypt_password(
                                &r.origin,
                                &r.username,
                                &r.password_nonce,
                                &r.password_ct,
                            )
                            .ok()
                            .map(|pw| (wv, page_url, r.username, pw))
                    }
                    _ => None,
                }
            };
            if let Some((wv, page_url, u, p)) = fill {
                execute_autofill(&wv, &page_url, &u, &p);
                push_toast(state_rc, "Autofilled");
            }
        }

        AppEvent::VaultCopyId(id) => {
            let pw = {
                let mut st = state_rc.borrow_mut();
                if !st.vault.is_manager_unlocked() {
                    return;
                }
                st.vault.touch();
                let rec = st
                    .storage
                    .list_vault_credentials()
                    .into_iter()
                    .find(|r| r.id == id);
                rec.and_then(|r| {
                    st.vault
                        .decrypt_password(&r.origin, &r.username, &r.password_nonce, &r.password_ct)
                        .ok()
                })
            };
            if let Some(p) = pw {
                copy_secret_to_clipboard(&p);
                push_toast(state_rc, "Password copied");
            }
        }

        AppEvent::VaultDeleteId(id) => {
            let deleted = {
                let mut st = state_rc.borrow_mut();
                if !st.vault.is_manager_unlocked() {
                    return;
                }
                st.vault.touch();
                st.storage.delete_vault_credential(id);
                true
            };
            if deleted {
                push_passwords_state(state_rc);
            }
        }

        AppEvent::VaultAutofillActive => {
            let unlocked = state_rc.borrow().vault.is_unlocked();
            if !unlocked {
                handle_event(
                    state_rc,
                    AppEvent::VaultUnlockRequest(PendingVaultAction::AutofillActive),
                );
                return;
            }
            let fill = {
                let mut st = state_rc.borrow_mut();
                st.vault.touch();
                let Some(tab) = st.tabs.iter().find(|t| t.id == st.active_tab_id) else {
                    return;
                };
                let Some(wv) = tab.webview.clone() else {
                    return;
                };
                let page_url = crate::webview::live_source(&wv);
                let Some(origin) = normalize_origin(&page_url) else {
                    return;
                };
                let recs = st.storage.find_vault_credentials_for_site(&origin);
                let Some(r) = recs.into_iter().next() else {
                    drop(st);
                    push_toast(state_rc, "No saved login for site");
                    return;
                };
                st.vault
                    .decrypt_password(&r.origin, &r.username, &r.password_nonce, &r.password_ct)
                    .ok()
                    .map(|pw| (wv, page_url, r.username, pw))
            };
            if let Some((wv, page_url, u, p)) = fill {
                execute_autofill(&wv, &page_url, &u, &p);
                push_toast(state_rc, "Autofilled");
            } else {
                push_toast(state_rc, "Could not decrypt login");
            }
        }

        AppEvent::VaultCapture {
            tab_id,
            source_url,
            username,
            password,
        } => {
            if state_rc.borrow().is_private {
                return;
            }
            let prompt = {
                let mut st = state_rc.borrow_mut();
                let Some(origin) = st
                    .tabs
                    .iter()
                    .find(|t| t.id == tab_id && !t.is_guest())
                    .and_then(|_| normalize_origin(&source_url))
                else {
                    return;
                };
                let existing = st.storage.find_vault_credentials_for_origin(&origin);
                if let Some(m) = existing.into_iter().find(|r| r.username == username) {
                    let AppState {
                        ref mut vault,
                        ref storage,
                        ..
                    } = *st;
                    if vault.unlock_with_dpapi(storage).is_ok() {
                        if let Ok(pw) = vault.decrypt_password(
                            &m.origin,
                            &m.username,
                            &m.password_nonce,
                            &m.password_ct,
                        ) {
                            if pw == password {
                                return;
                            }
                        }
                    }
                }
                st.pending_save_login = Some(PendingLogin {
                    origin: origin.clone(),
                    username: username.clone(),
                    password,
                });
                origin
            };
            show_save_login_overlay(state_rc, &prompt, &username);
        }

        AppEvent::VaultFieldFocus {
            tab_id,
            left,
            top,
            width,
            bottom,
            is_password,
        } => {
            show_autofill_overlay(state_rc, tab_id, left, top, width, bottom, is_password);
        }

        AppEvent::VaultFieldBlur => {
            if state_rc.borrow().overlay_mode == OverlayMode::Autofill {
                hide_overlay_without_focus(state_rc);
            }
        }

        AppEvent::SaveLoginConfirm => {
            let unlocked = state_rc.borrow().vault.is_unlocked();
            if !unlocked {
                hide_overlay_if_open(state_rc);
                handle_event(
                    state_rc,
                    AppEvent::VaultUnlockRequest(PendingVaultAction::SavePendingLogin),
                );
                return;
            }
            let pending = state_rc.borrow_mut().pending_save_login.take();
            hide_overlay_if_open(state_rc);
            if let Some(p) = pending {
                let res = {
                    let mut st = state_rc.borrow_mut();
                    st.vault.touch();
                    st.vault
                        .encrypt_password(&p.origin, &p.username, &p.password)
                        .map(|(n, ct)| {
                            st.storage
                                .upsert_vault_credential(&p.origin, &p.username, &n, &ct)
                        })
                };
                if res.is_ok() {
                    push_passwords_state(state_rc);
                    push_toast(state_rc, "Login saved to local vault");
                }
            }
        }

        // --- Downloads & Torrents ---
        AppEvent::OpenDownloads => {
            open_or_focus_internal_tab(state_rc, DOWNLOADS_URL);
        }

        AppEvent::DownloadsReady => {
            push_downloads_state(state_rc);
        }

        AppEvent::DownloadsPauseAll => {
            let dl_ops: Vec<_> = state_rc
                .borrow()
                .download_ops
                .values()
                .cloned()
                .collect();
            for op in dl_ops {
                pause_download_op(&op);
            }
            let tids: Vec<usize> = state_rc
                .borrow()
                .torrents
                .iter()
                .filter(|t| t.can_pause)
                .map(|t| t.torrent_id)
                .collect();
            for tid in tids {
                crate::torrent::pause_torrent(tid);
            }
            push_downloads_state(state_rc);
        }

        AppEvent::DownloadsResumeAll => {
            let dl_ops: Vec<_> = {
                let st = state_rc.borrow();
                st.downloads
                    .iter()
                    .filter(|d| d.can_resume && !d.is_torrent)
                    .filter_map(|d| st.download_ops.get(&d.id).cloned())
                    .collect()
            };
            for op in dl_ops {
                resume_download_op(&op);
            }
            let tids: Vec<usize> = state_rc
                .borrow()
                .torrents
                .iter()
                .filter(|t| t.can_resume && t.status != "Complete")
                .map(|t| t.torrent_id)
                .collect();
            for tid in tids {
                crate::torrent::resume_torrent(tid);
            }
            push_downloads_state(state_rc);
        }

        AppEvent::DownloadsClearCompleted => {
            let done_tids: Vec<usize> = {
                let mut st = state_rc.borrow_mut();
                if !st.is_private {
                    // What another window is still downloading looks left over from here.
                    let running: Vec<i64> = all_window_states()
                        .iter()
                        .filter_map(|rc| rc.try_borrow().ok())
                        .flat_map(|w| {
                            let live = w.downloads.iter().filter(|d| !crate::download_menu::can_clear(d));
                            live.filter_map(|d| d.history_id).collect::<Vec<_>>()
                        })
                        .collect();
                    for id in list_downloads(&st)
                        .iter()
                        .filter(|d| !d.is_live)
                        .filter_map(|d| d.history_id)
                        .filter(|id| !running.contains(id))
                    {
                        st.storage.delete_download_history(id);
                    }
                    st.storage.clear_completed_download_history();
                }
                let tids: Vec<usize> = st
                    .torrents
                    .iter()
                    .filter(|t| t.status == "Complete" || t.status == "Error")
                    .map(|t| t.torrent_id)
                    .collect();
                st.torrents.retain(|t| !tids.contains(&t.torrent_id));
                tids
            };
            for tid in done_tids {
                crate::torrent::remove_torrent(tid, false);
            }
            drop_downloads(state_rc, crate::download_menu::can_clear);
        }

        AppEvent::DownloadsRemoveHistory(history_id) => {
            {
                let st = state_rc.borrow();
                if !st.is_private {
                    st.storage.delete_download_history(history_id);
                }
            }
            drop_downloads(state_rc, |d| d.history_id == Some(history_id));
        }

        AppEvent::DownloadsCopyLink(url) => {
            if !url.is_empty() {
                copy_to_clipboard(&url);
            }
        }

        AppEvent::DownloadsCheckFiles => {
            static CHECKING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
            if CHECKING.swap(true, Ordering::AcqRel) {
                return;
            }
            let (hwnd, files) = {
                let st = state_rc.borrow();
                let files: Vec<_> = list_downloads(&st)
                    .into_iter()
                    .filter(|d| crate::download_menu::is_finished(&d.status) && !d.path.is_empty())
                    .map(|d| (d.path, d.filename, d.is_torrent))
                    .collect();
                (st.hwnd.0 as isize, files)
            };
            // A network folder can take long to answer.
            std::thread::spawn(move || {
                let gone = files
                    .into_iter()
                    .filter(|(path, name, is_torrent)| crate::downloads::is_gone(path, name, *is_torrent))
                    .map(|(path, name, _)| format!("{path}|{name}"))
                    .collect();
                CHECKING.store(false, Ordering::Release);
                enqueue_bg_event(BgEvent::DownloadFilesChecked { hwnd, gone });
            });
        }

        AppEvent::DownloadFilesChecked { hwnd, gone } => {
            let targets: Vec<ICoreWebView2> = {
                let st = state_rc.borrow();
                if st.hwnd.0 as isize != hwnd {
                    return;
                }
                let pages = st.tabs.iter().filter(|t| t.url == DOWNLOADS_URL);
                pages.filter_map(|t| t.webview.clone()).collect()
            };
            let json = serde_json::json!({ "type": "downloads_gone", "gone": gone }).to_string();
            for wv in targets {
                post_json_to_webview(&wv, &json);
            }
        }

        AppEvent::DownloadAgain { tab_id, url, name } => {
            let page = {
                let st = state_rc.borrow();
                let known = (url.starts_with("http://") || url.starts_with("https://"))
                    && list_downloads(&st).iter().any(|d| d.source_url == url && d.filename == name);
                let tab = st.tabs.iter().find(|t| t.id == tab_id && t.url == DOWNLOADS_URL);
                tab.filter(|_| known).and_then(|t| t.webview.clone()).map(|wv| (wv, st.hwnd))
            };
            if let Some((webview, owner)) = page {
                crate::webview::download_again(webview, owner, url, name);
            }
        }

        AppEvent::DownloadAskPath {
            args,
            deferral,
            op,
            path,
            source_url,
            tab_id,
        } => {
            let owner = state_rc.borrow().hwnd;
            unsafe {
                match crate::downloads::pick_save_path(owner, std::path::Path::new(&path)) {
                    Some(picked) => {
                        let _ = args.SetResultFilePath(&windows_core::HSTRING::from(picked.as_path()));
                        let picked = picked.to_string_lossy().into_owned();
                        crate::webview::track_download((owner, tab_id), op, picked, source_url, None);
                    }
                    None => {
                        let _ = args.SetCancel(true);
                    }
                }
                let _ = deferral.Complete();
            }
        }

        AppEvent::DownloadStarted {
            id,
            path,
            source_url,
            total_bytes,
            mime,
            op,
            tab_id,
        } => {
            let filename = std::path::Path::new(&path)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("Download")
                .to_string();
            let _ = mime;
            let now_ts = unix_timestamp_now();
            let new_path = path.clone();
            let continued = {
                let mut st = state_rc.borrow_mut();
                let item = st.downloads.iter_mut().find(|d| d.id == id);
                item.map(|dl| {
                    dl.status = "Downloading".to_string();
                    dl.error = "";
                    dl.is_live = true;
                    dl.can_pause = true;
                    dl.can_resume = false;
                    dl.finished_at = 0;
                })
                .is_some()
            };
            if continued {
                let mut st = state_rc.borrow_mut();
                if let Some(earlier) = st.download_ops.insert(id, op) {
                    st.earlier_download_ops.push((id, earlier));
                }
                drop(st);
                push_chrome_state(state_rc);
                push_downloads_state(state_rc);
                return;
            }
            {
                let mut st = state_rc.borrow_mut();
                let history_id = if !st.is_private {
                    let hid = st.storage.insert_download_history(&NewDownloadHistory {
                        filename: &filename,
                        path: &path,
                        source_url: &source_url,
                        total_bytes,
                        received_bytes: 0,
                        status: "Downloading",
                        is_torrent: false,
                    });
                    if hid > 0 { Some(hid) } else { None }
                } else {
                    None
                };
                st.download_ops.insert(id, op);
                let source = st.tabs.iter().find(|t| t.id == tab_id);
                let agent_tab = source.filter(|t| opens_tabs_for_agent(t)).map(|t| (t.id, t.agent_opener));
                st.downloads.insert(
                    0,
                    DownloadItem {
                        id,
                        history_id,
                        filename,
                        path,
                        source_url,
                        received_bytes: 0,
                        total_bytes,
                        speed_bps: 0,
                        status: "Downloading".to_string(),
                        error: "",
                        is_torrent: false,
                        torrent_id: None,
                        peers: 0,
                        can_pause: true,
                        can_resume: false,
                        is_live: true,
                        started_at: now_ts,
                        finished_at: 0,
                        last_speed_bytes: 0,
                        last_speed_at: Some(Instant::now()),
                        agent_tab,
                        agent_told: false,
                        share: None,
                    },
                );
                if !st.is_private {
                    st.storage.delete_replaced_download_history(&new_path);
                }
            }
            // The file that had this name is gone or gets replaced, so it isn't listed twice.
            drop_downloads(state_rc, |d| {
                crate::download_menu::can_clear(d)
                    && !d.is_torrent
                    && d.path.eq_ignore_ascii_case(&new_path)
            });
            open_downloads_menu_briefly(state_rc);
        }

        AppEvent::DownloadUpdated {
            id,
            received_bytes,
            total_bytes,
            status,
            error,
            resumable,
        } => {
            {
                let mut st = state_rc.borrow_mut();
                let stopped = status == "Complete" || status == "Interrupted";
                let is_private = st.is_private;
                let mut db_update: Option<(i64, u64, u64, String, bool)> = None;
                let mut outcome = None;
                // Letting go of a file that the user keeps reports it as cancelled.
                let item = st.downloads.iter_mut().find(|d| d.id == id && d.status != "Complete");
                if let Some(dl) = item {
                    let now = Instant::now();
                    if status == "Downloading" {
                        if let Some(prev_at) = dl.last_speed_at {
                            let dt = now.duration_since(prev_at).as_secs_f64();
                            if dt >= 0.25 {
                                let delta = received_bytes.saturating_sub(dl.last_speed_bytes);
                                let inst = (delta as f64 / dt) as u64;
                                dl.speed_bps = if dl.speed_bps == 0 {
                                    inst
                                } else {
                                    ((dl.speed_bps as f64 * 0.6) + (inst as f64 * 0.4)) as u64
                                };
                                dl.last_speed_bytes = received_bytes;
                                dl.last_speed_at = Some(now);
                            }
                        } else {
                            dl.last_speed_bytes = received_bytes;
                            dl.last_speed_at = Some(now);
                        }
                    } else {
                        dl.speed_bps = 0;
                        dl.last_speed_at = None;
                    }
                    dl.received_bytes = received_bytes;
                    if total_bytes > 0 {
                        dl.total_bytes = total_bytes;
                    }
                    dl.can_pause = status == "Downloading";
                    dl.can_resume = status == "Paused";
                    if stopped && dl.status != status {
                        outcome = Some((status == "Complete", now));
                        dl.finished_at = unix_timestamp_now();
                    }
                    dl.status = status.clone();
                    dl.error = error;
                    // A download that failed can be started again.
                    dl.is_live = !stopped;
                    if stopped {
                        if !is_private {
                            if let Some(hid) = dl.history_id {
                                db_update = Some((hid, dl.received_bytes, dl.total_bytes, status.clone(), true));
                            }
                        }
                    } else if !is_private && status == "Paused" {
                        if let Some(hid) = dl.history_id {
                            db_update = Some((hid, dl.received_bytes, dl.total_bytes, status.clone(), false));
                        }
                    }
                }
                if let Some((hid, recv, tot, st_label, done)) = db_update {
                    st.storage.update_download_history(hid, recv, tot, &st_label, done);
                }
                if outcome.is_some() {
                    st.download_outcome = outcome;
                }
                if status == "Complete" || (status == "Interrupted" && !resumable) {
                    st.download_ops.remove(&id);
                }
            }
            if status == crate::download_menu::UNCONFIRMED {
                open_downloads_menu_briefly(state_rc);
            }
            if status == "Complete" {
                state_rc.borrow_mut().earlier_download_ops.retain(|(i, _)| *i != id);
            }
            push_chrome_state(state_rc);
            push_downloads_state(state_rc);
        }

        AppEvent::DownloadPause(id) => {
            let op = state_rc.borrow().download_ops.get(&id).cloned();
            if let Some(op) = op {
                pause_download_op(&op);
            }
        }

        AppEvent::DownloadResume(id) => {
            let op = state_rc.borrow().download_ops.get(&id).cloned();
            if let Some(op) = op {
                resume_download_op(&op);
            }
        }

        AppEvent::DownloadCancel(id) => {
            let op = state_rc.borrow_mut().download_ops.remove(&id);
            if let Some(op) = op {
                cancel_download_op(&op);
            }
            state_rc.borrow_mut().earlier_download_ops.retain(|(i, _)| *i != id);
            {
                let st = state_rc.borrow();
                let hid = st
                    .downloads
                    .iter()
                    .find(|d| d.id == id)
                    .and_then(|d| d.history_id);
                if !st.is_private {
                    if let Some(h) = hid {
                        st.storage.delete_download_history(h);
                    }
                }
            }
            drop_downloads(state_rc, |d| d.id == id);
        }

        AppEvent::DownloadKeep(id) => {
            let found = {
                let st = state_rc.borrow();
                st.downloads
                    .iter()
                    .find(|d| d.id == id && matches!(d.status.as_str(), "Downloading" | "Paused" | crate::download_menu::UNCONFIRMED))
                    .and_then(|d| {
                        let asked = d.status == crate::download_menu::UNCONFIRMED;
                        Some((d.path.clone(), st.download_ops.get(&id).cloned()?, asked))
                    })
            };
            let Some((path, op, asked)) = found else {
                return;
            };
            let size = crate::webview::download_op_bytes(&op).0.max(0) as u64;
            let file = std::path::Path::new(&path);
            if !crate::downloads::has_arrived(file, size) {
                return;
            }
            if let Err(err) = crate::downloads::protect_from_cancel(file) {
                // Unless the user asked, `tick_downloads` tries again soon.
                if asked {
                    crate::webview::log_webview_error(&format!("Couldn't keep a download: {err}"));
                    push_toast(state_rc, "Couldn't keep the file");
                }
                return;
            }
            handle_event(
                state_rc,
                AppEvent::DownloadUpdated {
                    id,
                    received_bytes: size,
                    total_bytes: size,
                    status: "Complete".to_string(),
                    error: "",
                    resumable: false,
                },
            );
            // WebView2 has no way to say "keep", so it has to forget about the download.
            cancel_download_op(&op);
        }

        AppEvent::DownloadDrag { path, name } => {
            if !crate::downloads::drag_button_held()
                || !is_known_download_path(&state_rc.borrow(), &path)
            {
                return;
            }
            let hwnd = {
                let mut st = state_rc.borrow_mut();
                st.downloads_menu_close_at = None;
                st.hwnd
            };
            let dragged = crate::downloads::file_to_drag(&path, &name)
                .is_some_and(|file| crate::downloads::drag_file(hwnd, &file).is_ok());
            if !dragged {
                push_toast(state_rc, "The file is no longer there");
            }
        }

        AppEvent::DownloadOpenFile(path) => {
            if is_known_download_path(&state_rc.borrow(), &path) {
                shell_open_path(&path);
            }
        }

        AppEvent::ConfirmTorrent(source) => {
            let name = crate::torrent::source_display_name(&source);
            show_prompt_overlay(
                state_rc,
                &format!("Download this torrent? {name}"),
                "add_torrent",
                &source,
            );
        }

        AppEvent::TorrentNotice(message) => {
            push_toast(state_rc, &message);
        }

        AppEvent::AddTorrentSource(raw) => {
            let src = raw.trim().to_string();
            if src.is_empty() {
                return;
            }
            let private = state_rc.borrow().is_private;
            let p = std::path::Path::new(&src);
            if p.is_file() {
                crate::torrent::add_torrent_file(p.to_path_buf(), private);
            } else {
                crate::torrent::add_magnet_or_url(src, private);
            }
            state_rc.borrow_mut().torrent_requested = true;
            push_chrome_state(state_rc);
            push_downloads_state(state_rc);
            push_toast(state_rc, "Adding torrent…");
        }

        AppEvent::AddTorrentBytes { bytes } => {
            if bytes.is_empty() {
                return;
            }
            crate::torrent::add_torrent_bytes(bytes, state_rc.borrow().is_private);
            state_rc.borrow_mut().torrent_requested = true;
            push_chrome_state(state_rc);
            push_downloads_state(state_rc);
            push_toast(state_rc, "Adding torrent…");
        }

        AppEvent::TorrentPause(id) => crate::torrent::pause_torrent(id),
        AppEvent::TorrentResume(id) => crate::torrent::resume_torrent(id),
        AppEvent::TorrentRemove { id, delete_files } => {
            {
                // It stays known until it is really gone, or it would be recorded once more.
                let st = state_rc.borrow();
                if let Some(hid) = st.recorded_torrent_history.get(&id) {
                    st.storage.delete_download_history(*hid);
                }
            }
            crate::torrent::remove_torrent(id, delete_files);
        }

        AppEvent::TorrentsSnapshot(list) => {
            let added = {
                let mut st = state_rc.borrow_mut();
                let before = |id: usize| st.torrents.iter().find(|t| t.torrent_id == id);
                let added = st.torrent_requested && list.iter().any(|t| before(t.torrent_id).is_none());
                let ended = list.iter().find_map(|t| {
                    let old = &before(t.torrent_id)?.status;
                    let changed = |is: fn(&str) -> bool| is(&t.status) && !is(old);
                    if changed(crate::download_menu::is_finished) {
                        Some(true)
                    } else {
                        changed(crate::download_menu::is_failed).then_some(false)
                    }
                });
                if let Some(ok) = ended {
                    st.download_outcome = Some((ok, Instant::now()));
                }
                if !st.is_private {
                    let newly_done: Vec<_> = list
                        .iter()
                        .filter(|t| {
                            !t.private
                                && matches!(t.status.as_str(), "Complete" | "Seeding")
                                && !st.recorded_torrent_history.contains_key(&t.torrent_id)
                        })
                        .map(|t| {
                            (
                                t.torrent_id,
                                t.name.clone(),
                                t.output_dir.clone(),
                                t.total_bytes,
                                t.received_bytes,
                            )
                        })
                        .collect();
                    for (tid, name, out_dir, total, recv) in newly_done {
                        let hid = st.storage.upsert_completed_torrent_history(
                            &name,
                            &out_dir,
                            total,
                            recv,
                        );
                        if hid > 0 {
                            st.recorded_torrent_history.insert(tid, hid);
                        }
                    }
                }
                st.torrents = list;
                {
                    let st = &mut *st;
                    st.recorded_torrent_history
                        .retain(|id, _| st.torrents.iter().any(|t| t.torrent_id == *id));
                }
                if added {
                    st.torrent_requested = false;
                }
                added
            };
            push_chrome_state(state_rc);
            push_downloads_state(state_rc);
            if added {
                open_downloads_menu_briefly(state_rc);
            }
        }

        AppEvent::DroppedOnPage => {
            // The program that the file came from is still in front.
            crate::window::bring_to_front(state_rc.borrow().hwnd);
            focus_active_webview(state_rc);
        }

        AppEvent::AgentInputSettled { id } => agent_input_settled(state_rc, id),

        AppEvent::ShareOffer { tab_id, path } => {
            let (hwnd, is_private) = {
                let st = state_rc.borrow();
                (st.hwnd, st.is_private)
            };
            if is_private {
                return;
            }
            let Some(path) = path.or_else(|| crate::downloads::pick_file(hwnd, "Share a file")) else {
                return;
            };
            let Ok(meta) = std::fs::metadata(&path) else {
                push_toast(state_rc, "The file is no longer there");
                return;
            };
            if meta.is_dir() {
                push_toast(state_rc, "A folder can't be shared. Make a ZIP file of it first");
                return;
            }
            let question = serde_json::json!({
                "type": "downloads_share_ask",
                "name": path.file_name().unwrap_or_default().to_string_lossy(),
                "size": meta.len(),
            });
            let page = {
                let mut st = state_rc.borrow_mut();
                st.share_offer = Some(path);
                let tab = st.tabs.iter().find(|t| t.id == tab_id && t.url == DOWNLOADS_URL);
                tab.and_then(|t| t.webview.clone())
            };
            if let Some(wv) = page {
                post_json_to_webview(&wv, &question.to_string());
            }
        }

        AppEvent::ShareListed { tab_id, path } => {
            if is_known_download_path(&state_rc.borrow(), &path) {
                let path = Some(std::path::PathBuf::from(path));
                handle_event(state_rc, AppEvent::ShareOffer { tab_id, path });
            }
        }

        AppEvent::ShareConfirmed => {
            let offer = state_rc.borrow_mut().share_offer.take();
            match offer.map(crate::share::start) {
                Some(Ok(link)) => {
                    copy_to_clipboard(&link);
                    push_toast(state_rc, "Link copied");
                }
                Some(Err(e)) => push_toast(state_rc, &e),
                None => {}
            }
        }

        AppEvent::ShareStop(id) => crate::share::stop(&id),

        AppEvent::SharesSnapshot(list) => {
            state_rc.borrow_mut().shares = list;
            push_chrome_state(state_rc);
            push_downloads_state(state_rc);
        }

        // --- #5 Tab Groups & Drag-Out ---
        AppEvent::CreateTabGroup { tab_id, name } => {
            const COLORS: [&str; 6] = ["ice", "sage", "amber", "rose", "violet", "slate"];
            {
                let mut st = state_rc.borrow_mut();
                let color = COLORS[st.tab_groups.len() % COLORS.len()];
                let g = st.storage.create_tab_group(&name, color);
                let gid = g.id;
                st.tab_groups.push(g);
                if let Some(t) = st.tabs.iter_mut().find(|t| t.id == tab_id) {
                    t.group_id = gid;
                }
            }
            push_chrome_state(state_rc);
            save_session_now(state_rc);
        }

        AppEvent::RenameTabGroup { id, name } => {
            {
                let mut st = state_rc.borrow_mut();
                st.storage.rename_tab_group(id, &name);
                if let Some(g) = st.tab_groups.iter_mut().find(|g| g.id == id) {
                    let clean = name.trim();
                    if !clean.is_empty() {
                        g.name = clean.to_string();
                    }
                }
            }
            push_chrome_state(state_rc);
        }

        AppEvent::CycleTabGroupColor(id) => {
            const COLORS: [&str; 6] = ["slate", "ice", "sage", "amber", "rose", "violet"];
            {
                let mut st = state_rc.borrow_mut();
                let next_color = st
                    .tab_groups
                    .iter()
                    .find(|g| g.id == id)
                    .map(|g| {
                        let idx = COLORS.iter().position(|c| *c == g.color).unwrap_or(0);
                        COLORS[(idx + 1) % COLORS.len()]
                    })
                    .unwrap_or("ice");
                st.storage.set_tab_group_color(id, next_color);
                if let Some(g) = st.tab_groups.iter_mut().find(|g| g.id == id) {
                    g.color = next_color.to_string();
                }
            }
            push_chrome_state(state_rc);
        }

        AppEvent::ToggleTabGroupCollapse(id) => {
            {
                let mut st = state_rc.borrow_mut();
                if let Some(g) = st.tab_groups.iter_mut().find(|g| g.id == id) {
                    g.collapsed = !g.collapsed;
                    let c = g.collapsed;
                    st.storage.set_tab_group_collapsed(id, c);
                }
            }
            push_chrome_state(state_rc);
        }

        AppEvent::SetTabGroup { tab_id, group_id } => {
            {
                let mut st = state_rc.borrow_mut();
                if let Some(t) = st.tabs.iter_mut().find(|t| t.id == tab_id) {
                    t.group_id = group_id;
                }
            }
            push_chrome_state(state_rc);
            save_session_now(state_rc);
        }

        AppEvent::CloseTabGroup(gid) => {
            let to_close: Vec<u64> = state_rc
                .borrow()
                .tabs
                .iter()
                .filter(|t| t.group_id == gid)
                .map(|t| t.id)
                .collect();
            for tid in to_close {
                handle_event(state_rc, AppEvent::CloseTab(Some(tid)));
            }
            {
                let mut st = state_rc.borrow_mut();
                st.storage.delete_tab_group(gid);
                st.tab_groups.retain(|g| g.id != gid);
            }
            push_chrome_state(state_rc);
            save_session_now(state_rc);
        }

        AppEvent::OpenGroupMenu { group_id, x, y } => {
            show_group_menu(state_rc, group_id, x, y);
        }

        AppEvent::TearOffTab { tab_id, x, y } => {
            let url = {
                let st = state_rc.borrow();
                st.tabs
                    .iter()
                    .find(|t| t.id == tab_id)
                    .map(|t| (t.url.clone(), st.is_private || t.is_guest()))
            };
            if let Some((url, is_private)) = url {
                let has_explicit = url != NEWTAB_URL;
                let _ = crate::window::open_in_process_window(crate::window::WindowLaunchConfig {
                    initial_url: url,
                    has_explicit_url: has_explicit,
                    is_private,
                    force_new_window: true,
                    restore_window_id: None,
                    initial_pos: Some((x, y)),
                });
                handle_event(state_rc, AppEvent::CloseTab(Some(tab_id)));
            }
        }

        // --- #6 Auto-Dark, #9 FX Rates & #11 Power-User Site Toggles ---
        AppEvent::ToggleSiteAutoDark => {
            let private = in_private_context(&state_rc.borrow());
            let target = {
                let st = state_rc.borrow();
                st.tabs
                    .iter()
                    .find(|t| t.id == st.active_tab_id)
                    .filter(|t| t.url.starts_with("http://") || t.url.starts_with("https://"))
                    .map(|t| {
                        let host = extract_host(&t.url);
                        let cur = st.site_prefs(&host).map(|p| p.auto_dark).unwrap_or(false);
                        let next = !cur;
                        if !private {
                            st.storage.set_site_auto_dark(&host, next);
                        }
                        let matching: Vec<ICoreWebView2> = st
                            .tabs
                            .iter()
                            .filter(|x| extract_host(&x.url).eq_ignore_ascii_case(&host))
                            .filter_map(|x| x.webview.clone())
                            .collect();
                        (host, next, matching)
                    })
            };
            if let Some((host, next, wvs)) = target {
                {
                    let mut st = state_rc.borrow_mut();
                    if private {
                        st.private_site_prefs.entry(host.clone()).or_default().auto_dark = Some(next);
                    } else if let Some(p) = st.private_site_prefs.get_mut(&host) {
                        p.auto_dark = None;
                    }
                }
                for wv in wvs {
                    inject_auto_dark(&wv, next);
                }
                sync_auto_dark_preload_all_tabs(state_rc);
                broadcast_settings_state(state_rc);
                push_toast(
                    state_rc,
                    &format!(
                        "Auto-Dark {} for {host}",
                        if next { "enabled" } else { "disabled" }
                    ),
                );
            } else {
                push_toast(state_rc, "Open a website first to toggle Auto-Dark");
            }
            refresh_site_info_if_open(state_rc);
        }

        AppEvent::ToggleSiteDisableJs => {
            let private = in_private_context(&state_rc.borrow());
            let target = {
                let st = state_rc.borrow();
                st.tabs
                    .iter()
                    .find(|t| t.id == st.active_tab_id)
                    .filter(|t| t.url.starts_with("http://") || t.url.starts_with("https://"))
                    .map(|t| {
                        let host = extract_host(&t.url);
                        let cur = st.site_prefs(&host).map(|p| p.disable_js).unwrap_or(false);
                        let next = !cur;
                        if !private {
                            st.storage.set_site_disable_js(&host, next);
                        }
                        (host, next, t.webview.clone())
                    })
            };
            if let Some((host, next, wv_opt)) = target {
                {
                    let mut st = state_rc.borrow_mut();
                    if private {
                        st.private_site_prefs.entry(host.clone()).or_default().disable_js = Some(next);
                    } else if let Some(p) = st.private_site_prefs.get_mut(&host) {
                        p.disable_js = None;
                    }
                }
                if let Some(wv) = wv_opt {
                    set_script_enabled(&wv, !next);
                    webview_reload(&wv);
                }
                broadcast_settings_state(state_rc);
                push_toast(
                    state_rc,
                    &format!(
                        "JavaScript {} for {host}",
                        if next { "disabled" } else { "enabled" }
                    ),
                );
            } else {
                push_toast(state_rc, "Open a website first to toggle JavaScript");
            }
            refresh_site_info_if_open(state_rc);
        }

        AppEvent::SettingsToggleSiteAutoDark(host) => {
            let clean = host.trim().to_ascii_lowercase();
            let (next, wvs) = {
                let st = state_rc.borrow();
                let cur = st
                    .storage
                    .get_site_prefs(&clean)
                    .map(|p| p.auto_dark)
                    .unwrap_or(false);
                let next = !cur;
                st.storage.set_site_auto_dark(&clean, next);
                let wvs: Vec<ICoreWebView2> = st
                    .tabs
                    .iter()
                    .filter(|t| extract_host(&t.url).eq_ignore_ascii_case(&clean))
                    .filter_map(|t| t.webview.clone())
                    .collect();
                (next, wvs)
            };
            for wv in wvs {
                inject_auto_dark(&wv, next);
            }
            sync_auto_dark_preload_all_tabs(state_rc);
            broadcast_settings_state(state_rc);
        }

        AppEvent::SettingsToggleSiteDisableJs(host) => {
            let clean = host.trim().to_ascii_lowercase();
            let (next, wvs) = {
                let st = state_rc.borrow();
                let cur = st
                    .storage
                    .get_site_prefs(&clean)
                    .map(|p| p.disable_js)
                    .unwrap_or(false);
                let next = !cur;
                st.storage.set_site_disable_js(&clean, next);
                let wvs: Vec<ICoreWebView2> = st
                    .tabs
                    .iter()
                    .filter(|t| extract_host(&t.url).eq_ignore_ascii_case(&clean))
                    .filter_map(|t| t.webview.clone())
                    .collect();
                (next, wvs)
            };
            for wv in wvs {
                set_script_enabled(&wv, !next);
            }
            broadcast_settings_state(state_rc);
        }

        AppEvent::ToggleMobileUa => {
            let target = {
                let mut st = state_rc.borrow_mut();
                let active_id = st.active_tab_id;
                st.tabs.iter_mut().find(|t| t.id == active_id).map(|t| {
                    t.mobile_ua = !t.mobile_ua;
                    (t.mobile_ua, t.webview.clone())
                })
            };
            if let Some((mobile, Some(wv))) = target {
                set_mobile_user_agent(&wv, mobile);
                webview_reload(&wv);
                push_chrome_state(state_rc);
                push_toast(
                    state_rc,
                    if mobile {
                        "Mobile view enabled"
                    } else {
                        "Desktop view restored"
                    },
                );
            }
            refresh_site_info_if_open(state_rc);
        }

        AppEvent::SetAutoRefresh(secs) => {
            {
                let mut st = state_rc.borrow_mut();
                let active_id = st.active_tab_id;
                if let Some(t) = st.tabs.iter_mut().find(|t| t.id == active_id) {
                    t.auto_refresh_secs = secs.filter(|&n| n >= 5);
                    t.last_auto_refresh = Instant::now();
                }
            }
            push_chrome_state(state_rc);
            match secs.filter(|&n| n >= 5) {
                Some(n) => push_toast(state_rc, &format!("Auto-refresh every {n}s")),
                None => push_toast(state_rc, "Auto-refresh stopped"),
            }
        }

        AppEvent::AutoRefreshTick => {
            let (due, cleared_status) = {
                let mut st = state_rc.borrow_mut();
                let mut out = Vec::new();
                for t in &mut st.tabs {
                    if let Some(interval) = t.auto_refresh_secs {
                        if t.last_auto_refresh.elapsed().as_secs() >= interval {
                            t.last_auto_refresh = Instant::now();
                            if let Some(ref wv) = t.webview {
                                out.push(wv.clone());
                            }
                        }
                    }
                }
                let mut cleared = false;
                if let Some(until) = st.agent_status_until {
                    if Instant::now() >= until {
                        st.agent_status_until = None;
                        st.agent_status_text.clear();
                        cleared = true;
                    }
                }
                if st.blocked_chrome_dirty {
                    st.blocked_chrome_dirty = false;
                    st.last_blocked_chrome_push = Instant::now();
                    cleared = true;
                }
                (out, cleared)
            };
            expire_agent_waits(state_rc);
            rest_idle_agent_tabs(state_rc);
            if cleared_status {
                push_chrome_state(state_rc);
            }
            for wv in due {
                webview_reload(&wv);
            }
        }

        AppEvent::ShowQrCode => {
            show_qr_overlay(state_rc);
        }

        AppEvent::FxRatesUpdated {
            rates_json,
            fetched_at,
        } => {
            let mut st = state_rc.borrow_mut();
            st.storage.save_fx_rates(&rates_json, fetched_at);
            if let Ok(map) = serde_json::from_str::<std::collections::HashMap<String, f64>>(&rates_json) {
                st.fx_rates = map;
            }
        }

        // --- HTTPS-Only ---
        AppEvent::HttpsUpgrade {
            tab_id,
            original_http,
            https_url,
        } => {
            retarget_agent_navigation(state_rc, tab_id, &original_http, &https_url);
            let wv = {
                let mut st = state_rc.borrow_mut();
                let Some(tab) = st.tabs.iter_mut().find(|t| t.id == tab_id) else {
                    return;
                };
                // `Tab::url` follows once the navigation commits.
                tab.upgraded_from_http = Some(original_http);
                tab.webview.clone()
            };
            if let Some(wv) = wv {
                if !crate::webview::navigate_tab(&wv, &https_url) {
                    set_tab_url(state_rc, tab_id, &https_url);
                    recover_single_tab(
                        state_rc,
                        tab_id,
                        "HttpsUpgrade navigate hit dead WebView2",
                        false,
                    );
                }
            }
            push_chrome_state(state_rc);
        }

        AppEvent::AllowHttpHost { tab_id, url } => {
            let wv = {
                let mut st = state_rc.borrow_mut();
                let host = extract_host(&url);
                st.config.add_https_exception(&host);
                st.config.save(&st.config_path);
                let Some(tab) = st.tabs.iter_mut().find(|t| t.id == tab_id) else {
                    return;
                };
                tab.upgraded_from_http = None;
                tab.url = url.clone();
                tab.webview.clone()
            };
            sync_settings_across_windows(state_rc);
            if let Some(wv) = wv {
                if !crate::webview::navigate_tab(&wv, &url) {
                    recover_single_tab(
                        state_rc,
                        tab_id,
                        "AllowHttpHost navigate hit dead WebView2",
                        false,
                    );
                }
            }
            push_chrome_state(state_rc);
            broadcast_settings_state(state_rc);
        }

        // --- Maintenance ---
        AppEvent::MaintenanceTick => {
            let (vault_locked_now, any_tab_changed, run_update_check, filter_check, ext_check, is_primary, ctrls_to_close) = {
                let mut st = state_rc.borrow_mut();
                let auto_lock = st.config.vault_auto_lock_minutes;
                let locked_now = st.vault.check_auto_lock(auto_lock);

                let soft_secs = st.config.hibernation_soft_minutes * 60;
                let deep_secs = st.config.hibernation_deep_minutes * 60;
                let on_screen = on_screen_tab_ids(st.active_tab_id, st.split_view.as_ref());
                // Unloading a tab could cut off a download it started.
                let downloading = st
                    .downloads
                    .iter()
                    .any(|d| {
                        d.is_live
                            && !d.is_torrent
                            && matches!(d.status.as_str(), "Downloading" | crate::download_menu::UNCONFIRMED)
                    });
                let mut changed = false;
                let mut to_close: Vec<ICoreWebView2Controller> = Vec::new();

                for tab in &mut st.tabs {
                    if on_screen.contains(&tab.id) {
                        // Idle time counts from when a tab was last visible, not last opened.
                        changed |= mark_tab_used(tab);
                        continue;
                    }
                    if tab.pinned
                        || tab.is_playing_audio
                        || tab.in_pip
                        || is_internal_url(&tab.url)
                    {
                        continue;
                    }
                    let idle = tab.last_active_at.elapsed().as_secs();
                    if deep_secs > 0
                        && idle >= deep_secs
                        && !downloading
                        && tab.controller.is_some()
                    {
                        if let Some(ctrl) = tab.controller.take() {
                            to_close.push(ctrl);
                        }
                        tab.webview = None;
                        tab.sleep_state = TabSleepState::DeepDiscarded;
                        changed = true;
                    } else if soft_secs > 0
                        && idle >= soft_secs
                        && tab.sleep_state == TabSleepState::Active
                    {
                        if let Some(ref wv) = tab.webview {
                            suspend_tab_webview(wv);
                            tab.sleep_state = TabSleepState::SoftSleeping;
                            changed = true;
                        }
                    }
                }
                let is_primary = !st.is_private
                    && crate::window::is_primary_normal_edgey_window(st.hwnd);
                let do_update = is_primary
                    && crate::updater::should_run_periodic_check(
                        &st.update_status,
                        st.last_update_check.elapsed().as_secs(),
                    );
                if do_update {
                    st.last_update_check = Instant::now();
                }
                let filter_check = if is_primary && st.last_filter_check.elapsed().as_secs() >= 3600
                {
                    st.last_filter_check = Instant::now();
                    Some((st.filters_dir.clone(), st.adblock.clone()))
                } else {
                    None
                };
                let ext_check = if is_primary && st.last_ext_update_poll.elapsed().as_secs() >= 3600
                {
                    st.last_ext_update_poll = Instant::now();
                    let cws: Vec<(String, String)> = st
                        .extensions
                        .iter()
                        .filter_map(|e| {
                            e.source
                                .store_id()
                                .map(|sid| (sid.to_string(), e.version.clone()))
                        })
                        .collect();
                    Some((
                        st.extensions_dir.clone(),
                        cws,
                        st.extensions_last_update_check,
                    ))
                } else {
                    None
                };
                (locked_now, changed, do_update, filter_check, ext_check, is_primary, to_close)
            };
            for ctrl in ctrls_to_close {
                unsafe {
                    let _ = ctrl.Close();
                }
            }
            if run_update_check {
                crate::updater::check_for_updates_async(false, 0);
            }
            if let Some((filters_dir, adblock)) = filter_check {
                crate::adblock::maybe_update_filters_async(filters_dir, adblock, 0);
            }
            if let Some((ext_dir, ext_cws, ext_last_chk)) = ext_check {
                crate::extensions::maybe_update_extensions_async(
                    ext_dir,
                    ext_cws,
                    ext_last_chk,
                    0,
                    false,
                );
            }
            if is_primary {
                start_sync(state_rc);
                maybe_snapshot_session_cookies(state_rc, 25);
            }
            if vault_locked_now {
                push_passwords_state(state_rc);
            }
            if any_tab_changed {
                push_chrome_state(state_rc);
            }
            let watchdog_recover = {
                let st = state_rc.borrow();
                let active_id = st.active_tab_id;
                st.tabs
                    .iter()
                    .find(|t| t.id == active_id && t.url != NEWTAB_URL)
                    .and_then(|tab| {
                        if st.environment.is_none() {
                            if !is_env_recovery_in_flight() {
                                Some((st.hwnd, active_id))
                            } else {
                                None
                            }
                        } else if (tab.controller.is_none()
                            && (!tab.is_creating
                                || tab.creating_since.is_some_and(|t| {
                                    t.elapsed() >= std::time::Duration::from_secs(12)
                                })))
                            || tab
                                .controller
                                .as_ref()
                                .is_some_and(|c| !crate::webview::is_controller_alive(c))
                        {
                            Some((st.hwnd, active_id))
                        } else {
                            None
                        }
                    })
            };
            if let Some((hwnd, tab_id)) = watchdog_recover {
                enqueue_event_for(hwnd, AppEvent::RecoverDeadTab { tab_id });
            }
        }

        AppEvent::HibernateIdleTabs => {
            let count = {
                let mut st = state_rc.borrow_mut();
                let on_screen = on_screen_tab_ids(st.active_tab_id, st.split_view.as_ref());
                let mut n = 0usize;
                for tab in &mut st.tabs {
                    if on_screen.contains(&tab.id)
                        || tab.pinned
                        || tab.is_playing_audio
                        || tab.in_pip
                        || is_internal_url(&tab.url)
                        || tab.sleep_state != TabSleepState::Active
                    {
                        continue;
                    }
                    if let Some(ref wv) = tab.webview {
                        suspend_tab_webview(wv);
                        tab.sleep_state = TabSleepState::SoftSleeping;
                        n += 1;
                    }
                }
                n
            };
            push_chrome_state(state_rc);
            push_toast(state_rc, &format!("Slept {count} idle tab(s)"));
        }

        AppEvent::FocusOmnibox => {
            hide_overlay_without_focus(state_rc);
            let hwnd = {
                let mut st = state_rc.borrow_mut();
                let active_url = st
                    .tabs
                    .iter()
                    .find(|t| t.id == st.active_tab_id)
                    .map(|t| t.url.clone())
                    .unwrap_or_default();
                st.chrome_ui.focus_omnibox(&active_url, false);
                st.hwnd
            };
            unsafe {
                let _ = windows::Win32::UI::Input::KeyboardAndMouse::SetFocus(Some(hwnd));
                let _ = windows::Win32::UI::WindowsAndMessaging::SetTimer(Some(hwnd), 103, 530, None);
                let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(hwnd), None, false);
            }
        }

        AppEvent::OmniboxQuery {
            query,
            left,
            width,
            allow_autocomplete,
        } => {
            show_or_update_omnibox_overlay(state_rc, query, left, width, allow_autocomplete);
        }

        AppEvent::OmniboxMove(delta) => {
            let ov_hwnd = {
                let mut st = state_rc.borrow_mut();
                if st.overlay_mode != OverlayMode::Omnibox || st.overlay_items.is_empty() {
                    return;
                }
                let len = st.overlay_items.len() as isize;
                let cur = st.overlay_selected as isize;
                let next = (cur + delta).rem_euclid(len) as usize;
                st.overlay_selected = next;
                let mut rc = RECT::default();
                unsafe {
                    let _ = GetClientRect(st.overlay_hwnd, &mut rc);
                }
                let scale = (st.dpi.max(96) as f32) / 96.0;
                let view_h_dip = (rc.bottom - rc.top).max(1) as f32 / scale;
                if let crate::overlay_ui::OverlayViewData::List { selected, .. } =
                    &mut st.overlay_ui.view
                {
                    *selected = next;
                }
                st.overlay_ui.ensure_selected_visible(view_h_dip);
                st.overlay_hwnd
            };
            unsafe {
                let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(ov_hwnd), None, false);
            }
        }

        AppEvent::OmniboxSubmit(raw) => {
            let selected_action = {
                let st = state_rc.borrow();
                if st.overlay_mode == OverlayMode::Omnibox && !st.overlay_items.is_empty() {
                    st.overlay_items.get(st.overlay_selected).cloned()
                } else {
                    None
                }
            };
            hide_overlay_if_open(state_rc);
            if let Some(action) = selected_action {
                execute_overlay_action(state_rc, action, false, false);
            } else if !raw.trim().is_empty() {
                handle_event(state_rc, AppEvent::NavigateInput(raw));
            }
        }

        AppEvent::OpenPalette => {
            let aid = {
                let mut st = state_rc.borrow_mut();
                st.workspaces = st.storage.list_workspaces();
                st.palette_filter = crate::overlay_ui::PaletteFilter::All;
                st.active_tab_id
            };
            maybe_capture_tab_preview(state_rc, aid, 15);
            show_or_update_palette(state_rc, String::new(), true);
        }

        AppEvent::PaletteQuery(query) => {
            show_or_update_palette(state_rc, query, false);
        }

        AppEvent::PaletteSetFilter(filter) => {
            let q = {
                let mut st = state_rc.borrow_mut();
                st.palette_filter = filter;
                st.overlay_query.clone()
            };
            show_or_update_palette(state_rc, q, false);
        }

        AppEvent::PaletteCycleFilter(delta) => {
            let q = {
                let mut st = state_rc.borrow_mut();
                st.palette_filter = st.palette_filter.cycle(delta);
                st.overlay_query.clone()
            };
            show_or_update_palette(state_rc, q, false);
        }

        AppEvent::PaletteCloseSelectedTab => {
            let (tid, q) = {
                let st = state_rc.borrow();
                let sel = match &st.overlay_ui.view {
                    crate::overlay_ui::OverlayViewData::List { selected, .. } => *selected,
                    _ => st.overlay_selected,
                };
                let tid = match st.overlay_items.get(sel) {
                    Some(OverlayAction::SwitchTab(id)) | Some(OverlayAction::ToggleMuteTab(id)) => {
                        Some(*id)
                    }
                    _ => None,
                };
                (tid, st.overlay_query.clone())
            };
            if let Some(id) = tid {
                handle_event(state_rc, AppEvent::CloseTab(Some(id)));
                show_or_update_palette(state_rc, q, false);
            }
        }

        AppEvent::PaletteMuteSelectedTab => {
            let (tid, q) = {
                let st = state_rc.borrow();
                let sel = match &st.overlay_ui.view {
                    crate::overlay_ui::OverlayViewData::List { selected, .. } => *selected,
                    _ => st.overlay_selected,
                };
                let tid = match st.overlay_items.get(sel) {
                    Some(OverlayAction::SwitchTab(id)) | Some(OverlayAction::ToggleMuteTab(id)) => {
                        Some(*id)
                    }
                    _ => None,
                };
                (tid, st.overlay_query.clone())
            };
            if let Some(id) = tid {
                handle_event(state_rc, AppEvent::ToggleMute(id));
                show_or_update_palette(state_rc, q, false);
            }
        }

        AppEvent::OverlaySelect {
            index,
            new_tab,
            background,
        } => {
            let (action, was_omnibox, menu_kind, is_menu) = {
                let st = state_rc.borrow();
                (
                    st.overlay_items.get(index).cloned(),
                    st.overlay_mode == OverlayMode::Omnibox,
                    st.active_menu_kind,
                    st.overlay_mode == OverlayMode::Menu,
                )
            };
            let keeps_overlay = action
                .as_ref()
                .map(action_transitions_overlay)
                .unwrap_or(false);
            let keeps_menu = is_menu
                && action
                    .as_ref()
                    .is_some_and(|a| action_keeps_menu_open(a, menu_kind));
            if !keeps_overlay && !keeps_menu {
                hide_overlay_if_open(state_rc);
            }
            if was_omnibox {
                blur_chrome_omnibox(state_rc);
            }
            if let Some(act) = action {
                execute_overlay_action(state_rc, act, new_tab, background);
            }
            if keeps_menu {
                refresh_active_dev_menu_overlay(state_rc, index);
            }
        }

        AppEvent::HideOverlay => {
            hide_overlay_if_open(state_rc);
        }

        AppEvent::OverlayLostFocus => {
            let (mode, opened_at) = {
                let st = state_rc.borrow();
                (st.overlay_mode, st.overlay_opened_at)
            };
            if matches!(
                mode,
                OverlayMode::Palette
                    | OverlayMode::Find
                    | OverlayMode::Menu
                    | OverlayMode::BrandMenu
                    | OverlayMode::Prompt
                    | OverlayMode::QrCode
                    | OverlayMode::TabPreview
                    | OverlayMode::ExtensionsMenu
                    | OverlayMode::ShieldMenu
                    | OverlayMode::SiteInfoMenu
                    | OverlayMode::DownloadsMenu
            ) && opened_at.elapsed() >= std::time::Duration::from_millis(200)
            {
                state_rc.borrow_mut().panel_just_closed = Some((mode, Instant::now()));
                hide_overlay_without_focus(state_rc);
            }
        }

        AppEvent::ContentFocused(focused_tab_id) => {
            let (mode, opened_at, switched_pane, hwnd_repaint) = {
                let mut st = state_rc.borrow_mut();
                let mut switched = false;
                if let Some(sv) = st.split_view {
                    if (focused_tab_id == sv.left_tab_id || focused_tab_id == sv.right_tab_id)
                        && st.active_tab_id != focused_tab_id
                    {
                        st.active_tab_id = focused_tab_id;
                        record_tab_active(&mut st.tab_mru, focused_tab_id);
                        switched = true;
                    }
                }
                (st.overlay_mode, st.overlay_opened_at, switched, st.hwnd)
            };
            if switched_pane {
                push_chrome_state(state_rc);
                unsafe {
                    let _ = windows::Win32::Graphics::Gdi::InvalidateRect(
                        Some(hwnd_repaint),
                        None,
                        false,
                    );
                }
            }
            let in_grace = matches!(
                mode,
                OverlayMode::Palette
                    | OverlayMode::Find
                    | OverlayMode::Menu
                    | OverlayMode::BrandMenu
                    | OverlayMode::Prompt
                    | OverlayMode::QrCode
                    | OverlayMode::ExtensionsMenu
                    | OverlayMode::ShieldMenu
                    | OverlayMode::SiteInfoMenu
                    | OverlayMode::DownloadsMenu
            ) && opened_at.elapsed() < std::time::Duration::from_millis(200);
            // A downloads list that opened by itself is left to close by itself.
            let closes_itself = state_rc.borrow().downloads_menu_close_at.is_some();
            if !in_grace
                && !closes_itself
                && matches!(
                    mode,
                    OverlayMode::Omnibox
                        | OverlayMode::Palette
                        | OverlayMode::Menu
                        | OverlayMode::BrandMenu
                        | OverlayMode::Prompt
                        | OverlayMode::QrCode
                        | OverlayMode::TabPreview
                        | OverlayMode::ExtensionsMenu
                        | OverlayMode::ShieldMenu
                        | OverlayMode::SiteInfoMenu
                        | OverlayMode::DownloadsMenu
                )
            {
                hide_overlay_without_focus(state_rc);
            }
            blur_chrome_omnibox(state_rc);
        }

        AppEvent::SwitchWorkspace(ws_id) => {
            switch_to_workspace(state_rc, ws_id);
        }

        AppEvent::SwitchWorkspaceByIndex(idx) => {
            let target = {
                let mut st = state_rc.borrow_mut();
                st.workspaces = st.storage.list_workspaces();
                st.workspaces.get(idx).map(|w| w.id)
            };
            if let Some(ws_id) = target {
                switch_to_workspace(state_rc, ws_id);
            }
        }

        AppEvent::CreateWorkspace(name) => {
            let ws_id = {
                let mut st = state_rc.borrow_mut();
                let ws = st.storage.create_workspace(&name);
                let id = ws.id;
                st.workspaces.push(ws);
                id
            };
            switch_to_workspace(state_rc, ws_id);
            push_toast(state_rc, "Workspace created");
        }

        AppEvent::RenameWorkspace { id, name } => {
            {
                let mut st = state_rc.borrow_mut();
                st.storage.rename_workspace(id, &name);
                if let Some(w) = st.workspaces.iter_mut().find(|w| w.id == id) {
                    w.name = name.trim().to_string();
                }
            }
            push_chrome_state(state_rc);
            push_toast(state_rc, "Workspace renamed");
        }

        AppEvent::DeleteActiveWorkspace => {
            let mut moved: Vec<u64> = Vec::new();
            let fallback = {
                let mut st = state_rc.borrow_mut();
                if st.workspaces.len() <= 1 {
                    drop(st);
                    push_toast(state_rc, "Cannot delete last workspace");
                    return;
                }
                let del_id = st.active_workspace_id;
                let Some(next_ws_id) = st
                    .workspaces
                    .iter()
                    .find(|w| w.id != del_id)
                    .map(|w| w.id)
                else {
                    return;
                };
                for tab in &mut st.tabs {
                    if tab.workspace_id == del_id {
                        tab.workspace_id = next_ws_id;
                        moved.push(tab.id);
                    }
                }
                st.storage.delete_workspace(del_id);
                st.workspaces.retain(|w| w.id != del_id);
                st.active_workspace_id = next_ws_id;
                if !st.is_private {
                    st.storage.save_active_workspace_id(next_ws_id);
                }
                next_ws_id
            };
            for id in moved {
                rebind_tab_profile_if_needed(state_rc, id);
            }
            switch_to_workspace(state_rc, fallback);
            save_session_now(state_rc);
            push_toast(state_rc, "Workspace deleted (tabs moved)");
        }

        AppEvent::MoveTabToWorkspace {
            tab_id,
            workspace_id,
        } => {
            let need_switch = {
                let mut st = state_rc.borrow_mut();
                if !st.workspaces.iter().any(|w| w.id == workspace_id) {
                    return;
                }
                let Some(tab) = st.tabs.iter_mut().find(|t| t.id == tab_id) else {
                    return;
                };
                let old_ws = tab.workspace_id;
                tab.workspace_id = workspace_id;
                if st
                    .split_view
                    .is_some_and(|sv| sv.left_tab_id == tab_id || sv.right_tab_id == tab_id)
                {
                    st.split_view = None;
                }
                if st.active_tab_id == tab_id && old_ws == st.active_workspace_id {
                    let same_ws: Vec<u64> = st
                        .tabs
                        .iter()
                        .filter(|t| t.workspace_id == old_ws)
                        .map(|t| t.id)
                        .collect();
                    let next_id = if let Some(id) = pick_next_active_tab(&same_ws, 0, &st.tab_mru) {
                        id
                    } else {
                        let id = next_tab_id_global();
                        st.tabs.push(make_tab(
                            id,
                            old_ws,
                            NEWTAB_URL.to_string(),
                            default_title_for_url(NEWTAB_URL),
                            false,
                        ));
                        id
                    };
                    st.active_tab_id = next_id;
                    record_tab_active(&mut st.tab_mru, next_id);
                    Some(next_id)
                } else {
                    None
                }
            };
            if let Some(id) = need_switch {
                ensure_tab_loaded(state_rc, id);
                layout_webviews(state_rc);
                focus_active_webview(state_rc);
            }
            rebind_tab_profile_if_needed(state_rc, tab_id);
            push_chrome_state(state_rc);
            save_session_now(state_rc);
            push_toast(state_rc, "Moved tab");
        }

        AppEvent::DuplicateTab(tab_id) => {
            let info = state_rc
                .borrow()
                .tabs
                .iter()
                .find(|t| t.id == tab_id)
                .map(|t| (t.url.clone(), t.workspace_id, t.session_override.clone()));
            if let Some((url, ws_id, session_override)) = info {
                let new_id = {
                    let mut st = state_rc.borrow_mut();
                    let id = next_tab_id_global();
                    let title = default_title_for_url(&url);
                    let mut tab = make_tab(id, ws_id, url, title, false);
                    tab.session_override = session_override;
                    st.tabs.push(tab);
                    st.active_workspace_id = ws_id;
                    st.active_tab_id = id;
                    st.tab_close_mode = TabCloseMode::History;
                    record_tab_active(&mut st.tab_mru, id);
                    id
                };
                ensure_tab_loaded(state_rc, new_id);
                push_chrome_state(state_rc);
                save_session_now(state_rc);
            }
        }

        AppEvent::HibernateTab(tab_id) => {
            let did = {
                let mut st = state_rc.borrow_mut();
                if st.active_tab_id == tab_id {
                    drop(st);
                    push_toast(state_rc, "Cannot hibernate active tab");
                    return;
                }
                if let Some(t) = st.tabs.iter_mut().find(|t| t.id == tab_id) {
                    if let Some(ref wv) = t.webview {
                        suspend_tab_webview(wv);
                        t.sleep_state = TabSleepState::SoftSleeping;
                        true
                    } else {
                        false
                    }
                } else {
                    false
                }
            };
            if did {
                push_chrome_state(state_rc);
                push_toast(state_rc, "Tab hibernated");
            }
        }

        AppEvent::CloseOtherTabs(keep_id) => {
            let to_close: Vec<u64> = {
                let st = state_rc.borrow();
                let Some(ws_id) = st.tabs.iter().find(|t| t.id == keep_id).map(|t| t.workspace_id)
                else {
                    return;
                };
                st.tabs
                    .iter()
                    .filter(|t| t.workspace_id == ws_id && t.id != keep_id && !t.pinned)
                    .map(|t| t.id)
                    .collect()
            };
            for id in to_close {
                handle_event(state_rc, AppEvent::CloseTab(Some(id)));
            }
        }

        AppEvent::CloseTabsToRight(anchor_id) => {
            let to_close: Vec<u64> = {
                let st = state_rc.borrow();
                let Some(ws_id) = st
                    .tabs
                    .iter()
                    .find(|t| t.id == anchor_id)
                    .map(|t| t.workspace_id)
                else {
                    return;
                };
                let ws_tabs: Vec<(u64, bool)> = st
                    .tabs
                    .iter()
                    .filter(|t| t.workspace_id == ws_id)
                    .map(|t| (t.id, t.pinned))
                    .collect();
                let Some(pos) = ws_tabs.iter().position(|(id, _)| *id == anchor_id) else {
                    return;
                };
                ws_tabs[pos + 1..]
                    .iter()
                    .filter(|(_, pinned)| !*pinned)
                    .map(|(id, _)| *id)
                    .collect()
            };
            for id in to_close {
                handle_event(state_rc, AppEvent::CloseTab(Some(id)));
            }
        }

        AppEvent::OpenTabMenu { tab_id, x, y } => {
            show_tab_context_menu(state_rc, tab_id, x, y);
        }

        AppEvent::OverlayPromptSubmit { action, value } => {
            hide_overlay_if_open(state_rc);
            if let Some(tid_str) = action.strip_prefix("new_tab_group:") {
                if let Ok(tid) = tid_str.parse::<u64>() {
                    handle_event(state_rc, AppEvent::CreateTabGroup { tab_id: tid, name: value });
                }
            } else if let Some(gid_str) = action.strip_prefix("rename_tab_group:") {
                if let Ok(gid) = gid_str.parse::<i64>() {
                    handle_event(state_rc, AppEvent::RenameTabGroup { id: gid, name: value });
                }
            } else if let Some(ws_str) = action.strip_prefix("rename_workspace:") {
                if let Ok(ws_id) = ws_str.parse::<i64>() {
                    handle_event(state_rc, AppEvent::RenameWorkspace { id: ws_id, name: value });
                }
            } else {
                match action.as_str() {
                    "new_workspace" => handle_event(state_rc, AppEvent::CreateWorkspace(value)),
                    "rename_workspace" => {
                        let id = state_rc.borrow().active_workspace_id;
                        handle_event(state_rc, AppEvent::RenameWorkspace { id, name: value });
                    }
                    "auto_refresh_secs" => {
                        if let Ok(n) = value.trim().parse::<u64>() {
                            handle_event(state_rc, AppEvent::SetAutoRefresh(Some(n.max(5))));
                        }
                    }
                    "add_torrent" => {
                        handle_event(state_rc, AppEvent::AddTorrentSource(value));
                    }
                    "save_recorded_flow" => {
                        let pending = state_rc.borrow_mut().pending_recorded_flow.take();
                        if let Some((start_url, steps)) = pending {
                            let step_count = steps.len();
                            let steps_json =
                                serde_json::to_string(&steps).unwrap_or_else(|_| "[]".to_string());
                            let saved = state_rc.borrow().storage.save_recorded_flow(
                                &value,
                                &start_url,
                                &steps_json,
                            );
                            broadcast_settings_state(state_rc);
                            push_toast(
                                state_rc,
                                &format!("Saved flow \"{}\" ({step_count} steps)", saved.name),
                            );
                        }
                    }
                    _ => {}
                }
            }
        }

        AppEvent::WindowDeactivated => {
            let mode = state_rc.borrow().overlay_mode;
            if mode == OverlayMode::Omnibox || mode == OverlayMode::Autofill {
                hide_overlay_without_focus(state_rc);
            }
            blur_chrome_omnibox(state_rc);
            maybe_snapshot_session_cookies(state_rc, 8);
        }

        AppEvent::SpeedDialReady(tab_id) => {
            {
                let mut st = state_rc.borrow_mut();
                if let Some(tab) = st.tabs.iter_mut().find(|t| t.id == tab_id) {
                    tab.url = NEWTAB_URL.to_string();
                }
            }
            push_speed_dial_to_tab(state_rc, tab_id);
        }

        AppEvent::SpeedDialAdd { title, url, folder } => {
            let resolved = resolve_input_with_keywords(&url, &state_rc.borrow().search_keywords);
            state_rc
                .borrow()
                .storage
                .add_speed_dial_with_folder(&title, &resolved, &folder);
            broadcast_speed_dial(state_rc);
        }

        AppEvent::SpeedDialEdit {
            id,
            title,
            url,
            folder,
        } => {
            let resolved = resolve_input_with_keywords(&url, &state_rc.borrow().search_keywords);
            state_rc
                .borrow()
                .storage
                .update_speed_dial_with_folder(id, &title, &resolved, Some(&folder));
            broadcast_speed_dial(state_rc);
        }

        AppEvent::SpeedDialReorder { from_id, to_id } => {
            state_rc.borrow().storage.reorder_speed_dial(from_id, to_id);
            broadcast_speed_dial(state_rc);
        }

        AppEvent::SpeedDialReorderRoot {
            from_tile_id,
            from_folder,
            to_root_idx,
        } => {
            state_rc.borrow().storage.reorder_speed_dial_root(
                from_tile_id,
                from_folder.as_deref(),
                to_root_idx,
            );
            broadcast_speed_dial(state_rc);
        }

        AppEvent::SpeedDialMergeIntoFolder {
            dragged_id,
            target_id,
        } => {
            let (folder, _) = state_rc
                .borrow()
                .storage
                .merge_speed_dial_into_folder(dragged_id, target_id);
            broadcast_speed_dial(state_rc);
            if !folder.is_empty() {
                push_toast(state_rc, &format!("Created folder \"{folder}\""));
            }
        }

        AppEvent::SpeedDialAddToFolder {
            tile_id,
            folder_name,
        } => {
            state_rc
                .borrow()
                .storage
                .add_speed_dial_to_folder(tile_id, &folder_name);
            broadcast_speed_dial(state_rc);
            push_toast(state_rc, &format!("Added to {folder_name}"));
        }

        AppEvent::SpeedDialRemoveFromFolder { tile_id } => {
            let prev = state_rc
                .borrow()
                .storage
                .remove_speed_dial_from_folder(tile_id);
            if let Some(prev_folder) = prev {
                let remaining = state_rc
                    .borrow()
                    .storage
                    .list_speed_dial()
                    .into_iter()
                    .filter(|t| t.folder_name.trim() == prev_folder)
                    .count();
                if remaining == 0 {
                    state_rc.borrow_mut().speed_dial_ui.close_folder_popout();
                }
                broadcast_speed_dial(state_rc);
                push_toast(state_rc, "Moved out of folder");
            }
        }

        AppEvent::SpeedDialRenameFolder { old_name, new_name } => {
            state_rc
                .borrow()
                .storage
                .rename_speed_dial_folder(&old_name, &new_name);
            {
                let mut st = state_rc.borrow_mut();
                if st.speed_dial_ui.open_folder.as_deref() == Some(old_name.as_str()) {
                    st.speed_dial_ui.open_folder = Some(new_name.clone());
                }
                if st.speed_dial_ui.rendered_folder.as_deref() == Some(old_name.as_str()) {
                    st.speed_dial_ui.rendered_folder = Some(new_name.clone());
                }
                let old_key = crate::speed_dial_ui::SdEntryKey::Folder(old_name);
                let new_key = crate::speed_dial_ui::SdEntryKey::Folder(new_name);
                if let Some(pos) = st.speed_dial_ui.entry_anim_pos.remove(&old_key) {
                    st.speed_dial_ui.entry_anim_pos.insert(new_key, pos);
                }
            }
            broadcast_speed_dial(state_rc);
        }

        AppEvent::SpeedDialRemove(id) => {
            state_rc.borrow().storage.remove_speed_dial(id);
            broadcast_speed_dial(state_rc);
        }

        AppEvent::WindowDrag => {
            hide_overlay_if_open(state_rc);
            let hwnd = state_rc.borrow().hwnd;
            unsafe {
                let _ = ReleaseCapture();
                SendMessageW(
                    hwnd,
                    WM_NCLBUTTONDOWN,
                    Some(WPARAM(HTCAPTION as usize)),
                    None,
                );
            }
        }

        AppEvent::WindowMinimize => {
            hide_overlay_if_open(state_rc);
            let hwnd = state_rc.borrow().hwnd;
            unsafe {
                let _ = ShowWindow(hwnd, SW_MINIMIZE);
            }
        }

        AppEvent::WindowToggleMaximize => {
            hide_overlay_if_open(state_rc);
            let hwnd = state_rc.borrow().hwnd;
            unsafe {
                if IsZoomed(hwnd).as_bool() {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                } else {
                    let _ = ShowWindow(hwnd, SW_MAXIMIZE);
                }
            }
            push_chrome_state(state_rc);
        }

        AppEvent::WindowClose => {
            let hwnd = state_rc.borrow().hwnd;
            unsafe {
                let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }

        AppEvent::TabPageBackground { tab_id, loaded } => {
            let st = state_rc.borrow();
            if let Some(tab) = st.tabs.iter().find(|t| t.id == tab_id) {
                if let Some(ctrl) = &tab.controller {
                    crate::webview::set_page_background(ctrl, loaded && !is_internal_url(&tab.url));
                }
            }
            drop(st);
            resume_agent_visual(state_rc, tab_id);
        }

        AppEvent::TabNavigationStarting { tab_id, nav_id, url } => {
            agent_navigation_started(state_rc, tab_id, nav_id, &url);
            {
                let mut st = state_rc.borrow_mut();
                if let Some(tab) = st.tabs.iter_mut().find(|t| t.id == tab_id) {
                    tab.is_loading = true;
                    tab.in_pip = false;
                    tab.blocked_count = 0;
                    tab.blocked_breakdown.clear();
                    tab.blocked_domains.clear();
                }
            }
            push_chrome_state(state_rc);
        }

        AppEvent::TabNavigationCompleted { tab_id, success, end } => {
            let mut zoom_reset: Option<ICoreWebView2Controller> = None;
            let (
                inject,
                site_apply,
                became_visible,
                is_active,
                is_newtab,
                is_settings,
                visit,
                https_fail,
            ) = {
                let mut st = state_rc.borrow_mut();
                let adblock = st.adblock.clone();
                let active_id = st.active_tab_id;
                let is_private = st.is_private;
                let site_pref_lookup = st
                    .tabs
                    .iter()
                    .find(|t| t.id == tab_id)
                    .filter(|t| t.url.starts_with("http://") || t.url.starts_with("https://"))
                    .map(|t| extract_host(&t.url))
                    .and_then(|h| st.site_prefs(&h));
                if let Some(tab) = st.tabs.iter_mut().find(|t| t.id == tab_id) {
                    tab.is_loading = false;
                    let revealed = tab.awaiting_first_load;
                    tab.awaiting_first_load = false;
                    let is_nt = tab.url == NEWTAB_URL;
                    let is_st = is_internal_url(&tab.url) && !is_nt;

                    let https_fail = if !success {
                        // Nothing new may have loaded (a download, a 204, a cancelled request), so
                        // go back to the address of the page that is really on screen.
                        if tab.url.starts_with("http://") || tab.url.starts_with("https://") {
                            if let Some(live) = tab
                                .webview
                                .as_ref()
                                .map(crate::webview::live_source)
                                .filter(|u| u.starts_with("http://") || u.starts_with("https://"))
                            {
                                tab.url = live;
                            }
                        }
                        let failed = tab
                            .upgraded_from_http
                            .take()
                            .and_then(|orig| tab.webview.clone().map(|wv| (wv, orig)));
                        if let Some((_, orig)) = &failed {
                            // The interstitial replaces the page, so show the address it is about.
                            tab.url = orig.replacen("http://", "https://", 1);
                        }
                        failed
                    } else {
                        tab.upgraded_from_http = None;
                        None
                    };

                    let visit = if success && !is_private && !tab.is_guest() && !is_nt && !is_st {
                        Some((
                            tab.url.clone(),
                            tab.title.clone(),
                            tab.webview.clone(),
                        ))
                    } else {
                        None
                    };
                    let host = extract_host(&tab.url);
                    let cosmetic = if adblock.is_tab_paused(tab_id) {
                        crate::adblock::CosmeticResources::default()
                    } else {
                        adblock.cosmetic_resources(&tab.url, &host)
                    };
                    let inject = tab.webview.clone().and_then(|wv| {
                        let script = if success { cosmetic.script } else { None };
                        if cosmetic.css.is_some() || script.is_some() {
                            Some((wv, cosmetic.css, script, cosmetic.generic))
                        } else {
                            None
                        }
                    });
                    let site_apply = if let Some(pref) = site_pref_lookup {
                        let zoom = pref.zoom_factor.clamp(0.5, 3.0);
                        tab.zoom_factor = zoom;
                        Some((
                            tab.controller.clone(),
                            tab.webview.clone(),
                            zoom,
                            pref.custom_css,
                            pref.auto_dark,
                            pref.disable_js,
                        ))
                    } else {
                        // No saved zoom for this site: don't carry over the previous site's zoom.
                        // Private and guest zoom is never saved, so it is left as the user set it.
                        if success
                            && !is_private
                            && !tab.is_guest()
                            && !host.is_empty()
                            && tab.zoom_factor != 1.0
                        {
                            tab.zoom_factor = 1.0;
                            zoom_reset = tab.controller.clone();
                        }
                        None
                    };
                    (
                        inject,
                        site_apply,
                        revealed,
                        tab_id == active_id,
                        is_nt,
                        is_st,
                        visit,
                        https_fail,
                    )
                } else {
                    (None, None, false, false, false, false, None, None)
                }
            };

            if let Some(ctrl) = zoom_reset {
                set_controller_zoom(&ctrl, 1.0);
            }
            if let Some((wv, orig_http)) = https_fail {
                show_https_interstitial(&wv, &orig_http);
            }
            if let Some((url, title, wv_opt)) = visit {
                state_rc.borrow().storage.record_visit_async(&url, &title);
                if let Some(wv) = wv_opt {
                    crate::webview::extract_page_text_for_index(&wv);
                }
            }
            if is_newtab {
                push_speed_dial_to_tab(state_rc, tab_id);
            }
            if is_settings {
                broadcast_settings_state(state_rc);
                push_extensions_state_to_tab_or_all(state_rc);
            }
            if became_visible {
                layout_webviews(state_rc);
                if is_active {
                    if is_newtab {
                        focus_omnibox_if_idle(state_rc);
                    } else {
                        let st = state_rc.borrow();
                        if let Some(ctrl) = st
                            .tabs
                            .iter()
                            .find(|t| t.id == tab_id)
                            .and_then(|t| t.controller.as_ref())
                        {
                            unsafe {
                                let _ = ctrl.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
                            }
                        }
                    }
                }
            }
            if let Some((wv, css, script, generic)) = inject {
                if let Some(css) = css {
                    crate::webview::inject_cosmetic_css(&wv, &css);
                }
                if generic {
                    crate::webview::inject_generic_hiding(&wv);
                }
                if let Some(script) = script {
                    crate::webview::inject_cosmetic_script(&wv, &script);
                }
            }
            if let Some((ctrl_opt, wv_opt, zoom, user_css, auto_dark, disable_js)) = site_apply {
                if let Some(ctrl) = ctrl_opt {
                    set_controller_zoom(&ctrl, zoom);
                }
                if let Some(wv) = wv_opt {
                    if !user_css.trim().is_empty() {
                        inject_user_css(&wv, &user_css);
                    }
                    inject_auto_dark(&wv, auto_dark);
                    set_script_enabled(&wv, !disable_js);
                }
            }
            resolve_pending_agent_tab_waits(state_rc, tab_id, Some(&end));
            resolve_pending_agent_nav_waits(state_rc, tab_id, &end);
            {
                let mut st = state_rc.borrow_mut();
                st.blocked_chrome_dirty = false;
                st.last_blocked_chrome_push = Instant::now();
            }
            update_pdf_mouse_hook(state_rc);
            if success {
                maybe_apply_video_resume(state_rc, tab_id);
            }
            let (fmt_wv, rec_wv_count, shield_sync, sync_split_wv, cws_sync_wv) = {
                let st = state_rc.borrow();
                let tab_opt = st.tabs.iter().find(|t| t.id == tab_id);
                let wv = tab_opt.and_then(|t| t.webview.clone());
                let fmt = if success
                    && !is_newtab
                    && !is_settings
                    && tab_opt.is_some_and(|t| t.url != VIEWER_URL)
                    && st.config.auto_format_json_md
                {
                    wv.clone()
                } else {
                    None
                };
                let sync_split = if success
                    && st.split_view.is_some_and(|sv| {
                        sv.sync_scroll && (sv.left_tab_id == tab_id || sv.right_tab_id == tab_id)
                    })
                {
                    wv.clone()
                } else {
                    None
                };
                let rec = st.recording.as_ref().and_then(|r| {
                    if r.tab_id == tab_id && !is_newtab && !is_settings {
                        wv.clone().map(|w| (w, r.steps.len()))
                    } else {
                        None
                    }
                });
                let sync = tab_opt.and_then(|t| {
                    if !is_newtab && !is_settings {
                        let host = extract_host(&t.url);
                        let paused = !st.adblock.is_enabled_for(tab_id, &host);
                        t.webview
                            .clone()
                            .map(|w| (w, paused, st.config.gestures_enabled))
                    } else {
                        None
                    }
                });
                let cws_wv = if success
                    && !st.is_private
                    && tab_opt.is_some_and(|t| is_cws_url(&t.url))
                {
                    wv.clone()
                } else {
                    None
                };
                (fmt, rec, sync, sync_split, cws_wv)
            };
            if let Some((wv, paused, gestures_enabled)) = shield_sync {
                crate::webview::set_popup_shield_paused(&wv, paused);
                crate::webview::set_gestures_enabled(&wv, gestures_enabled);
            }
            if let Some(wv) = fmt_wv {
                crate::webview::inject_auto_formatter(&wv);
            }
            if let Some(wv) = cws_sync_wv {
                crate::webview::inject_cws_hook(&wv);
                push_cws_extensions_state_to_tab(state_rc, tab_id);
            }
            if let Some(wv) = sync_split_wv {
                crate::webview::set_split_scroll_sync(&wv, true);
            }
            if let Some((wv, count)) = rec_wv_count {
                crate::webview::inject_recorder(&wv, count);
            }
            maybe_snapshot_session_cookies(state_rc, 15);
            push_chrome_state(state_rc);
            push_history_state(state_rc);
            save_session_now(state_rc);
        }

        AppEvent::TabSourceChanged {
            tab_id,
            url,
            can_go_back,
            can_go_forward,
        } => {
            let (rec_update, cws_sync_wv) = {
                let mut st = state_rc.borrow_mut();
                let cws_wv = if !st.is_private && is_cws_url(&url) {
                    st.tabs
                        .iter()
                        .find(|t| t.id == tab_id)
                        .and_then(|t| t.webview.clone())
                } else {
                    None
                };
                if let Some(tab) = st.tabs.iter_mut().find(|t| t.id == tab_id) {
                    if !url.starts_with("data:") && url != "about:blank" {
                        let new_origin = crate::cert::extract_https_origin(&url);
                        if tab
                            .cert_info
                            .as_ref()
                            .is_some_and(|ci| new_origin.as_deref() != Some(ci.origin.as_str()))
                        {
                            tab.cert_info = None;
                        }
                        tab.url = url.clone();
                    }
                    tab.can_go_back = can_go_back;
                    tab.can_go_forward = can_go_forward;
                }
                if !url.starts_with("data:") && url != "about:blank" {
                    let host = extract_host(&url);
                    if !host.is_empty() {
                        if let Some(cached) = st.storage.get_host_favicon(&host) {
                            if let Some(tab) = st.tabs.iter_mut().find(|t| t.id == tab_id) {
                                if !tab.favicon_uri.starts_with("data:image/") {
                                    tab.favicon_uri = cached;
                                }
                            }
                        }
                    }
                }
                let rec_u = if url.starts_with("http://") || url.starts_with("https://") {
                    if let Some(ref mut rec) = st.recording {
                        if rec.tab_id == tab_id && url != rec.start_url {
                            let same_last = rec
                                .steps
                                .iter()
                                .rev()
                                .find(|s| s.action == "navigate")
                                .and_then(|s| s.url.as_deref())
                                == Some(url.as_str());
                            if !same_last {
                                crate::macros::push_recorded_step(
                                    &mut rec.steps,
                                    crate::macros::RecordedStep {
                                        action: "navigate".to_string(),
                                        selector: None,
                                        text: None,
                                        value: None,
                                        key: None,
                                        url: Some(url),
                                        label: None,
                                    },
                                );
                                let count = rec.steps.len();
                                let wv = st
                                    .tabs
                                    .iter()
                                    .find(|t| t.id == tab_id)
                                    .and_then(|t| t.webview.clone());
                                Some((wv, count))
                            } else {
                                None
                            }
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                } else {
                    None
                };
                (rec_u, cws_wv)
            };
            if let Some((Some(wv), count)) = rec_update {
                crate::webview::update_recorder_count(&wv, count);
            }
            if let Some(wv) = cws_sync_wv {
                crate::webview::inject_cws_hook(&wv);
                push_cws_extensions_state_to_tab(state_rc, tab_id);
            }
            update_pdf_mouse_hook(state_rc);
            maybe_apply_video_resume(state_rc, tab_id);
            push_chrome_state(state_rc);
            push_history_state(state_rc);
            save_session_now(state_rc);
        }

        AppEvent::TabTitleChanged { tab_id, title } => {
            let visit = {
                let mut st = state_rc.borrow_mut();
                let is_private = st.is_private;
                if let Some(tab) = st.tabs.iter_mut().find(|t| t.id == tab_id) {
                    if !title.is_empty() && !title.starts_with("data:") {
                        tab.title = title.clone();
                        if !is_private && !tab.is_guest() && !is_internal_url(&tab.url) {
                            Some((tab.url.clone(), title))
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                } else {
                    None
                }
            };
            if let Some((url, title)) = visit {
                state_rc.borrow().storage.record_visit_async(&url, &title);
            }
            push_chrome_state(state_rc);
            push_history_state(state_rc);
            save_session_now(state_rc);
        }

        AppEvent::TabFaviconChanged { tab_id, uri } => {
            let fetch_target = {
                let mut st = state_rc.borrow_mut();
                let mut target = None;
                let tab_url = st
                    .tabs
                    .iter()
                    .find(|t| t.id == tab_id)
                    .map(|t| t.url.clone());
                let host = tab_url.as_deref().map(extract_host).unwrap_or_default();
                let is_guest = st.tabs.iter().any(|t| t.id == tab_id && t.is_guest());
                if uri.starts_with("data:image/") {
                    if let Some(t) = st.tabs.iter_mut().find(|t| t.id == tab_id) {
                        t.favicon_uri = uri.clone();
                    }
                    if !st.is_private && !is_guest && !host.is_empty() {
                        st.storage.upsert_host_favicon_async(&host, &uri);
                    }
                } else if uri.starts_with("http://") || uri.starts_with("https://") {
                    if let Some(cached) = if !host.is_empty() {
                        st.storage.get_host_favicon(&host)
                    } else {
                        None
                    } {
                        if let Some(t) = st.tabs.iter_mut().find(|t| t.id == tab_id) {
                            t.favicon_uri = cached;
                        }
                    } else if !host.is_empty() && !is_guest {
                        target = Some((host, uri));
                    }
                } else if let Some(t) = st.tabs.iter_mut().find(|t| t.id == tab_id) {
                    if !uri.is_empty() {
                        t.favicon_uri = uri;
                    }
                }
                target
            };
            if let Some((host, icon_url)) = fetch_target {
                spawn_favicon_fetch(host, icon_url);
            }
            push_chrome_state(state_rc);
        }

        AppEvent::TabAudioChanged { tab_id, is_playing } => {
            {
                let mut st = state_rc.borrow_mut();
                if let Some(tab) = st.tabs.iter_mut().find(|t| t.id == tab_id) {
                    tab.is_playing_audio = is_playing;
                }
            }
            push_chrome_state(state_rc);
        }

        AppEvent::TabBlockedRequest {
            tab_id,
            category,
            domain,
        } => {
            let (should_push, refresh_menu) = {
                let mut st = state_rc.borrow_mut();
                let is_active = st.active_tab_id == tab_id;
                if let Some(tab) = st.tabs.iter_mut().find(|t| t.id == tab_id) {
                    tab.blocked_breakdown.record(category);
                    tab.blocked_count = tab.blocked_breakdown.total();
                    if !domain.is_empty() {
                        let entry = tab
                            .blocked_domains
                            .entry(domain.to_ascii_lowercase())
                            .or_insert(0);
                        *entry = entry.saturating_add(1);
                    }
                }
                let refresh = is_active && st.overlay_mode == OverlayMode::ShieldMenu;
                let push = if is_active {
                    if st.last_blocked_chrome_push.elapsed().as_millis() >= 250 {
                        st.last_blocked_chrome_push = Instant::now();
                        st.blocked_chrome_dirty = false;
                        true
                    } else {
                        st.blocked_chrome_dirty = true;
                        false
                    }
                } else {
                    false
                };
                (push, refresh)
            };
            if should_push {
                push_chrome_state(state_rc);
            }
            if refresh_menu {
                refresh_shield_menu_if_open(state_rc);
            }
        }

        AppEvent::Gesture {
            stroke,
            shift,
            context,
        } => {
            if !state_rc.borrow().config.gestures_enabled {
                return;
            }
            if context.kind == "page" {
                let macro_id = state_rc
                    .borrow()
                    .macros
                    .find_by_gesture(&stroke, shift)
                    .map(|m| m.id.clone());
                if let Some(mid) = macro_id {
                    handle_event(state_rc, AppEvent::RunMacro(mid));
                    return;
                }
            }
            let action = state_rc
                .borrow()
                .gestures
                .resolve(&context.kind, &stroke, shift);
            if let Some(action) = action {
                execute_gesture_action(state_rc, action, context);
            }
        }

        AppEvent::CopyText(text) => {
            copy_to_clipboard(&text);
        }

        AppEvent::CopySecretText(text) => {
            copy_secret_to_clipboard(&text);
        }

        // --- M6: Password Generator ---
        AppEvent::VaultGeneratePassword { passphrase } => {
            let pw = generate_password(20, passphrase);
            copy_secret_to_clipboard(&pw);
            let targets: Vec<ICoreWebView2> = state_rc
                .borrow()
                .tabs
                .iter()
                .filter(|t| t.url == PASSWORDS_URL)
                .filter_map(|t| t.webview.clone())
                .collect();
            if let Ok(json) = serde_json::to_string(&serde_json::json!({
                "type": "generated_password",
                "password": pw,
            })) {
                for wv in targets {
                    post_json_to_webview(&wv, &json);
                }
            }
            push_toast(
                state_rc,
                if passphrase {
                    "Passphrase generated & copied"
                } else {
                    "Password generated & copied"
                },
            );
        }

        // --- M7: Zapper + Tracking Stripper + Site CSS/Data ---
        AppEvent::TrackingStrippedNavigate {
            tab_id,
            cleaned_url,
        } => {
            retarget_agent_navigation(state_rc, tab_id, &cleaned_url, &cleaned_url);
            // `Tab::url` follows once the navigation commits; until then the old page is on screen.
            let wv = state_rc
                .borrow()
                .tabs
                .iter()
                .find(|t| t.id == tab_id)
                .and_then(|t| t.webview.clone());
            if let Some(wv) = wv {
                if !crate::webview::navigate_tab(&wv, &cleaned_url) {
                    set_tab_url(state_rc, tab_id, &cleaned_url);
                    recover_single_tab(
                        state_rc,
                        tab_id,
                        "TrackingStrippedNavigate hit dead WebView2",
                        false,
                    );
                }
            }
        }

        AppEvent::StartElementZapper => {
            let wv = {
                let st = state_rc.borrow();
                st.tabs
                    .iter()
                    .find(|t| t.id == st.active_tab_id)
                    .filter(|t| t.url.starts_with("http://") || t.url.starts_with("https://"))
                    .and_then(|t| t.webview.clone())
            };
            if let Some(wv) = wv {
                start_element_zapper(&wv);
            } else {
                push_toast(state_rc, "Element Zapper works on http/https pages");
            }
        }

        AppEvent::ZapperAddRule { tab_id, selector } => {
            let rule = {
                let st = state_rc.borrow();
                let host = st
                    .tabs
                    .iter()
                    .find(|t| t.id == tab_id)
                    .map(|t| extract_host(&t.url))
                    .unwrap_or_default();
                if host.is_empty() {
                    None
                } else {
                    st.adblock.add_zapper_rule(&host, &selector)
                }
            };
            if rule.is_some() {
                broadcast_settings_state(state_rc);
                push_toast(state_rc, "Zapped & saved rule");
            }
        }

        AppEvent::SettingsRemoveZapperRule(rule) => {
            state_rc.borrow().adblock.remove_zapper_rule(&rule);
            broadcast_settings_state(state_rc);
            push_toast(state_rc, "Zapper rule removed");
        }

        AppEvent::SettingsUpsertSiteCss { host, css } => {
            let clean_host = host.trim().to_ascii_lowercase();
            if clean_host.is_empty() {
                return;
            }
            let targets: Vec<ICoreWebView2> = {
                let st = state_rc.borrow();
                st.storage.set_site_css(&clean_host, &css);
                st.tabs
                    .iter()
                    .filter(|t| extract_host(&t.url).eq_ignore_ascii_case(&clean_host))
                    .filter_map(|t| t.webview.clone())
                    .collect()
            };
            for wv in targets {
                inject_user_css(&wv, &css);
            }
            broadcast_settings_state(state_rc);
            broadcast_settings_status(
                state_rc,
                "siteCssStatus",
                &format!("Saved CSS for {clean_host}"),
            );
            push_toast(state_rc, &format!("Saved CSS for {clean_host}"));
        }

        AppEvent::SettingsResetSitePref(host) => {
            let clean_host = host.trim().to_ascii_lowercase();
            let targets: Vec<(Option<ICoreWebView2Controller>, Option<ICoreWebView2>)> = {
                let mut st = state_rc.borrow_mut();
                st.storage.delete_site_pref(&clean_host);
                st.tabs
                    .iter_mut()
                    .filter(|t| extract_host(&t.url).eq_ignore_ascii_case(&clean_host))
                    .map(|t| {
                        t.zoom_factor = 1.0;
                        (t.controller.clone(), t.webview.clone())
                    })
                    .collect()
            };
            for (ctrl_opt, wv_opt) in targets {
                if let Some(ctrl) = ctrl_opt {
                    set_controller_zoom(&ctrl, 1.0);
                }
                if let Some(wv) = wv_opt {
                    inject_user_css(&wv, "");
                    inject_auto_dark(&wv, false);
                }
            }
            sync_auto_dark_preload_all_tabs(state_rc);
            broadcast_settings_state(state_rc);
            push_toast(state_rc, &format!("Reset site preferences for {clean_host}"));
        }

        AppEvent::OpenSiteCssForCurrentHost => {
            let (host, css, existing_settings) = {
                let mut st = state_rc.borrow_mut();
                let host = st
                    .tabs
                    .iter()
                    .find(|t| t.id == st.active_tab_id)
                    .filter(|t| t.url.starts_with("http://") || t.url.starts_with("https://"))
                    .map(|t| extract_host(&t.url))
                    .unwrap_or_default();
                if host.is_empty() {
                    drop(st);
                    push_toast(state_rc, "Open a website first to edit per-site CSS");
                    return;
                }
                let css = st
                    .storage
                    .get_site_prefs(&host)
                    .map(|p| p.custom_css)
                    .unwrap_or_default();
                let existing = st
                    .tabs
                    .iter()
                    .find(|t| t.url == SETTINGS_URL)
                    .map(|t| (t.id, t.webview.clone()));
                if existing.is_none() {
                    st.pending_settings_css_host = Some(host.clone());
                }
                (host, css, existing)
            };
            if let Some((sid, wv_opt)) = existing_settings {
                handle_event(state_rc, AppEvent::SwitchTab(sid));
                if let Some(wv) = wv_opt {
                    if let Ok(json) = serde_json::to_string(&serde_json::json!({
                        "type": "open_site_css",
                        "host": host,
                        "css": css,
                    })) {
                        post_json_to_webview(&wv, &json);
                    }
                }
            } else {
                handle_event(state_rc, AppEvent::OpenSettings);
            }
        }

        AppEvent::ClearSiteDataActive => {
            let target = {
                let st = state_rc.borrow();
                st.tabs
                    .iter()
                    .find(|t| t.id == st.active_tab_id)
                    .and_then(|t| {
                        let origin = normalize_origin(&t.url)?;
                        t.webview.clone().map(|wv| (wv, origin))
                    })
            };
            if let Some((wv, origin)) = target {
                clear_origin_site_data(&wv, origin);
            } else {
                push_toast(state_rc, "No website origin to clear");
            }
        }

        AppEvent::SiteDataCleared { origin, ok } => {
            if ok {
                push_toast(state_rc, &format!("Cleared data for {origin}"));
                handle_event(state_rc, AppEvent::Reload);
            } else {
                push_toast(state_rc, &format!("Failed to clear data for {origin}"));
            }
        }

        // --- M8: Reader + Screenshots + Default Browser + Favicon Cache ---
        AppEvent::ToggleReaderMode => {
            let wv = {
                let st = state_rc.borrow();
                st.tabs
                    .iter()
                    .find(|t| t.id == st.active_tab_id)
                    .filter(|t| t.url.starts_with("http://") || t.url.starts_with("https://"))
                    .and_then(|t| t.webview.clone())
            };
            if let Some(wv) = wv {
                toggle_reader_mode(&wv);
            } else {
                push_toast(state_rc, "Reader Mode works on http/https pages");
            }
        }

        AppEvent::CaptureScreenshot {
            full_page,
            save_to_file,
        } => {
            if let Some(wv) = active_webview(state_rc) {
                capture_screenshot(&wv, full_page, save_to_file);
            }
        }

        AppEvent::ScreenshotCaptured {
            png_bytes,
            save_to_file,
        } => {
            let mut saved_path: Option<PathBuf> = None;
            if save_to_file {
                if let Ok(profile) = std::env::var("USERPROFILE") {
                    let dir = PathBuf::from(profile).join("Pictures").join("Edgey");
                    let _ = std::fs::create_dir_all(&dir);
                    let ts = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_secs())
                        .unwrap_or(0);
                    let path = dir.join(format!("edgey-{ts}.png"));
                    if std::fs::write(&path, &png_bytes).is_ok() {
                        saved_path = Some(path);
                    }
                }
            }
            copy_png_to_clipboard(&png_bytes, saved_path.as_deref());
            let msg = match saved_path {
                Some(p) => format!("Copied & saved {}", p.file_name().unwrap_or_default().to_string_lossy()),
                None => "Screenshot copied to clipboard".to_string(),
            };
            push_toast(state_rc, &msg);
        }

        AppEvent::ScreenshotFailed => {
            push_toast(state_rc, "Screenshot capture failed");
        }

        AppEvent::RegisterDefaultBrowser => match crate::default_browser::register_default_browser_hkcu() {
            Ok(()) => {
                broadcast_settings_state(state_rc);
                broadcast_settings_status(
                    state_rc,
                    "defaultBrowserStatus",
                    "Choose Edgey in Windows Default Apps.",
                );
                push_toast(state_rc, "Opening Windows Default Apps…");
            }
            Err(e) => {
                broadcast_settings_status(
                    state_rc,
                    "defaultBrowserStatus",
                    &format!("Registration failed: {e}"),
                );
                push_toast(state_rc, "Default browser registration failed");
            }
        },

        AppEvent::CheckForUpdates { manual } => {
            state_rc.borrow_mut().last_update_check = Instant::now();
            crate::updater::check_for_updates_async(manual, 0);
        }

        AppEvent::UpdateStatusChanged { status, manual } => {
            let toast_msg = match &status {
                crate::updater::UpdateStatus::ReadyToRestart { version, .. } => {
                    Some(format!("Edgey v{version} ready — click Update to restart"))
                }
                crate::updater::UpdateStatus::UpToDate { .. } if manual => {
                    Some("Edgey is up to date".to_string())
                }
                crate::updater::UpdateStatus::NotInstalled { .. } if manual => {
                    Some("Install Edgey Setup.exe to enable OTA updates".to_string())
                }
                crate::updater::UpdateStatus::Error { message, .. } if manual => {
                    Some(format!("Update check failed: {message}"))
                }
                _ => None,
            };
            state_rc.borrow_mut().update_status = status;
            push_chrome_state(state_rc);
            broadcast_settings_state(state_rc);
            if let Some(msg) = toast_msg {
                push_toast(state_rc, &msg);
            }
        }

        AppEvent::ApplyUpdateAndRestart => {
            match crate::updater::stage_apply_and_restart() {
                Ok(()) => {
                    let hwnd = state_rc.borrow().hwnd;
                    crate::window::broadcast_exit_all(hwnd);
                }
                Err(msg) => {
                    push_toast(state_rc, &format!("Update failed: {msg}"));
                }
            }
        }

        AppEvent::FaviconCached { host, data_uri } => {
            {
                let mut st = state_rc.borrow_mut();
                st.storage.upsert_host_favicon_async(&host, &data_uri);
                let host_lc = host.trim().to_ascii_lowercase();
                for t in &mut st.tabs {
                    if extract_host(&t.url).to_ascii_lowercase() == host_lc {
                        t.favicon_uri = data_uri.clone();
                    }
                }
            }
            push_chrome_state(state_rc);
            broadcast_speed_dial(state_rc);
        }

        AppEvent::AgentConnectionChanged(delta) => {
            {
                let mut st = state_rc.borrow_mut();
                if delta >= 0 {
                    st.agent_connected_count = st.agent_connected_count.saturating_add(delta as usize);
                } else {
                    st.agent_connected_count = st.agent_connected_count.saturating_sub((-delta) as usize);
                }
                if st.agent_connected_count == 0 {
                    st.agent_status_text.clear();
                    st.agent_status_until = None;
                    st.agent_last_tab = None;
                }
            }
            if state_rc.borrow().agent_connected_count == 0 {
                release_agent_tabs(state_rc);
            }
            push_chrome_state(state_rc);
            for w in all_window_states() {
                broadcast_settings_state(&w);
            }
        }

        AppEvent::AgentRpc(rpc) => {
            handle_agent_rpc(state_rc, rpc);
        }

        AppEvent::AgentCdpEvent {
            tab_id,
            event,
            payload,
        } => {
            handle_agent_cdp_event(state_rc, tab_id, event, payload);
        }

        AppEvent::AgentPillMenu { x, y } => {
            show_agent_pill_menu(state_rc, x, y);
        }

        AppEvent::ToggleShareTabWithAgent(tab_id) => {
            let (shared, attach_wv, blocked) = {
                let mut st = state_rc.borrow_mut();
                let Some(tab) = st.tabs.iter_mut().find(|t| t.id == tab_id) else {
                    return;
                };
                if !tab.agent_accessible && tab.url.starts_with("edgey://") {
                    (false, None, true)
                } else {
                    tab.agent_accessible = !tab.agent_accessible;
                    if !tab.agent_accessible {
                        stop_sharing(tab);
                    }
                    let attach = if tab.agent_accessible && !tab.agent_cdp_attached {
                        tab.agent_cdp_attached = true;
                        tab.webview.clone()
                    } else {
                        None
                    };
                    (tab.agent_accessible, attach, false)
                }
            };
            if blocked {
                push_toast(state_rc, "Internal edgey:// pages cannot be shared with agents");
                return;
            }
            if let Some(wv) = attach_wv {
                crate::webview::attach_agent_cdp(&wv, tab_id);
            }
            if !shared {
                release_agent_tab(state_rc, tab_id);
            }
            layout_webviews(state_rc);
            push_chrome_state(state_rc);
            broadcast_settings_state(state_rc);
            push_toast(
                state_rc,
                if shared {
                    "Tab shared with AI Agent"
                } else {
                    "AI Agent access revoked"
                },
            );
        }

        AppEvent::ToggleAgentViewOnly(tab_id) => {
            let shared = |st: &AppState| st.tabs.iter().any(|t| t.id == tab_id && t.agent_accessible);
            if !shared(&state_rc.borrow()) {
                handle_event(state_rc, AppEvent::ToggleShareTabWithAgent(tab_id));
                if !shared(&state_rc.borrow()) {
                    return;
                }
            }
            let view_only = {
                let mut st = state_rc.borrow_mut();
                let Some(tab) = st.tabs.iter_mut().find(|t| t.id == tab_id) else {
                    return;
                };
                tab.agent_view_only = !tab.agent_view_only;
                tab.agent_view_only
            };
            push_chrome_state(state_rc);
            broadcast_settings_state(state_rc);
            push_toast(
                state_rc,
                if view_only {
                    "AI Agent can only look at this tab"
                } else {
                    "AI Agent can browse and click in this tab"
                },
            );
        }

        AppEvent::AnswerAgent { tab_id, done } => {
            end_agent_handover(state_rc, tab_id, if done { "done" } else { "cancelled" });
        }

        AppEvent::SettingsBlockAgentSite { site, block } => {
            let Some(site) = crate::agent::clean_site(&site) else {
                broadcast_settings_status(state_rc, "agentSiteStatus", "That is not a site. Use a form such as bank.com.");
                return;
            };
            {
                let mut st = state_rc.borrow_mut();
                st.config.agent_blocked_sites.retain(|s| *s != site);
                if block {
                    st.config.agent_blocked_sites.push(site);
                    st.config.agent_blocked_sites.sort();
                }
                st.config.save(&st.config_path);
            }
            sync_settings_across_windows(state_rc);
            broadcast_settings_state(state_rc);
            broadcast_settings_status(state_rc, "agentSiteStatus", "");
        }

        AppEvent::ToggleAgentPaused => {
            let paused = {
                let mut st = state_rc.borrow_mut();
                st.agent_paused = !st.agent_paused;
                st.agent_paused
            };
            if paused {
                release_agent_tabs(state_rc);
            }
            sync_settings_across_windows(state_rc);
            push_chrome_state(state_rc);
            broadcast_settings_state(state_rc);
            push_toast(
                state_rc,
                if paused {
                    "AI Agent paused"
                } else {
                    "AI Agent resumed"
                },
            );
        }

        AppEvent::RevokeAgentTab(tab_id) => {
            if let Some(tab) = state_rc.borrow_mut().tabs.iter_mut().find(|t| t.id == tab_id) {
                stop_sharing(tab);
            }
            release_agent_tab(state_rc, tab_id);
            layout_webviews(state_rc);
            push_chrome_state(state_rc);
            broadcast_settings_state(state_rc);
        }

        AppEvent::RevokeAllAgentTabs => {
            state_rc.borrow_mut().tabs.iter_mut().for_each(stop_sharing);
            release_agent_tabs(state_rc);
            layout_webviews(state_rc);
            push_chrome_state(state_rc);
            broadcast_settings_state(state_rc);
            push_toast(state_rc, "Revoked AI Agent access from all tabs");
        }

        AppEvent::TabHoverPreview { tab_id, x, width } => {
            show_tab_preview_overlay(state_rc, tab_id, x, width);
            maybe_capture_tab_preview(state_rc, tab_id, 4);
        }

        AppEvent::TabHoverHide => {
            let is_preview = state_rc.borrow().overlay_mode == OverlayMode::TabPreview;
            if is_preview {
                state_rc.borrow_mut().preview_tab_id = None;
                hide_overlay_without_focus(state_rc);
            }
        }

        AppEvent::TabPreviewCaptured { tab_id, data_url } => {
            let refresh_anchor = {
                let mut st = state_rc.borrow_mut();
                if let Some(tab) = st.tabs.iter_mut().find(|t| t.id == tab_id) {
                    tab.preview_data_url = Some(data_url);
                    tab.preview_captured_at = Some(Instant::now());
                }
                if st.overlay_mode == OverlayMode::TabPreview && st.preview_tab_id == Some(tab_id) {
                    st.preview_anchor_dip
                } else {
                    None
                }
            };
            if let Some((x, w)) = refresh_anchor {
                show_tab_preview_overlay(state_rc, tab_id, x, w);
            }
        }

        AppEvent::SetAiAppConnected { app, on } => {
            // The app may be saving the same file, so this can take a moment.
            std::thread::spawn(move || {
                let text = crate::ai_apps::set_connected(&app, on).unwrap_or_else(|e| e);
                enqueue_bg_event(BgEvent::AiAppChanged(text));
            });
        }

        AppEvent::AiAppChanged(text) => {
            for w in all_window_states() {
                broadcast_settings_state(&w);
                broadcast_settings_status(&w, "aiAppsStatus", &text);
            }
        }

        AppEvent::SettingsSaveAgentConfig {
            enabled,
            read_only,
            allow_eval,
            allow_file_urls,
        } => {
            {
                let mut st = state_rc.borrow_mut();
                st.config.agent_enabled = enabled;
                st.config.agent_read_only = read_only;
                st.config.agent_allow_eval = allow_eval;
                st.config.agent_allow_file_urls = allow_file_urls;
                st.config.save(&st.config_path);
            }
            sync_settings_across_windows(state_rc);
            push_chrome_state(state_rc);
            broadcast_settings_state(state_rc);
            broadcast_settings_status(state_rc, "agentStatus", "Saved");
        }

        AppEvent::TabFullscreenChanged {
            tab_id,
            is_fullscreen,
        } => {
            {
                let mut st = state_rc.borrow_mut();
                if is_fullscreen {
                    st.html_fullscreen_tab_id = Some(tab_id);
                } else if st.html_fullscreen_tab_id == Some(tab_id) {
                    st.html_fullscreen_tab_id = None;
                }
            }
            sync_fullscreen_state(state_rc);
        }

        AppEvent::ToggleBrowserFullscreen => {
            let exit_html_wv = {
                let mut st = state_rc.borrow_mut();
                if let Some(fs_tid) = st.html_fullscreen_tab_id {
                    if !st.browser_fullscreen {
                        st.html_fullscreen_tab_id = None;
                        st.tabs
                            .iter()
                            .find(|t| t.id == fs_tid)
                            .and_then(|t| t.webview.clone())
                    } else {
                        st.browser_fullscreen = false;
                        None
                    }
                } else {
                    st.browser_fullscreen = !st.browser_fullscreen;
                    None
                }
            };
            if let Some(wv) = exit_html_wv {
                unsafe {
                    let s = windows_core::HSTRING::from("document.exitFullscreen?.().catch(()=>{});");
                    let _ = wv.ExecuteScript(&s, None);
                }
            }
            sync_fullscreen_state(state_rc);
        }

        AppEvent::SessionCookiesDirty => {
            maybe_snapshot_session_cookies(state_rc, 1);
        }

        AppEvent::VideoProgress {
            tab_id,
            url,
            time_secs,
            duration_secs,
            ended,
        } => {
            let st = state_rc.borrow();
            if st.is_private || st.tabs.iter().any(|t| t.id == tab_id && t.is_guest()) {
                return;
            }
            if let Some(key) = crate::storage::normalize_video_key(&url) {
                if ended
                    || time_secs < 5
                    || (duration_secs > 30 && duration_secs - time_secs <= 10)
                {
                    st.storage.delete_video_resume(&key);
                } else {
                    st.storage.upsert_video_resume(&key, time_secs);
                }
            }
        }

        // --- Anti-Popunder Defense ---
        AppEvent::PopupBlocked { tab_id, url } => {
            agent_popup_blocked(state_rc, tab_id, &url);
            let toast_info = {
                let mut st = state_rc.borrow_mut();
                let is_active = st.active_tab_id == tab_id;
                if let Some(tab) = st.tabs.iter_mut().find(|t| t.id == tab_id) {
                    tab.blocked_breakdown
                        .record(crate::adblock::BlockedCategory::Popups);
                    tab.blocked_count = tab.blocked_breakdown.total();
                    let popup_host = extract_host(url.trim());
                    if !popup_host.is_empty() {
                        let entry = tab
                            .blocked_domains
                            .entry(popup_host.to_ascii_lowercase())
                            .or_insert(0);
                        *entry = entry.saturating_add(1);
                    }
                    let clean_url = url.trim();
                    let is_http = clean_url.starts_with("http://") || clean_url.starts_with("https://");
                    if is_http {
                        tab.last_blocked_popup = Some(clean_url.to_string());
                    }
                    let can_toast = is_active
                        && tab
                            .last_popup_toast_at
                            .map(|t| t.elapsed() >= std::time::Duration::from_millis(1200))
                            .unwrap_or(true);
                    if can_toast {
                        tab.last_popup_toast_at = Some(Instant::now());
                        let host = extract_host(clean_url);
                        let label = if is_http && !host.is_empty() {
                            format!("Blocked popup ({host})")
                        } else {
                            "Blocked popup".to_string()
                        };
                        Some((label, is_http))
                    } else {
                        None
                    }
                } else {
                    None
                }
            };
            if let Some((text, allow_btn)) = toast_info {
                if allow_btn {
                    push_toast_with_action(state_rc, &text, Some("Allow"), Some("allow_last_popup"));
                } else {
                    push_toast(state_rc, &text);
                }
            }
            push_chrome_state(state_rc);
            refresh_shield_menu_if_open(state_rc);
        }

        AppEvent::AllowLastBlockedPopup => {
            let target = {
                let mut st = state_rc.borrow_mut();
                let aid = st.active_tab_id;
                st.tabs
                    .iter_mut()
                    .find(|t| t.id == aid)
                    .and_then(|t| t.last_blocked_popup.take())
            };
            if let Some(url) = target {
                if let Ok(mut g) = ALLOWED_POPUP_URL.lock() {
                    *g = Some(url.clone());
                }
                handle_event(
                    state_rc,
                    AppEvent::NewTab {
                        url,
                        activate: true,
                    },
                );
            }
        }

        // --- #12 Workspace Isolation ---
        AppEvent::ToggleWorkspaceIsolation(ws_id) => {
            let (ws_name, now_isolated, tab_ids, is_private) = {
                let mut st = state_rc.borrow_mut();
                if st.is_private {
                    drop(st);
                    push_toast(state_rc, "Private windows already use isolated memory profiles");
                    return;
                }
                let Some(cur) = st.workspaces.iter().find(|w| w.id == ws_id) else {
                    return;
                };
                let new_val = !cur.isolated;
                let name = cur.name.clone();
                st.storage.set_workspace_isolated(ws_id, new_val);
                st.workspaces = st.storage.list_workspaces();
                let ids: Vec<u64> = st
                    .tabs
                    .iter()
                    .filter(|t| t.workspace_id == ws_id)
                    .map(|t| t.id)
                    .collect();
                (name, new_val, ids, st.is_private)
            };
            if !is_private {
                for tid in tab_ids {
                    rebind_tab_profile_if_needed(state_rc, tid);
                }
            }
            push_chrome_state(state_rc);
            broadcast_settings_state(state_rc);
            if now_isolated {
                push_toast(
                    state_rc,
                    &format!("Workspace \"{ws_name}\" now uses an isolated cookie container"),
                );
            } else {
                push_toast(
                    state_rc,
                    &format!("Workspace \"{ws_name}\" now shares the default profile"),
                );
            }
        }

        // --- #11 Zero-DevTools Viewport & Network HUD ---
        AppEvent::OpenDevHudMenu { x, y } => {
            show_dev_hud_menu(state_rc, x, y);
        }

        AppEvent::OpenDevMoreMenu { x, y } => {
            show_dev_more_menu(state_rc, x, y);
        }

        AppEvent::OpenDevPresetMenu { x, y } => {
            let (dtos, actions) = {
                let st = state_rc.borrow();
                let cur_vp = st
                    .tabs
                    .iter()
                    .find(|t| t.id == st.active_tab_id)
                    .and_then(|t| t.dev_state.viewport);
                let mut dtos = Vec::new();
                let mut actions = Vec::new();
                for &vp in crate::devtools::ViewportPreset::ALL {
                    let (w, h, dpr, _) = vp.dimensions();
                    let active = cur_vp == Some(vp);
                    let sub = if vp == crate::devtools::ViewportPreset::Responsive {
                        "Resizable viewport".to_string()
                    } else {
                        format!("{w}×{h} · DPR {dpr:.0}")
                    };
                    dtos.push(OverlayItemDto {
                        kind: if active { "●" } else { "" },
                        title: vp.display_label().to_string(),
                        sub,
                    });
                    actions.push(OverlayAction::SetTabViewport(Some(vp)));
                }
                (dtos, actions)
            };
            show_context_menu_overlay(state_rc, x, y, dtos, actions);
        }

        AppEvent::OpenDevZoomMenu { x, y } => {
            let (dtos, actions) = {
                let st = state_rc.borrow();
                let cur_mode = st
                    .tabs
                    .iter()
                    .find(|t| t.id == st.active_tab_id)
                    .map(|t| t.dev_state.viewport_scale_mode)
                    .unwrap_or(crate::devtools::ViewportScaleMode::Fit);
                let modes = [
                    crate::devtools::ViewportScaleMode::Fit,
                    crate::devtools::ViewportScaleMode::Percent(50),
                    crate::devtools::ViewportScaleMode::Percent(75),
                    crate::devtools::ViewportScaleMode::Percent(100),
                    crate::devtools::ViewportScaleMode::Percent(125),
                    crate::devtools::ViewportScaleMode::Percent(150),
                ];
                let mut dtos = Vec::new();
                let mut actions = Vec::new();
                for mode in modes {
                    dtos.push(OverlayItemDto {
                        kind: if cur_mode == mode { "●" } else { "" },
                        title: mode.label(),
                        sub: String::new(),
                    });
                    actions.push(OverlayAction::SetTabViewportScale(mode));
                }
                (dtos, actions)
            };
            show_context_menu_overlay(state_rc, x, y, dtos, actions);
        }

        AppEvent::OpenDevDprMenu { x, y } => {
            let (dtos, actions) = {
                let st = state_rc.borrow();
                let cur_dpr = st
                    .tabs
                    .iter()
                    .find(|t| t.id == st.active_tab_id)
                    .and_then(|t| t.dev_state.effective_viewport_dims().map(|(_, _, d, _)| d))
                    .unwrap_or(1.0);
                let mut dtos = Vec::new();
                let mut actions = Vec::new();
                for dpr in [1.0f64, 1.5, 2.0, 3.0] {
                    let active = (cur_dpr - dpr).abs() < 0.05;
                    dtos.push(OverlayItemDto {
                        kind: if active { "●" } else { "" },
                        title: format!("DPR {dpr:.1}"),
                        sub: String::new(),
                    });
                    actions.push(OverlayAction::SetTabDpr(dpr));
                }
                (dtos, actions)
            };
            show_context_menu_overlay(state_rc, x, y, dtos, actions);
        }

        AppEvent::OpenDevNetworkMenu { x, y } => {
            let (dtos, actions) = {
                let st = state_rc.borrow();
                let cur_net = st
                    .tabs
                    .iter()
                    .find(|t| t.id == st.active_tab_id)
                    .and_then(|t| t.dev_state.network);
                let mut dtos = vec![OverlayItemDto {
                    kind: if cur_net.is_none() { "●" } else { "" },
                    title: "Online (No throttling)".to_string(),
                    sub: String::new(),
                }];
                let mut actions = vec![OverlayAction::SetTabNetwork(None)];
                for &np in crate::devtools::NetworkPreset::ALL {
                    dtos.push(OverlayItemDto {
                        kind: if cur_net == Some(np) { "●" } else { "" },
                        title: np.short_label().to_string(),
                        sub: np.display_label().to_string(),
                    });
                    actions.push(OverlayAction::SetTabNetwork(Some(np)));
                }
                (dtos, actions)
            };
            show_context_menu_overlay(state_rc, x, y, dtos, actions);
        }

        AppEvent::ToggleDeviceEmulation => {
            let next_vp = {
                let mut st = state_rc.borrow_mut();
                let aid = st.active_tab_id;
                st.tabs.iter_mut().find(|t| t.id == aid).map(|t| {
                    if t.dev_state.viewport.is_some() {
                        t.dev_state.last_viewport = t.dev_state.viewport;
                        t.dev_state.viewport = None;
                        None
                    } else {
                        let restore = t
                            .dev_state
                            .last_viewport
                            .unwrap_or(crate::devtools::ViewportPreset::Responsive);
                        t.dev_state.viewport = Some(restore);
                        Some(restore)
                    }
                })
            };
            if let Some(vp) = next_vp {
                sync_active_tab_dev_overrides(state_rc);
                let msg = match vp {
                    Some(p) => format!("Device emulation: {}", p.display_label()),
                    None => "Device emulation off".to_string(),
                };
                push_toast(state_rc, &msg);
            }
        }

        AppEvent::SetTabViewport(preset) => {
            {
                let mut st = state_rc.borrow_mut();
                let aid = st.active_tab_id;
                if let Some(t) = st.tabs.iter_mut().find(|t| t.id == aid) {
                    if preset == Some(crate::devtools::ViewportPreset::Responsive)
                        && t.dev_state.viewport.is_some()
                        && t.dev_state.viewport != Some(crate::devtools::ViewportPreset::Responsive)
                    {
                        if let Some((w, h, _, _)) = t.dev_state.effective_viewport_dims() {
                            t.dev_state.custom_width = w;
                            t.dev_state.custom_height = h;
                        }
                    }
                    if let Some(p) = preset {
                        t.dev_state.last_viewport = Some(p);
                        if p != crate::devtools::ViewportPreset::Responsive {
                            let (w, h, _, _) = p.dimensions();
                            t.dev_state.custom_width = w;
                            t.dev_state.custom_height = h;
                        }
                    }
                    t.dev_state.viewport = preset;
                    t.dev_state.dpr_override = None;
                    t.dev_state.touch_override = None;
                    t.dev_state.viewport_rotated = false;
                }
            }
            sync_active_tab_dev_overrides(state_rc);
            let msg = match preset {
                Some(vp) => format!("Device emulation: {}", vp.display_label()),
                None => "Device emulation off".to_string(),
            };
            push_toast(state_rc, &msg);
        }

        AppEvent::SetTabViewportDimensions { width, height } => {
            let changed = {
                let mut st = state_rc.borrow_mut();
                let aid = st.active_tab_id;
                st.tabs.iter_mut().find(|t| t.id == aid).map(|t| {
                    if t.dev_state.viewport.is_none() {
                        t.dev_state.viewport = Some(crate::devtools::ViewportPreset::Responsive);
                    } else if t.dev_state.viewport
                        != Some(crate::devtools::ViewportPreset::Responsive)
                    {
                        t.dev_state.viewport = Some(crate::devtools::ViewportPreset::Responsive);
                        t.dev_state.viewport_rotated = false;
                    }
                    t.dev_state.custom_width = width.clamp(200, 3000);
                    t.dev_state.custom_height = height.clamp(200, 2400);
                    t.dev_state.last_viewport = Some(crate::devtools::ViewportPreset::Responsive);
                })
            };
            if changed.is_some() {
                sync_active_tab_dev_overrides(state_rc);
            }
        }

        AppEvent::SetTabViewportScale(mode) => {
            let changed = {
                let mut st = state_rc.borrow_mut();
                let aid = st.active_tab_id;
                st.tabs.iter_mut().find(|t| t.id == aid).and_then(|t| {
                    t.dev_state.viewport?;
                    t.dev_state.viewport_scale_mode = mode;
                    Some(())
                })
            };
            if changed.is_some() {
                sync_active_tab_dev_overrides(state_rc);
            }
        }

        AppEvent::SetTabDpr(dpr) => {
            let changed = {
                let mut st = state_rc.borrow_mut();
                let aid = st.active_tab_id;
                st.tabs.iter_mut().find(|t| t.id == aid).and_then(|t| {
                    t.dev_state.viewport?;
                    t.dev_state.dpr_override = Some(dpr.clamp(1.0, 4.0));
                    Some(())
                })
            };
            if changed.is_some() {
                sync_active_tab_dev_overrides(state_rc);
            }
        }

        AppEvent::ToggleTabTouchEmulation => {
            let next_on = {
                let mut st = state_rc.borrow_mut();
                let aid = st.active_tab_id;
                st.tabs.iter_mut().find(|t| t.id == aid).and_then(|t| {
                    t.dev_state.viewport?;
                    let cur = t.dev_state.effective_touch();
                    t.dev_state.touch_override = Some(!cur);
                    Some(!cur)
                })
            };
            if let Some(on) = next_on {
                sync_active_tab_dev_overrides(state_rc);
                push_toast(
                    state_rc,
                    if on {
                        "Touch emulation on"
                    } else {
                        "Touch emulation off"
                    },
                );
            }
        }

        AppEvent::CycleTabColorScheme => {
            let next_label = {
                let mut st = state_rc.borrow_mut();
                let aid = st.active_tab_id;
                st.tabs.iter_mut().find(|t| t.id == aid).map(|t| {
                    t.dev_state.color_scheme = t.dev_state.color_scheme.next();
                    t.dev_state.color_scheme.label()
                })
            };
            if let Some(lbl) = next_label {
                sync_active_tab_dev_overrides(state_rc);
                push_toast(state_rc, &format!("Color scheme: {lbl}"));
            }
        }

        AppEvent::CycleTabCpuThrottle => {
            let next_rate = {
                let mut st = state_rc.borrow_mut();
                let aid = st.active_tab_id;
                st.tabs.iter_mut().find(|t| t.id == aid).map(|t| {
                    t.dev_state.cpu_throttle = match t.dev_state.cpu_throttle {
                        1 => 4,
                        4 => 6,
                        _ => 1,
                    };
                    t.dev_state.cpu_throttle
                })
            };
            if let Some(rate) = next_rate {
                sync_active_tab_dev_overrides(state_rc);
                push_toast(
                    state_rc,
                    if rate == 1 {
                        "CPU throttling off"
                    } else {
                        match rate {
                            4 => "CPU throttling: 4x slowdown",
                            _ => "CPU throttling: 6x slowdown",
                        }
                    },
                );
            }
        }

        AppEvent::ToggleTabViewportRotate => {
            let rotated = {
                let mut st = state_rc.borrow_mut();
                let aid = st.active_tab_id;
                st.tabs.iter_mut().find(|t| t.id == aid).and_then(|t| {
                    let vp = t.dev_state.viewport?;
                    if vp == crate::devtools::ViewportPreset::Responsive {
                        std::mem::swap(&mut t.dev_state.custom_width, &mut t.dev_state.custom_height);
                        return Some(t.dev_state.custom_width > t.dev_state.custom_height);
                    }
                    if vp.frame_kind() == crate::devtools::DeviceFrameKind::Monitor {
                        return None;
                    }
                    t.dev_state.viewport_rotated = !t.dev_state.viewport_rotated;
                    Some(t.dev_state.viewport_rotated)
                })
            };
            if let Some(r) = rotated {
                sync_active_tab_dev_overrides(state_rc);
                push_toast(state_rc, if r { "Landscape" } else { "Portrait" });
            }
        }

        AppEvent::CycleTabViewportScale => {
            let next_label = {
                let mut st = state_rc.borrow_mut();
                let aid = st.active_tab_id;
                st.tabs.iter_mut().find(|t| t.id == aid).and_then(|t| {
                    t.dev_state.viewport?;
                    t.dev_state.viewport_scale_mode = t.dev_state.viewport_scale_mode.next();
                    Some(t.dev_state.viewport_scale_mode.label())
                })
            };
            if let Some(lbl) = next_label {
                sync_active_tab_dev_overrides(state_rc);
                push_toast(state_rc, &format!("Scale: {lbl}"));
            }
        }

        AppEvent::ToggleTabViewportFrame => {
            let on = {
                let mut st = state_rc.borrow_mut();
                let aid = st.active_tab_id;
                st.tabs.iter_mut().find(|t| t.id == aid).and_then(|t| {
                    t.dev_state.viewport?;
                    t.dev_state.show_device_frame = !t.dev_state.show_device_frame;
                    Some(t.dev_state.show_device_frame)
                })
            };
            if let Some(show) = on {
                sync_active_tab_dev_overrides(state_rc);
                push_toast(state_rc, if show { "Device frame shown" } else { "Device frame hidden" });
            }
        }

        AppEvent::SetTabNetwork(preset) => {
            {
                let mut st = state_rc.borrow_mut();
                let aid = st.active_tab_id;
                if let Some(t) = st.tabs.iter_mut().find(|t| t.id == aid) {
                    t.dev_state.network = preset;
                }
            }
            sync_active_tab_dev_overrides(state_rc);
            let msg = match preset {
                Some(np) => format!("Network: {}", np.display_label()),
                None => "Network throttling off (Online)".to_string(),
            };
            push_toast(state_rc, &msg);
        }

        AppEvent::ToggleTabDisableCache => {
            let disabled = {
                let mut st = state_rc.borrow_mut();
                let aid = st.active_tab_id;
                st.tabs.iter_mut().find(|t| t.id == aid).map(|t| {
                    t.dev_state.disable_cache = !t.dev_state.disable_cache;
                    t.dev_state.disable_cache
                })
            };
            if let Some(d) = disabled {
                sync_active_tab_dev_overrides(state_rc);
                push_toast(
                    state_rc,
                    if d {
                        "Cache disabled for this tab"
                    } else {
                        "Cache enabled for this tab"
                    },
                );
            }
        }

        AppEvent::ResetTabDevOverrides => {
            {
                let mut st = state_rc.borrow_mut();
                let aid = st.active_tab_id;
                if let Some(t) = st.tabs.iter_mut().find(|t| t.id == aid) {
                    t.dev_state = crate::devtools::TabDevState::default();
                    t.last_applied_cdp_scale = 1.0;
                }
            }
            sync_active_tab_dev_overrides(state_rc);
            push_toast(state_rc, "Dev overrides reset");
        }

        AppEvent::ToggleSplitView => {
            let old_split_wvs = {
                let mut st = state_rc.borrow_mut();
                if let Some(sv) = st.split_view.take() {
                    let wvs: Vec<ICoreWebView2> = st
                        .tabs
                        .iter()
                        .filter(|t| t.id == sv.left_tab_id || t.id == sv.right_tab_id)
                        .filter_map(|t| t.webview.clone())
                        .collect();
                    Some(wvs)
                } else {
                    None
                }
            };
            if let Some(wvs) = old_split_wvs {
                for wv in wvs {
                    crate::webview::set_split_scroll_sync(&wv, false);
                }
                layout_webviews(state_rc);
                push_chrome_state(state_rc);
                push_toast(state_rc, "Split View closed");
            } else {
                let (left_id, right_id) = {
                    let mut st = state_rc.borrow_mut();
                    let left = st.active_tab_id;
                    let ws = st.active_workspace_id;
                    if let Some(t) = st.tabs.iter_mut().find(|t| t.id == left) {
                        t.dev_state.viewport = None;
                    }
                    let id = next_tab_id_global();
                    st.tabs.push(make_tab(
                        id,
                        ws,
                        NEWTAB_URL.to_string(),
                        default_title_for_url(NEWTAB_URL),
                        false,
                    ));
                    st.split_view = Some(SplitViewState {
                        left_tab_id: left,
                        right_tab_id: id,
                        ratio: 0.5,
                        sync_scroll: false,
                    });
                    st.active_tab_id = id;
                    record_tab_active(&mut st.tab_mru, id);
                    (left, id)
                };
                let _ = left_id;
                ensure_tab_loaded(state_rc, right_id);
                layout_webviews(state_rc);
                push_chrome_state(state_rc);
                push_toast(state_rc, "Split View opened");
            }
        }

        AppEvent::SplitWithTab(target_id) => {
            let pair = {
                let mut st = state_rc.borrow_mut();
                let active_id = st.active_tab_id;
                if target_id == active_id {
                    None
                } else {
                    let ws = st.active_workspace_id;
                    let target_ok = st
                        .tabs
                        .iter()
                        .any(|t| t.id == target_id && t.workspace_id == ws);
                    if !target_ok {
                        return;
                    }
                    for t in &mut st.tabs {
                        if t.id == active_id || t.id == target_id {
                            t.dev_state.viewport = None;
                        }
                    }
                    st.split_view = Some(SplitViewState {
                        left_tab_id: active_id,
                        right_tab_id: target_id,
                        ratio: 0.5,
                        sync_scroll: false,
                    });
                    Some(target_id)
                }
            };
            if let Some(tid) = pair {
                ensure_tab_loaded(state_rc, tid);
                layout_webviews(state_rc);
                push_chrome_state(state_rc);
                push_toast(state_rc, "Split View opened");
            } else {
                handle_event(state_rc, AppEvent::ToggleSplitView);
            }
        }

        AppEvent::SwapSplitPanes => {
            let swapped = {
                let mut st = state_rc.borrow_mut();
                if let Some(ref mut sv) = st.split_view {
                    std::mem::swap(&mut sv.left_tab_id, &mut sv.right_tab_id);
                    true
                } else {
                    false
                }
            };
            if swapped {
                layout_webviews(state_rc);
                push_chrome_state(state_rc);
            }
        }

        AppEvent::ResetSplitRatio => {
            let reset = {
                let mut st = state_rc.borrow_mut();
                if let Some(ref mut sv) = st.split_view {
                    sv.ratio = 0.5;
                    true
                } else {
                    false
                }
            };
            if reset {
                layout_webviews(state_rc);
            }
        }

        AppEvent::ExitSplitView => {
            let wvs: Vec<ICoreWebView2> = {
                let mut st = state_rc.borrow_mut();
                if let Some(sv) = st.split_view.take() {
                    st.tabs
                        .iter()
                        .filter(|t| t.id == sv.left_tab_id || t.id == sv.right_tab_id)
                        .filter_map(|t| t.webview.clone())
                        .collect()
                } else {
                    Vec::new()
                }
            };
            for wv in wvs {
                crate::webview::set_split_scroll_sync(&wv, false);
            }
            layout_webviews(state_rc);
            push_chrome_state(state_rc);
        }

        AppEvent::CompareSessionAsGuest(source_tab_id) => {
            let created = {
                let mut st = state_rc.borrow_mut();
                let Some(src) = st
                    .tabs
                    .iter()
                    .find(|t| t.id == source_tab_id)
                    .map(|t| (t.url.clone(), t.workspace_id, t.title.clone(), t.webview.clone()))
                else {
                    return;
                };
                if src.0 == NEWTAB_URL {
                    None
                } else {
                    if let Some(t) = st.tabs.iter_mut().find(|t| t.id == source_tab_id) {
                        t.dev_state.viewport = None;
                    }
                    let new_id = next_tab_id_global();
                    let title = format!("Guest · {}", src.2);
                    let mut tab = make_tab(new_id, src.1, src.0, title, false);
                    tab.session_override = Some(TabSessionOverride::GuestPrivate);
                    st.tabs.push(tab);
                    st.split_view = Some(SplitViewState {
                        left_tab_id: source_tab_id,
                        right_tab_id: new_id,
                        ratio: 0.5,
                        sync_scroll: true,
                    });
                    st.active_tab_id = new_id;
                    record_tab_active(&mut st.tab_mru, new_id);
                    Some((new_id, src.3))
                }
            };
            let Some((right_id, left_wv_opt)) = created else {
                push_toast(state_rc, "Open a website first to compare sessions");
                return;
            };
            if let Some(left_wv) = left_wv_opt {
                crate::webview::set_split_scroll_sync(&left_wv, true);
            }
            ensure_tab_loaded(state_rc, right_id);
            layout_webviews(state_rc);
            push_chrome_state(state_rc);
            push_toast(state_rc, "Session Compare: Guest (scroll synced)");
        }

        AppEvent::CompareSessionWithWorkspace {
            tab_id: source_tab_id,
            workspace_id,
        } => {
            let created = {
                let mut st = state_rc.borrow_mut();
                let Some(ws_info) = st
                    .workspaces
                    .iter()
                    .find(|w| w.id == workspace_id)
                    .and_then(|w| w.webview_profile_name().map(|pn| (w.name.clone(), pn)))
                else {
                    return;
                };
                let Some(src) = st
                    .tabs
                    .iter()
                    .find(|t| t.id == source_tab_id)
                    .map(|t| (t.url.clone(), t.workspace_id, t.title.clone(), t.webview.clone()))
                else {
                    return;
                };
                if src.0 == NEWTAB_URL {
                    None
                } else {
                    if let Some(t) = st.tabs.iter_mut().find(|t| t.id == source_tab_id) {
                        t.dev_state.viewport = None;
                    }
                    let new_id = next_tab_id_global();
                    let title = format!("{} · {}", ws_info.0, src.2);
                    let mut tab = make_tab(new_id, src.1, src.0, title, false);
                    tab.session_override = Some(TabSessionOverride::NamedProfile {
                        profile_name: ws_info.1,
                        label: ws_info.0.clone(),
                    });
                    st.tabs.push(tab);
                    st.split_view = Some(SplitViewState {
                        left_tab_id: source_tab_id,
                        right_tab_id: new_id,
                        ratio: 0.5,
                        sync_scroll: true,
                    });
                    st.active_tab_id = new_id;
                    record_tab_active(&mut st.tab_mru, new_id);
                    Some((new_id, src.3, ws_info.0))
                }
            };
            let Some((right_id, left_wv_opt, label)) = created else {
                push_toast(state_rc, "Open a website first to compare sessions");
                return;
            };
            if let Some(left_wv) = left_wv_opt {
                crate::webview::set_split_scroll_sync(&left_wv, true);
            }
            ensure_tab_loaded(state_rc, right_id);
            layout_webviews(state_rc);
            push_chrome_state(state_rc);
            push_toast(state_rc, &format!("Session Compare: {label} (scroll synced)"));
        }

        AppEvent::ToggleSplitScrollSync => {
            let sync_update = {
                let mut st = state_rc.borrow_mut();
                let Some(ref mut sv) = st.split_view else {
                    return;
                };
                sv.sync_scroll = !sv.sync_scroll;
                let enabled = sv.sync_scroll;
                let (l, r) = (sv.left_tab_id, sv.right_tab_id);
                let wvs: Vec<ICoreWebView2> = st
                    .tabs
                    .iter()
                    .filter(|t| t.id == l || t.id == r)
                    .filter_map(|t| t.webview.clone())
                    .collect();
                (enabled, wvs)
            };
            for wv in sync_update.1 {
                crate::webview::set_split_scroll_sync(&wv, sync_update.0);
            }
            push_chrome_state(state_rc);
            push_toast(
                state_rc,
                if sync_update.0 {
                    "Split scroll sync enabled"
                } else {
                    "Split scroll sync disabled"
                },
            );
        }

        AppEvent::SplitScrollSync {
            source_tab_id,
            rx,
            ry,
        } => {
            let partner_wv = {
                let st = state_rc.borrow();
                st.split_view.and_then(|sv| {
                    if !sv.sync_scroll {
                        return None;
                    }
                    let other_id = if sv.left_tab_id == source_tab_id {
                        sv.right_tab_id
                    } else if sv.right_tab_id == source_tab_id {
                        sv.left_tab_id
                    } else {
                        return None;
                    };
                    st.tabs
                        .iter()
                        .find(|t| t.id == other_id)
                        .and_then(|t| t.webview.clone())
                })
            };
            if let Some(wv) = partner_wv {
                crate::webview::apply_split_scroll_sync(&wv, rx, ry);
            }
        }

        AppEvent::OpenClipboardViewer => {
            let Some(text) = read_clipboard_text().filter(|s| !s.trim().is_empty()) else {
                push_toast(
                    state_rc,
                    "Clipboard is empty — copy JSON, CSV, Markdown, JWT, or Base64",
                );
                return;
            };
            let title = classify_clipboard_title(&text).to_string();
            let tab_id = {
                let mut st = state_rc.borrow_mut();
                let ws = st.active_workspace_id;
                let id = next_tab_id_global();
                let mut tab = make_tab(id, ws, VIEWER_URL.to_string(), title, false);
                tab.viewer_payload = Some(text);
                st.tabs.push(tab);
                st.active_tab_id = id;
                record_tab_active(&mut st.tab_mru, id);
                id
            };
            ensure_tab_loaded(state_rc, tab_id);
            layout_webviews(state_rc);
            push_chrome_state(state_rc);
            focus_active_webview(state_rc);
        }

        AppEvent::ViewerShellReady { tab_id } => {
            let pair = {
                let st = state_rc.borrow();
                st.tabs.iter().find(|t| t.id == tab_id).and_then(|t| {
                    match (&t.webview, &t.viewer_payload) {
                        (Some(wv), Some(payload)) => Some((wv.clone(), payload.clone())),
                        _ => None,
                    }
                })
            };
            if let Some((wv, payload)) = pair {
                crate::webview::post_string_to_webview(&wv, &payload);
            }
        }

        AppEvent::ViewerPayloadReady { tab_id } => {
            let wv_opt = state_rc
                .borrow()
                .tabs
                .iter()
                .find(|t| t.id == tab_id)
                .and_then(|t| t.webview.clone());
            if let Some(wv) = wv_opt {
                crate::webview::inject_auto_formatter(&wv);
            }
        }

        AppEvent::IndexPageText {
            tab_id,
            url,
            title,
            text,
        } => {
            let st = state_rc.borrow();
            if !st.is_private && !st.tabs.iter().any(|t| t.id == tab_id && t.is_guest()) {
                st.storage.upsert_page_text_async(&url, &title, &text);
            }
        }

        AppEvent::HistorySearchText { tab_id, query } => {
            let (wv, hits) = {
                let st = state_rc.borrow();
                let hits = if query.trim().len() >= 3 {
                    st.storage.search_page_text(query.trim(), 40)
                } else {
                    Vec::new()
                };
                let wv = st
                    .tabs
                    .iter()
                    .find(|t| t.id == tab_id)
                    .and_then(|t| t.webview.clone());
                (wv, hits)
            };
            if let Some(wv) = wv {
                let payload = serde_json::json!({
                    "type": "history_fts_results",
                    "query": query,
                    "hits": hits,
                });
                post_json_to_webview(&wv, &payload.to_string());
            }
        }

        AppEvent::SettingsExportBackup { tab_id } => {
            let (bundle_res, wv) = {
                let st = state_rc.borrow();
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs() as i64)
                    .unwrap_or(0);
                let bundle = crate::backup::BackupBundle {
                    version: crate::backup::BACKUP_FORMAT_VERSION,
                    exported_at: now,
                    edgey_version: env!("CARGO_PKG_VERSION").to_string(),
                    config: st.config.clone(),
                    gestures: st.gestures.clone(),
                    macros: st.macros.clone(),
                    bookmarks: st.storage.list_bookmarks_all(),
                    speed_dial: st.storage.list_speed_dial(),
                    search_keywords: st.storage.list_search_keywords(),
                    workspaces: st.storage.list_workspaces(),
                    site_prefs: st.storage.list_site_prefs(),
                    zapper_rules: st.adblock.list_zapper_rules(),
                    recorded_flows: st.storage.list_recorded_flows(),
                };
                let res = crate::backup::serialize_backup(&bundle).and_then(|json| {
                    let dir = crate::downloads::options().dir;
                    let _ = std::fs::create_dir_all(&dir);
                    let path = dir.join(format!("edgey-backup-{now}.json"));
                    std::fs::write(&path, json)
                        .map(|_| path)
                        .map_err(|e| format!("Failed to write backup: {e}"))
                });
                let wv = st
                    .tabs
                    .iter()
                    .find(|t| t.id == tab_id)
                    .and_then(|t| t.webview.clone());
                (res, wv)
            };
            let msg = match bundle_res {
                Ok(path) => format!("Saved backup to {}", path.display()),
                Err(e) => e,
            };
            if let Some(wv) = wv {
                let payload = serde_json::json!({
                    "type": "settings_status",
                    "target": "backupStatus",
                    "text": msg,
                });
                post_json_to_webview(&wv, &payload.to_string());
            }
            push_toast(state_rc, &msg);
        }

        AppEvent::SettingsImportBackup { tab_id, json } => {
            let (summary, wv) = {
                let mut st = state_rc.borrow_mut();
                let res = crate::backup::parse_backup(&json).map(|b| {
                    b.config.save(&st.config_path);
                    st.config = b.config;
                    b.gestures.save(&default_gestures_path());
                    st.gestures = b.gestures;
                    b.macros.save(&st.macros_path);
                    st.macros = b.macros;

                    let bm_count = b.bookmarks.len();
                    for bm in &b.bookmarks {
                        st.storage.upsert_bookmark(&bm.url, &bm.title, &bm.folder);
                    }
                    let mut sd_added = 0usize;
                    for tile in &b.speed_dial {
                        if st.storage.import_speed_dial_tile(tile) {
                            sd_added += 1;
                        }
                    }
                    let kw_count = b.search_keywords.len();
                    for kw in &b.search_keywords {
                        st.storage
                            .upsert_search_keyword(&kw.keyword, &kw.name, &kw.url_template);
                    }
                    let mut ws_added = 0usize;
                    for ws in &b.workspaces {
                        if st.storage.upsert_workspace_by_name(&ws.name, ws.isolated) {
                            ws_added += 1;
                        }
                    }
                    let pref_count = b.site_prefs.len();
                    for pref in &b.site_prefs {
                        st.storage.upsert_site_pref(pref);
                    }
                    let zap_count = b.zapper_rules.len();
                    st.adblock.replace_zapper_rules(&b.zapper_rules);
                    let mut flow_added = 0usize;
                    for flow in &b.recorded_flows {
                        if st
                            .storage
                            .upsert_recorded_flow(&flow.name, &flow.start_url, &flow.steps_json)
                        {
                            flow_added += 1;
                        }
                    }
                    st.search_keywords = st.storage.list_search_keywords();
                    st.workspaces = st.storage.list_workspaces();
                    format!(
                        "Restored backup ({bm_count} bookmarks, {sd_added} new speed dial, {kw_count} keywords, {ws_added} new workspaces, {pref_count} site prefs, {zap_count} zapper rules, {flow_added} new flows)."
                    )
                });
                let msg = match res {
                    Ok(s) => s,
                    Err(e) => e,
                };
                let wv = st
                    .tabs
                    .iter()
                    .find(|t| t.id == tab_id)
                    .and_then(|t| t.webview.clone());
                (msg, wv)
            };
            if let Some(wv) = wv {
                let payload = serde_json::json!({
                    "type": "settings_status",
                    "target": "backupStatus",
                    "text": summary,
                });
                post_json_to_webview(&wv, &payload.to_string());
            }
            sync_settings_across_windows(state_rc);
            sync_auto_dark_preload_all_tabs(state_rc);
            broadcast_settings_state(state_rc);
            push_chrome_state(state_rc);
            push_toast(state_rc, "Backup import finished");
        }

        AppEvent::SettingsSetAutoFormat(enabled) => {
            {
                let mut st = state_rc.borrow_mut();
                st.config.auto_format_json_md = enabled;
                st.config.save(&st.config_path);
            }
            sync_settings_across_windows(state_rc);
            broadcast_settings_state(state_rc);
            push_toast(
                state_rc,
                if enabled {
                    "Auto-format JSON & Markdown enabled"
                } else {
                    "Auto-format JSON & Markdown disabled"
                },
            );
        }

        // --- #10 Teach-by-Example Macro Recorder ---
        AppEvent::StartRecording => {
            let prep = {
                let mut st = state_rc.borrow_mut();
                let aid = st.active_tab_id;
                let Some(tab) = st.tabs.iter().find(|t| t.id == aid) else {
                    return;
                };
                if is_internal_url(&tab.url) || tab.url.starts_with("about:") {
                    Err("Open a webpage tab before recording a flow")
                } else if let Some(wv) = tab.webview.clone() {
                    let prev_wv = st.recording.as_ref().and_then(|r| {
                        st.tabs
                            .iter()
                            .find(|t| t.id == r.tab_id)
                            .and_then(|t| t.webview.clone())
                    });
                    st.recording = Some(RecordingSession {
                        tab_id: aid,
                        start_url: tab.url.clone(),
                        steps: Vec::new(),
                    });
                    Ok((prev_wv, wv))
                } else {
                    Err("Tab is still loading")
                }
            };
            match prep {
                Ok((prev_wv, wv)) => {
                    if let Some(pw) = prev_wv {
                        crate::webview::stop_recorder(&pw);
                    }
                    crate::webview::inject_recorder(&wv, 0);
                    push_chrome_state(state_rc);
                    broadcast_settings_state(state_rc);
                    push_toast(state_rc, "Recording actions — click Stop & Save when done");
                }
                Err(msg) => push_toast(state_rc, msg),
            }
        }

        AppEvent::RecorderStepReceived { tab_id, step } => {
            let update = {
                let mut st = state_rc.borrow_mut();
                let Some(ref mut rec) = st.recording else {
                    return;
                };
                if rec.tab_id != tab_id {
                    return;
                }
                crate::macros::push_recorded_step(&mut rec.steps, step);
                let count = rec.steps.len();
                let wv = st
                    .tabs
                    .iter()
                    .find(|t| t.id == tab_id)
                    .and_then(|t| t.webview.clone());
                (wv, count)
            };
            if let (Some(wv), count) = update {
                crate::webview::update_recorder_count(&wv, count);
            }
            push_chrome_state(state_rc);
        }

        AppEvent::CancelRecording => {
            let prev_wv = {
                let mut st = state_rc.borrow_mut();
                st.recording.take().and_then(|r| {
                    st.tabs
                        .iter()
                        .find(|t| t.id == r.tab_id)
                        .and_then(|t| t.webview.clone())
                })
            };
            if let Some(wv) = prev_wv {
                crate::webview::stop_recorder(&wv);
            }
            push_chrome_state(state_rc);
            broadcast_settings_state(state_rc);
            push_toast(state_rc, "Recording canceled");
        }

        AppEvent::StopRecordingAndPrompt => {
            let session = {
                let mut st = state_rc.borrow_mut();
                st.recording.take().map(|r| {
                    let tab = st.tabs.iter().find(|t| t.id == r.tab_id);
                    let wv = tab.and_then(|t| t.webview.clone());
                    let host = extract_host(&r.start_url);
                    let default_name = if host.is_empty() {
                        "Recorded flow".to_string()
                    } else {
                        format!("{host} flow")
                    };
                    (wv, r.start_url, r.steps, default_name)
                })
            };
            push_chrome_state(state_rc);
            broadcast_settings_state(state_rc);
            let Some((wv_opt, start_url, steps, default_name)) = session else {
                return;
            };
            if let Some(wv) = wv_opt {
                crate::webview::stop_recorder(&wv);
            }
            if steps.is_empty() {
                push_toast(state_rc, "No steps recorded");
                return;
            }
            state_rc.borrow_mut().pending_recorded_flow = Some((start_url, steps));
            show_prompt_overlay(
                state_rc,
                "Save Recorded Flow",
                "save_recorded_flow",
                &default_name,
            );
        }

        AppEvent::ReplayRecordedFlow(id) => {
            let prep = {
                let st = state_rc.borrow();
                let Some(flow) = st.storage.get_recorded_flow(id) else {
                    drop(st);
                    push_toast(state_rc, "Flow not found");
                    return;
                };
                let steps: Vec<crate::macros::RecordedStep> =
                    serde_json::from_str(&flow.steps_json).unwrap_or_default();
                if steps.is_empty() {
                    drop(st);
                    push_toast(state_rc, "Flow has no steps");
                    return;
                }
                let aid = st.active_tab_id;
                let Some(tab) = st.tabs.iter().find(|t| t.id == aid) else {
                    return;
                };
                let Some(wv) = tab.webview.clone() else {
                    drop(st);
                    push_toast(state_rc, "Active tab is not ready");
                    return;
                };
                let need_start_nav = (is_internal_url(&tab.url) || tab.url.starts_with("about:"))
                    && !flow.start_url.trim().is_empty();
                (aid, wv, flow.name, flow.start_url, steps, need_start_nav)
            };
            let (tab_id, wv, flow_name, start_url, mut steps, need_start_nav) = prep;
            if need_start_nav {
                steps.insert(
                    0,
                    crate::macros::RecordedStep {
                        action: "navigate".to_string(),
                        selector: None,
                        text: None,
                        value: None,
                        key: None,
                        url: Some(start_url),
                        label: Some("Start URL".to_string()),
                    },
                );
            }
            push_toast(state_rc, &format!("Replaying \"{flow_name}\"…"));
            run_local_flow_step(state_rc.clone(), wv, tab_id, flow_name, steps, 0);
        }

        AppEvent::CopyRecordedFlowForClaude(id) => {
            let text = {
                let st = state_rc.borrow();
                st.storage.get_recorded_flow(id).map(|flow| {
                    let steps: Vec<crate::macros::RecordedStep> =
                        serde_json::from_str(&flow.steps_json).unwrap_or_default();
                    crate::macros::format_flow_as_claude_prompt(
                        &flow.name,
                        &flow.start_url,
                        &steps,
                    )
                })
            };
            if let Some(prompt) = text {
                copy_to_clipboard(&prompt);
                push_toast(state_rc, "Copied Claude Code prompt");
            }
        }

        AppEvent::CopyRecordedFlowJson(id) => {
            let text = {
                let st = state_rc.borrow();
                st.storage.get_recorded_flow(id).map(|f| f.steps_json)
            };
            if let Some(json) = text {
                copy_to_clipboard(&json);
                push_toast(state_rc, "Copied flow JSON");
            }
        }

        AppEvent::DeleteRecordedFlow(id) => {
            state_rc.borrow().storage.delete_recorded_flow(id);
            broadcast_settings_state(state_rc);
            push_toast(state_rc, "Flow deleted");
        }

        // --- #6 One-Click Browser Macros ---
        AppEvent::RunMacro(id) => {
            execute_browser_macro(state_rc, &id);
        }

        AppEvent::SaveMacro(entry) => {
            let name = {
                let mut st = state_rc.borrow_mut();
                let n = entry.name.trim().to_string();
                st.macros.upsert(entry);
                let path = st.macros_path.clone();
                st.macros.save(&path);
                n
            };
            sync_settings_across_windows(state_rc);
            broadcast_settings_state(state_rc);
            if !name.is_empty() {
                push_toast(state_rc, &format!("Saved macro \"{name}\""));
            }
        }

        AppEvent::DeleteMacro(id) => {
            {
                let mut st = state_rc.borrow_mut();
                st.macros.delete(&id);
                let path = st.macros_path.clone();
                st.macros.save(&path);
            }
            sync_settings_across_windows(state_rc);
            broadcast_settings_state(state_rc);
            push_toast(state_rc, "Macro deleted");
        }

        AppEvent::OpenMacrosToml => {
            let path = state_rc.borrow().macros_path.clone();
            let _ = Command::new("notepad.exe").arg(path).spawn();
        }

        AppEvent::BrandMenuAction {
            action,
            workspace_id,
        } => match action.as_str() {
            "switch_ws" => {
                hide_overlay_if_open(state_rc);
                if let Some(id) = workspace_id {
                    switch_to_workspace(state_rc, id);
                }
            }
            "toggle_ws_isolated" => {
                if let Some(id) = workspace_id {
                    handle_event(state_rc, AppEvent::ToggleWorkspaceIsolation(id));
                    push_brand_menu_refresh(state_rc, true);
                }
            }
            "new_ws" => {
                show_prompt_overlay(state_rc, "New Workspace", "new_workspace", "");
            }
            "rename_ws" => {
                let target_info = {
                    let st = state_rc.borrow();
                    let tid = workspace_id.unwrap_or(st.active_workspace_id);
                    st.workspaces
                        .iter()
                        .find(|w| w.id == tid)
                        .map(|w| (w.id, w.name.clone()))
                };
                if let Some((tid, cur_name)) = target_info {
                    show_prompt_overlay(
                        state_rc,
                        "Rename Workspace",
                        &format!("rename_workspace:{tid}"),
                        &cur_name,
                    );
                }
            }
            "delete_ws" => {
                if let Some(del_id) = workspace_id {
                    let active_ws = state_rc.borrow().active_workspace_id;
                    if del_id == active_ws {
                        handle_event(state_rc, AppEvent::DeleteActiveWorkspace);
                    } else {
                        let mut moved: Vec<u64> = Vec::new();
                        let deleted = {
                            let mut st = state_rc.borrow_mut();
                            if st.workspaces.len() <= 1 {
                                false
                            } else {
                                let fallback = st.active_workspace_id;
                                for tab in &mut st.tabs {
                                    if tab.workspace_id == del_id {
                                        tab.workspace_id = fallback;
                                        moved.push(tab.id);
                                    }
                                }
                                st.storage.delete_workspace(del_id);
                                st.workspaces = st.storage.list_workspaces();
                                true
                            }
                        };
                        if deleted {
                            for id in moved {
                                rebind_tab_profile_if_needed(state_rc, id);
                            }
                            push_chrome_state(state_rc);
                            broadcast_settings_state(state_rc);
                            save_session_now(state_rc);
                            push_toast(state_rc, "Workspace deleted (tabs moved)");
                        }
                    }
                    push_brand_menu_refresh(state_rc, true);
                }
            }
            "new_tab" => {
                hide_overlay_if_open(state_rc);
                handle_event(
                    state_rc,
                    AppEvent::NewTab {
                        url: NEWTAB_URL.to_string(),
                        activate: true,
                    },
                );
            }
            "new_window" => {
                hide_overlay_if_open(state_rc);
                handle_event(state_rc, AppEvent::NewWindow);
            }
            "new_private_window" => {
                hide_overlay_if_open(state_rc);
                handle_event(state_rc, AppEvent::NewPrivateWindow);
            }
            "history" => {
                hide_overlay_if_open(state_rc);
                handle_event(state_rc, AppEvent::OpenHistory);
            }
            "bookmarks" => {
                hide_overlay_if_open(state_rc);
                handle_event(state_rc, AppEvent::OpenBookmarks);
            }
            "read_later" => {
                hide_overlay_if_open(state_rc);
                handle_event(state_rc, AppEvent::OpenReadLater(None));
            }
            "downloads" => {
                hide_overlay_if_open(state_rc);
                handle_event(state_rc, AppEvent::OpenDownloads);
            }
            "passwords" => {
                hide_overlay_if_open(state_rc);
                handle_event(state_rc, AppEvent::OpenPasswords);
            }
            "extensions" => {
                hide_overlay_if_open(state_rc);
                handle_event(state_rc, AppEvent::OpenExtensions);
            }
            "palette" => {
                handle_event(state_rc, AppEvent::OpenPalette);
            }
            "automation" => {
                handle_event(state_rc, AppEvent::OpenSettingsSection("gestures/macros".to_string()));
            }
            "settings" => {
                hide_overlay_if_open(state_rc);
                handle_event(state_rc, AppEvent::OpenSettings);
            }
            "check_updates" => {
                hide_overlay_if_open(state_rc);
                handle_event(state_rc, AppEvent::CheckForUpdates { manual: true });
            }
            "close_all_windows" => {
                hide_overlay_if_open(state_rc);
                handle_event(state_rc, AppEvent::CloseAllWindows);
            }
            _ => {}
        },
    }
}

