use super::*;

/// Messages that the scripts Edgey injects into websites may send. The website itself can send
/// these too, so nothing here may reach files, settings or stored data without the user.
const PAGE_MESSAGES: &[&str] = &[
    "split_scroll_sync",
    "bg_open_hint",
    "gesture",
    "video_progress",
    "pip_state",
    "session_cookies_dirty",
    "vault_capture",
    "vault_field_focus",
    "vault_field_blur",
    "zapper_add_rule",
    "recorder_step",
    "recorder_stop",
    "recorder_cancel",
    "index_page_text",
];

/// Extra messages for the Chrome Web Store, where Edgey adds its own install buttons.
const WEB_STORE_MESSAGES: &[&str] = &[
    "extensions_cws_get_state",
    "extensions_install_cws",
    "extensions_remove",
];

fn is_page_message_allowed(raw: &str, source: &str) -> bool {
    #[derive(Deserialize)]
    struct Kind {
        #[serde(rename = "type")]
        msg_type: String,
    }
    let Ok(kind) = serde_json::from_str::<Kind>(raw) else {
        return false;
    };
    PAGE_MESSAGES.contains(&kind.msg_type.as_str())
        || (WEB_STORE_MESSAGES.contains(&kind.msg_type.as_str())
            && source.starts_with("https://")
            && is_cws_url(source))
}

pub fn parse_content_message(tab_id: u64, raw: &str, source: &str) {
    let raw = match raw.strip_prefix(crate::webview::internal_page_token()) {
        Some(internal) => internal,
        None if is_page_message_allowed(raw, source) => raw,
        None => return,
    };
    if raw.contains("\"split_scroll_sync\"") {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(raw) {
            if v.get("type").and_then(|t| t.as_str()) == Some("split_scroll_sync") {
                let rx = v.get("rx").and_then(|x| x.as_f64()).unwrap_or(0.0).clamp(0.0, 1.0);
                let ry = v.get("ry").and_then(|x| x.as_f64()).unwrap_or(0.0).clamp(0.0, 1.0);
                enqueue_event(AppEvent::SplitScrollSync {
                    source_tab_id: tab_id,
                    rx,
                    ry,
                });
                return;
            }
        }
    }
    if raw.contains("\"extensions_") {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(raw) {
            let msg_type = v.get("type").and_then(|t| t.as_str()).unwrap_or("");
            let id_str = v.get("id").and_then(|x| x.as_str()).unwrap_or("").to_string();
            match msg_type {
                "extensions_get_state" => {
                    enqueue_event(AppEvent::ExtensionGetState);
                    return;
                }
                "extensions_open_store" => {
                    enqueue_event(AppEvent::OpenChromeWebStore);
                    return;
                }
                "extensions_cws_get_state" => {
                    enqueue_event(AppEvent::ExtensionCwsGetState { tab_id });
                    return;
                }
                "extensions_install_cws" => {
                    if let Some(inp) = v.get("input").and_then(|x| x.as_str()) {
                        enqueue_event(AppEvent::ExtensionInstallFromCws {
                            input: inp.to_string(),
                        });
                    }
                    return;
                }
                "extensions_pick_unpacked" => {
                    enqueue_event(AppEvent::ExtensionPickUnpacked);
                    return;
                }
                "extensions_pick_archive" => {
                    enqueue_event(AppEvent::ExtensionPickArchive);
                    return;
                }
                "extensions_set_enabled" => {
                    let enabled = v.get("enabled").and_then(|x| x.as_bool()).unwrap_or(true);
                    if !id_str.is_empty() {
                        enqueue_event(AppEvent::ExtensionSetEnabled {
                            id: id_str,
                            enabled,
                        });
                    }
                    return;
                }
                "extensions_toggle_pin" => {
                    if !id_str.is_empty() {
                        enqueue_event(AppEvent::ExtensionTogglePin { id: id_str });
                    }
                    return;
                }
                "extensions_remove" => {
                    if !id_str.is_empty() {
                        enqueue_event(AppEvent::ExtensionRemove { id: id_str });
                    }
                    return;
                }
                "extensions_reload" => {
                    if !id_str.is_empty() {
                        enqueue_event(AppEvent::ExtensionReload { id: id_str });
                    }
                    return;
                }
                "extensions_open_options" => {
                    if !id_str.is_empty() {
                        enqueue_event(AppEvent::ExtensionOpenOptions { id: id_str });
                    }
                    return;
                }
                "extensions_open_popup" => {
                    if !id_str.is_empty() {
                        enqueue_event(AppEvent::ActivateExtensionAction {
                            id: id_str,
                            anchor_right_dip: -1.0,
                        });
                    }
                    return;
                }
                "extensions_check_updates" => {
                    enqueue_event(AppEvent::ExtensionCheckUpdates { manual: true });
                    return;
                }
                _ => {}
            }
        }
    }
    let Ok(msg) = serde_json::from_str::<RawContentMessage>(raw) else {
        return;
    };
    match msg.msg_type.as_str() {
        "bg_open_hint" => mark_bg_open_hint(),
        "gesture" => {
            let Some(stroke) = msg.stroke else { return };
            let ctx = msg.context.unwrap_or(RawGestureContext {
                kind: Some("page".to_string()),
                url: None,
                text: None,
            });
            enqueue_event(AppEvent::Gesture {
                stroke,
                shift: msg.shift.unwrap_or(false),
                context: GestureContextPayload {
                    kind: ctx.kind.unwrap_or_else(|| "page".to_string()),
                    url: ctx.url.unwrap_or_default(),
                    text: ctx.text.unwrap_or_default(),
                },
            });
        }
        "navigate_input" => {
            if let Some(input) = msg.input {
                enqueue_event(AppEvent::NavigateInput(input));
            }
        }
        "speed_dial_ready" => enqueue_event(AppEvent::SpeedDialReady(tab_id)),
        "video_progress" => {
            if let (Some(url), Some(time_secs)) = (msg.url, msg.time) {
                enqueue_event(AppEvent::VideoProgress {
                    tab_id,
                    url,
                    time_secs,
                    duration_secs: msg.duration.unwrap_or(0),
                    ended: msg.ended.unwrap_or(false),
                });
            }
        }
        "session_cookies_dirty" => enqueue_event(AppEvent::SessionCookiesDirty),
        "speed_dial_add" => {
            if let Some(url) = msg.url {
                enqueue_event(AppEvent::SpeedDialAdd {
                    title: msg.title.unwrap_or_default(),
                    url,
                    folder: msg.folder.unwrap_or_default(),
                });
            }
        }
        "speed_dial_edit" => {
            if let (Some(id), Some(url)) = (msg.id, msg.url) {
                enqueue_event(AppEvent::SpeedDialEdit {
                    id,
                    title: msg.title.unwrap_or_default(),
                    url,
                    folder: msg.folder.unwrap_or_default(),
                });
            }
        }
        "speed_dial_reorder" => {
            if let (Some(from_id), Some(to_id)) = (msg.from_id, msg.to_id) {
                enqueue_event(AppEvent::SpeedDialReorder { from_id, to_id });
            }
        }
        "speed_dial_remove" => {
            if let Some(id) = msg.id {
                enqueue_event(AppEvent::SpeedDialRemove(id));
            }
        }
        "vault_capture" => {
            if let Some(password) = msg.password {
                if !password.is_empty() {
                    enqueue_event(AppEvent::VaultCapture {
                        tab_id,
                        source_url: source.to_string(),
                        username: msg.username.unwrap_or_default(),
                        password,
                    });
                }
            }
        }
        "vault_field_focus" => {
            if let (Some(left), Some(top), Some(width), Some(bottom)) =
                (msg.left, msg.top, msg.width, msg.bottom)
            {
                enqueue_event(AppEvent::VaultFieldFocus {
                    tab_id,
                    left,
                    top,
                    width,
                    bottom,
                    is_password: msg.is_password.unwrap_or(false),
                });
            }
        }
        "vault_field_blur" => enqueue_event(AppEvent::VaultFieldBlur),
        "allow_http_host" => {
            if let Some(url) = msg.url {
                enqueue_event(AppEvent::AllowHttpHost { tab_id, url });
            }
        }
        "settings_ready" => enqueue_event(AppEvent::SettingsReady),
        "settings_save_config" => {
            let preset = match msg.doh_preset.as_deref() {
                Some("cloudflare") => DohPreset::Cloudflare,
                Some("quad9") => DohPreset::Quad9,
                Some("mullvad") => DohPreset::Mullvad,
                Some("custom") => DohPreset::Custom,
                _ => DohPreset::System,
            };
            let motion_mode = match msg.motion_mode.as_deref() {
                Some("reduced") => MotionMode::Reduced,
                Some("off") => MotionMode::Off,
                _ => MotionMode::Full,
            };
            enqueue_event(AppEvent::SettingsSaveConfig {
                https_only: msg.https_only.unwrap_or(true),
                doh_preset: preset,
                doh_custom_url: msg.doh_custom_url.unwrap_or_default(),
                soft_min: msg.soft_min.unwrap_or(5),
                deep_min: msg.deep_min.unwrap_or(30),
                require_hello: msg.require_hello.unwrap_or(true),
                auto_lock_min: msg.auto_lock_min.unwrap_or(15),
                motion_mode,
                strip_tracking_params: msg.strip_tracking_params.unwrap_or(true),
            });
        }
        "settings_remove_https_exception" => {
            if let Some(host) = msg.host {
                enqueue_event(AppEvent::SettingsRemoveHttpsException(host));
            }
        }
        "settings_save_gestures" => {
            if let Some(gestures) = msg.gestures {
                enqueue_event(AppEvent::SettingsSaveGestures(gestures));
            }
        }
        "settings_save_downloads" => {
            let d = Config::default();
            enqueue_event(AppEvent::SettingsSaveDownloads {
                ask: msg.download_ask.unwrap_or(d.download_ask),
                torrent_down_kbps: msg.torrent_down_kbps.unwrap_or(d.torrent_down_kbps),
                torrent_up_kbps: msg.torrent_up_kbps.unwrap_or(d.torrent_up_kbps),
                torrent_seeding: msg.torrent_seeding.unwrap_or(d.torrent_seeding),
                torrent_peers: msg.torrent_peers.unwrap_or(d.torrent_peers),
            });
        }
        "settings_pick_folder" => enqueue_event(AppEvent::SettingsPickFolder {
            torrents: msg.folder.as_deref() == Some("torrents"),
        }),
        "settings_pick_sync_folder" => enqueue_event(AppEvent::SettingsPickSyncFolder { tab_id }),
        "settings_suggest_passphrase" => {
            enqueue_event(AppEvent::SettingsSuggestPassphrase { tab_id })
        }
        "settings_turn_on_sync" => {
            if let (Some(folder), Some(passphrase)) = (msg.folder, msg.text) {
                enqueue_event(AppEvent::SettingsTurnOnSync { folder, passphrase });
            }
        }
        "settings_turn_off_sync" => enqueue_event(AppEvent::SettingsTurnOffSync),
        "settings_sync_now" => enqueue_event(AppEvent::SettingsSyncNow),
        "settings_reset_folder" => enqueue_event(AppEvent::SettingsResetFolder {
            torrents: msg.folder.as_deref() == Some("torrents"),
        }),
        "settings_set_permission" => {
            if let (Some(origin), Some(kind), Some(state)) = (msg.origin, msg.permission, msg.state) {
                enqueue_event(AppEvent::SettingsSetPermission { tab_id, origin, kind, state });
            }
        }
        "settings_block_permission" => {
            if let (Some(kind), Some(blocked)) = (msg.permission, msg.enabled) {
                enqueue_event(AppEvent::SettingsSetPermissionBlocked { kind, blocked });
            }
        }
        "settings_open_passwords" => enqueue_event(AppEvent::OpenPasswords),
        "settings_reset_gestures" => enqueue_event(AppEvent::SettingsResetGestures),
        "settings_set_gestures_enabled" => {
            if let Some(en) = msg.enabled {
                enqueue_event(AppEvent::SettingsSetGesturesEnabled(en));
            }
        }
        "settings_upsert_keyword" => {
            if let (Some(k), Some(n), Some(t)) = (msg.keyword, msg.name, msg.url_template) {
                enqueue_event(AppEvent::SettingsUpsertKeyword {
                    keyword: k,
                    name: n,
                    url_template: t,
                });
            }
        }
        "settings_delete_keyword" => {
            if let Some(k) = msg.keyword {
                enqueue_event(AppEvent::SettingsDeleteKeyword(k));
            }
        }
        "settings_resume_host" => {
            if let Some(h) = msg.host {
                enqueue_event(AppEvent::SettingsResumeHost(h));
            }
        }
        "settings_remove_allowed_domain" => {
            if let Some(d) = msg.domain {
                enqueue_event(AppEvent::SettingsRemoveAllowedDomain(d));
            }
        }
        "settings_set_cookie_banners" => {
            if let Some(en) = msg.enabled {
                enqueue_event(AppEvent::SettingsSetCookieBanners(en));
            }
        }
        "settings_update_filters" => enqueue_event(AppEvent::SettingsUpdateFilters),
        "settings_import_bookmarks" => {
            if let Some(bid) = msg.browser_id {
                enqueue_event(AppEvent::SettingsImportBookmarks(bid));
            }
        }
        "settings_import_csv" => {
            if let Some(csv) = msg.csv {
                enqueue_event(AppEvent::SettingsImportCsv(csv));
            }
        }
        "zapper_add_rule" => {
            if let Some(selector) = msg.selector {
                enqueue_event(AppEvent::ZapperAddRule { tab_id, selector });
            }
        }
        "settings_remove_zapper_rule" => {
            if let Some(rule) = msg.rule {
                enqueue_event(AppEvent::SettingsRemoveZapperRule(rule));
            }
        }
        "settings_upsert_site_css" => {
            if let Some(host) = msg.host {
                enqueue_event(AppEvent::SettingsUpsertSiteCss {
                    host,
                    css: msg.css.unwrap_or_default(),
                });
            }
        }
        "settings_reset_site_pref" => {
            if let Some(host) = msg.host {
                enqueue_event(AppEvent::SettingsResetSitePref(host));
            }
        }
        "settings_toggle_site_auto_dark" => {
            if let Some(host) = msg.host {
                enqueue_event(AppEvent::SettingsToggleSiteAutoDark(host));
            }
        }
        "settings_toggle_site_disable_js" => {
            if let Some(host) = msg.host {
                enqueue_event(AppEvent::SettingsToggleSiteDisableJs(host));
            }
        }
        "register_default_browser" => enqueue_event(AppEvent::RegisterDefaultBrowser),
        "settings_check_updates" => enqueue_event(AppEvent::CheckForUpdates { manual: true }),
        "settings_apply_update" => enqueue_event(AppEvent::ApplyUpdateAndRestart),
        "settings_save_agent_config" => enqueue_event(AppEvent::SettingsSaveAgentConfig {
            enabled: msg.agent_enabled.unwrap_or(true),
            read_only: msg.agent_read_only.unwrap_or(false),
            allow_eval: msg.agent_allow_eval.unwrap_or(true),
            allow_file_urls: msg.agent_allow_file_urls.unwrap_or(false),
        }),
        "settings_revoke_agent_tab" => {
            if let Some(tid) = msg.tab_id {
                enqueue_event(AppEvent::RevokeAgentTab(tid));
            }
        }
        "settings_agent_view_only" => {
            if let Some(tid) = msg.tab_id {
                enqueue_event(AppEvent::ToggleAgentViewOnly(tid));
            }
        }
        "settings_block_agent_site" => {
            if let Some(site) = msg.host {
                enqueue_event(AppEvent::SettingsBlockAgentSite { site, block: msg.enabled.unwrap_or(true) });
            }
        }
        "settings_revoke_all_agent_tabs" => enqueue_event(AppEvent::RevokeAllAgentTabs),
        "settings_connect_ai_app" => {
            if let Some(app) = msg.ai_app {
                enqueue_event(AppEvent::SetAiAppConnected { app, on: msg.enabled.unwrap_or(true) });
            }
        }
        "settings_copy_ai_setup" => {
            enqueue_event(AppEvent::CopyText(crate::ai_apps::setup_for_other_apps()));
        }
        "downloads_ready" => enqueue_event(AppEvent::DownloadsReady),
        "downloads_pause" => {
            if let Some(id) = msg.dl_id {
                enqueue_event(AppEvent::DownloadPause(id));
            }
        }
        "downloads_resume" => {
            if let Some(id) = msg.dl_id {
                enqueue_event(AppEvent::DownloadResume(id));
            }
        }
        "downloads_cancel" => {
            if let Some(id) = msg.dl_id {
                enqueue_event(AppEvent::DownloadCancel(id));
            }
        }
        "downloads_open_file" => {
            if let Some(path) = msg.path {
                enqueue_event(AppEvent::DownloadOpenFile(path));
            }
        }
        "downloads_keep" => {
            if let Some(id) = msg.dl_id {
                enqueue_event(AppEvent::DownloadKeep(id));
            }
        }
        "downloads_drag" => {
            if let (Some(path), Some(name)) = (msg.path, msg.name) {
                enqueue_event(AppEvent::DownloadDrag { path, name });
            }
        }
        "downloads_share_pick" => enqueue_event(AppEvent::ShareOffer { tab_id, path: None }),
        "downloads_share" => {
            if let Some(path) = msg.path {
                enqueue_event(AppEvent::ShareListed { tab_id, path });
            }
        }
        "downloads_dropped" => enqueue_event(AppEvent::DroppedOnPage),
        "downloads_share_yes" => enqueue_event(AppEvent::ShareConfirmed),
        "downloads_share_stop" => {
            if let Some(id) = msg.share_id {
                enqueue_event(AppEvent::ShareStop(id));
            }
        }
        "downloads_check_files" => enqueue_event(AppEvent::DownloadsCheckFiles),
        "downloads_again" => {
            if let (Some(url), Some(name)) = (msg.url, msg.name) {
                enqueue_event(AppEvent::DownloadAgain { tab_id, url, name });
            }
        }
        "downloads_reveal" => {
            if let Some(path) = msg.path {
                enqueue_event(AppEvent::SidebarRevealDownload(path));
            }
        }
        "downloads_copy_link" => {
            if let Some(url) = msg.url {
                enqueue_event(AppEvent::DownloadsCopyLink(url));
            }
        }
        "downloads_remove_history" => {
            if let Some(id) = msg.history_id {
                enqueue_event(AppEvent::DownloadsRemoveHistory(id));
            }
        }
        "downloads_pause_all" => enqueue_event(AppEvent::DownloadsPauseAll),
        "downloads_resume_all" => enqueue_event(AppEvent::DownloadsResumeAll),
        "downloads_clear_completed" => enqueue_event(AppEvent::DownloadsClearCompleted),
        "downloads_add_torrent" => {
            if let Some(url) = msg.url {
                enqueue_event(AppEvent::AddTorrentSource(url));
            }
        }
        "downloads_add_torrent_bytes" => {
            if let Some(b64) = msg.data_base64 {
                if let Some(bytes) = crate::webview::decode_base64(&b64) {
                    enqueue_event(AppEvent::AddTorrentBytes {
                        bytes,
                    });
                }
            }
        }
        "torrent_pause" => {
            if let Some(id) = msg.torrent_id {
                enqueue_event(AppEvent::TorrentPause(id));
            }
        }
        "torrent_resume" => {
            if let Some(id) = msg.torrent_id {
                enqueue_event(AppEvent::TorrentResume(id));
            }
        }
        "torrent_remove" => {
            if let Some(id) = msg.torrent_id {
                enqueue_event(AppEvent::TorrentRemove {
                    id,
                    delete_files: msg.delete_files.unwrap_or(false),
                });
            }
        }
        "history_ready" => enqueue_event(AppEvent::HistoryReady),
        "history_open" | "bookmarks_open" => {
            if let Some(url) = msg.url {
                if msg.new_tab.unwrap_or(false) {
                    enqueue_event(AppEvent::NewTab {
                        url,
                        activate: !msg.background.unwrap_or(false),
                    });
                } else {
                    enqueue_event(AppEvent::NavigateInput(url));
                }
            }
        }
        "history_delete_url" => {
            if let Some(url) = msg.url {
                enqueue_event(AppEvent::HistoryDeleteUrl(url));
            }
        }
        "history_clear_all" => enqueue_event(AppEvent::HistoryClearAll),
        "pip_state" => enqueue_event(AppEvent::PictureInPictureChanged {
            tab_id,
            open: msg.enabled.unwrap_or(false),
        }),
        "read_later_list" => enqueue_event(AppEvent::ReadLaterList {
            tab_id,
            query: msg.query.unwrap_or_default(),
        }),
        "read_later_get" => {
            if let Some(url) = msg.url {
                enqueue_event(AppEvent::ReadLaterGet { tab_id, url });
            }
        }
        "read_later_delete" => {
            if let Some(url) = msg.url {
                enqueue_event(AppEvent::ReadLaterDelete(url));
            }
        }
        "read_later_set_read" => {
            if let (Some(url), Some(read)) = (msg.url, msg.enabled) {
                enqueue_event(AppEvent::ReadLaterSetRead { url, read });
            }
        }
        "settings_set_translate_language" => {
            enqueue_event(AppEvent::SettingsSetTranslateLanguage(
                msg.text.unwrap_or_default(),
            ));
        }
        "bookmarks_ready" => enqueue_event(AppEvent::BookmarksReady),
        "bookmarks_upsert" => {
            if let Some(url) = msg.url {
                enqueue_event(AppEvent::BookmarksUpsert {
                    url,
                    title: msg.title.unwrap_or_default(),
                    folder: msg.folder.unwrap_or_default(),
                });
            }
        }
        "bookmarks_delete" => {
            if let Some(url) = msg.url {
                enqueue_event(AppEvent::BookmarksDeleteUrl(url));
            }
        }
        "passwords_ready" => enqueue_event(AppEvent::PasswordsReady),
        "vault_unlock" => enqueue_event(AppEvent::VaultUnlockRequest(PendingVaultAction::JustUnlock)),
        "vault_lock" => enqueue_event(AppEvent::VaultLock),
        "vault_add" => {
            if let (Some(origin), Some(password)) = (msg.origin, msg.password) {
                enqueue_event(AppEvent::VaultAdd {
                    origin,
                    username: msg.username.unwrap_or_default(),
                    password,
                });
            }
        }
        "vault_copy_id" => {
            if let Some(id) = msg.id {
                enqueue_event(AppEvent::VaultCopyId(id));
            }
        }
        "vault_delete_id" => {
            if let Some(id) = msg.id {
                enqueue_event(AppEvent::VaultDeleteId(id));
            }
        }
        "vault_generate_password" => enqueue_event(AppEvent::VaultGeneratePassword {
            passphrase: msg.passphrase.unwrap_or(false),
        }),
        "passwords_copy_text" | "copy_text" => {
            if let Some(text) = msg.text {
                enqueue_event(AppEvent::CopyText(text));
            }
        }
        "passwords_copy_secret" => {
            if let Some(text) = msg.text {
                enqueue_event(AppEvent::CopySecretText(text));
            }
        }
        "recorder_step" => {
            if let Some(step) = msg.step {
                enqueue_event(AppEvent::RecorderStepReceived { tab_id, step });
            }
        }
        "recorder_stop" => enqueue_event(AppEvent::StopRecordingAndPrompt),
        "recorder_cancel" => enqueue_event(AppEvent::CancelRecording),
        "settings_save_macro" => {
            if let Some(m) = msg.macro_data {
                enqueue_event(AppEvent::SaveMacro(m));
            }
        }
        "settings_delete_macro" => {
            if let Some(id) = msg.macro_id {
                enqueue_event(AppEvent::DeleteMacro(id));
            }
        }
        "settings_run_macro" => {
            if let Some(id) = msg.macro_id {
                enqueue_event(AppEvent::RunMacro(id));
            }
        }
        "settings_open_macros_toml" => enqueue_event(AppEvent::OpenMacrosToml),
        "settings_start_recording" => enqueue_event(AppEvent::StartRecording),
        "settings_replay_flow" => {
            if let Some(id) = msg.id {
                enqueue_event(AppEvent::ReplayRecordedFlow(id));
            }
        }
        "settings_copy_flow_claude" => {
            if let Some(id) = msg.id {
                enqueue_event(AppEvent::CopyRecordedFlowForClaude(id));
            }
        }
        "settings_copy_flow_json" => {
            if let Some(id) = msg.id {
                enqueue_event(AppEvent::CopyRecordedFlowJson(id));
            }
        }
        "settings_delete_flow" => {
            if let Some(id) = msg.id {
                enqueue_event(AppEvent::DeleteRecordedFlow(id));
            }
        }
        "settings_toggle_workspace_isolated" => {
            if let Some(id) = msg.id {
                enqueue_event(AppEvent::ToggleWorkspaceIsolation(id));
            }
        }
        "settings_set_auto_format" => {
            enqueue_event(AppEvent::SettingsSetAutoFormat(msg.enabled.unwrap_or(true)));
        }
        "index_page_text" => {
            if let (Some(url), Some(text)) = (msg.url, msg.text) {
                enqueue_event(AppEvent::IndexPageText {
                    tab_id,
                    url,
                    title: msg.title.unwrap_or_default(),
                    text,
                });
            }
        }
        "history_search_text" => {
            enqueue_event(AppEvent::HistorySearchText {
                tab_id,
                query: msg.query.unwrap_or_default(),
            });
        }
        "settings_export_backup" => {
            enqueue_event(AppEvent::SettingsExportBackup { tab_id });
        }
        "settings_import_backup" => {
            if let Some(json) = msg.backup_json {
                enqueue_event(AppEvent::SettingsImportBackup { tab_id, json });
            }
        }
        "viewer_shell_ready" => {
            enqueue_event(AppEvent::ViewerShellReady { tab_id });
        }
        "viewer_payload_ready" => {
            enqueue_event(AppEvent::ViewerPayloadReady { tab_id });
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn websites_cannot_send_privileged_messages() {
        let site = "https://evil.example/";
        let store = "https://chromewebstore.google.com/detail/x";
        assert!(is_page_message_allowed(r#"{"type":"gesture"}"#, site));
        for msg in [
            r#"{"type":"downloads_open_file","path":"calc.exe"}"#,
            r#"{"type":"settings_save_agent_config"}"#,
            r#"{"type":"settings_open_passwords"}"#,
            r#"{"type":"settings_save_downloads"}"#,
            r#"{"type":"settings_pick_folder"}"#,
            r#"{"type":"settings_reset_folder"}"#,
            r#"{"type":"settings_turn_on_sync","folder":"C:\\","text":"x"}"#,
            r#"{"type":"settings_turn_off_sync"}"#,
            r#"{"type":"history_search_text"}"#,
            r#"{"type":"extensions_install_cws","input":"x"}"#,
            r#"{"type":"gesture","type":"history_clear_all"}"#,
            "not json",
        ] {
            assert!(!is_page_message_allowed(msg, site), "{msg}");
            assert!(!is_page_message_allowed(msg, "about:blank"), "{msg}");
        }
        assert!(is_page_message_allowed(r#"{"type":"extensions_install_cws"}"#, store));
        assert!(!is_page_message_allowed(r#"{"type":"extensions_pick_unpacked"}"#, store));
    }
}
