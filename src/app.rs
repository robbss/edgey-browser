use crate::adblock::{download_easylist_async, AdblockService};
use crate::config::{Config, DohPreset, MotionMode};
use crate::gestures::{default_gestures_path, GestureAction, GestureConfig};
use crate::importer::{
    detect_browsers, find_bookmarks_path, parse_chromium_bookmarks_json, parse_passwords_csv,
    DetectedBrowser,
};
use crate::omnibox::{
    eval_calculator, extract_host, find_inline_autocomplete, fuzzy_score, google_search_url,
    is_direct_url, match_keyword_preview, resolve_input_with_keywords, strip_tracking_params,
    substring_score, is_internal_url, BOOKMARKS_URL, DOWNLOADS_URL, HISTORY_URL, NEWTAB_URL,
    PASSWORDS_URL, SETTINGS_URL,
};
use crate::overlay::{hide_overlay, show_command_palette, show_omnibox_dropdown};
use crate::storage::{
    derive_badge, BookmarkEntry, HistoryEntry, RecordedFlow, SearchKeyword, SitePref,
    SpeedDialTile, Storage, TabGroup, WindowPlacement, WorkspaceEntry,
};
use crate::vault::{
    generate_password, normalize_origin, origins_match_site, request_windows_hello_async,
    VaultService,
};
use crate::webview::{
    cancel_download_op, capture_screenshot, clear_origin_site_data, create_tab_webview,
    create_webview_environment, encode_base64, execute_autofill, execute_find_in_page,
    inject_auto_dark, inject_user_css, pause_download_op, post_json_to_webview,
    resume_download_op, resume_tab_webview, set_controller_bounds, set_controller_muted,
    set_controller_visible, set_controller_zoom, set_mobile_user_agent, set_script_enabled,
    show_https_interstitial, start_element_zapper, suspend_tab_webview, toggle_reader_mode,
    webview_go_back, webview_go_forward, webview_reload, webview_stop,
};
use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2DownloadOperation;
use serde::{Deserialize, Serialize};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::process::Command;
use std::rc::Rc;
use std::sync::atomic::{AtomicIsize, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use webview2_com::Microsoft::Web::WebView2::Win32::{
    ICoreWebView2, ICoreWebView2Controller, ICoreWebView2Environment,
    COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC,
};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture;
use windows::Win32::UI::WindowsAndMessaging::{
    GetClientRect, GetForegroundWindow, IsZoomed, PostMessageW, SendMessageW, SetForegroundWindow,
    ShowWindow, HTCAPTION, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE, WM_CLOSE, WM_NCLBUTTONDOWN,
};

pub const WM_APP_DISPATCH: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 1;
pub const CHROME_HEIGHT_DIP: f32 = 70.0;
pub const CHROME_STUDIO_HEIGHT_DIP: f32 = 106.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabSleepState {
    Active,
    SoftSleeping,
    DeepDiscarded,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SplitViewState {
    pub left_tab_id: u64,
    pub right_tab_id: u64,
    pub ratio: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SplitStageLayout {
    pub left_rect: (i32, i32, i32, i32),
    pub right_rect: (i32, i32, i32, i32),
    pub divider_rect: (i32, i32, i32, i32),
    pub active_is_left: bool,
    pub stage_top: i32,
    pub client_w: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveMenuKind {
    None,
    DevMore,
    DevHud,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayMode {
    Hidden,
    Omnibox,
    Palette,
    SaveLogin,
    Find,
    Autofill,
    Menu,
    BrandMenu,
    Prompt,
    QrCode,
    TabPreview,
}

#[derive(Debug, Clone)]
pub enum PendingVaultAction {
    JustUnlock,
    AutofillActive,
    FillCredential(i64),
    SavePendingLogin,
    ImportCsv(String),
}

#[derive(Debug, Clone)]
pub struct PendingLogin {
    pub origin: String,
    pub username: String,
    pub password: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadItem {
    pub id: u64,
    pub history_id: Option<i64>,
    pub filename: String,
    pub path: String,
    pub source_url: String,
    pub received_bytes: u64,
    pub total_bytes: u64,
    pub speed_bps: u64,
    pub status: String,
    pub is_torrent: bool,
    pub torrent_id: Option<usize>,
    pub peers: usize,
    pub can_pause: bool,
    pub can_resume: bool,
    pub is_live: bool,
    pub started_at: i64,
    #[serde(skip)]
    pub last_speed_bytes: u64,
    #[serde(skip)]
    pub last_speed_at: Option<Instant>,
}

#[derive(Debug, Clone)]
pub enum OverlayAction {
    Navigate(String),
    SwitchTab(u64),
    NewTab,
    NewWindow,
    NewPrivateWindow,
    CloseAllWindows,
    CloseTab,
    ReopenClosedTab,
    ToggleBookmark,
    ToggleShield,
    OpenHistory,
    OpenBookmarks,
    OpenPasswords,
    TogglePinActive,
    OpenSettings,
    OpenFind,
    HibernateIdleTabs,
    LockVault,
    ToggleHttpsOnly,
    CycleDohPreset,
    Reload,
    ClearHistory,
    OpenGesturesConfig,
    OpenConfigToml,
    FillVaultCredential(i64),
    MoveTabToWorkspace(u64, i64),
    MoveTabToNewWindow(u64),
    DuplicateTab(u64),
    ToggleMuteTab(u64),
    HibernateTab(u64),
    CopyText(String),
    CloseOtherTabs(u64),
    CloseTabsToRight(u64),
    CloseSpecificTab(u64),
    PinSpecificTab(u64),
    SwitchWorkspace(i64),
    PromptNewWorkspace,
    PromptRenameWorkspace,
    DeleteActiveWorkspace,
    GenerateAndFillPassword,
    GeneratePasswordCopy(bool),
    StartElementZapper,
    OpenSiteCssForCurrentHost,
    ClearSiteDataActive,
    ToggleReaderMode,
    CaptureScreenshot {
        full_page: bool,
        save_to_file: bool,
    },
    ApplyUpdateAndRestart,
    // #5 Tab Groups
    PromptNewTabGroup(u64),
    PromptRenameTabGroup(i64),
    CycleTabGroupColor(i64),
    ToggleTabGroupCollapse(i64),
    SetTabGroup(u64, i64),
    CloseTabGroup(i64),
    // #6 Auto-Dark & #11 Power-User Site Toggles
    ToggleSiteAutoDark,
    ToggleSiteDisableJs,
    ToggleMobileUa,
    PromptAutoRefresh,
    StopAutoRefresh,
    ShowQrCode,
    // #13 Downloads & Torrents
    PromptAddTorrent,
    OpenDownloadsPanel,
    RegisterDefaultBrowser,
    // AI Agents
    ToggleShareTabWithAgent(u64),
    ToggleAgentPaused,
    RevokeAllAgentTabs,
    CheckForUpdates,
    OpenAgentSettings,
    // #12 Workspace Isolation
    ToggleWorkspaceIsolation(i64),
    // #11 Zero-DevTools Viewport & Network HUD
    ToggleDeviceEmulation,
    SetTabViewport(Option<crate::devtools::ViewportPreset>),
    SetTabViewportScale(crate::devtools::ViewportScaleMode),
    SetTabDpr(f64),
    SetTabNetwork(Option<crate::devtools::NetworkPreset>),
    ToggleTabViewportRotate,
    CycleTabViewportScale,
    ToggleTabViewportFrame,
    ToggleTabTouchEmulation,
    CycleTabColorScheme,
    CycleTabCpuThrottle,
    ToggleTabDisableCache,
    ResetTabDevOverrides,
    // Split View
    ToggleSplitView,
    SplitWithTab(u64),
    SwapSplitPanes,
    ResetSplitRatio,
    ExitSplitView,
    // #10 Teach-by-Example Macro Recorder
    StartRecording,
    StopRecordingAndPrompt,
    ReplayRecordedFlow(i64),
    CopyRecordedFlowForClaude(i64),
    // #6 One-Click Browser Macros
    RunMacro(String),
    OpenMacrosToml,
    AllowLastBlockedPopup,
}

#[derive(Debug, Clone)]
pub struct GestureContextPayload {
    pub kind: String,
    pub url: String,
    pub text: String,
}

#[derive(Debug, Clone)]
pub enum AppEvent {
    // Lifecycle
    EnvironmentReady(ICoreWebView2Environment),
    SpareWebViewReady(crate::webview::SpareWebView),
    SpareWebViewFailed,
    TabReady {
        tab_id: u64,
        controller: ICoreWebView2Controller,
        webview: ICoreWebView2,
        initial_url: String,
    },
    // Chrome UI actions
    NewTab {
        url: String,
        activate: bool,
    },
    NewWindow,
    NewPrivateWindow,
    CloseAllWindows,
    MoveTabToNewWindow(u64),
    CloseTab(Option<u64>),
    ReopenClosedTab,
    SwitchTab(u64),
    CycleTab(isize),
    TogglePin(u64),
    #[allow(dead_code)]
    ReorderTab {
        from_id: u64,
        to_id: u64,
    },
    NavigateInput(String),
    GoBack,
    GoForward,
    ReloadOrStop,
    Reload,
    Stop,
    ToggleShield,
    ToggleMute(u64),
    ToggleBookmark,
    OpenSettings,
    OpenHistory,
    OpenBookmarks,
    OpenPasswords,
    OpenBrandMenu {
        x: f32,
        y: f32,
    },
    FocusOmnibox,
    OpenFind,
    FindQuery {
        query: String,
        backwards: bool,
    },
    ZoomDelta(f64),
    ZoomReset,
    // Internal pages actions
    HistoryReady,
    HistoryDeleteUrl(String),
    HistoryClearAll,
    BookmarksReady,
    BookmarksUpsert {
        url: String,
        title: String,
        folder: String,
    },
    BookmarksDeleteUrl(String),
    PasswordsReady,
    SidebarRevealDownload(String),
    // Settings actions
    SettingsReady,
    SettingsSaveConfig {
        https_only: bool,
        doh_preset: DohPreset,
        doh_custom_url: String,
        soft_min: u64,
        deep_min: u64,
        require_hello: bool,
        auto_lock_min: u64,
        motion_mode: MotionMode,
        strip_tracking_params: bool,
    },
    SettingsRemoveHttpsException(String),
    SettingsSaveGestures(GestureConfig),
    SettingsResetGestures,
    SettingsUpsertKeyword {
        keyword: String,
        name: String,
        url_template: String,
    },
    SettingsDeleteKeyword(String),
    SettingsResumeHost(String),
    SettingsUpdateFilters,
    AdblockListsDownloaded {
        ok: bool,
        message: String,
        manual: bool,
    },
    SettingsImportBookmarks(String),
    SettingsImportCsv(String),
    // Vault actions
    VaultUnlockRequest(PendingVaultAction),
    VaultAuthCompleted {
        ok: bool,
        pending_action: PendingVaultAction,
    },
    VaultLock,
    VaultAdd {
        origin: String,
        username: String,
        password: String,
    },
    VaultFillId(i64),
    VaultCopyId(i64),
    VaultDeleteId(i64),
    VaultAutofillActive,
    VaultCapture {
        tab_id: u64,
        username: String,
        password: String,
    },
    VaultFieldFocus {
        tab_id: u64,
        left: f32,
        top: f32,
        width: f32,
        bottom: f32,
        is_password: bool,
    },
    VaultFieldBlur,
    SaveLoginConfirm,
    // Downloads
    OpenDownloads,
    DownloadsReady,
    DownloadsPauseAll,
    DownloadsResumeAll,
    DownloadsClearCompleted,
    DownloadsRemoveHistory(i64),
    DownloadsCopyLink(String),
    DownloadStarted {
        id: u64,
        path: String,
        source_url: String,
        total_bytes: u64,
        mime: String,
        op: ICoreWebView2DownloadOperation,
    },
    DownloadUpdated {
        id: u64,
        received_bytes: u64,
        total_bytes: u64,
        status: String,
    },
    DownloadPause(u64),
    DownloadResume(u64),
    DownloadCancel(u64),
    DownloadOpenFile(String),
    AddTorrentSource(String),
    AddTorrentBytes {
        filename: String,
        bytes: Vec<u8>,
    },
    TorrentPause(usize),
    TorrentResume(usize),
    TorrentRemove {
        id: usize,
        delete_files: bool,
    },
    TorrentsSnapshot(Vec<crate::torrent::TorrentSnapshot>),
    // #5 Tab Groups & Drag-Out
    CreateTabGroup {
        tab_id: u64,
        name: String,
    },
    RenameTabGroup {
        id: i64,
        name: String,
    },
    CycleTabGroupColor(i64),
    ToggleTabGroupCollapse(i64),
    SetTabGroup {
        tab_id: u64,
        group_id: i64,
    },
    CloseTabGroup(i64),
    OpenGroupMenu {
        group_id: i64,
        x: f32,
        y: f32,
    },
    TearOffTab {
        tab_id: u64,
        x: i32,
        y: i32,
    },
    // #6 Auto-Dark & #9 FX & #11 Power-User Site Toggles
    ToggleSiteAutoDark,
    ToggleSiteDisableJs,
    SettingsToggleSiteAutoDark(String),
    SettingsToggleSiteDisableJs(String),
    ToggleMobileUa,
    SetAutoRefresh(Option<u64>),
    AutoRefreshTick,
    ShowQrCode,
    FxRatesUpdated {
        rates_json: String,
        fetched_at: i64,
    },
    // HTTPS-Only
    HttpsUpgrade {
        tab_id: u64,
        original_http: String,
        https_url: String,
    },
    AllowHttpHost {
        tab_id: u64,
        url: String,
    },
    // Maintenance
    MaintenanceTick,
    HibernateIdleTabs,
    // Overlay / Omnibox / Palette
    OmniboxQuery {
        query: String,
        left: f32,
        width: f32,
        allow_autocomplete: bool,
    },
    OmniboxMove(isize),
    OmniboxSubmit(String),
    OpenPalette,
    PaletteQuery(String),
    OverlaySelect {
        index: usize,
        new_tab: bool,
        background: bool,
    },
    HideOverlay,
    OverlayLostFocus,
    ContentFocused(u64),
    WindowDeactivated,
    // Speed Dial
    SpeedDialReady(u64),
    SpeedDialAdd {
        title: String,
        url: String,
        folder: String,
    },
    SpeedDialEdit {
        id: i64,
        title: String,
        url: String,
        folder: String,
    },
    SpeedDialReorder {
        from_id: i64,
        to_id: i64,
    },
    SpeedDialReorderRoot {
        from_tile_id: Option<i64>,
        from_folder: Option<String>,
        to_root_idx: usize,
    },
    SpeedDialMergeIntoFolder {
        dragged_id: i64,
        target_id: i64,
    },
    SpeedDialAddToFolder {
        tile_id: i64,
        folder_name: String,
    },
    SpeedDialRenameFolder {
        old_name: String,
        new_name: String,
    },
    SpeedDialRemove(i64),
    // Window controls
    WindowDrag,
    WindowMinimize,
    WindowToggleMaximize,
    WindowClose,
    // Tab WebView updates
    TabNavigationStarting {
        tab_id: u64,
    },
    TabNavigationCompleted {
        tab_id: u64,
        success: bool,
    },
    TabSourceChanged {
        tab_id: u64,
        url: String,
        can_go_back: bool,
        can_go_forward: bool,
    },
    TabTitleChanged {
        tab_id: u64,
        title: String,
    },
    TabFaviconChanged {
        tab_id: u64,
        uri: String,
    },
    TabAudioChanged {
        tab_id: u64,
        is_playing: bool,
    },
    TabBlockedRequest {
        tab_id: u64,
    },
    // Mouse gesture
    Gesture {
        stroke: String,
        shift: bool,
        context: GestureContextPayload,
    },
    CopyText(String),
    // Workspaces & Custom Context Menus
    SwitchWorkspace(i64),
    SwitchWorkspaceByIndex(usize),
    CreateWorkspace(String),
    RenameWorkspace {
        id: i64,
        name: String,
    },
    DeleteActiveWorkspace,
    MoveTabToWorkspace {
        tab_id: u64,
        workspace_id: i64,
    },
    DuplicateTab(u64),
    HibernateTab(u64),
    CloseOtherTabs(u64),
    CloseTabsToRight(u64),
    OpenTabMenu {
        tab_id: u64,
        x: f32,
        y: f32,
    },
    #[allow(dead_code)]
    OpenWorkspaceMenu {
        x: f32,
        y: f32,
    },
    OverlayPromptSubmit {
        action: String,
        value: String,
    },
    // M6: Password Generator
    VaultGeneratePassword {
        passphrase: bool,
    },
    // M7: Zapper + Tracking Stripper + Site CSS/Data
    TrackingStrippedNavigate {
        tab_id: u64,
        cleaned_url: String,
    },
    StartElementZapper,
    ZapperAddRule {
        tab_id: u64,
        selector: String,
    },
    SettingsRemoveZapperRule(String),
    SettingsUpsertSiteCss {
        host: String,
        css: String,
    },
    SettingsResetSitePref(String),
    OpenSiteCssForCurrentHost,
    ClearSiteDataActive,
    SiteDataCleared {
        origin: String,
        ok: bool,
    },
    // M8: Reader + Screenshots + Default Browser + Favicon Cache
    ToggleReaderMode,
    CaptureScreenshot {
        full_page: bool,
        save_to_file: bool,
    },
    ScreenshotCaptured {
        png_bytes: Vec<u8>,
        save_to_file: bool,
    },
    ScreenshotFailed,
    RegisterDefaultBrowser,
    CheckForUpdates {
        manual: bool,
    },
    ApplyUpdateAndRestart,
    UpdateStatusChanged {
        status: crate::updater::UpdateStatus,
        manual: bool,
    },
    FaviconCached {
        host: String,
        data_uri: String,
    },
    // AI Agents
    AgentConnectionChanged(i32),
    AgentRpc(crate::agent::AgentRpcRequest),
    AgentCdpEvent {
        tab_id: u64,
        event: &'static str,
        payload: serde_json::Value,
    },
    AgentPillMenu {
        x: f32,
        y: f32,
    },
    ToggleShareTabWithAgent(u64),
    ToggleAgentPaused,
    RevokeAgentTab(u64),
    RevokeAllAgentTabs,
    SettingsSaveAgentConfig {
        enabled: bool,
        read_only: bool,
        allow_eval: bool,
        allow_file_urls: bool,
    },
    TabFullscreenChanged {
        tab_id: u64,
        is_fullscreen: bool,
    },
    ToggleBrowserFullscreen,
    VideoProgress {
        url: String,
        time_secs: i64,
        duration_secs: i64,
        ended: bool,
    },
    SessionCookiesDirty,
    TabHoverPreview {
        tab_id: u64,
        x: f32,
        width: f32,
    },
    TabHoverHide,
    TabPreviewCaptured {
        tab_id: u64,
        data_url: String,
    },
    // #12 Workspace Isolation
    ToggleWorkspaceIsolation(i64),
    // Anti-Popunder Defense
    PopupBlocked {
        tab_id: u64,
        url: String,
    },
    AllowLastBlockedPopup,
    // #11 Zero-DevTools Viewport & Network HUD
    OpenDevHudMenu {
        x: f32,
        y: f32,
    },
    OpenDevMoreMenu {
        x: f32,
        y: f32,
    },
    OpenDevPresetMenu {
        x: f32,
        y: f32,
    },
    OpenDevZoomMenu {
        x: f32,
        y: f32,
    },
    OpenDevDprMenu {
        x: f32,
        y: f32,
    },
    OpenDevNetworkMenu {
        x: f32,
        y: f32,
    },
    ToggleDeviceEmulation,
    SetTabViewport(Option<crate::devtools::ViewportPreset>),
    SetTabViewportDimensions {
        width: u32,
        height: u32,
    },
    SetTabViewportScale(crate::devtools::ViewportScaleMode),
    SetTabDpr(f64),
    SetTabNetwork(Option<crate::devtools::NetworkPreset>),
    ToggleTabViewportRotate,
    CycleTabViewportScale,
    ToggleTabViewportFrame,
    ToggleTabTouchEmulation,
    CycleTabColorScheme,
    CycleTabCpuThrottle,
    #[allow(dead_code)]
    CycleTabNetworkPreset,
    ToggleTabDisableCache,
    ResetTabDevOverrides,
    // Split View
    ToggleSplitView,
    SplitWithTab(u64),
    SwapSplitPanes,
    ResetSplitRatio,
    ExitSplitView,
    // Full-Text History Search & Backup
    IndexPageText {
        url: String,
        title: String,
        text: String,
    },
    HistorySearchText {
        tab_id: u64,
        query: String,
    },
    SettingsExportBackup {
        tab_id: u64,
    },
    SettingsImportBackup {
        tab_id: u64,
        json: String,
    },
    SettingsSetAutoFormat(bool),
    // #10 Teach-by-Example Macro Recorder
    StartRecording,
    StopRecordingAndPrompt,
    CancelRecording,
    RecorderStepReceived {
        tab_id: u64,
        step: crate::macros::RecordedStep,
    },
    ReplayRecordedFlow(i64),
    CopyRecordedFlowForClaude(i64),
    CopyRecordedFlowJson(i64),
    DeleteRecordedFlow(i64),
    // #6 One-Click Browser Macros
    RunMacro(String),
    SaveMacro(crate::macros::BrowserMacro),
    DeleteMacro(String),
    OpenMacrosToml,
    BrandMenuAction {
        action: String,
        workspace_id: Option<i64>,
    },
}

pub struct RecordingSession {
    pub tab_id: u64,
    pub start_url: String,
    pub steps: Vec<crate::macros::RecordedStep>,
}

pub struct Tab {
    pub id: u64,
    pub workspace_id: i64,
    pub group_id: i64,
    pub controller: Option<ICoreWebView2Controller>,
    pub webview: Option<ICoreWebView2>,
    pub is_creating: bool,
    pub title: String,
    pub url: String,
    pub favicon_uri: String,
    pub pinned: bool,
    pub zoom_factor: f64,
    pub is_loading: bool,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    pub is_playing_audio: bool,
    pub is_muted: bool,
    pub blocked_count: u32,
    pub awaiting_first_load: bool,
    pub sleep_state: TabSleepState,
    pub last_active_at: Instant,
    pub upgraded_from_http: Option<String>,
    pub mobile_ua: bool,
    pub auto_refresh_secs: Option<u64>,
    pub last_auto_refresh: Instant,
    pub agent_accessible: bool,
    pub agent_owned: bool,
    pub agent_viewport: (i32, i32),
    pub agent_cdp_attached: bool,
    pub agent_console_logs: VecDeque<crate::agent::AgentConsoleEntry>,
    pub agent_network_requests: VecDeque<crate::agent::AgentNetworkEntry>,
    pub agent_inflight_requests: usize,
    pub agent_last_network_activity: Instant,
    pub preview_data_url: Option<String>,
    pub preview_captured_at: Option<Instant>,
    pub profile_name: Option<String>,
    pub dev_state: crate::devtools::TabDevState,
    pub last_applied_cdp_scale: f64,
    pub last_blocked_popup: Option<String>,
    pub last_popup_toast_at: Option<Instant>,
}

#[derive(Serialize)]
struct PasswordEntryDto {
    id: i64,
    origin: String,
    username: String,
    password: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct HistoryStatePayload {
    #[serde(rename = "type")]
    msg_type: &'static str,
    entries: Vec<HistoryEntry>,
    motion_mode: &'static str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct BookmarksStatePayload {
    #[serde(rename = "type")]
    msg_type: &'static str,
    entries: Vec<BookmarkEntry>,
    motion_mode: &'static str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PasswordsStatePayload {
    #[serde(rename = "type")]
    msg_type: &'static str,
    unlocked: bool,
    entries: Vec<PasswordEntryDto>,
    motion_mode: &'static str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AgentTabDto {
    id: u64,
    title: String,
    url: String,
    workspace_name: String,
    owned: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SettingsStateSnapshot {
    #[serde(rename = "type")]
    msg_type: &'static str,
    config: Config,
    gestures: GestureConfig,
    keywords: Vec<SearchKeyword>,
    filter_files: Vec<(String, u64)>,
    paused_hosts: Vec<String>,
    zapper_rules: Vec<String>,
    site_prefs: Vec<SitePref>,
    adblock_from_cache: bool,
    detected_browsers: Vec<DetectedBrowser>,
    is_default_browser: bool,
    update_status: crate::updater::UpdateStatus,
    repo_url: &'static str,
    agent_connected_count: usize,
    agent_paused: bool,
    agent_mcp_command: String,
    agent_tabs: Vec<AgentTabDto>,
    macros: Vec<crate::macros::BrowserMacro>,
    recorded_flows: Vec<RecordedFlow>,
    workspaces: Vec<WorkspaceEntry>,
    is_recording: bool,
}

#[derive(Serialize)]
struct SettingsStatusPayload {
    #[serde(rename = "type")]
    msg_type: &'static str,
    target: &'static str,
    text: String,
}

#[derive(Debug, Clone)]
pub struct OverlayItemDto {
    pub kind: &'static str,
    pub title: String,
    pub sub: String,
}

#[derive(Serialize)]
pub struct SpeedDialSuggestion {
    pub title: String,
    pub url: String,
    pub badge: String,
    pub favicon_data: String,
}

#[allow(dead_code)]
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SpeedDialPayload {
    #[serde(rename = "type")]
    msg_type: &'static str,
    tiles: Vec<SpeedDialTile>,
    recent: Vec<SpeedDialSuggestion>,
    motion_mode: &'static str,
}

#[derive(Deserialize)]
struct RawGestureContext {
    kind: Option<String>,
    url: Option<String>,
    text: Option<String>,
}

#[derive(Deserialize)]
struct RawContentMessage {
    #[serde(rename = "type")]
    msg_type: String,
    stroke: Option<String>,
    shift: Option<bool>,
    context: Option<RawGestureContext>,
    input: Option<String>,
    title: Option<String>,
    url: Option<String>,
    username: Option<String>,
    password: Option<String>,
    id: Option<i64>,
    // Settings messages
    #[serde(rename = "httpsOnly")]
    https_only: Option<bool>,
    #[serde(rename = "dohPreset")]
    doh_preset: Option<String>,
    #[serde(rename = "dohCustomUrl")]
    doh_custom_url: Option<String>,
    #[serde(rename = "softMin")]
    soft_min: Option<u64>,
    #[serde(rename = "deepMin")]
    deep_min: Option<u64>,
    #[serde(rename = "requireHello")]
    require_hello: Option<bool>,
    #[serde(rename = "autoLockMin")]
    auto_lock_min: Option<u64>,
    #[serde(rename = "motionMode")]
    motion_mode: Option<String>,
    host: Option<String>,
    gestures: Option<GestureConfig>,
    keyword: Option<String>,
    name: Option<String>,
    #[serde(rename = "urlTemplate")]
    url_template: Option<String>,
    #[serde(rename = "browserId")]
    browser_id: Option<String>,
    csv: Option<String>,
    left: Option<f32>,
    top: Option<f32>,
    width: Option<f32>,
    bottom: Option<f32>,
    #[serde(rename = "isPassword")]
    is_password: Option<bool>,
    selector: Option<String>,
    rule: Option<String>,
    css: Option<String>,
    text: Option<String>,
    folder: Option<String>,
    #[serde(rename = "fromId")]
    from_id: Option<i64>,
    #[serde(rename = "toId")]
    to_id: Option<i64>,
    #[serde(rename = "stripTrackingParams")]
    strip_tracking_params: Option<bool>,
    #[serde(rename = "agentEnabled")]
    agent_enabled: Option<bool>,
    #[serde(rename = "agentReadOnly")]
    agent_read_only: Option<bool>,
    #[serde(rename = "agentAllowEval")]
    agent_allow_eval: Option<bool>,
    #[serde(rename = "agentAllowFileUrls")]
    agent_allow_file_urls: Option<bool>,
    #[serde(rename = "tabId")]
    tab_id: Option<u64>,
    time: Option<i64>,
    duration: Option<i64>,
    ended: Option<bool>,
    // Downloads page messages
    #[serde(rename = "dlId")]
    dl_id: Option<u64>,
    #[serde(rename = "torrentId")]
    torrent_id: Option<usize>,
    #[serde(rename = "historyId")]
    history_id: Option<i64>,
    path: Option<String>,
    #[serde(rename = "dataBase64")]
    data_base64: Option<String>,
    filename: Option<String>,
    #[serde(rename = "deleteFiles")]
    delete_files: Option<bool>,
    #[serde(rename = "newTab")]
    new_tab: Option<bool>,
    background: Option<bool>,
    passphrase: Option<bool>,
    origin: Option<String>,
    // Macros, Recorder & DevTools messages
    #[serde(rename = "macroData")]
    macro_data: Option<crate::macros::BrowserMacro>,
    #[serde(rename = "macroId")]
    macro_id: Option<String>,
    step: Option<crate::macros::RecordedStep>,
    enabled: Option<bool>,
    query: Option<String>,
    #[serde(rename = "backupJson")]
    backup_json: Option<String>,
}

pub struct AppState {
    pub hwnd: HWND,
    pub dpi: u32,
    pub is_private: bool,
    pub window_id: String,
    pub restore_existing_session: bool,
    pub preserve_session_on_close: bool,
    pub environment: Option<ICoreWebView2Environment>,
    pub chrome_ui: crate::chrome_ui::ChromeUiState,
    pub speed_dial_ui: crate::speed_dial_ui::SpeedDialUiState,
    pub speed_dial_tiles: Vec<SpeedDialTile>,
    pub speed_dial_suggestions: Vec<SpeedDialSuggestion>,
    pub speed_dial_closed: Vec<crate::speed_dial_ui::ContinueItem>,
    pub speed_dial_recent: Vec<crate::speed_dial_ui::ContinueItem>,
    pub overlay_hwnd: HWND,
    pub overlay_ui: crate::overlay_ui::OverlayUiState,
    pub cookies_restored: bool,
    pub overlay_mode: OverlayMode,
    pub active_menu_kind: ActiveMenuKind,
    pub overlay_opened_at: Instant,
    pub overlay_items: Vec<OverlayAction>,
    pub overlay_selected: usize,
    pub overlay_query: String,
    pub overlay_allow_autocomplete: bool,
    pub preview_tab_id: Option<u64>,
    pub preview_anchor_dip: Option<(f32, f32)>,
    pub pending_save_login: Option<PendingLogin>,
    pub pending_settings_css_host: Option<String>,
    pub pending_settings_section: Option<String>,
    pub omnibox_rect_dip: Option<(f32, f32, f32)>,
    pub tabs: Vec<Tab>,
    pub active_tab_id: u64,
    pub split_view: Option<SplitViewState>,
    pub tab_mru: Vec<u64>,
    pub workspaces: Vec<WorkspaceEntry>,
    pub active_workspace_id: i64,
    pub tab_groups: Vec<TabGroup>,
    pub fx_rates: std::collections::HashMap<String, f64>,
    pub downloads: Vec<DownloadItem>,
    pub download_ops: std::collections::HashMap<u64, ICoreWebView2DownloadOperation>,
    pub torrents: Vec<crate::torrent::TorrentSnapshot>,
    pub recorded_torrent_history: std::collections::HashMap<usize, i64>,
    pub initial_url: String,
    pub open_initial_url_after_restore: bool,
    pub save_session_enabled: bool,
    pub filters_dir: PathBuf,
    pub config: Config,
    pub config_path: PathBuf,
    pub storage: Rc<Storage>,
    pub update_status: crate::updater::UpdateStatus,
    pub last_update_check: Instant,
    pub last_filter_check: Instant,
    pub vault: VaultService,
    pub search_keywords: Vec<SearchKeyword>,
    pub gestures: GestureConfig,
    pub macros: crate::macros::MacroConfig,
    pub macros_path: PathBuf,
    pub recording: Option<RecordingSession>,
    pub pending_recorded_flow: Option<(String, Vec<crate::macros::RecordedStep>)>,
    pub adblock: Arc<AdblockService>,
    pub pending_events: VecDeque<AppEvent>,
    pub agent_connected_count: usize,
    pub agent_paused: bool,
    pub agent_status_text: String,
    pub agent_status_until: Option<Instant>,
    pub pending_agent_tab_waits: Vec<PendingAgentTabWait>,
    pub pending_agent_nav_waits: Vec<PendingAgentNavWait>,
    pub html_fullscreen_tab_id: Option<u64>,
    pub browser_fullscreen: bool,
    pub pre_fullscreen_state: Option<crate::window::SavedFullscreenState>,
    pub last_blocked_chrome_push: Instant,
    pub blocked_chrome_dirty: bool,
    pub last_cookie_snapshot: Instant,
    pub session_dirty: bool,
}

pub enum BgEvent {
    VaultAuthCompleted {
        ok: bool,
        pending_action: PendingVaultAction,
    },
    AdblockListsDownloaded {
        ok: bool,
        message: String,
        manual: bool,
    },
    FaviconCached {
        host: String,
        data_uri: String,
    },
    UpdateStatusChanged {
        status: crate::updater::UpdateStatus,
        manual: bool,
    },
    FxRatesUpdated {
        rates_json: String,
        fetched_at: i64,
    },
    TorrentsSnapshot(Vec<crate::torrent::TorrentSnapshot>),
    AgentConnectionChanged(i32),
    AgentRpc(crate::agent::AgentRpcRequest),
}

static BG_EVENTS: Mutex<VecDeque<BgEvent>> = Mutex::new(VecDeque::new());
static PRIMARY_HWND_EVENT: AtomicIsize = AtomicIsize::new(0);
static GLOBAL_NEXT_TAB_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
static GLOBAL_NEXT_DOWNLOAD_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

pub fn next_tab_id_global() -> u64 {
    GLOBAL_NEXT_TAB_ID.fetch_add(1, Ordering::Relaxed)
}

thread_local! {
    static WINDOWS: RefCell<Vec<(isize, Rc<RefCell<AppState>>)>> = const { RefCell::new(Vec::new()) };
    static OVERLAY_TO_MAIN: RefCell<HashMap<isize, isize>> = RefCell::new(HashMap::new());
    static CURRENT_HWND: Cell<isize> = const { Cell::new(0) };
    static LAST_ACTIVE_HWND: Cell<isize> = const { Cell::new(0) };
    static UI_EVENTS: RefCell<VecDeque<(isize, AppEvent)>> = const { RefCell::new(VecDeque::new()) };
    static SHARED_ENV: RefCell<Option<ICoreWebView2Environment>> = const { RefCell::new(None) };
    static SPARE_POOL: RefCell<(Option<crate::webview::SpareWebView>, bool)> = const { RefCell::new((None, false)) };
}

pub struct WindowScopeGuard(isize);

impl Drop for WindowScopeGuard {
    fn drop(&mut self) {
        CURRENT_HWND.with(|c| c.set(self.0));
    }
}

pub fn enter_window_scope(hwnd: HWND) -> WindowScopeGuard {
    let prev = CURRENT_HWND.with(|c| c.replace(hwnd.0 as isize));
    WindowScopeGuard(prev)
}

pub fn note_active_window(hwnd: HWND) {
    let raw = hwnd.0 as isize;
    if raw != 0 {
        LAST_ACTIVE_HWND.with(|c| c.set(raw));
    }
}

pub fn get_shared_env() -> Option<ICoreWebView2Environment> {
    SHARED_ENV.with(|s| s.borrow().clone())
}

pub fn set_shared_env(env: ICoreWebView2Environment) {
    SHARED_ENV.with(|s| {
        *s.borrow_mut() = Some(env);
    });
}

fn resolve_default_hwnd() -> isize {
    let cur = CURRENT_HWND.with(|c| c.get());
    if cur != 0 && WINDOWS.with(|w| w.borrow().iter().any(|(h, _)| *h == cur)) {
        return cur;
    }
    let last = LAST_ACTIVE_HWND.with(|c| c.get());
    if last != 0 && WINDOWS.with(|w| w.borrow().iter().any(|(h, _)| *h == last)) {
        return last;
    }
    WINDOWS.with(|w| w.borrow().first().map(|(h, _)| *h).unwrap_or(0))
}

fn refresh_primary_hwnd_event() {
    let primary = WINDOWS.with(|w| {
        let list = w.borrow();
        list.iter()
            .find(|(_, rc)| rc.try_borrow().map(|s| !s.is_private).unwrap_or(false))
            .or_else(|| list.first())
            .map(|(h, _)| *h)
            .unwrap_or(0)
    });
    PRIMARY_HWND_EVENT.store(primary, Ordering::Relaxed);
}

pub fn register_window_state(hwnd: HWND, overlay_hwnd: HWND, state: Rc<RefCell<AppState>>) {
    let h = hwnd.0 as isize;
    let ov = overlay_hwnd.0 as isize;
    WINDOWS.with(|w| {
        let mut list = w.borrow_mut();
        list.retain(|(existing, _)| *existing != h);
        list.push((h, state));
    });
    OVERLAY_TO_MAIN.with(|m| {
        m.borrow_mut().insert(ov, h);
    });
    LAST_ACTIVE_HWND.with(|c| c.set(h));
    refresh_primary_hwnd_event();
}

pub fn unregister_window_state(hwnd: HWND, overlay_hwnd: HWND) -> usize {
    let h = hwnd.0 as isize;
    let ov = overlay_hwnd.0 as isize;
    OVERLAY_TO_MAIN.with(|m| {
        m.borrow_mut().remove(&ov);
    });
    UI_EVENTS.with(|q| {
        q.borrow_mut().retain(|(target, _)| *target != h);
    });
    let remaining = WINDOWS.with(|w| {
        let mut list = w.borrow_mut();
        list.retain(|(existing, _)| *existing != h);
        list.len()
    });
    if LAST_ACTIVE_HWND.with(|c| c.get()) == h {
        let next = WINDOWS.with(|w| w.borrow().first().map(|(x, _)| *x).unwrap_or(0));
        LAST_ACTIVE_HWND.with(|c| c.set(next));
    }
    refresh_primary_hwnd_event();
    remaining
}

pub fn main_hwnd_for_overlay(ov_hwnd: HWND) -> Option<HWND> {
    OVERLAY_TO_MAIN.with(|m| {
        m.borrow()
            .get(&(ov_hwnd.0 as isize))
            .copied()
            .map(|h| HWND(h as *mut _))
    })
}

pub fn with_window_state<R>(hwnd: HWND, f: impl FnOnce(&Rc<RefCell<AppState>>) -> R) -> Option<R> {
    let h = hwnd.0 as isize;
    WINDOWS.with(|w| {
        w.borrow()
            .iter()
            .find(|(existing, _)| *existing == h)
            .map(|(_, rc)| rc.clone())
    })
    .map(|rc| f(&rc))
}

pub fn all_window_states() -> Vec<Rc<RefCell<AppState>>> {
    WINDOWS.with(|w| w.borrow().iter().map(|(_, rc)| rc.clone()).collect())
}

pub fn all_window_hwnds() -> Vec<HWND> {
    WINDOWS.with(|w| w.borrow().iter().map(|(h, _)| HWND(*h as *mut _)).collect())
}

pub fn enqueue_bg_event(event: BgEvent) {
    if let Ok(mut q) = BG_EVENTS.lock() {
        q.push_back(event);
    }
    let raw = PRIMARY_HWND_EVENT.load(Ordering::Relaxed);
    if raw != 0 {
        unsafe {
            let _ = PostMessageW(
                Some(HWND(raw as *mut _)),
                WM_APP_DISPATCH,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

pub fn with_app_state<R>(f: impl FnOnce(&Rc<RefCell<AppState>>) -> R) -> Option<R> {
    let target = resolve_default_hwnd();
    if target == 0 {
        return None;
    }
    with_window_state(HWND(target as *mut _), f)
}

pub fn enqueue_event_for(hwnd: HWND, event: AppEvent) {
    let target = if hwnd.0 as isize != 0 {
        hwnd.0 as isize
    } else {
        resolve_default_hwnd()
    };
    UI_EVENTS.with(|q| {
        q.borrow_mut().push_back((target, event));
    });
    let wake = if target != 0 {
        target
    } else {
        PRIMARY_HWND_EVENT.load(Ordering::Relaxed)
    };
    if wake != 0 {
        unsafe {
            let _ = PostMessageW(
                Some(HWND(wake as *mut _)),
                WM_APP_DISPATCH,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

pub fn enqueue_event(event: AppEvent) {
    let target = resolve_default_hwnd();
    enqueue_event_for(HWND(target as *mut _), event);
}

pub fn next_download_id_sync() -> u64 {
    GLOBAL_NEXT_DOWNLOAD_ID.fetch_add(1, Ordering::Relaxed)
}

pub fn maybe_prewarm_spare(host_hwnd: HWND) {
    let Some(env) = get_shared_env() else {
        return;
    };
    let should_spawn = SPARE_POOL.with(|p| {
        let mut guard = p.borrow_mut();
        if guard.0.is_none() && !guard.1 {
            guard.1 = true;
            true
        } else {
            false
        }
    });
    if !should_spawn {
        return;
    }
    let adblock = with_window_state(host_hwnd, |rc| rc.borrow().adblock.clone())
        .or_else(|| all_window_states().first().map(|rc| rc.borrow().adblock.clone()));
    if let Some(ab) = adblock {
        crate::webview::prewarm_spare_webview(&env, host_hwnd, ab);
    } else {
        SPARE_POOL.with(|p| p.borrow_mut().1 = false);
    }
}

pub fn close_spare_webview() {
    let spare = SPARE_POOL.with(|p| {
        let mut g = p.borrow_mut();
        g.1 = false;
        g.0.take()
    });
    if let Some(s) = spare {
        unsafe {
            let _ = s.controller.Close();
        }
    }
}

pub fn check_https_upgrade(uri: &str) -> Option<String> {
    with_app_state(|state_rc| {
        state_rc
            .try_borrow()
            .ok()
            .and_then(|st| st.config.should_upgrade_to_https(uri))
    })
    .flatten()
}

pub fn check_site_disable_js(uri: &str) -> bool {
    let host = extract_host(uri);
    if host.is_empty() {
        return false;
    }
    with_app_state(|state_rc| {
        state_rc
            .try_borrow()
            .ok()
            .and_then(|st| st.storage.get_site_prefs(&host).map(|p| p.disable_js))
            .unwrap_or(false)
    })
    .unwrap_or(false)
}

pub fn check_site_auto_dark(uri: &str) -> bool {
    let host = extract_host(uri);
    if host.is_empty() {
        return false;
    }
    with_app_state(|state_rc| {
        state_rc
            .try_borrow()
            .ok()
            .and_then(|st| st.storage.get_site_prefs(&host).map(|p| p.auto_dark))
            .unwrap_or(false)
    })
    .unwrap_or(false)
}

fn list_auto_dark_hosts(st: &AppState) -> Vec<String> {
    st.storage
        .list_site_prefs()
        .into_iter()
        .filter(|p| p.auto_dark)
        .map(|p| p.host.trim().to_ascii_lowercase())
        .filter(|h| !h.is_empty())
        .collect()
}

fn sync_auto_dark_preload_all_tabs(state_rc: &Rc<RefCell<AppState>>) {
    let (hosts, tabs) = {
        let st = state_rc.borrow();
        let hosts = list_auto_dark_hosts(&st);
        let tabs: Vec<(u64, String, ICoreWebView2)> = st
            .tabs
            .iter()
            .filter_map(|t| t.webview.clone().map(|wv| (t.id, t.url.clone(), wv)))
            .collect();
        (hosts, tabs)
    };
    for (tab_id, url, wv) in tabs {
        crate::webview::update_auto_dark_preload(tab_id, &wv, &hosts);
        let h = extract_host(&url).to_ascii_lowercase();
        let is_dark = !h.is_empty() && hosts.iter().any(|x| x == &h);
        crate::webview::set_default_bg_override(&wv, is_dark);
    }
}

pub fn check_strip_tracking(uri: &str) -> Option<String> {
    with_app_state(|state_rc| {
        state_rc.try_borrow().ok().and_then(|st| {
            if st.config.strip_tracking_params {
                strip_tracking_params(uri)
            } else {
                None
            }
        })
    })
    .flatten()
}

pub fn is_active_tab_pdf() -> bool {
    with_app_state(|state_rc| {
        let Ok(st) = state_rc.try_borrow() else {
            return false;
        };
        let Some(tab) = st.tabs.iter().find(|t| t.id == st.active_tab_id) else {
            return false;
        };
        let base = tab.url.split(['?', '#']).next().unwrap_or("");
        base.to_ascii_lowercase().ends_with(".pdf")
    })
    .unwrap_or(false)
}

fn update_pdf_mouse_hook(state_rc: &Rc<RefCell<AppState>>) {
    let want = state_rc
        .try_borrow()
        .ok()
        .map(|st| {
            let is_fg = unsafe { GetForegroundWindow() } == st.hwnd;
            if !is_fg {
                return false;
            }
            st.tabs
                .iter()
                .find(|t| t.id == st.active_tab_id)
                .map(|t| {
                    let base = t.url.split(['?', '#']).next().unwrap_or("");
                    base.to_ascii_lowercase().ends_with(".pdf")
                })
                .unwrap_or(false)
        })
        .unwrap_or(false);
    crate::window::sync_pdf_mouse_hook(want);
}

pub fn start_webview_init(state_rc: &Rc<RefCell<AppState>>) {
    let (hwnd, user_data_dir, doh) = {
        let st = state_rc.borrow();
        let dir = crate::gestures::default_config_dir().join("profile");
        (st.hwnd, dir, st.config.doh_template_url())
    };
    create_webview_environment(hwnd, &user_data_dir, doh.as_deref());
}

pub fn drain_events(state_rc: &Rc<RefCell<AppState>>) {
    loop {
        let next_bg = BG_EVENTS.lock().ok().and_then(|mut q| q.pop_front());
        if let Some(bg) = next_bg {
            let is_broadcast = matches!(
                bg,
                BgEvent::AdblockListsDownloaded { .. }
                    | BgEvent::FaviconCached { .. }
                    | BgEvent::UpdateStatusChanged { .. }
                    | BgEvent::FxRatesUpdated { .. }
                    | BgEvent::TorrentsSnapshot(_)
            );
            let ev = match bg {
                BgEvent::VaultAuthCompleted { ok, pending_action } => {
                    AppEvent::VaultAuthCompleted { ok, pending_action }
                }
                BgEvent::AdblockListsDownloaded {
                    ok,
                    message,
                    manual,
                } => AppEvent::AdblockListsDownloaded {
                    ok,
                    message,
                    manual,
                },
                BgEvent::FaviconCached { host, data_uri } => {
                    AppEvent::FaviconCached { host, data_uri }
                }
                BgEvent::UpdateStatusChanged { status, manual } => {
                    AppEvent::UpdateStatusChanged { status, manual }
                }
                BgEvent::FxRatesUpdated {
                    rates_json,
                    fetched_at,
                } => AppEvent::FxRatesUpdated {
                    rates_json,
                    fetched_at,
                },
                BgEvent::TorrentsSnapshot(list) => AppEvent::TorrentsSnapshot(list),
                BgEvent::AgentConnectionChanged(delta) => AppEvent::AgentConnectionChanged(delta),
                BgEvent::AgentRpc(rpc) => AppEvent::AgentRpc(rpc),
            };
            if is_broadcast {
                let wins = all_window_states();
                if wins.is_empty() {
                    handle_event(state_rc, ev);
                } else {
                    for win_rc in wins {
                        let h = win_rc.borrow().hwnd;
                        let _scope = enter_window_scope(h);
                        handle_event(&win_rc, ev.clone());
                    }
                }
            } else {
                let target_rc = with_window_state(
                    HWND(PRIMARY_HWND_EVENT.load(Ordering::Relaxed) as *mut _),
                    |rc| rc.clone(),
                )
                .unwrap_or_else(|| state_rc.clone());
                let h = target_rc.borrow().hwnd;
                let _scope = enter_window_scope(h);
                handle_event(&target_rc, ev);
            }
            continue;
        }
        let next_ui = UI_EVENTS.with(|q| q.borrow_mut().pop_front());
        if let Some((target_hwnd, event)) = next_ui {
            let target_rc = with_window_state(HWND(target_hwnd as *mut _), |rc| rc.clone())
                .unwrap_or_else(|| state_rc.clone());
            let h = target_rc.borrow().hwnd;
            let _scope = enter_window_scope(h);
            handle_event(&target_rc, event);
            continue;
        }
        let next = state_rc.borrow_mut().pending_events.pop_front();
        let Some(event) = next else {
            break;
        };
        handle_event(state_rc, event);
    }
}

pub fn focus_active_webview(state_rc: &Rc<RefCell<AppState>>) {
    let target = state_rc.try_borrow().ok().and_then(|st| {
        st.tabs
            .iter()
            .find(|t| t.id == st.active_tab_id && !t.awaiting_first_load)
            .and_then(|t| t.controller.clone())
    });
    if let Some(ctrl) = target {
        unsafe {
            let _ = ctrl.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
        }
    }
}

fn hide_overlay_inner(state_rc: &Rc<RefCell<AppState>>, restore_focus: bool) {
    let (prev_mode, main_hwnd, ov_hwnd) = {
        let Ok(mut st) = state_rc.try_borrow_mut() else {
            return;
        };
        let prev = st.overlay_mode;
        if prev == OverlayMode::Hidden {
            (prev, st.hwnd, HWND(std::ptr::null_mut()))
        } else {
            st.overlay_mode = OverlayMode::Hidden;
            st.active_menu_kind = ActiveMenuKind::None;
            st.overlay_items.clear();
            st.overlay_selected = 0;
            st.overlay_ui.view = crate::overlay_ui::OverlayViewData::None;
            st.overlay_ui.hover = None;
            st.overlay_ui.hit_boxes.clear();
            (prev, st.hwnd, st.overlay_hwnd)
        }
    };
    if prev_mode != OverlayMode::Hidden {
        hide_overlay(ov_hwnd);
        if restore_focus
            && matches!(
                prev_mode,
                OverlayMode::Palette
                    | OverlayMode::Find
                    | OverlayMode::Menu
                    | OverlayMode::BrandMenu
                    | OverlayMode::Prompt
                    | OverlayMode::QrCode
            )
        {
            unsafe {
                let _ = SetForegroundWindow(main_hwnd);
            }
            focus_active_webview(state_rc);
        }
    }
}

pub fn hide_overlay_if_open(state_rc: &Rc<RefCell<AppState>>) {
    hide_overlay_inner(state_rc, true);
}

pub fn hide_overlay_without_focus(state_rc: &Rc<RefCell<AppState>>) {
    hide_overlay_inner(state_rc, false);
}

pub fn effective_chrome_height_dip(st: &AppState) -> f32 {
    if st.browser_fullscreen || st.html_fullscreen_tab_id == Some(st.active_tab_id) {
        return 0.0;
    }
    let has_viewport = st
        .tabs
        .iter()
        .find(|t| t.id == st.active_tab_id)
        .is_some_and(|t| t.dev_state.viewport.is_some());
    if has_viewport {
        CHROME_STUDIO_HEIGHT_DIP
    } else {
        CHROME_HEIGHT_DIP
    }
}

pub fn active_split_layout(
    st: &AppState,
    client_w: i32,
    client_h: i32,
) -> Option<SplitStageLayout> {
    if st.browser_fullscreen || st.html_fullscreen_tab_id == Some(st.active_tab_id) {
        return None;
    }
    let sv = st.split_view?;
    if sv.left_tab_id == sv.right_tab_id {
        return None;
    }
    if st.active_tab_id != sv.left_tab_id && st.active_tab_id != sv.right_tab_id {
        return None;
    }
    let left_ok = st
        .tabs
        .iter()
        .find(|t| t.id == sv.left_tab_id)
        .is_some_and(|t| t.workspace_id == st.active_workspace_id && t.dev_state.viewport.is_none());
    let right_ok = st
        .tabs
        .iter()
        .find(|t| t.id == sv.right_tab_id)
        .is_some_and(|t| t.workspace_id == st.active_workspace_id && t.dev_state.viewport.is_none());
    if !left_ok || !right_ok {
        return None;
    }

    let scale = (st.dpi.max(96) as f32) / 96.0;
    let chrome_h = ((effective_chrome_height_dip(st) * scale).round() as i32).min(client_h);
    let divider_w = (6.0 * scale).round().max(5.0) as i32;
    let top_accent = (2.0 * scale).round().max(2.0) as i32;
    let min_x = (client_w as f32 * 0.20).round() as i32;
    let max_x = ((client_w as f32 * 0.80).round() as i32 - divider_w).max(min_x);
    let div_x = (client_w as f32 * sv.ratio.clamp(0.20, 0.80))
        .round()
        .clamp(min_x as f32, max_x as f32) as i32;

    Some(SplitStageLayout {
        left_rect: (0, chrome_h + top_accent, div_x, client_h),
        right_rect: (div_x + divider_w, chrome_h + top_accent, client_w, client_h),
        divider_rect: (div_x, chrome_h, div_x + divider_w, client_h),
        active_is_left: st.active_tab_id == sv.left_tab_id,
        stage_top: chrome_h,
        client_w,
    })
}

pub fn update_split_ratio_live(state_rc: &Rc<RefCell<AppState>>, ratio: f32) {
    let clamped = ratio.clamp(0.20, 0.80);
    {
        let Ok(mut st) = state_rc.try_borrow_mut() else {
            return;
        };
        if let Some(ref mut sv) = st.split_view {
            sv.ratio = clamped;
        } else {
            return;
        }
    }
    layout_webviews(state_rc);
}

pub fn active_device_stage_layout(
    st: &AppState,
    client_w: i32,
    client_h: i32,
) -> Option<crate::devtools::DeviceStageLayout> {
    if st.browser_fullscreen || st.html_fullscreen_tab_id == Some(st.active_tab_id) {
        return None;
    }
    let tab = st.tabs.iter().find(|t| t.id == st.active_tab_id)?;
    let scale = (st.dpi.max(96) as f32) / 96.0;
    let chrome_h = (effective_chrome_height_dip(st) * scale).round() as i32;
    crate::devtools::compute_device_stage_layout(
        (0, chrome_h.min(client_h), client_w, client_h),
        scale,
        &tab.dev_state,
    )
}

pub fn layout_webviews(state_rc: &Rc<RefCell<AppState>>) {
    let (hwnd_to_repaint, cdp_sync) = {
        let Ok(mut st) = state_rc.try_borrow_mut() else {
            return;
        };
        let mut rc = RECT::default();
        unsafe {
            if GetClientRect(st.hwnd, &mut rc).is_err() {
                return;
            }
        }
        let width = (rc.right - rc.left).max(1);
        let height = (rc.bottom - rc.top).max(1);
        let scale = (st.dpi.max(96) as f32) / 96.0;
        let is_fs = st.browser_fullscreen || st.html_fullscreen_tab_id == Some(st.active_tab_id);
        let chrome_px = (effective_chrome_height_dip(&st) * scale).round() as i32;
        let chrome_h = if is_fs { 0 } else { chrome_px.min(height) };

        let stage_layout = active_device_stage_layout(&st, width, height);
        let split_layout = if stage_layout.is_none() {
            active_split_layout(&st, width, height)
        } else {
            None
        };
        let split_pair = if split_layout.is_some() {
            st.split_view
        } else {
            None
        };
        let content_rect = if let Some(layout) = stage_layout {
            RECT {
                left: layout.viewport_px.0,
                top: layout.viewport_px.1,
                right: layout.viewport_px.2,
                bottom: layout.viewport_px.3,
            }
        } else {
            RECT {
                left: 0,
                top: chrome_h,
                right: width,
                bottom: height,
            }
        };

        let active_id = st.active_tab_id;
        let mut cdp_sync = None;
        let active_is_newtab = st
            .tabs
            .iter()
            .find(|t| t.id == active_id)
            .is_some_and(|t| t.url == NEWTAB_URL);
        for tab in &mut st.tabs {
            if let Some(ref ctrl) = tab.controller {
                if let (Some(_split), Some(sv)) = (split_layout, split_pair) {
                    if tab.id == sv.left_tab_id {
                        let show = tab.url != NEWTAB_URL && !tab.awaiting_first_load;
                        set_controller_bounds(
                            ctrl,
                            RECT {
                                left: _split.left_rect.0,
                                top: _split.left_rect.1,
                                right: _split.left_rect.2,
                                bottom: _split.left_rect.3,
                            },
                        );
                        set_controller_visible(ctrl, show);
                        continue;
                    } else if tab.id == sv.right_tab_id {
                        let show = tab.url != NEWTAB_URL && !tab.awaiting_first_load;
                        set_controller_bounds(
                            ctrl,
                            RECT {
                                left: _split.right_rect.0,
                                top: _split.right_rect.1,
                                right: _split.right_rect.2,
                                bottom: _split.right_rect.3,
                            },
                        );
                        set_controller_visible(ctrl, show);
                        continue;
                    }
                }
                if tab.id == active_id && !active_is_newtab {
                    set_controller_bounds(ctrl, content_rect);
                    set_controller_visible(ctrl, !tab.awaiting_first_load);
                    if let Some(layout) = stage_layout {
                        if let Some(wv) = tab.webview.clone() {
                            if (tab.last_applied_cdp_scale - layout.render_scale).abs() > 0.005 {
                                tab.last_applied_cdp_scale = layout.render_scale;
                                cdp_sync = Some((wv, tab.dev_state.clone(), layout.render_scale));
                            }
                        }
                    }
                } else if tab.agent_accessible {
                    let (vw, vh) = tab.agent_viewport;
                    set_controller_bounds(
                        ctrl,
                        RECT {
                            left: 0,
                            top: 0,
                            right: vw.max(320),
                            bottom: vh.max(240),
                        },
                    );
                    set_controller_visible(ctrl, false);
                } else {
                    set_controller_visible(ctrl, false);
                }
            }
        }
        (Some(st.hwnd), cdp_sync)
    };

    if let Some((wv, dev, render_scale)) = cdp_sync {
        apply_tab_dev_overrides(&wv, &dev, render_scale);
    }
    if let Some(hwnd) = hwnd_to_repaint {
        unsafe {
            let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(hwnd), None, false);
        }
    }
}

pub fn push_chrome_state(state_rc: &Rc<RefCell<AppState>>) {
    let hwnd = {
        let Ok(mut st) = state_rc.try_borrow_mut() else {
            return;
        };
        st.chrome_ui.expire_toast();
        st.hwnd
    };
    unsafe {
        let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(hwnd), None, false);
    }
}

fn push_history_state(state_rc: &Rc<RefCell<AppState>>) {
    let (targets, payload) = {
        let st = state_rc.borrow();
        let targets: Vec<ICoreWebView2> = st
            .tabs
            .iter()
            .filter(|t| t.url == HISTORY_URL)
            .filter_map(|t| t.webview.clone())
            .collect();
        if targets.is_empty() {
            return;
        }
        let entries = st.storage.search_history("", 500);
        let json = serde_json::to_string(&HistoryStatePayload {
            msg_type: "history_state",
            entries,
            motion_mode: st.config.motion_mode.as_str(),
        })
        .unwrap_or_default();
        (targets, json)
    };
    for wv in targets {
        post_json_to_webview(&wv, &payload);
    }
}

fn push_bookmarks_state(state_rc: &Rc<RefCell<AppState>>) {
    let (targets, payload) = {
        let st = state_rc.borrow();
        let targets: Vec<ICoreWebView2> = st
            .tabs
            .iter()
            .filter(|t| t.url == BOOKMARKS_URL)
            .filter_map(|t| t.webview.clone())
            .collect();
        if targets.is_empty() {
            return;
        }
        let entries = st.storage.search_bookmarks("", 500);
        let json = serde_json::to_string(&BookmarksStatePayload {
            msg_type: "bookmarks_state",
            entries,
            motion_mode: st.config.motion_mode.as_str(),
        })
        .unwrap_or_default();
        (targets, json)
    };
    for wv in targets {
        post_json_to_webview(&wv, &payload);
    }
}

fn push_passwords_state(state_rc: &Rc<RefCell<AppState>>) {
    let (targets, payload) = {
        let st = state_rc.borrow();
        let targets: Vec<ICoreWebView2> = st
            .tabs
            .iter()
            .filter(|t| t.url == PASSWORDS_URL)
            .filter_map(|t| t.webview.clone())
            .collect();
        if targets.is_empty() {
            return;
        }
        let unlocked = st.vault.is_unlocked();
        let entries = if unlocked {
            st.storage
                .list_vault_credentials()
                .into_iter()
                .map(|r| {
                    let password = st
                        .vault
                        .decrypt_password(
                            &r.origin,
                            &r.username,
                            &r.password_nonce,
                            &r.password_ct,
                        )
                        .unwrap_or_default();
                    PasswordEntryDto {
                        id: r.id,
                        origin: r.origin,
                        username: r.username,
                        password,
                    }
                })
                .collect()
        } else {
            Vec::new()
        };
        let json = serde_json::to_string(&PasswordsStatePayload {
            msg_type: "passwords_state",
            unlocked,
            entries,
            motion_mode: st.config.motion_mode.as_str(),
        })
        .unwrap_or_default();
        (targets, json)
    };
    for wv in targets {
        post_json_to_webview(&wv, &payload);
    }
}

fn open_or_focus_internal_tab(state_rc: &Rc<RefCell<AppState>>, url: &str) {
    let existing = state_rc
        .borrow()
        .tabs
        .iter()
        .find(|t| t.url == url)
        .map(|t| (t.id, t.workspace_id));
    if let Some((id, ws_id)) = existing {
        state_rc.borrow_mut().active_workspace_id = ws_id;
        handle_event(state_rc, AppEvent::SwitchTab(id));
    } else {
        handle_event(
            state_rc,
            AppEvent::NewTab {
                url: url.to_string(),
                activate: true,
            },
        );
    }
}

fn build_brand_menu_view(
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

fn push_brand_menu_refresh(state_rc: &Rc<RefCell<AppState>>, show_workspaces: bool) {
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

fn show_brand_menu(state_rc: &Rc<RefCell<AppState>>, x_dip: f32, y_dip: f32) {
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
        let h_px = (364.0 * scale).round() as i32;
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

fn unix_timestamp_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DownloadsStatePayload {
    #[serde(rename = "type")]
    msg_type: &'static str,
    items: Vec<DownloadItem>,
    motion_mode: &'static str,
    default_dir: String,
}

fn push_downloads_state(state_rc: &Rc<RefCell<AppState>>) {
    let (targets, payload) = {
        let st = state_rc.borrow();
        let targets: Vec<ICoreWebView2> = st
            .tabs
            .iter()
            .filter(|t| t.url == DOWNLOADS_URL)
            .filter_map(|t| t.webview.clone())
            .collect();
        if targets.is_empty() {
            return;
        }
        let mut items: Vec<DownloadItem> = Vec::new();
        let mut seen_history_ids = std::collections::HashSet::new();

        for d in &st.downloads {
            if let Some(hid) = d.history_id {
                seen_history_ids.insert(hid);
            }
            items.push(d.clone());
        }

        let now_ts = unix_timestamp_now();
        for t in &st.torrents {
            let hid = st.recorded_torrent_history.get(&t.torrent_id).copied();
            if let Some(h) = hid {
                seen_history_ids.insert(h);
            }
            items.push(DownloadItem {
                id: 1_000_000_000 + t.torrent_id as u64,
                history_id: hid,
                filename: t.name.clone(),
                path: t.output_dir.clone(),
                source_url: String::new(),
                received_bytes: t.received_bytes,
                total_bytes: t.total_bytes,
                speed_bps: t.speed_bps,
                status: t.status.clone(),
                is_torrent: true,
                torrent_id: Some(t.torrent_id),
                peers: t.peers,
                can_pause: t.can_pause,
                can_resume: t.can_resume,
                is_live: true,
                started_at: now_ts,
                last_speed_bytes: 0,
                last_speed_at: None,
            });
        }

        if !st.is_private {
            for rec in st.storage.list_download_history(200) {
                if seen_history_ids.contains(&rec.id) {
                    continue;
                }
                items.push(DownloadItem {
                    id: 0,
                    history_id: Some(rec.id),
                    filename: rec.filename,
                    path: rec.path,
                    source_url: rec.source_url,
                    received_bytes: rec.received_bytes,
                    total_bytes: rec.total_bytes,
                    speed_bps: 0,
                    status: rec.status,
                    is_torrent: rec.is_torrent,
                    torrent_id: None,
                    peers: 0,
                    can_pause: false,
                    can_resume: false,
                    is_live: false,
                    started_at: rec.started_at,
                    last_speed_bytes: 0,
                    last_speed_at: None,
                });
            }
        }

        let default_dir = crate::torrent::default_downloads_dir()
            .to_string_lossy()
            .to_string();
        let json = serde_json::to_string(&DownloadsStatePayload {
            msg_type: "downloads_state",
            items,
            motion_mode: st.config.motion_mode.as_str(),
            default_dir,
        })
        .unwrap_or_default();
        (targets, json)
    };
    for wv in targets {
        post_json_to_webview(&wv, &payload);
    }
}

fn broadcast_settings_state(state_rc: &Rc<RefCell<AppState>>) {
    let (targets, payload) = {
        let st = state_rc.borrow();
        let targets: Vec<ICoreWebView2> = st
            .tabs
            .iter()
            .filter(|t| t.url == SETTINGS_URL)
            .filter_map(|t| t.webview.clone())
            .collect();
        let agent_tabs: Vec<AgentTabDto> = st
            .tabs
            .iter()
            .filter(|t| t.agent_accessible)
            .map(|t| {
                let ws_name = st
                    .workspaces
                    .iter()
                    .find(|w| w.id == t.workspace_id)
                    .map(|w| w.name.clone())
                    .unwrap_or_else(|| "Main".to_string());
                AgentTabDto {
                    id: t.id,
                    title: t.title.clone(),
                    url: t.url.clone(),
                    workspace_name: ws_name,
                    owned: t.agent_owned,
                }
            })
            .collect();
        let snap = SettingsStateSnapshot {
            msg_type: "settings_state",
            config: st.config.clone(),
            gestures: st.gestures.clone(),
            keywords: st.search_keywords.clone(),
            filter_files: st.adblock.list_filter_files(),
            paused_hosts: st.adblock.paused_hosts(),
            zapper_rules: st.adblock.list_zapper_rules(),
            site_prefs: st.storage.list_site_prefs(),
            adblock_from_cache: st.adblock.loaded_from_cache(),
            detected_browsers: detect_browsers(),
            is_default_browser: crate::default_browser::is_default_browser(),
            update_status: st.update_status.clone(),
            repo_url: crate::updater::REPO_URL,
            agent_connected_count: st.agent_connected_count,
            agent_paused: st.agent_paused,
            agent_mcp_command: crate::agent::claude_code_mcp_command(),
            agent_tabs,
            macros: st.macros.macros.clone(),
            recorded_flows: st.storage.list_recorded_flows(),
            workspaces: st.workspaces.clone(),
            is_recording: st.recording.is_some(),
        };
        (targets, serde_json::to_string(&snap).unwrap_or_default())
    };
    for wv in targets {
        post_json_to_webview(&wv, &payload);
    }
}

fn broadcast_settings_status(state_rc: &Rc<RefCell<AppState>>, target: &'static str, text: &str) {
    let targets: Vec<ICoreWebView2> = state_rc
        .borrow()
        .tabs
        .iter()
        .filter(|t| t.url == SETTINGS_URL)
        .filter_map(|t| t.webview.clone())
        .collect();
    if let Ok(json) = serde_json::to_string(&SettingsStatusPayload {
        msg_type: "settings_status",
        target,
        text: text.to_string(),
    }) {
        for wv in targets {
            post_json_to_webview(&wv, &json);
        }
    }
}

static ALLOWED_POPUP_URL: Mutex<Option<String>> = Mutex::new(None);

pub fn consume_allowed_popup_url(url: &str) -> bool {
    let Ok(mut guard) = ALLOWED_POPUP_URL.lock() else {
        return false;
    };
    if let Some(ref allowed) = *guard {
        if allowed.eq_ignore_ascii_case(url.trim()) {
            *guard = None;
            return true;
        }
    }
    false
}

static LAST_BG_OPEN_HINT_MS: AtomicU64 = AtomicU64::new(0);

fn now_unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn mark_bg_open_hint() {
    LAST_BG_OPEN_HINT_MS.store(now_unix_ms(), Ordering::SeqCst);
}

pub fn consume_bg_open_hint(window_ms: u64) -> bool {
    let prev = LAST_BG_OPEN_HINT_MS.swap(0, Ordering::SeqCst);
    if prev == 0 {
        return false;
    }
    now_unix_ms().saturating_sub(prev) <= window_ms
}

fn push_toast(state_rc: &Rc<RefCell<AppState>>, text: &str) {
    push_toast_with_action(state_rc, text, None, None);
}

fn push_toast_with_action(
    state_rc: &Rc<RefCell<AppState>>,
    text: &str,
    action_label: Option<&str>,
    action_id: Option<&str>,
) {
    let hwnd = {
        let Ok(mut st) = state_rc.try_borrow_mut() else {
            return;
        };
        st.chrome_ui.show_toast(text, action_label, action_id);
        st.hwnd
    };
    unsafe {
        let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(hwnd), None, false);
    }
}

pub fn save_session_now(state_rc: &Rc<RefCell<AppState>>) {
    let hwnd = {
        let Ok(mut st) = state_rc.try_borrow_mut() else {
            return;
        };
        if !st.save_session_enabled || st.is_private || st.tabs.is_empty() || st.window_id.is_empty()
        {
            return;
        }
        st.session_dirty = true;
        st.hwnd
    };
    crate::window::schedule_debounced_session_save(hwnd);
}

pub fn flush_session_if_dirty(state_rc: &Rc<RefCell<AppState>>) {
    let dirty = state_rc
        .try_borrow()
        .map(|st| st.session_dirty)
        .unwrap_or(false);
    if dirty {
        save_session_immediate(state_rc);
    }
}

pub fn save_session_immediate(state_rc: &Rc<RefCell<AppState>>) {
    let mut st = state_rc.borrow_mut();
    if !st.save_session_enabled || st.is_private || st.tabs.is_empty() || st.window_id.is_empty() {
        st.session_dirty = false;
        return;
    }
    st.session_dirty = false;
    let placement = crate::window::capture_window_placement(st.hwnd)
        .or_else(|| st.storage.load_window_placement())
        .unwrap_or(WindowPlacement {
            x: 100,
            y: 100,
            width: 1280,
            height: 820,
            maximized: false,
        });
    let items: Vec<(String, String, bool, bool, i64, i64)> = st
        .tabs
        .iter()
        .map(|t| {
            (
                t.url.clone(),
                t.title.clone(),
                t.id == st.active_tab_id,
                t.pinned,
                t.workspace_id,
                t.group_id,
            )
        })
        .collect();
    st.storage
        .save_window_session(&st.window_id, st.active_workspace_id, &placement, &items);
}

fn workspace_profile_name(st: &AppState, ws_id: i64) -> Option<String> {
    if st.is_private {
        return None;
    }
    st.workspaces
        .iter()
        .find(|w| w.id == ws_id)
        .and_then(|w| w.webview_profile_name())
}

fn ensure_tab_loaded(state_rc: &Rc<RefCell<AppState>>, tab_id: u64) {
    enum LoadPlan {
        ClaimSpare {
            spare: crate::webview::SpareWebView,
            hwnd: HWND,
            url: String,
            auto_dark_hosts: Vec<String>,
        },
        CreateNew {
            env: ICoreWebView2Environment,
            hwnd: HWND,
            url: String,
            adblock: Arc<AdblockService>,
            is_private: bool,
            profile_name: Option<String>,
            auto_dark_hosts: Vec<String>,
        },
        None,
    }

    let plan = {
        let mut st = state_rc.borrow_mut();
        let env = st.environment.clone();
        let hwnd = st.hwnd;
        let adblock = st.adblock.clone();
        let is_private = st.is_private;
        let ws_id = st
            .tabs
            .iter()
            .find(|t| t.id == tab_id)
            .map(|t| t.workspace_id);
        let profile_name = ws_id.and_then(|id| workspace_profile_name(&st, id));
        let auto_dark_hosts = list_auto_dark_hosts(&st);
        if let Some(tab) = st.tabs.iter_mut().find(|t| t.id == tab_id) {
            if tab.url == NEWTAB_URL {
                tab.is_creating = false;
                tab.awaiting_first_load = false;
                tab.sleep_state = TabSleepState::Active;
                tab.last_active_at = Instant::now();
                LoadPlan::None
            } else if tab.controller.is_none() && !tab.is_creating {
                tab.is_creating = true;
                tab.sleep_state = TabSleepState::Active;
                tab.last_active_at = Instant::now();
                tab.profile_name = profile_name.clone();
                let is_default_profile = !is_private && profile_name.is_none();
                let spare_opt = if is_default_profile {
                    SPARE_POOL.with(|p| p.borrow_mut().0.take())
                } else {
                    None
                };
                if let Some(spare) = spare_opt {
                    LoadPlan::ClaimSpare {
                        spare,
                        hwnd,
                        url: tab.url.clone(),
                        auto_dark_hosts,
                    }
                } else if let Some(e) = env {
                    LoadPlan::CreateNew {
                        env: e,
                        hwnd,
                        url: tab.url.clone(),
                        adblock,
                        is_private,
                        profile_name,
                        auto_dark_hosts,
                    }
                } else {
                    LoadPlan::None
                }
            } else {
                LoadPlan::None
            }
        } else {
            LoadPlan::None
        }
    };

    match plan {
        LoadPlan::ClaimSpare {
            spare,
            hwnd,
            url,
            auto_dark_hosts,
        } => {
            let (controller, webview) =
                crate::webview::claim_spare_webview(spare, hwnd, tab_id, &url, &auto_dark_hosts);
            handle_event(
                state_rc,
                AppEvent::TabReady {
                    tab_id,
                    controller,
                    webview,
                    initial_url: url,
                },
            );
            crate::window::schedule_spare_prewarm(hwnd);
        }
        LoadPlan::CreateNew {
            env,
            hwnd,
            url,
            adblock,
            is_private,
            profile_name,
            auto_dark_hosts,
        } => {
            create_tab_webview(
                &env,
                hwnd,
                tab_id,
                url,
                adblock,
                is_private,
                profile_name,
                auto_dark_hosts,
            );
        }
        LoadPlan::None => {}
    }
}

fn rebind_tab_profile_if_needed(state_rc: &Rc<RefCell<AppState>>, tab_id: u64) {
    let (old_ctrl, reload_now) = {
        let mut st = state_rc.borrow_mut();
        let is_active = st.active_tab_id == tab_id;
        let desired = st
            .tabs
            .iter()
            .find(|t| t.id == tab_id)
            .and_then(|t| workspace_profile_name(&st, t.workspace_id));
        let Some(tab) = st.tabs.iter_mut().find(|t| t.id == tab_id) else {
            return;
        };
        if (tab.controller.is_none() && !tab.is_creating) || tab.profile_name == desired {
            tab.profile_name = desired;
            return;
        }
        let ctrl = tab.controller.take();
        tab.webview = None;
        tab.is_creating = false;
        tab.agent_cdp_attached = false;
        tab.sleep_state = TabSleepState::DeepDiscarded;
        tab.profile_name = desired;
        (ctrl, is_active)
    };
    if let Some(ctrl) = old_ctrl {
        unsafe {
            let _ = ctrl.Close();
        }
    }
    if reload_now {
        ensure_tab_loaded(state_rc, tab_id);
        layout_webviews(state_rc);
    }
}

fn collect_speed_dial_suggestions(st: &AppState, tiles: &[SpeedDialTile]) -> Vec<SpeedDialSuggestion> {
    const MAX_SUGGESTIONS: usize = 8;
    let mut seen: std::collections::HashSet<String> = tiles
        .iter()
        .map(|t| t.url.trim().trim_end_matches('/').to_ascii_lowercase())
        .collect();

    let mut out = Vec::new();
    for (title, url, badge) in st.storage.recent_speed_dial_suggestions(MAX_SUGGESTIONS) {
        let norm = url.trim().trim_end_matches('/').to_ascii_lowercase();
        if seen.insert(norm) {
            let host = extract_host(&url);
            let favicon_data = if !host.is_empty() {
                st.storage.get_host_favicon(&host).unwrap_or_default()
            } else {
                String::new()
            };
            out.push(SpeedDialSuggestion {
                title,
                url,
                badge,
                favicon_data,
            });
        }
    }

    if out.len() < MAX_SUGGESTIONS {
        for tab in &st.tabs {
            let lower = tab.url.trim().to_ascii_lowercase();
            if !(lower.starts_with("http://") || lower.starts_with("https://")) {
                continue;
            }
            let norm = tab.url.trim().trim_end_matches('/').to_ascii_lowercase();
            if !seen.insert(norm) {
                continue;
            }
            let title = if tab.title.trim().is_empty() {
                tab.url.trim().to_string()
            } else {
                tab.title.trim().to_string()
            };
            let badge = derive_badge(&title, &tab.url);
            let favicon_data = if !tab.favicon_uri.is_empty() {
                tab.favicon_uri.clone()
            } else {
                let host = extract_host(&tab.url);
                if !host.is_empty() {
                    st.storage.get_host_favicon(&host).unwrap_or_default()
                } else {
                    String::new()
                }
            };
            out.push(SpeedDialSuggestion {
                title,
                url: tab.url.trim().to_string(),
                badge,
                favicon_data,
            });
            if out.len() >= MAX_SUGGESTIONS {
                break;
            }
        }
    }

    out
}

pub fn collect_speed_dial_suggestions_public(
    storage: &Storage,
    tiles: &[SpeedDialTile],
) -> Vec<SpeedDialSuggestion> {
    const MAX_SUGGESTIONS: usize = 8;
    let seen: std::collections::HashSet<String> = tiles
        .iter()
        .map(|t| t.url.trim().trim_end_matches('/').to_ascii_lowercase())
        .collect();
    let mut out = Vec::new();
    for (title, url, badge) in storage.recent_speed_dial_suggestions(MAX_SUGGESTIONS) {
        let norm = url.trim().trim_end_matches('/').to_ascii_lowercase();
        if !seen.contains(&norm) {
            let host = extract_host(&url);
            let favicon_data = if !host.is_empty() {
                storage.get_host_favicon(&host).unwrap_or_default()
            } else {
                String::new()
            };
            out.push(SpeedDialSuggestion {
                title,
                url,
                badge,
                favicon_data,
            });
        }
    }
    out
}

pub fn collect_continue_items(
    storage: &Storage,
    is_private: bool,
) -> (
    Vec<crate::speed_dial_ui::ContinueItem>,
    Vec<crate::speed_dial_ui::ContinueItem>,
) {
    if is_private {
        return (Vec::new(), Vec::new());
    }
    let build = |url: String, title: String, timestamp: i64| {
        let raw_host = extract_host(&url);
        let host = raw_host
            .strip_prefix("www.")
            .unwrap_or(&raw_host)
            .to_string();
        let badge = crate::storage::derive_badge(&title, &url);
        let favicon_data = if !raw_host.is_empty() {
            storage.get_host_favicon(&raw_host).unwrap_or_default()
        } else {
            String::new()
        };
        crate::speed_dial_ui::ContinueItem {
            url,
            title,
            host,
            badge,
            favicon_data,
            timestamp,
        }
    };
    let mut closed_norms = std::collections::HashSet::new();
    let mut closed = Vec::new();
    for (url, title, ts) in storage.list_recent_closed_tabs(4) {
        let norm = url.trim().trim_end_matches('/').to_ascii_lowercase();
        if !norm.is_empty() {
            closed_norms.insert(norm);
        }
        closed.push(build(url, title, ts));
    }
    let mut recent = Vec::new();
    for (url, title, ts) in storage.list_recent_history(12) {
        let norm = url.trim().trim_end_matches('/').to_ascii_lowercase();
        if norm.is_empty() || closed_norms.contains(&norm) {
            continue;
        }
        recent.push(build(url, title, ts));
        if recent.len() >= 8 {
            break;
        }
    }
    (closed, recent)
}

pub fn refresh_speed_dial_cache(state_rc: &Rc<RefCell<AppState>>) {
    let (hwnd, uncached) = {
        let mut st = state_rc.borrow_mut();
        let tiles = st.storage.list_speed_dial();
        let mut uncached = Vec::new();
        for tile in &tiles {
            if tile.favicon_data.is_empty() {
                let host = extract_host(&tile.url);
                if !host.is_empty() && !st.storage.has_host_favicon(&host) {
                    uncached.push((host.clone(), format!("https://{host}/favicon.ico")));
                }
            }
        }
        let recent = collect_speed_dial_suggestions(&st, &tiles);
        let (closed_items, recent_items) = collect_continue_items(&st.storage, st.is_private);
        st.speed_dial_tiles = tiles;
        st.speed_dial_suggestions = recent;
        st.speed_dial_closed = closed_items;
        st.speed_dial_recent = recent_items;
        (st.hwnd, uncached)
    };
    for (host, url) in uncached {
        spawn_favicon_fetch(host, url);
    }
    unsafe {
        let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(hwnd), None, false);
    }
}

fn push_speed_dial_to_tab(state_rc: &Rc<RefCell<AppState>>, _tab_id: u64) {
    refresh_speed_dial_cache(state_rc);
}

fn broadcast_speed_dial(state_rc: &Rc<RefCell<AppState>>) {
    let wins = all_window_states();
    if wins.is_empty() {
        refresh_speed_dial_cache(state_rc);
    } else {
        for win in wins {
            refresh_speed_dial_cache(&win);
        }
    }
}

pub fn parse_content_message(tab_id: u64, raw: &str) {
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
                soft_min: msg.soft_min.unwrap_or(15),
                deep_min: msg.deep_min.unwrap_or(60),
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
        "settings_reset_gestures" => enqueue_event(AppEvent::SettingsResetGestures),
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
        "settings_revoke_all_agent_tabs" => enqueue_event(AppEvent::RevokeAllAgentTabs),
        "settings_copy_mcp_command" => {
            enqueue_event(AppEvent::CopyText(crate::agent::claude_code_mcp_command()));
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
                        filename: msg.filename.unwrap_or_else(|| "file.torrent".to_string()),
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
        _ => {}
    }
}

fn handle_event(state_rc: &Rc<RefCell<AppState>>, event: AppEvent) {
    match event {
        AppEvent::SpareWebViewReady(spare) => {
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
        }

        AppEvent::SpareWebViewFailed => {
            SPARE_POOL.with(|p| {
                p.borrow_mut().1 = false;
            });
        }

        AppEvent::EnvironmentReady(env) => {
            set_shared_env(env.clone());
            let mut pending_magnet: Option<String> = None;
            let active_to_load = {
                let mut st = state_rc.borrow_mut();
                if st.environment.is_some() {
                    return;
                }
                st.environment = Some(env.clone());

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
                    chosen_active
                } else {
                    let id = next_tab_id_global();
                    let url = st.initial_url.clone();
                    let title = default_title_for_url(&url);
                    let ws_id = st.active_workspace_id;
                    st.tabs.push(make_tab(id, ws_id, url, title, false));
                    st.active_tab_id = id;
                    record_tab_active(&mut st.tab_mru, id);
                    id
                }
            };

            layout_webviews(state_rc);
            ensure_tab_loaded(state_rc, active_to_load);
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
            save_session_now(state_rc);
            push_chrome_state(state_rc);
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
                let (filters_dir, adblock, last_fx) = {
                    let mut st = state_rc.borrow_mut();
                    st.last_update_check = Instant::now();
                    st.last_filter_check = Instant::now();
                    let ts = st.storage.load_fx_rates().map(|(_, ts)| ts).unwrap_or(0);
                    (st.filters_dir.clone(), st.adblock.clone(), ts)
                };
                crate::updater::check_for_updates_async(false, 4);
                crate::adblock::maybe_update_filters_async(filters_dir, adblock, 3);
                crate::converter::refresh_fx_rates_async(last_fx);
            }
            let own_hwnd = state_rc.borrow().hwnd;
            crate::window::schedule_spare_prewarm(own_hwnd);
            for other_rc in all_window_states() {
                let (other_hwnd, needs_env) = {
                    let s = other_rc.borrow();
                    (s.hwnd, s.environment.is_none())
                };
                if other_hwnd.0 != own_hwnd.0 && needs_env {
                    enqueue_event_for(other_hwnd, AppEvent::EnvironmentReady(env.clone()));
                }
            }
        }

        AppEvent::TabReady {
            tab_id,
            controller,
            webview,
            initial_url,
        } => {
            let wv_for_nav = webview.clone();
            let (activate, awaiting_first_load, attach_agent, dev_to_apply, restore_cookies) = {
                let mut st = state_rc.borrow_mut();
                let awaiting = is_internal_url(&initial_url);
                let (attach, dev_opt) = if let Some(tab) = st.tabs.iter_mut().find(|t| t.id == tab_id) {
                    tab.controller = Some(controller);
                    tab.webview = Some(webview);
                    tab.is_creating = false;
                    tab.awaiting_first_load = awaiting;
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
                    (should_attach, dev)
                } else {
                    unsafe {
                        let _ = controller.Close();
                    }
                    return;
                };
                let do_restore = !st.is_private && !st.cookies_restored;
                if do_restore {
                    st.cookies_restored = true;
                }
                (st.active_tab_id == tab_id, awaiting, attach, dev_opt, do_restore)
            };
            if restore_cookies {
                crate::webview::restore_session_cookies(&wv_for_nav);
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
            resolve_pending_agent_tab_waits(state_rc, tab_id, false);
            crate::webview::navigate_tab(&wv_for_nav, &initial_url);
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
                handle_event(state_rc, AppEvent::AddTorrentSource(url));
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
                    .map(|t| t.url.clone())
            };
            if let Some(url) = url {
                let has_explicit = url != NEWTAB_URL;
                let _ = crate::window::open_in_process_window(crate::window::WindowLaunchConfig {
                    initial_url: url,
                    has_explicit_url: has_explicit,
                    is_private: false,
                    force_new_window: true,
                    restore_window_id: None,
                    initial_pos: None,
                });
                handle_event(state_rc, AppEvent::CloseTab(Some(tab_id)));
            }
        }

        AppEvent::CloseTab(opt_id) => {
            hide_overlay_if_open(state_rc);
            let (need_switch_load, spawned_newtab) = {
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
                    st.tab_mru.retain(|&id| id != target_id);
                    let removed_ws = removed.workspace_id;
                    if !st.is_private && removed.url != NEWTAB_URL {
                        st.storage.push_closed_tab(&removed.url, &removed.title);
                    }
                    if let Some(ctrl) = removed.controller {
                        unsafe {
                            let _ = ctrl.Close();
                        }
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
                    (Some(id), true)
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
                    let removed = st.tabs.remove(idx);
                    st.tab_mru.retain(|&id| id != target_id);
                    let removed_ws = removed.workspace_id;
                    if !st.is_private && removed.url != NEWTAB_URL {
                        st.storage.push_closed_tab(&removed.url, &removed.title);
                    }
                    if let Some(ctrl) = removed.controller {
                        unsafe {
                            let _ = ctrl.Close();
                        }
                    }
                    if st.active_tab_id == target_id {
                        let same_ws_ids: Vec<u64> = st
                            .tabs
                            .iter()
                            .filter(|t| t.workspace_id == removed_ws)
                            .map(|t| t.id)
                            .collect();
                        let (next_id, made_newtab) = if !same_ws_ids.is_empty() {
                            (
                                pick_next_active_tab(&same_ws_ids, 0, &st.tab_mru)
                                    .expect("same_ws_ids is non-empty"),
                                false,
                            )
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
                        (Some(next_id), made_newtab)
                    } else {
                        (None, false)
                    }
                }
            };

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

        AppEvent::ReorderTab { from_id, to_id } => {
            if from_id == to_id {
                return;
            }
            {
                let mut st = state_rc.borrow_mut();
                let from_idx = st.tabs.iter().position(|t| t.id == from_id);
                let to_idx = st.tabs.iter().position(|t| t.id == to_id);
                if let (Some(f), Some(t)) = (from_idx, to_idx) {
                    let item = st.tabs.remove(f);
                    st.tabs.insert(t, item);
                    sort_pinned_tabs(&mut st.tabs);
                }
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

        AppEvent::OpenPasswords => {
            open_or_focus_internal_tab(state_rc, PASSWORDS_URL);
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
            let (wv_opt, old_ctrl_to_close, target, active_id) = {
                let mut st = state_rc.borrow_mut();
                let target = resolve_input_with_keywords(&raw, &st.search_keywords);
                let active_id = st.active_tab_id;
                let Some(tab) = st.tabs.iter_mut().find(|t| t.id == active_id) else {
                    return;
                };
                tab.url = target.clone();
                tab.favicon_uri.clear();
                tab.upgraded_from_http = None;
                tab.last_active_at = Instant::now();
                if target == NEWTAB_URL {
                    tab.title = default_title_for_url(&target);
                    tab.blocked_count = 0;
                    tab.is_loading = false;
                    tab.can_go_back = false;
                    tab.can_go_forward = false;
                    tab.awaiting_first_load = false;
                    tab.webview = None;
                    let old_ctrl = tab.controller.take();
                    (None, old_ctrl, target, active_id)
                } else {
                    if is_internal_url(&target) {
                        tab.title = default_title_for_url(&target);
                        tab.blocked_count = 0;
                    }
                    (tab.webview.clone(), None, target, active_id)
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
                crate::webview::navigate_tab(&wv, &target);
            } else {
                ensure_tab_loaded(state_rc, active_id);
                layout_webviews(state_rc);
            }
            push_chrome_state(state_rc);
            push_history_state(state_rc);
            save_session_now(state_rc);
        }

        AppEvent::GoBack => {
            if let Some(wv) = active_webview(state_rc) {
                webview_go_back(&wv);
            }
        }

        AppEvent::GoForward => {
            if let Some(wv) = active_webview(state_rc) {
                webview_go_forward(&wv);
            }
        }

        AppEvent::ReloadOrStop => {
            let action = {
                let st = state_rc.borrow();
                st.tabs
                    .iter()
                    .find(|t| t.id == st.active_tab_id)
                    .and_then(|t| t.webview.clone().map(|wv| (wv, t.is_loading, t.url.clone())))
            };
            if let Some((wv, loading, url)) = action {
                if loading {
                    webview_stop(&wv);
                } else if url.starts_with("edgey://") {
                    crate::webview::navigate_tab(&wv, &url);
                } else {
                    webview_reload(&wv);
                }
            }
        }

        AppEvent::Reload => {
            let target = {
                let st = state_rc.borrow();
                st.tabs
                    .iter()
                    .find(|t| t.id == st.active_tab_id)
                    .and_then(|t| t.webview.clone().map(|wv| (wv, t.url.clone())))
            };
            if let Some((wv, url)) = target {
                if url.starts_with("edgey://") {
                    crate::webview::navigate_tab(&wv, &url);
                } else {
                    webview_reload(&wv);
                }
            }
        }

        AppEvent::Stop => {
            if let Some(wv) = active_webview(state_rc) {
                webview_stop(&wv);
            }
        }

        AppEvent::ToggleShield => {
            let wv_sync = {
                let st = state_rc.borrow();
                let active = st.tabs.iter().find(|t| t.id == st.active_tab_id);
                if let Some(tab) = active {
                    let host = extract_host(&tab.url);
                    if !host.is_empty() {
                        let enabled = st.adblock.toggle_host(&host);
                        tab.webview.clone().map(|wv| (wv, !enabled))
                    } else {
                        None
                    }
                } else {
                    None
                }
            };
            if let Some((wv, paused)) = wv_sync {
                crate::webview::set_popup_shield_paused(&wv, paused);
                webview_reload(&wv);
            }
            push_chrome_state(state_rc);
            broadcast_settings_state(state_rc);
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
                    let host = if t.url.starts_with("http://") || t.url.starts_with("https://") {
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
        }

        AppEvent::ZoomReset => {
            let res = {
                let mut st = state_rc.borrow_mut();
                let active_id = st.active_tab_id;
                let info = st.tabs.iter_mut().find(|t| t.id == active_id).and_then(|t| {
                    t.zoom_factor = 1.0;
                    let host = if t.url.starts_with("http://") || t.url.starts_with("https://") {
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

        AppEvent::PasswordsReady => {
            push_passwords_state(state_rc);
        }

        AppEvent::SidebarRevealDownload(path) => {
            use std::os::windows::process::CommandExt;
            let fallback = crate::torrent::default_downloads_dir();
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
            broadcast_settings_state(state_rc);
        }

        AppEvent::SettingsSaveGestures(gestures) => {
            {
                let mut st = state_rc.borrow_mut();
                st.gestures = gestures;
                st.gestures.save(&default_gestures_path());
            }
            broadcast_settings_state(state_rc);
        }

        AppEvent::SettingsResetGestures => {
            {
                let mut st = state_rc.borrow_mut();
                st.gestures = GestureConfig::default();
                st.gestures.save(&default_gestures_path());
            }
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
            broadcast_settings_status(
                state_rc,
                "importPwStatus",
                &format!("Imported {imported} login(s)."),
            );
        }

        // --- Vault ---
        AppEvent::VaultUnlockRequest(pending_action) => {
            let require_hello = state_rc.borrow().config.vault_require_windows_hello;
            if require_hello {
                request_windows_hello_async(
                    "Unlock Edgey Local Password Vault".to_string(),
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
            let res = {
                let mut st = state_rc.borrow_mut();
                let AppState {
                    ref mut vault,
                    ref storage,
                    ..
                } = *st;
                vault.unlock_with_dpapi(storage)
            };
            if let Err(err) = res {
                push_toast(state_rc, &format!("Vault error: {err}"));
                return;
            }
            push_passwords_state(state_rc);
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
                st.vault.touch();
                st.vault
                    .encrypt_password(&norm, &username, &password)
                    .map(|(n, ct)| st.storage.upsert_vault_credential(&norm, &username, &n, &ct))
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
                    .and_then(|t| normalize_origin(&t.url).zip(t.webview.clone()));
                let rec = st
                    .storage
                    .list_vault_credentials()
                    .into_iter()
                    .find(|r| r.id == id);
                match (active_wv, rec) {
                    (Some((active_origin, wv)), Some(r))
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
                            .map(|pw| (wv, r.username, pw))
                    }
                    _ => None,
                }
            };
            if let Some((wv, u, p)) = fill {
                execute_autofill(&wv, &u, &p);
                push_toast(state_rc, "Autofilled");
            }
        }

        AppEvent::VaultCopyId(id) => {
            let pw = {
                let mut st = state_rc.borrow_mut();
                if !st.vault.is_unlocked() {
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
                copy_to_clipboard(&p);
                push_toast(state_rc, "Password copied");
            }
        }

        AppEvent::VaultDeleteId(id) => {
            state_rc.borrow().storage.delete_vault_credential(id);
            push_passwords_state(state_rc);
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
                let (Some(origin), Some(wv)) = (normalize_origin(&tab.url), tab.webview.clone())
                else {
                    return;
                };
                let recs = st.storage.find_vault_credentials_for_site(&origin);
                let Some(r) = recs.into_iter().next() else {
                    push_toast(state_rc, "No saved login for site");
                    return;
                };
                st.vault
                    .decrypt_password(&r.origin, &r.username, &r.password_nonce, &r.password_ct)
                    .ok()
                    .map(|pw| (wv, r.username, pw))
            };
            if let Some((wv, u, p)) = fill {
                execute_autofill(&wv, &u, &p);
                push_toast(state_rc, "Autofilled");
            } else {
                push_toast(state_rc, "Could not decrypt login");
            }
        }

        AppEvent::VaultCapture {
            tab_id,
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
                    .find(|t| t.id == tab_id)
                    .and_then(|t| normalize_origin(&t.url))
                else {
                    return;
                };
                if st.vault.is_unlocked() {
                    let existing = st.storage.find_vault_credentials_for_origin(&origin);
                    if let Some(m) = existing.into_iter().find(|r| r.username == username) {
                        if let Ok(pw) = st.vault.decrypt_password(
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
                st.downloads
                    .retain(|d| d.status != "Complete" && d.status != "Interrupted");
                if !st.is_private {
                    st.storage.clear_completed_download_history();
                }
                let tids: Vec<usize> = st
                    .torrents
                    .iter()
                    .filter(|t| t.status == "Complete" || t.status == "Error")
                    .map(|t| t.torrent_id)
                    .collect();
                for tid in &tids {
                    st.recorded_torrent_history.remove(tid);
                }
                st.torrents.retain(|t| !tids.contains(&t.torrent_id));
                tids
            };
            for tid in done_tids {
                crate::torrent::remove_torrent(tid, false);
            }
            push_chrome_state(state_rc);
            push_downloads_state(state_rc);
        }

        AppEvent::DownloadsRemoveHistory(history_id) => {
            {
                let mut st = state_rc.borrow_mut();
                if !st.is_private {
                    st.storage.delete_download_history(history_id);
                }
                st.downloads.retain(|d| d.history_id != Some(history_id));
            }
            push_downloads_state(state_rc);
        }

        AppEvent::DownloadsCopyLink(url) => {
            if !url.is_empty() {
                copy_to_clipboard(&url);
            }
        }

        AppEvent::DownloadStarted {
            id,
            path,
            source_url,
            total_bytes,
            mime,
            op,
        } => {
            let filename = std::path::Path::new(&path)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("Download")
                .to_string();
            let toast_msg = format!("Downloading {filename}");
            let _ = mime;
            let now_ts = unix_timestamp_now();
            {
                let mut st = state_rc.borrow_mut();
                let history_id = if !st.is_private {
                    let hid = st.storage.insert_download_history(
                        &filename,
                        &path,
                        &source_url,
                        total_bytes,
                        0,
                        "Downloading",
                        false,
                    );
                    if hid > 0 { Some(hid) } else { None }
                } else {
                    None
                };
                st.download_ops.insert(id, op);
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
                        is_torrent: false,
                        torrent_id: None,
                        peers: 0,
                        can_pause: true,
                        can_resume: false,
                        is_live: true,
                        started_at: now_ts,
                        last_speed_bytes: 0,
                        last_speed_at: Some(Instant::now()),
                    },
                );
            }
            push_chrome_state(state_rc);
            push_downloads_state(state_rc);
            push_toast(state_rc, &toast_msg);
        }

        AppEvent::DownloadUpdated {
            id,
            received_bytes,
            total_bytes,
            status,
        } => {
            {
                let mut st = state_rc.borrow_mut();
                let is_private = st.is_private;
                let mut db_update: Option<(i64, u64, u64, String, bool)> = None;
                if let Some(dl) = st.downloads.iter_mut().find(|d| d.id == id) {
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
                    dl.status = status.clone();
                    if status == "Complete" || status == "Interrupted" {
                        dl.is_live = false;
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
                if status == "Complete" || status == "Interrupted" {
                    st.download_ops.remove(&id);
                }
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
            {
                let mut st = state_rc.borrow_mut();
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
                st.downloads.retain(|d| d.id != id);
            }
            push_chrome_state(state_rc);
            push_downloads_state(state_rc);
        }

        AppEvent::DownloadOpenFile(path) => {
            if !path.is_empty() {
                use std::os::windows::process::CommandExt;
                const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                let _ = Command::new("cmd.exe")
                    .creation_flags(CREATE_NO_WINDOW)
                    .args(["/C", "start", "", &path])
                    .spawn();
            }
        }

        AppEvent::AddTorrentSource(raw) => {
            let src = raw.trim().to_string();
            if src.is_empty() {
                return;
            }
            let p = std::path::Path::new(&src);
            if p.exists() && src.to_ascii_lowercase().ends_with(".torrent") {
                crate::torrent::add_torrent_file(p.to_path_buf());
            } else {
                crate::torrent::add_magnet_or_url(src);
            }
            push_chrome_state(state_rc);
            push_downloads_state(state_rc);
            push_toast(state_rc, "Torrent download started");
        }

        AppEvent::AddTorrentBytes { filename, bytes } => {
            if bytes.is_empty() {
                return;
            }
            crate::torrent::add_torrent_bytes(bytes);
            push_chrome_state(state_rc);
            push_downloads_state(state_rc);
            push_toast(state_rc, &format!("Downloading {filename}"));
        }

        AppEvent::TorrentPause(id) => crate::torrent::pause_torrent(id),
        AppEvent::TorrentResume(id) => crate::torrent::resume_torrent(id),
        AppEvent::TorrentRemove { id, delete_files } => {
            state_rc.borrow_mut().recorded_torrent_history.remove(&id);
            crate::torrent::remove_torrent(id, delete_files);
        }

        AppEvent::TorrentsSnapshot(list) => {
            {
                let mut st = state_rc.borrow_mut();
                if !st.is_private {
                    let newly_done: Vec<_> = list
                        .iter()
                        .filter(|t| {
                            t.status == "Complete"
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
                        let hid = st.storage.insert_download_history(
                            &name,
                            &out_dir,
                            "",
                            total,
                            recv,
                            "Complete",
                            true,
                        );
                        if hid > 0 {
                            st.recorded_torrent_history.insert(tid, hid);
                        }
                    }
                }
                st.torrents = list;
            }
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
                    .map(|t| t.url.clone())
            };
            if let Some(url) = url {
                let has_explicit = url != NEWTAB_URL;
                let _ = crate::window::open_in_process_window(crate::window::WindowLaunchConfig {
                    initial_url: url,
                    has_explicit_url: has_explicit,
                    is_private: false,
                    force_new_window: true,
                    restore_window_id: None,
                    initial_pos: Some((x, y)),
                });
                handle_event(state_rc, AppEvent::CloseTab(Some(tab_id)));
            }
        }

        // --- #6 Auto-Dark, #9 FX Rates & #11 Power-User Site Toggles ---
        AppEvent::ToggleSiteAutoDark => {
            let target = {
                let st = state_rc.borrow();
                st.tabs
                    .iter()
                    .find(|t| t.id == st.active_tab_id)
                    .filter(|t| t.url.starts_with("http://") || t.url.starts_with("https://"))
                    .map(|t| {
                        let host = extract_host(&t.url);
                        let cur = st
                            .storage
                            .get_site_prefs(&host)
                            .map(|p| p.auto_dark)
                            .unwrap_or(false);
                        let next = !cur;
                        st.storage.set_site_auto_dark(&host, next);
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
        }

        AppEvent::ToggleSiteDisableJs => {
            let target = {
                let st = state_rc.borrow();
                st.tabs
                    .iter()
                    .find(|t| t.id == st.active_tab_id)
                    .filter(|t| t.url.starts_with("http://") || t.url.starts_with("https://"))
                    .map(|t| {
                        let host = extract_host(&t.url);
                        let cur = st
                            .storage
                            .get_site_prefs(&host)
                            .map(|p| p.disable_js)
                            .unwrap_or(false);
                        let next = !cur;
                        st.storage.set_site_disable_js(&host, next);
                        (host, next, t.webview.clone())
                    })
            };
            if let Some((host, next, wv_opt)) = target {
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
            let wv = {
                let mut st = state_rc.borrow_mut();
                let Some(tab) = st.tabs.iter_mut().find(|t| t.id == tab_id) else {
                    return;
                };
                tab.upgraded_from_http = Some(original_http);
                tab.url = https_url.clone();
                tab.webview.clone()
            };
            if let Some(wv) = wv {
                crate::webview::navigate_tab(&wv, &https_url);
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
            if let Some(wv) = wv {
                crate::webview::navigate_tab(&wv, &url);
            }
            push_chrome_state(state_rc);
            broadcast_settings_state(state_rc);
        }

        // --- Maintenance ---
        AppEvent::MaintenanceTick => {
            let (vault_locked_now, any_tab_changed, run_update_check, filter_check, is_primary) = {
                let mut st = state_rc.borrow_mut();
                let auto_lock = st.config.vault_auto_lock_minutes;
                let locked_now = st.vault.check_auto_lock(auto_lock);

                let soft_secs = st.config.hibernation_soft_minutes * 60;
                let deep_secs = st.config.hibernation_deep_minutes * 60;
                let active_id = st.active_tab_id;
                let mut changed = false;

                for tab in &mut st.tabs {
                    if tab.id == active_id
                        || tab.pinned
                        || tab.is_playing_audio
                        || is_internal_url(&tab.url)
                    {
                        continue;
                    }
                    let idle = tab.last_active_at.elapsed().as_secs();
                    if deep_secs > 0 && idle >= deep_secs && tab.controller.is_some() {
                        if let Some(ctrl) = tab.controller.take() {
                            unsafe {
                                let _ = ctrl.Close();
                            }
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
                (locked_now, changed, do_update, filter_check, is_primary)
            };
            if run_update_check {
                crate::updater::check_for_updates_async(false, 0);
            }
            if let Some((filters_dir, adblock)) = filter_check {
                crate::adblock::maybe_update_filters_async(filters_dir, adblock, 0);
            }
            if is_primary {
                maybe_snapshot_session_cookies(state_rc, 25);
            }
            if vault_locked_now {
                push_passwords_state(state_rc);
            }
            if any_tab_changed {
                push_chrome_state(state_rc);
            }
        }

        AppEvent::HibernateIdleTabs => {
            let count = {
                let mut st = state_rc.borrow_mut();
                let active_id = st.active_tab_id;
                let mut n = 0usize;
                for tab in &mut st.tabs {
                    if tab.id == active_id
                        || tab.pinned
                        || tab.is_playing_audio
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
            {
                let mut st = state_rc.borrow_mut();
                st.workspaces = st.storage.list_workspaces();
            }
            show_or_update_palette(state_rc, String::new(), true);
        }

        AppEvent::PaletteQuery(query) => {
            show_or_update_palette(state_rc, query, false);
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
            ) && opened_at.elapsed() >= std::time::Duration::from_millis(200)
            {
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
            ) && opened_at.elapsed() < std::time::Duration::from_millis(200);
            if !in_grace
                && matches!(
                    mode,
                    OverlayMode::Omnibox
                        | OverlayMode::Palette
                        | OverlayMode::Menu
                        | OverlayMode::BrandMenu
                        | OverlayMode::Prompt
                        | OverlayMode::QrCode
                        | OverlayMode::TabPreview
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
            let fallback = {
                let mut st = state_rc.borrow_mut();
                if st.workspaces.len() <= 1 {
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
                    let next_id = if !same_ws.is_empty() {
                        pick_next_active_tab(&same_ws, 0, &st.tab_mru).unwrap()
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
                .map(|t| (t.url.clone(), t.workspace_id));
            if let Some((url, ws_id)) = info {
                let new_id = {
                    let mut st = state_rc.borrow_mut();
                    let id = next_tab_id_global();
                    let title = default_title_for_url(&url);
                    st.tabs.push(make_tab(id, ws_id, url, title, false));
                    st.active_workspace_id = ws_id;
                    st.active_tab_id = id;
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

        AppEvent::OpenWorkspaceMenu { x, y } => {
            show_workspace_menu(state_rc, x, y);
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

        AppEvent::TabNavigationStarting { tab_id } => {
            {
                let mut st = state_rc.borrow_mut();
                if let Some(tab) = st.tabs.iter_mut().find(|t| t.id == tab_id) {
                    tab.is_loading = true;
                    tab.blocked_count = 0;
                }
            }
            push_chrome_state(state_rc);
        }

        AppEvent::TabNavigationCompleted { tab_id, success } => {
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
                    .and_then(|h| st.storage.get_site_prefs(&h));
                if let Some(tab) = st.tabs.iter_mut().find(|t| t.id == tab_id) {
                    tab.is_loading = false;
                    let revealed = tab.awaiting_first_load;
                    tab.awaiting_first_load = false;
                    let is_nt = tab.url == NEWTAB_URL;
                    let is_st = is_internal_url(&tab.url) && !is_nt;

                    let https_fail = if !success {
                        tab.upgraded_from_http
                            .take()
                            .and_then(|orig| tab.webview.clone().map(|wv| (wv, orig)))
                    } else {
                        tab.upgraded_from_http = None;
                        None
                    };

                    let visit = if success && !is_private && !is_nt && !is_st {
                        Some((
                            tab.url.clone(),
                            tab.title.clone(),
                            tab.webview.clone(),
                        ))
                    } else {
                        None
                    };
                    let host = extract_host(&tab.url);
                    let css = adblock.cosmetic_hide_css(&tab.url, &host);
                    let inject = tab.webview.clone().zip(css);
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
            if let Some((wv, css)) = inject {
                crate::webview::inject_cosmetic_css(&wv, &css);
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
            resolve_pending_agent_tab_waits(state_rc, tab_id, true);
            resolve_pending_agent_nav_waits(state_rc, tab_id);
            {
                let mut st = state_rc.borrow_mut();
                st.blocked_chrome_dirty = false;
                st.last_blocked_chrome_push = Instant::now();
            }
            update_pdf_mouse_hook(state_rc);
            if success {
                maybe_apply_video_resume(state_rc, tab_id);
            }
            let (fmt_wv, rec_wv_count, shield_sync) = {
                let st = state_rc.borrow();
                let tab_opt = st.tabs.iter().find(|t| t.id == tab_id);
                let wv = tab_opt.and_then(|t| t.webview.clone());
                let fmt = if success && !is_newtab && !is_settings && st.config.auto_format_json_md {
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
                        let paused = !st.adblock.is_host_enabled(&host);
                        t.webview.clone().map(|w| (w, paused))
                    } else {
                        None
                    }
                });
                (fmt, rec, sync)
            };
            if let Some((wv, paused)) = shield_sync {
                crate::webview::set_popup_shield_paused(&wv, paused);
            }
            if let Some(wv) = fmt_wv {
                crate::webview::inject_auto_formatter(&wv);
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
            let rec_update = {
                let mut st = state_rc.borrow_mut();
                if let Some(tab) = st.tabs.iter_mut().find(|t| t.id == tab_id) {
                    if !url.starts_with("data:") && url != "about:blank" {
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
                if url.starts_with("http://") || url.starts_with("https://") {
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
                }
            };
            if let Some((Some(wv), count)) = rec_update {
                crate::webview::update_recorder_count(&wv, count);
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
                        if !is_private && !is_internal_url(&tab.url) {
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
                if uri.starts_with("data:image/") {
                    if let Some(t) = st.tabs.iter_mut().find(|t| t.id == tab_id) {
                        t.favicon_uri = uri.clone();
                    }
                    if !st.is_private && !host.is_empty() {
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
                    } else if !host.is_empty() {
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

        AppEvent::TabBlockedRequest { tab_id } => {
            let should_push = {
                let mut st = state_rc.borrow_mut();
                let is_active = st.active_tab_id == tab_id;
                if let Some(tab) = st.tabs.iter_mut().find(|t| t.id == tab_id) {
                    tab.blocked_count = tab.blocked_count.saturating_add(1);
                }
                if is_active {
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
                }
            };
            if should_push {
                push_chrome_state(state_rc);
            }
        }

        AppEvent::Gesture {
            stroke,
            shift,
            context,
        } => {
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

        // --- M6: Password Generator ---
        AppEvent::VaultGeneratePassword { passphrase } => {
            let pw = generate_password(20, passphrase);
            copy_to_clipboard(&pw);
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
            let wv = {
                let mut st = state_rc.borrow_mut();
                st.tabs.iter_mut().find(|t| t.id == tab_id).and_then(|t| {
                    t.url = cleaned_url.clone();
                    t.webview.clone()
                })
            };
            if let Some(wv) = wv {
                crate::webview::navigate_tab(&wv, &cleaned_url);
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
                }
            }
            push_chrome_state(state_rc);
            broadcast_settings_state(state_rc);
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
            let (shared, attach_wv, remove_wv, blocked) = {
                let mut st = state_rc.borrow_mut();
                let Some(tab) = st.tabs.iter_mut().find(|t| t.id == tab_id) else {
                    return;
                };
                if !tab.agent_accessible && tab.url.starts_with("edgey://") {
                    (false, None, None, true)
                } else {
                    tab.agent_accessible = !tab.agent_accessible;
                    let attach = if tab.agent_accessible && !tab.agent_cdp_attached {
                        tab.agent_cdp_attached = true;
                        tab.webview.clone()
                    } else {
                        None
                    };
                    let remove = if !tab.agent_accessible {
                        tab.webview.clone()
                    } else {
                        None
                    };
                    (tab.agent_accessible, attach, remove, false)
                }
            };
            if blocked {
                push_toast(state_rc, "Internal edgey:// pages cannot be shared with agents");
                return;
            }
            if let Some(wv) = attach_wv {
                crate::webview::attach_agent_cdp(&wv, tab_id);
            }
            if let Some(wv) = remove_wv {
                remove_agent_visual(&wv);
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

        AppEvent::ToggleAgentPaused => {
            let paused = {
                let mut st = state_rc.borrow_mut();
                st.agent_paused = !st.agent_paused;
                st.agent_paused
            };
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
            let rm_wv = {
                let mut st = state_rc.borrow_mut();
                st.tabs.iter_mut().find(|t| t.id == tab_id).and_then(|tab| {
                    tab.agent_accessible = false;
                    tab.webview.clone()
                })
            };
            if let Some(wv) = rm_wv {
                remove_agent_visual(&wv);
            }
            layout_webviews(state_rc);
            push_chrome_state(state_rc);
            broadcast_settings_state(state_rc);
        }

        AppEvent::RevokeAllAgentTabs => {
            let rm_wvs: Vec<ICoreWebView2> = {
                let mut st = state_rc.borrow_mut();
                let mut out = Vec::new();
                for tab in &mut st.tabs {
                    if tab.agent_accessible {
                        tab.agent_accessible = false;
                        if let Some(ref wv) = tab.webview {
                            out.push(wv.clone());
                        }
                    }
                }
                out
            };
            for wv in rm_wvs {
                remove_agent_visual(&wv);
            }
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
            push_chrome_state(state_rc);
            broadcast_settings_state(state_rc);
            broadcast_settings_status(state_rc, "agentStatus", "AI Agent settings saved.");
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
            url,
            time_secs,
            duration_secs,
            ended,
        } => {
            let st = state_rc.borrow();
            if st.is_private {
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
            let toast_info = {
                let mut st = state_rc.borrow_mut();
                let is_active = st.active_tab_id == tab_id;
                if let Some(tab) = st.tabs.iter_mut().find(|t| t.id == tab_id) {
                    tab.blocked_count = tab.blocked_count.saturating_add(1);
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

        AppEvent::CycleTabNetworkPreset => {
            let next_preset = {
                let mut st = state_rc.borrow_mut();
                let aid = st.active_tab_id;
                st.tabs.iter_mut().find(|t| t.id == aid).map(|t| {
                    t.dev_state.network = match t.dev_state.network {
                        None => Some(crate::devtools::NetworkPreset::Fast4G),
                        Some(crate::devtools::NetworkPreset::Fast4G) => {
                            Some(crate::devtools::NetworkPreset::Slow4G)
                        }
                        Some(crate::devtools::NetworkPreset::Slow4G) => {
                            Some(crate::devtools::NetworkPreset::Fast3G)
                        }
                        Some(crate::devtools::NetworkPreset::Fast3G) => {
                            Some(crate::devtools::NetworkPreset::Slow3G)
                        }
                        Some(crate::devtools::NetworkPreset::Slow3G) => {
                            Some(crate::devtools::NetworkPreset::Offline)
                        }
                        Some(crate::devtools::NetworkPreset::Offline) => None,
                    };
                    t.dev_state.network
                })
            };
            if let Some(np) = next_preset {
                sync_active_tab_dev_overrides(state_rc);
                let msg = match np {
                    Some(p) => format!("Network: {}", p.display_label()),
                    None => "Network throttling off (Online)".to_string(),
                };
                push_toast(state_rc, &msg);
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
            let exit_only = {
                let mut st = state_rc.borrow_mut();
                if st.split_view.is_some() {
                    st.split_view = None;
                    true
                } else {
                    false
                }
            };
            if exit_only {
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
            {
                let mut st = state_rc.borrow_mut();
                st.split_view = None;
            }
            layout_webviews(state_rc);
            push_chrome_state(state_rc);
        }

        AppEvent::IndexPageText { url, title, text } => {
            let st = state_rc.borrow();
            if !st.is_private {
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
                    let dir = crate::torrent::default_downloads_dir();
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
                    push_toast(state_rc, "Flow not found");
                    return;
                };
                let steps: Vec<crate::macros::RecordedStep> =
                    serde_json::from_str(&flow.steps_json).unwrap_or_default();
                if steps.is_empty() {
                    push_toast(state_rc, "Flow has no steps");
                    return;
                }
                let aid = st.active_tab_id;
                let Some(tab) = st.tabs.iter().find(|t| t.id == aid) else {
                    return;
                };
                let Some(wv) = tab.webview.clone() else {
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
                        let deleted = {
                            let mut st = state_rc.borrow_mut();
                            if st.workspaces.len() <= 1 {
                                false
                            } else {
                                let fallback = st.active_workspace_id;
                                for tab in &mut st.tabs {
                                    if tab.workspace_id == del_id {
                                        tab.workspace_id = fallback;
                                    }
                                }
                                st.storage.delete_workspace(del_id);
                                st.workspaces = st.storage.list_workspaces();
                                true
                            }
                        };
                        if deleted {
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
            "downloads" => {
                hide_overlay_if_open(state_rc);
                handle_event(state_rc, AppEvent::OpenDownloads);
            }
            "passwords" => {
                hide_overlay_if_open(state_rc);
                handle_event(state_rc, AppEvent::OpenPasswords);
            }
            "palette" => {
                handle_event(state_rc, AppEvent::OpenPalette);
            }
            "automation" => {
                hide_overlay_if_open(state_rc);
                let existing_wv = {
                    let mut st = state_rc.borrow_mut();
                    st.pending_settings_section = Some("automation".to_string());
                    st.tabs
                        .iter()
                        .find(|t| t.url == SETTINGS_URL)
                        .and_then(|t| t.webview.clone())
                };
                open_or_focus_internal_tab(state_rc, SETTINGS_URL);
                if let Some(wv) = existing_wv {
                    state_rc.borrow_mut().pending_settings_section = None;
                    let json = serde_json::json!({
                        "type": "open_settings_section",
                        "section": "automation",
                    })
                    .to_string();
                    post_json_to_webview(&wv, &json);
                }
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

fn make_tab(id: u64, workspace_id: i64, url: String, title: String, pinned: bool) -> Tab {
    Tab {
        id,
        workspace_id,
        group_id: 0,
        controller: None,
        webview: None,
        is_creating: false,
        title,
        url,
        favicon_uri: String::new(),
        pinned,
        zoom_factor: 1.0,
        is_loading: false,
        can_go_back: false,
        can_go_forward: false,
        is_playing_audio: false,
        is_muted: false,
        blocked_count: 0,
        awaiting_first_load: false,
        sleep_state: TabSleepState::Active,
        last_active_at: Instant::now(),
        upgraded_from_http: None,
        mobile_ua: false,
        auto_refresh_secs: None,
        last_auto_refresh: Instant::now(),
        agent_accessible: false,
        agent_owned: false,
        agent_viewport: crate::agent::DEFAULT_AGENT_VIEWPORT,
        agent_cdp_attached: false,
        agent_console_logs: VecDeque::new(),
        agent_network_requests: VecDeque::new(),
        agent_inflight_requests: 0,
        agent_last_network_activity: Instant::now(),
        preview_data_url: None,
        preview_captured_at: None,
        profile_name: None,
        dev_state: crate::devtools::TabDevState::default(),
        last_applied_cdp_scale: 1.0,
        last_blocked_popup: None,
        last_popup_toast_at: None,
    }
}

fn default_title_for_url(url: &str) -> String {
    if url == NEWTAB_URL {
        "Speed Dial".to_string()
    } else if url == SETTINGS_URL {
        "Settings".to_string()
    } else if url == DOWNLOADS_URL {
        "Downloads".to_string()
    } else if url == HISTORY_URL {
        "History".to_string()
    } else if url == BOOKMARKS_URL {
        "Bookmarks".to_string()
    } else if url == PASSWORDS_URL {
        "Passwords".to_string()
    } else {
        "New Tab".to_string()
    }
}

pub fn swap_adjacent_tabs_in_state(st: &mut AppState, id_a: u64, id_b: u64) -> bool {
    if id_a == id_b {
        return false;
    }
    let Some(ia) = st.tabs.iter().position(|t| t.id == id_a) else {
        return false;
    };
    let Some(ib) = st.tabs.iter().position(|t| t.id == id_b) else {
        return false;
    };
    if st.tabs[ia].workspace_id != st.tabs[ib].workspace_id
        || st.tabs[ia].pinned != st.tabs[ib].pinned
    {
        return false;
    }
    st.tabs.swap(ia, ib);
    true
}

fn sort_pinned_tabs(tabs: &mut [Tab]) {
    tabs.sort_by_key(|t| !t.pinned);
}

fn blur_chrome_omnibox(state_rc: &Rc<RefCell<AppState>>) {
    let hwnd = {
        let Ok(mut st) = state_rc.try_borrow_mut() else {
            return;
        };
        st.chrome_ui.blur_all_inputs();
        st.hwnd
    };
    unsafe {
        let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(hwnd), None, false);
    }
}

fn focus_omnibox_if_idle(state_rc: &Rc<RefCell<AppState>>) {
    let (overlay_mode, hwnd) = {
        let mut st = state_rc.borrow_mut();
        let active_url = st
            .tabs
            .iter()
            .find(|t| t.id == st.active_tab_id)
            .map(|t| t.url.clone())
            .unwrap_or_default();
        let ov_mode = st.overlay_mode;
        st.chrome_ui.focus_omnibox(&active_url, true);
        (ov_mode, st.hwnd)
    };
    if overlay_mode != OverlayMode::Omnibox {
        hide_overlay_without_focus(state_rc);
    }
    unsafe {
        let _ = windows::Win32::UI::Input::KeyboardAndMouse::SetFocus(Some(hwnd));
        let _ = windows::Win32::UI::WindowsAndMessaging::SetTimer(Some(hwnd), 103, 530, None);
        let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(hwnd), None, false);
    }
}

fn collect_known_url_candidates(st: &AppState, query: &str) -> Vec<String> {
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

fn build_omnibox_entries(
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

fn build_palette_entries_ex(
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
        ("Settings".to_string(), "Privacy, Gestures, Keywords, Adblock & Import (Ctrl+,)".to_string(), OverlayAction::OpenSettings),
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
        ("Open Passwords".to_string(), "Local password vault (Windows Hello)".to_string(), OverlayAction::OpenPasswords),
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
        "Split View: Open / Toggle Side-by-Side (Ctrl+Alt+S)".to_string(),
        "Tile two tabs side by side with a draggable divider".to_string(),
        OverlayAction::ToggleSplitView,
    ));
    if st.split_view.is_some() {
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

fn show_find_overlay(state_rc: &Rc<RefCell<AppState>>) {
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

fn show_save_login_overlay(state_rc: &Rc<RefCell<AppState>>, origin: &str, username: &str) {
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

fn show_or_update_omnibox_overlay(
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

fn show_or_update_palette(state_rc: &Rc<RefCell<AppState>>, query: String, focus_input: bool) {
    let (ov_hwnd, rect) = {
        let mut st = state_rc.borrow_mut();
        let (dtos, actions, first_swatch) = build_palette_entries_ex(&st, &query);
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
        let scale = (st.dpi.max(96) as f32) / 96.0;
        let w_px = ((580.0 * scale).round() as i32).min(client_w - 48);
        let h_px = (380.0 * scale).round() as i32;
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

fn execute_overlay_action(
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
        OverlayAction::OpenPasswords => handle_event(state_rc, AppEvent::OpenPasswords),
        OverlayAction::TogglePinActive => {
            let id = state_rc.borrow().active_tab_id;
            handle_event(state_rc, AppEvent::TogglePin(id));
        }
        OverlayAction::OpenSettings => handle_event(state_rc, AppEvent::OpenSettings),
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
            push_toast(state_rc, &format!("DoH: {name} (restart to apply)"));
            broadcast_settings_state(state_rc);
        }
        OverlayAction::Reload => handle_event(state_rc, AppEvent::Reload),
        OverlayAction::ClearHistory => {
            state_rc.borrow().storage.clear_history();
            push_history_state(state_rc);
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
        OverlayAction::DeleteActiveWorkspace => {
            handle_event(state_rc, AppEvent::DeleteActiveWorkspace);
        }
        OverlayAction::GenerateAndFillPassword => {
            let pw = generate_password(20, false);
            copy_to_clipboard(&pw);
            if let Some(wv) = active_webview(state_rc) {
                execute_autofill(&wv, "", &pw);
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
        OverlayAction::ToggleAgentPaused => {
            handle_event(state_rc, AppEvent::ToggleAgentPaused);
        }
        OverlayAction::RevokeAllAgentTabs => {
            handle_event(state_rc, AppEvent::RevokeAllAgentTabs);
        }
        OverlayAction::OpenAgentSettings => {
            handle_event(
                state_rc,
                AppEvent::NewTab {
                    url: format!("{SETTINGS_URL}#agents"),
                    activate: true,
                },
            );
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

fn sync_active_tab_dev_overrides(state_rc: &Rc<RefCell<AppState>>) {
    let apply = {
        let mut st = state_rc.borrow_mut();
        let mut rc = RECT::default();
        unsafe {
            let _ = GetClientRect(st.hwnd, &mut rc);
        }
        let cw = (rc.right - rc.left).max(1);
        let ch = (rc.bottom - rc.top).max(1);
        let render_scale = active_device_stage_layout(&st, cw, ch)
            .map(|l| l.render_scale)
            .unwrap_or(1.0);
        let aid = st.active_tab_id;
        st.tabs.iter_mut().find(|t| t.id == aid).and_then(|t| {
            t.last_applied_cdp_scale = render_scale;
            t.webview
                .clone()
                .map(|wv| (wv, t.dev_state.clone(), render_scale))
        })
    };
    if let Some((wv, dev, scale)) = apply {
        apply_tab_dev_overrides(&wv, &dev, scale);
    }
    layout_webviews(state_rc);
    push_chrome_state(state_rc);
}

pub fn update_active_viewport_dimensions_live(
    state_rc: &Rc<RefCell<AppState>>,
    width: u32,
    height: u32,
    apply_cdp: bool,
) {
    let apply = {
        let Ok(mut st) = state_rc.try_borrow_mut() else {
            return;
        };
        let aid = st.active_tab_id;
        let mut rc = RECT::default();
        unsafe {
            let _ = GetClientRect(st.hwnd, &mut rc);
        }
        let cw = (rc.right - rc.left).max(1);
        let ch = (rc.bottom - rc.top).max(1);
        let updated = {
            let Some(t) = st.tabs.iter_mut().find(|t| t.id == aid) else {
                return;
            };
            if t.dev_state.viewport.is_none() {
                return;
            }
            t.dev_state.viewport = Some(crate::devtools::ViewportPreset::Responsive);
            t.dev_state.viewport_rotated = false;
            t.dev_state.custom_width = width.clamp(200, 3000);
            t.dev_state.custom_height = height.clamp(200, 2400);
            t.dev_state.last_viewport = Some(crate::devtools::ViewportPreset::Responsive);
            apply_cdp
        };
        if updated {
            let render_scale = active_device_stage_layout(&st, cw, ch)
                .map(|l| l.render_scale)
                .unwrap_or(1.0);
            st.tabs.iter_mut().find(|t| t.id == aid).and_then(|t| {
                t.last_applied_cdp_scale = render_scale;
                t.webview
                    .clone()
                    .map(|wv| (wv, t.dev_state.clone(), render_scale))
            })
        } else {
            None
        }
    };
    if let Some((wv, dev, scale)) = apply {
        apply_tab_dev_overrides(&wv, &dev, scale);
    }
    layout_webviews(state_rc);
    push_chrome_state(state_rc);
}

fn apply_tab_dev_overrides(
    wv: &ICoreWebView2,
    dev: &crate::devtools::TabDevState,
    render_scale: f64,
) {
    if let Some(metrics) = dev.cdp_metrics_json(render_scale) {
        crate::webview::call_cdp_method(wv, "Emulation.setDeviceMetricsOverride", &metrics, |_| {});
        let touch = dev.effective_touch();
        let touch_json = format!(r#"{{"enabled":{touch},"maxTouchPoints":5}}"#);
        crate::webview::call_cdp_method(
            wv,
            "Emulation.setTouchEmulationEnabled",
            &touch_json,
            |_| {},
        );
        let emit_json = format!(r#"{{"enabled":{touch},"configuration":"mobile"}}"#);
        crate::webview::call_cdp_method(
            wv,
            "Emulation.setEmitTouchEventsForMouse",
            &emit_json,
            |_| {},
        );
        let ua_json = match dev.effective_user_agent() {
            Some(ua) => format!(r#"{{"userAgent":{}}}"#, serde_json::json!(ua)),
            None => r#"{"userAgent":""}"#.to_string(),
        };
        crate::webview::call_cdp_method(wv, "Emulation.setUserAgentOverride", &ua_json, |_| {});
    } else {
        crate::webview::call_cdp_method(wv, "Emulation.clearDeviceMetricsOverride", "{}", |_| {});
        crate::webview::call_cdp_method(
            wv,
            "Emulation.setTouchEmulationEnabled",
            r#"{"enabled":false}"#,
            |_| {},
        );
        crate::webview::call_cdp_method(
            wv,
            "Emulation.setEmitTouchEventsForMouse",
            r#"{"enabled":false}"#,
            |_| {},
        );
        crate::webview::call_cdp_method(
            wv,
            "Emulation.setUserAgentOverride",
            r#"{"userAgent":""}"#,
            |_| {},
        );
    }

    let media_json = dev.emulated_media_json();
    crate::webview::call_cdp_method(wv, "Emulation.setEmulatedMedia", &media_json, |_| {});
    let cpu_json = format!(r#"{{"rate":{}}}"#, dev.cpu_throttle.max(1));
    crate::webview::call_cdp_method(wv, "Emulation.setCPUThrottlingRate", &cpu_json, |_| {});

    crate::webview::call_cdp_method(wv, "Network.enable", "{}", |_| {});
    let net_json = crate::devtools::NetworkPreset::cdp_conditions_json(dev.network);
    crate::webview::call_cdp_method(wv, "Network.emulateNetworkConditions", &net_json, |_| {});
    let cache_json = format!(r#"{{"cacheDisabled":{}}}"#, dev.disable_cache);
    crate::webview::call_cdp_method(wv, "Network.setCacheDisabled", &cache_json, |_| {});
}

fn build_dev_more_menu_items(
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

fn build_dev_hud_menu_items(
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

fn show_dev_more_menu(state_rc: &Rc<RefCell<AppState>>, x_dip: f32, y_dip: f32) {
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

fn show_dev_hud_menu(state_rc: &Rc<RefCell<AppState>>, x_dip: f32, y_dip: f32) {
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

fn refresh_active_dev_menu_overlay(state_rc: &Rc<RefCell<AppState>>, selected_index: usize) {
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
        };
        st.overlay_hwnd
    };
    unsafe {
        let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(ov_hwnd), None, false);
    }
}

fn execute_browser_macro(state_rc: &Rc<RefCell<AppState>>, macro_id: &str) {
    let found = {
        let st = state_rc.borrow();
        st.macros
            .macros
            .iter()
            .find(|m| m.id == macro_id)
            .cloned()
    };
    let Some(entry) = found else {
        push_toast(state_rc, "Macro not found");
        return;
    };

    for step in &entry.steps {
        match step {
            crate::macros::MacroStep::SwitchWorkspace { workspace } => {
                let ws_id = {
                    let st = state_rc.borrow();
                    st.workspaces
                        .iter()
                        .find(|w| w.name.eq_ignore_ascii_case(workspace.trim()))
                        .map(|w| w.id)
                };
                if let Some(id) = ws_id {
                    switch_to_workspace(state_rc, id);
                }
            }
            crate::macros::MacroStep::OpenUrl { url, background } => {
                handle_event(
                    state_rc,
                    AppEvent::NewTab {
                        url: url.clone(),
                        activate: !background,
                    },
                );
            }
            crate::macros::MacroStep::MuteBackgroundTabs => {
                let targets: Vec<ICoreWebView2> = {
                    let mut st = state_rc.borrow_mut();
                    let aid = st.active_tab_id;
                    let mut list = Vec::new();
                    for t in &mut st.tabs {
                        if t.id != aid && !t.is_muted {
                            t.is_muted = true;
                            if let Some(wv) = t.webview.clone() {
                                list.push(wv);
                            }
                        }
                    }
                    list
                };
                for wv in targets {
                    set_controller_muted(&wv, true);
                }
                push_chrome_state(state_rc);
            }
            crate::macros::MacroStep::MuteAllTabs => {
                let targets: Vec<ICoreWebView2> = {
                    let mut st = state_rc.borrow_mut();
                    let mut list = Vec::new();
                    for t in &mut st.tabs {
                        t.is_muted = true;
                        if let Some(wv) = t.webview.clone() {
                            list.push(wv);
                        }
                    }
                    list
                };
                for wv in targets {
                    set_controller_muted(&wv, true);
                }
                push_chrome_state(state_rc);
            }
            crate::macros::MacroStep::UnmuteAllTabs => {
                let targets: Vec<ICoreWebView2> = {
                    let mut st = state_rc.borrow_mut();
                    let mut list = Vec::new();
                    for t in &mut st.tabs {
                        t.is_muted = false;
                        if let Some(wv) = t.webview.clone() {
                            list.push(wv);
                        }
                    }
                    list
                };
                for wv in targets {
                    set_controller_muted(&wv, false);
                }
                push_chrome_state(state_rc);
            }
            crate::macros::MacroStep::ToggleReaderMode => {
                handle_event(state_rc, AppEvent::ToggleReaderMode);
            }
            crate::macros::MacroStep::PauseAgent => {
                state_rc.borrow_mut().agent_paused = true;
                push_chrome_state(state_rc);
                broadcast_settings_state(state_rc);
            }
            crate::macros::MacroStep::ResumeAgent => {
                state_rc.borrow_mut().agent_paused = false;
                push_chrome_state(state_rc);
                broadcast_settings_state(state_rc);
            }
            crate::macros::MacroStep::HibernateIdleTabs => {
                handle_event(state_rc, AppEvent::HibernateIdleTabs);
            }
            crate::macros::MacroStep::SetViewport { preset } => {
                let vp = if preset.trim().eq_ignore_ascii_case("reset")
                    || preset.trim().eq_ignore_ascii_case("none")
                {
                    None
                } else {
                    crate::devtools::ViewportPreset::from_key(preset)
                };
                handle_event(state_rc, AppEvent::SetTabViewport(vp));
            }
            crate::macros::MacroStep::SetNetwork { preset } => {
                let np = if preset.trim().eq_ignore_ascii_case("online")
                    || preset.trim().eq_ignore_ascii_case("reset")
                    || preset.trim().eq_ignore_ascii_case("none")
                {
                    None
                } else {
                    crate::devtools::NetworkPreset::from_key(preset)
                };
                handle_event(state_rc, AppEvent::SetTabNetwork(np));
            }
            crate::macros::MacroStep::RunRecordedFlow { flow_name } => {
                let id = state_rc
                    .borrow()
                    .storage
                    .find_recorded_flow_by_name(flow_name)
                    .map(|f| f.id);
                if let Some(flow_id) = id {
                    handle_event(state_rc, AppEvent::ReplayRecordedFlow(flow_id));
                } else {
                    push_toast(state_rc, &format!("Flow \"{flow_name}\" not found"));
                }
            }
        }
    }

    push_toast(state_rc, &format!("Ran macro: {}", entry.name));
}

fn run_local_flow_step(
    state_rc: Rc<RefCell<AppState>>,
    wv: ICoreWebView2,
    tab_id: u64,
    flow_name: String,
    steps: Vec<crate::macros::RecordedStep>,
    idx: usize,
) {
    if idx >= steps.len() {
        let wv_done = wv.clone();
        cdp_eval_json(
            &wv,
            "new Promise(r => setTimeout(() => r({ ok: true }), 900))",
            true,
            move |_| remove_agent_visual(&wv_done),
        );
        push_toast(
            &state_rc,
            &format!("Replayed \"{flow_name}\" ({} steps)", steps.len()),
        );
        return;
    }

    let step = steps[idx].clone();
    if step.action == "navigate" {
        if let Some(url) = step.url.clone() {
            crate::webview::navigate_tab(&wv, &url);
            let wv_next = wv.clone();
            let state_next = state_rc.clone();
            cdp_eval_json(
                &wv,
                "new Promise(r => setTimeout(() => r({ ok: true }), 950))",
                true,
                move |_| {
                    run_local_flow_step(state_next, wv_next, tab_id, flow_name, steps, idx + 1);
                },
            );
            return;
        }
    }

    let step_val = serde_json::to_value(&step).unwrap_or(serde_json::json!({}));
    let state_next = state_rc.clone();
    let wv_next = wv.clone();
    let wv_err = wv.clone();
    run_agent_act(
        &state_rc,
        wv,
        tab_id,
        step_val,
        Box::new(move |res| match res {
            Ok(_) => {
                let wv_wait = wv_next.clone();
                cdp_eval_json(
                    &wv_next,
                    "new Promise(r => setTimeout(() => r({ ok: true }), 240))",
                    true,
                    move |_| {
                        run_local_flow_step(
                            state_next,
                            wv_wait,
                            tab_id,
                            flow_name,
                            steps,
                            idx + 1,
                        );
                    },
                );
            }
            Err(err) => {
                remove_agent_visual(&wv_err);
                push_toast(
                    &state_next,
                    &format!("Replay stopped at step {}: {err}", idx + 1),
                );
            }
        }),
    );
}

fn switch_to_workspace(state_rc: &Rc<RefCell<AppState>>, ws_id: i64) {
    let outgoing_id = {
        let st = state_rc.borrow();
        if st.active_tab_id > 0 {
            Some(st.active_tab_id)
        } else {
            None
        }
    };
    if let Some(prev_id) = outgoing_id {
        maybe_capture_tab_preview(state_rc, prev_id, 2);
    }
    let next_tab_id = {
        let mut st = state_rc.borrow_mut();
        if !st.workspaces.iter().any(|w| w.id == ws_id) {
            return;
        }
        st.active_workspace_id = ws_id;
        if !st.is_private {
            st.storage.save_active_workspace_id(ws_id);
        }
        let ws_ids: Vec<u64> = st
            .tabs
            .iter()
            .filter(|t| t.workspace_id == ws_id)
            .map(|t| t.id)
            .collect();
        let chosen = if !ws_ids.is_empty() {
            pick_next_active_tab(&ws_ids, 0, &st.tab_mru).unwrap()
        } else {
            let id = next_tab_id_global();
            st.tabs.push(make_tab(
                id,
                ws_id,
                NEWTAB_URL.to_string(),
                default_title_for_url(NEWTAB_URL),
                false,
            ));
            id
        };
        st.active_tab_id = chosen;
        record_tab_active(&mut st.tab_mru, chosen);
        st.speed_dial_ui.dismiss_transient_overlays();
        chosen
    };
    ensure_tab_loaded(state_rc, next_tab_id);
    sync_fullscreen_state(state_rc);
    update_pdf_mouse_hook(state_rc);
    focus_active_webview(state_rc);
    push_chrome_state(state_rc);
    save_session_now(state_rc);
}

fn show_context_menu_overlay(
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
        };
        st.overlay_ui.hover = None;
        (st.overlay_hwnd, rect)
    };
    show_command_palette(ov_hwnd, rect);
}

fn show_prompt_overlay(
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

fn show_tab_context_menu(state_rc: &Rc<RefCell<AppState>>, tab_id: u64, x_dip: f32, y_dip: f32) {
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

fn show_workspace_menu(state_rc: &Rc<RefCell<AppState>>, x_dip: f32, y_dip: f32) {
    let (dtos, actions) = {
        let mut st = state_rc.borrow_mut();
        st.workspaces = st.storage.list_workspaces();
        let mut dtos = Vec::new();
        let mut actions = Vec::new();
        for (idx, ws) in st.workspaces.iter().enumerate() {
            let count = st.tabs.iter().filter(|t| t.workspace_id == ws.id).count();
            let marker = if ws.id == st.active_workspace_id {
                "● "
            } else {
                ""
            };
            let kind = if idx < 9 {
                "Switch"
            } else {
                ""
            };
            dtos.push(OverlayItemDto {
                kind,
                title: format!("{marker}{} ({count})", ws.name),
                sub: if ws.isolated {
                    "Isolated".to_string()
                } else {
                    String::new()
                },
            });
            actions.push(OverlayAction::SwitchWorkspace(ws.id));
        }
        dtos.push(OverlayItemDto {
            kind: "+",
            title: "New Workspace…".to_string(),
            sub: String::new(),
        });
        actions.push(OverlayAction::PromptNewWorkspace);

        if let Some(cur) = st
            .workspaces
            .iter()
            .find(|w| w.id == st.active_workspace_id)
        {
            if !st.is_private {
                dtos.push(OverlayItemDto {
                    kind: if cur.isolated { "✓" } else { "" },
                    title: if cur.isolated {
                        format!("Disable Isolated Profile for \"{}\"", cur.name)
                    } else {
                        format!("Isolate Cookies & Logins for \"{}\"", cur.name)
                    },
                    sub: String::new(),
                });
                actions.push(OverlayAction::ToggleWorkspaceIsolation(cur.id));
            }
            dtos.push(OverlayItemDto {
                kind: "",
                title: format!("Rename \"{}\"…", cur.name),
                sub: String::new(),
            });
            actions.push(OverlayAction::PromptRenameWorkspace);

            if st.workspaces.len() > 1 {
                dtos.push(OverlayItemDto {
                    kind: "",
                    title: format!("Delete \"{}\"", cur.name),
                    sub: String::new(),
                });
                actions.push(OverlayAction::DeleteActiveWorkspace);
            }
        }
        (dtos, actions)
    };
    show_context_menu_overlay(state_rc, x_dip, y_dip, dtos, actions);
}

fn show_autofill_overlay(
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

        let unlocked = st.vault.is_unlocked();
        let mut dtos = Vec::new();
        let mut actions = Vec::new();
        for r in recs.into_iter().take(5) {
            let host = r
                .origin
                .trim_start_matches("https://")
                .trim_start_matches("http://");
            dtos.push(OverlayItemDto {
                kind: if unlocked { "Fill" } else { "Unlock" },
                title: if r.username.is_empty() {
                    "(saved login)".to_string()
                } else {
                    r.username
                },
                sub: if unlocked {
                    format!("Autofill login · {host}")
                } else {
                    format!("Unlock with Windows Hello · {host}")
                },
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
        };
        st.overlay_ui.hover = None;
        (st.overlay_hwnd, rect)
    };

    show_omnibox_dropdown(ov_hwnd, rect);
}

fn execute_gesture_action(
    state_rc: &Rc<RefCell<AppState>>,
    action: GestureAction,
    context: GestureContextPayload,
) {
    match action {
        GestureAction::GoBack => handle_event(state_rc, AppEvent::GoBack),
        GestureAction::GoForward => handle_event(state_rc, AppEvent::GoForward),
        GestureAction::Reload => handle_event(state_rc, AppEvent::Reload),
        GestureAction::Stop => handle_event(state_rc, AppEvent::Stop),
        GestureAction::NewTab => handle_event(
            state_rc,
            AppEvent::NewTab {
                url: NEWTAB_URL.to_string(),
                activate: true,
            },
        ),
        GestureAction::CloseTab => handle_event(state_rc, AppEvent::CloseTab(None)),
        GestureAction::MinimizeWindow => handle_event(state_rc, AppEvent::WindowMinimize),
        GestureAction::OpenLinkTab => {
            if !context.url.is_empty() {
                handle_event(
                    state_rc,
                    AppEvent::NewTab {
                        url: context.url,
                        activate: true,
                    },
                );
            }
        }
        GestureAction::OpenLinkBgTab => {
            if !context.url.is_empty() {
                handle_event(
                    state_rc,
                    AppEvent::NewTab {
                        url: context.url,
                        activate: false,
                    },
                );
            }
        }
        GestureAction::OpenLinkNewWindow => {
            if !context.url.is_empty() {
                let _ = crate::window::open_in_process_window(crate::window::WindowLaunchConfig {
                    initial_url: context.url,
                    has_explicit_url: true,
                    is_private: false,
                    force_new_window: true,
                    restore_window_id: None,
                    initial_pos: None,
                });
            }
        }
        GestureAction::SearchTextTab => {
            if !context.text.is_empty() {
                handle_event(
                    state_rc,
                    AppEvent::NewTab {
                        url: google_search_url(&context.text),
                        activate: true,
                    },
                );
            }
        }
        GestureAction::SearchTextBgTab => {
            if !context.text.is_empty() {
                handle_event(
                    state_rc,
                    AppEvent::NewTab {
                        url: google_search_url(&context.text),
                        activate: false,
                    },
                );
            }
        }
        GestureAction::OpenImageTab => {
            if !context.url.is_empty() {
                handle_event(
                    state_rc,
                    AppEvent::NewTab {
                        url: context.url,
                        activate: true,
                    },
                );
            }
        }
        GestureAction::OpenImageBgTab => {
            if !context.url.is_empty() {
                handle_event(
                    state_rc,
                    AppEvent::NewTab {
                        url: context.url,
                        activate: false,
                    },
                );
            }
        }
        GestureAction::ReopenClosedTab => handle_event(state_rc, AppEvent::ReopenClosedTab),
        GestureAction::PrevTab => handle_event(state_rc, AppEvent::CycleTab(-1)),
        GestureAction::NextTab => handle_event(state_rc, AppEvent::CycleTab(1)),
        GestureAction::DuplicateTab => {
            let cur_url = {
                let st = state_rc.borrow();
                st.tabs
                    .iter()
                    .find(|t| t.id == st.active_tab_id)
                    .map(|t| t.url.clone())
            };
            if let Some(url) = cur_url {
                handle_event(state_rc, AppEvent::NewTab { url, activate: true });
            }
        }
        GestureAction::CopyLink => {
            if !context.url.is_empty() {
                let cleaned = if state_rc.borrow().config.strip_tracking_params {
                    strip_tracking_params(&context.url).unwrap_or(context.url)
                } else {
                    context.url
                };
                handle_event(state_rc, AppEvent::CopyText(cleaned));
            }
        }
        GestureAction::CopyText => {
            if !context.text.is_empty() {
                handle_event(state_rc, AppEvent::CopyText(context.text));
            }
        }
    }
}

fn active_webview(state_rc: &Rc<RefCell<AppState>>) -> Option<ICoreWebView2> {
    let st = state_rc.borrow();
    st.tabs
        .iter()
        .find(|t| t.id == st.active_tab_id)
        .and_then(|t| t.webview.clone())
}

fn record_tab_active(tab_mru: &mut Vec<u64>, tab_id: u64) {
    tab_mru.retain(|&id| id != tab_id);
    tab_mru.push(tab_id);
}

fn pick_next_active_tab(remaining_ids: &[u64], closed_idx: usize, tab_mru: &[u64]) -> Option<u64> {
    if remaining_ids.is_empty() {
        return None;
    }
    if let Some(&mru_id) = tab_mru.iter().rev().find(|id| remaining_ids.contains(id)) {
        return Some(mru_id);
    }
    let fallback_idx = closed_idx.saturating_sub(1).min(remaining_ids.len() - 1);
    Some(remaining_ids[fallback_idx])
}

static FAVICON_FETCHED: Mutex<Option<std::collections::HashSet<String>>> = Mutex::new(None);

fn spawn_favicon_fetch(host: String, url: String) {
    let clean_host = host.trim().to_ascii_lowercase();
    if clean_host.is_empty() || (!url.starts_with("http://") && !url.starts_with("https://")) {
        return;
    }
    if let Ok(mut guard) = FAVICON_FETCHED.lock() {
        let set = guard.get_or_insert_with(std::collections::HashSet::new);
        if !set.insert(clean_host.clone()) {
            return;
        }
    } else {
        return;
    }

    std::thread::spawn(move || {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let out = Command::new("curl.exe")
            .creation_flags(CREATE_NO_WINDOW)
            .args([
                "--max-time",
                "6",
                "-fsSL",
                "--max-filesize",
                "65536",
                "-A",
                "Mozilla/5.0",
                &url,
            ])
            .output();
        let Ok(out) = out else { return };
        if !out.status.success() || out.stdout.is_empty() || out.stdout.len() > 65536 {
            return;
        }
        let bytes = &out.stdout;
        let mime = if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
            "image/png"
        } else if bytes.starts_with(&[0x00, 0x00, 0x01, 0x00]) {
            "image/x-icon"
        } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
            "image/jpeg"
        } else if bytes.starts_with(b"GIF8") {
            "image/gif"
        } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
            "image/webp"
        } else if bytes.iter().take(64).any(|&b| b == b'<')
            && String::from_utf8_lossy(&bytes[..bytes.len().min(256)])
                .to_ascii_lowercase()
                .contains("<svg")
        {
            "image/svg+xml"
        } else {
            return;
        };
        let b64 = encode_base64(bytes);
        let data_uri = format!("data:{mime};base64,{b64}");
        enqueue_bg_event(BgEvent::FaviconCached {
            host: clean_host,
            data_uri,
        });
    });
}

fn copy_png_to_clipboard(png_bytes: &[u8], saved_path: Option<&std::path::Path>) {
    let owned_bytes = if saved_path.is_some() {
        None
    } else {
        Some(png_bytes.to_vec())
    };
    let saved = saved_path.map(|p| p.to_path_buf());
    std::thread::spawn(move || {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let (path, cleanup) = if let Some(p) = saved {
            (p, false)
        } else if let Some(bytes) = owned_bytes {
            let p = std::env::temp_dir().join(format!(
                "edgey-clip-{}.png",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or(0)
            ));
            if std::fs::write(&p, &bytes).is_err() {
                return;
            }
            (p, true)
        } else {
            return;
        };
        let escaped = path.to_string_lossy().replace('\'', "''");
        let ps = format!(
            "Add-Type -AssemblyName System.Windows.Forms,System.Drawing; \
             $p = '{escaped}'; \
             $bytes = [System.IO.File]::ReadAllBytes($p); \
             $img = [System.Drawing.Image]::FromStream((New-Object System.IO.MemoryStream(,$bytes))); \
             $data = New-Object System.Windows.Forms.DataObject; \
             $data.SetImage($img); \
             $data.SetData('PNG', (New-Object System.IO.MemoryStream(,$bytes))); \
             [System.Windows.Forms.Clipboard]::SetDataObject($data, $true); \
             $img.Dispose();"
        );
        let _ = Command::new("powershell.exe")
            .creation_flags(CREATE_NO_WINDOW)
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-STA",
                "-WindowStyle",
                "Hidden",
                "-Command",
                &ps,
            ])
            .status();
        if cleanup {
            let _ = std::fs::remove_file(&path);
        }
    });
}

fn copy_to_clipboard(text: &str) {
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
    };
    use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};

    const CF_UNICODETEXT: u32 = 13;
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let byte_len = wide.len() * std::mem::size_of::<u16>();

    unsafe {
        if OpenClipboard(None).is_err() {
            return;
        }
        let _ = EmptyClipboard();
        if let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, byte_len) {
            let ptr = GlobalLock(hmem) as *mut u16;
            if !ptr.is_null() {
                std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
                let _ = GlobalUnlock(hmem);
                let _ = SetClipboardData(CF_UNICODETEXT, Some(HANDLE(hmem.0)));
            }
        }
        let _ = CloseClipboard();
    }
}

fn show_qr_overlay(state_rc: &Rc<RefCell<AppState>>) {
    let (ov_hwnd, rect) = {
        let mut st = state_rc.borrow_mut();
        let url = st
            .tabs
            .iter()
            .find(|t| t.id == st.active_tab_id)
            .map(|t| t.url.clone())
            .unwrap_or_default();
        if url.is_empty() || url.starts_with("edgey://") {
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

fn show_group_menu(state_rc: &Rc<RefCell<AppState>>, gid: i64, x_dip: f32, y_dip: f32) {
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

pub struct PendingAgentTabWait {
    tab_id: u64,
    rpc: std::sync::Arc<crate::agent::AgentRpcRequest>,
    wait_for_load: bool,
    deadline: Instant,
}

pub struct PendingAgentNavWait {
    tab_id: u64,
    rpc: std::sync::Arc<crate::agent::AgentRpcRequest>,
    deadline: Instant,
}

fn set_agent_status(state_rc: &Rc<RefCell<AppState>>, text: impl Into<String>) {
    {
        let mut st = state_rc.borrow_mut();
        st.agent_status_text = text.into();
        st.agent_status_until = Some(Instant::now() + std::time::Duration::from_secs(4));
    }
    push_chrome_state(state_rc);
}

fn resolve_agent_workspace(
    st: &mut AppState,
    ws_spec: Option<&str>,
    create_if_missing: bool,
) -> Result<(i64, String), String> {
    let Some(raw) = ws_spec.map(str::trim).filter(|s| !s.is_empty()) else {
        let name = st
            .workspaces
            .iter()
            .find(|w| w.id == st.active_workspace_id)
            .map(|w| w.name.clone())
            .unwrap_or_else(|| "Main".to_string());
        return Ok((st.active_workspace_id, name));
    };

    if let Ok(id) = raw.parse::<i64>() {
        if let Some(ws) = st.workspaces.iter().find(|w| w.id == id) {
            return Ok((ws.id, ws.name.clone()));
        }
    }
    if let Some(ws) = st
        .workspaces
        .iter()
        .find(|w| w.name.eq_ignore_ascii_case(raw))
    {
        return Ok((ws.id, ws.name.clone()));
    }
    if create_if_missing {
        let ws = st.storage.create_workspace(raw);
        if ws.id > 0 {
            st.workspaces = st.storage.list_workspaces();
            return Ok((ws.id, ws.name));
        }
        return Err(format!("Failed to create workspace '{raw}'."));
    }
    Err(format!(
        "Workspace '{raw}' not found. Pass create_workspace: true to create it."
    ))
}

fn get_agent_tab_webview(
    state_rc: &Rc<RefCell<AppState>>,
    tab_id: u64,
) -> Result<(ICoreWebView2, String, String), String> {
    let st = state_rc.borrow();
    let Some(tab) = st.tabs.iter().find(|t| t.id == tab_id) else {
        return Err(format!("Tab {tab_id} not found."));
    };
    if !tab.agent_accessible {
        return Err(format!(
            "Tab {tab_id} is not shared with AI agents. Only agent-opened or explicitly shared tabs can be accessed."
        ));
    }
    if tab.url.starts_with("edgey://") {
        return Err("Internal edgey:// pages are blocked from AI agent access.".to_string());
    }
    let Some(ref wv) = tab.webview else {
        return Err(format!("Tab {tab_id} webview is still initializing."));
    };
    Ok((wv.clone(), tab.url.clone(), tab.title.clone()))
}

fn resolve_pending_agent_tab_waits(state_rc: &Rc<RefCell<AppState>>, tab_id: u64, is_load: bool) {
    let resolved: Vec<(PendingAgentTabWait, serde_json::Value)> = {
        let mut st = state_rc.borrow_mut();
        let info = st.tabs.iter().find(|t| t.id == tab_id).map(|t| {
            let ws_name = st
                .workspaces
                .iter()
                .find(|w| w.id == t.workspace_id)
                .map(|w| w.name.clone())
                .unwrap_or_else(|| "Main".to_string());
            serde_json::json!({
                "tab_id": t.id,
                "workspace_id": t.workspace_id,
                "workspace_name": ws_name,
                "url": t.url,
                "title": t.title,
                "viewport": { "width": t.agent_viewport.0, "height": t.agent_viewport.1 },
            })
        });
        let Some(info) = info else { return };
        let mut ready = Vec::new();
        let mut keep = Vec::new();
        for w in st.pending_agent_tab_waits.drain(..) {
            if w.tab_id == tab_id && (is_load || !w.wait_for_load) {
                ready.push((w, info.clone()));
            } else {
                keep.push(w);
            }
        }
        st.pending_agent_tab_waits = keep;
        ready
    };
    for (w, info) in resolved {
        w.rpc.reply_ok(info);
    }
}

fn resolve_pending_agent_nav_waits(state_rc: &Rc<RefCell<AppState>>, tab_id: u64) {
    let resolved: Vec<(PendingAgentNavWait, serde_json::Value)> = {
        let mut st = state_rc.borrow_mut();
        let info = st.tabs.iter().find(|t| t.id == tab_id).map(|t| {
            serde_json::json!({
                "tab_id": t.id,
                "url": t.url,
                "title": t.title,
            })
        });
        let Some(info) = info else { return };
        let mut ready = Vec::new();
        let mut keep = Vec::new();
        for w in st.pending_agent_nav_waits.drain(..) {
            if w.tab_id == tab_id {
                ready.push((w, info.clone()));
            } else {
                keep.push(w);
            }
        }
        st.pending_agent_nav_waits = keep;
        ready
    };
    for (w, info) in resolved {
        w.rpc.reply_ok(info);
    }
}

fn expire_agent_waits(state_rc: &Rc<RefCell<AppState>>) {
    let now = Instant::now();
    let (expired_tabs, expired_navs) = {
        let mut st = state_rc.borrow_mut();
        let mut et = Vec::new();
        let mut kt = Vec::new();
        for w in st.pending_agent_tab_waits.drain(..) {
            if now >= w.deadline {
                et.push(w);
            } else {
                kt.push(w);
            }
        }
        st.pending_agent_tab_waits = kt;

        let mut en = Vec::new();
        let mut kn = Vec::new();
        for w in st.pending_agent_nav_waits.drain(..) {
            if now >= w.deadline {
                en.push(w);
            } else {
                kn.push(w);
            }
        }
        st.pending_agent_nav_waits = kn;
        (et, en)
    };
    for w in expired_tabs {
        w.rpc.reply_err(format!("Timed out waiting for tab {} to load.", w.tab_id));
    }
    for w in expired_navs {
        w.rpc.reply_err(format!("Timed out waiting for navigation on tab {}.", w.tab_id));
    }
}

fn handle_agent_cdp_event(
    state_rc: &Rc<RefCell<AppState>>,
    tab_id: u64,
    event: &'static str,
    payload: serde_json::Value,
) {
    let mut st = state_rc.borrow_mut();
    let Some(tab) = st.tabs.iter_mut().find(|t| t.id == tab_id) else {
        return;
    };
    let ts = crate::agent::now_epoch_ms();
    match event {
        "Runtime.consoleAPICalled" => {
            let level = payload
                .get("type")
                .and_then(|v| v.as_str())
                .unwrap_or("log")
                .to_string();
            let text = payload
                .get("args")
                .and_then(|v| v.as_array())
                .map(|args| {
                    args.iter()
                        .map(|a| {
                            if let Some(s) = a.get("value").and_then(|v| v.as_str()) {
                                s.to_string()
                            } else if let Some(v) = a.get("value") {
                                v.to_string()
                            } else if let Some(d) = a.get("description").and_then(|v| v.as_str()) {
                                d.to_string()
                            } else {
                                a.get("type")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("undefined")
                                    .to_string()
                            }
                        })
                        .collect::<Vec<_>>()
                        .join(" ")
                })
                .unwrap_or_default();
            if tab.agent_console_logs.len() >= crate::agent::AGENT_LOG_CAP {
                tab.agent_console_logs.pop_front();
            }
            tab.agent_console_logs.push_back(crate::agent::AgentConsoleEntry {
                level,
                text,
                timestamp_ms: ts,
            });
        }
        "Runtime.exceptionThrown" => {
            let desc = payload
                .pointer("/exceptionDetails/exception/description")
                .or_else(|| payload.pointer("/exceptionDetails/text"))
                .and_then(|v| v.as_str())
                .unwrap_or("Uncaught exception")
                .to_string();
            if tab.agent_console_logs.len() >= crate::agent::AGENT_LOG_CAP {
                tab.agent_console_logs.pop_front();
            }
            tab.agent_console_logs.push_back(crate::agent::AgentConsoleEntry {
                level: "error".to_string(),
                text: desc,
                timestamp_ms: ts,
            });
        }
        "Network.requestWillBeSent" => {
            tab.agent_inflight_requests = tab.agent_inflight_requests.saturating_add(1);
            tab.agent_last_network_activity = Instant::now();
            let req_id = payload
                .get("requestId")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let url = payload
                .pointer("/request/url")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let method = payload
                .pointer("/request/method")
                .and_then(|v| v.as_str())
                .unwrap_or("GET")
                .to_string();
            let resource_type = payload
                .get("type")
                .and_then(|v| v.as_str())
                .unwrap_or("Other")
                .to_string();
            if tab.agent_network_requests.len() >= crate::agent::AGENT_LOG_CAP {
                tab.agent_network_requests.pop_front();
            }
            tab.agent_network_requests.push_back(crate::agent::AgentNetworkEntry {
                request_id: req_id,
                url,
                method,
                resource_type,
                status: None,
                status_text: String::new(),
                mime_type: String::new(),
                failed: false,
                error_text: String::new(),
                started_ms: ts,
                duration_ms: None,
            });
        }
        "Network.responseReceived" => {
            tab.agent_inflight_requests = tab.agent_inflight_requests.saturating_sub(1);
            tab.agent_last_network_activity = Instant::now();
            let req_id = payload.get("requestId").and_then(|v| v.as_str()).unwrap_or("");
            if let Some(entry) = tab
                .agent_network_requests
                .iter_mut()
                .rev()
                .find(|e| e.request_id == req_id)
            {
                entry.status = payload
                    .pointer("/response/status")
                    .and_then(|v| v.as_u64())
                    .map(|n| n as u16);
                entry.status_text = payload
                    .pointer("/response/statusText")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                entry.mime_type = payload
                    .pointer("/response/mimeType")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                entry.duration_ms = Some(ts.saturating_sub(entry.started_ms));
            }
        }
        "Network.loadingFailed" => {
            tab.agent_inflight_requests = tab.agent_inflight_requests.saturating_sub(1);
            tab.agent_last_network_activity = Instant::now();
            let req_id = payload.get("requestId").and_then(|v| v.as_str()).unwrap_or("");
            if let Some(entry) = tab
                .agent_network_requests
                .iter_mut()
                .rev()
                .find(|e| e.request_id == req_id)
            {
                entry.failed = true;
                entry.error_text = payload
                    .get("errorText")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Failed")
                    .to_string();
                entry.duration_ms = Some(ts.saturating_sub(entry.started_ms));
            }
        }
        _ => {}
    }
}

fn cdp_eval_json<F>(wv: &ICoreWebView2, expr: &str, await_promise: bool, on_done: F)
where
    F: FnOnce(Result<serde_json::Value, String>) + 'static,
{
    let params = serde_json::json!({
        "expression": expr,
        "returnByValue": true,
        "awaitPromise": await_promise,
        "userGesture": true,
    })
    .to_string();
    crate::webview::call_cdp_method(wv, "Runtime.evaluate", &params, move |res| match res {
        Ok(val) => {
            if let Some(ex) = val.get("exceptionDetails") {
                let msg = ex
                    .pointer("/exception/description")
                    .or_else(|| ex.get("text"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("JavaScript exception");
                on_done(Err(msg.to_string()));
                return;
            }
            let out = val
                .pointer("/result/value")
                .cloned()
                .unwrap_or(serde_json::Value::Null);
            on_done(Ok(out));
        }
        Err(e) => on_done(Err(e)),
    });
}

fn dispatch_cdp_click(wv: &ICoreWebView2, x: f64, y: f64, clicks: i32, on_done: Box<dyn FnOnce(Result<(), String>) + 'static>) {
    let wv2 = wv.clone();
    let wv3 = wv.clone();
    let mv = serde_json::json!({ "type": "mouseMoved", "x": x, "y": y }).to_string();
    crate::webview::call_cdp_method(wv, "Input.dispatchMouseEvent", &mv, move |_| {
        let down = serde_json::json!({
            "type": "mousePressed",
            "x": x, "y": y,
            "button": "left",
            "clickCount": clicks
        })
        .to_string();
        crate::webview::call_cdp_method(&wv2, "Input.dispatchMouseEvent", &down, move |_| {
            let up = serde_json::json!({
                "type": "mouseReleased",
                "x": x, "y": y,
                "button": "left",
                "clickCount": clicks
            })
            .to_string();
            crate::webview::call_cdp_method(&wv3, "Input.dispatchMouseEvent", &up, move |r| {
                on_done(r.map(|_| ()));
            });
        });
    });
}

fn dispatch_cdp_key(wv: &ICoreWebView2, spec: &str, on_done: Box<dyn FnOnce(Result<(), String>) + 'static>) {
    let ks = crate::agent::parse_key_spec(spec);
    let mut down = serde_json::json!({
        "type": if ks.text.is_some() { "keyDown" } else { "rawKeyDown" },
        "modifiers": ks.modifiers,
        "key": ks.key,
        "code": ks.code,
        "windowsVirtualKeyCode": ks.vk,
        "nativeVirtualKeyCode": ks.vk,
    });
    if let Some(ref txt) = ks.text {
        down["text"] = serde_json::Value::String(txt.clone());
    }
    let up = serde_json::json!({
        "type": "keyUp",
        "modifiers": ks.modifiers,
        "key": ks.key,
        "code": ks.code,
        "windowsVirtualKeyCode": ks.vk,
        "nativeVirtualKeyCode": ks.vk,
    })
    .to_string();
    let wv2 = wv.clone();
    crate::webview::call_cdp_method(wv, "Input.dispatchKeyEvent", &down.to_string(), move |_| {
        crate::webview::call_cdp_method(&wv2, "Input.dispatchKeyEvent", &up, move |r| {
            on_done(r.map(|_| ()));
        });
    });
}

fn show_agent_visual(
    wv: &ICoreWebView2,
    action: &str,
    label: &str,
    coords: Option<(f64, f64)>,
    rect: Option<(f64, f64, f64, f64)>,
    ripple: bool,
) {
    let js = crate::agent::build_agent_visual_js(action, label, coords, rect, ripple);
    unsafe {
        let h = windows_core::HSTRING::from(js);
        let _ = wv.ExecuteScript(&h, None);
    }
}

fn set_agent_visual_visible(wv: &ICoreWebView2, visible: bool) {
    let js = crate::agent::build_agent_visual_visibility_js(visible);
    unsafe {
        let h = windows_core::HSTRING::from(js);
        let _ = wv.ExecuteScript(&h, None);
    }
}

fn remove_agent_visual(wv: &ICoreWebView2) {
    let js = crate::agent::build_remove_agent_visual_js();
    unsafe {
        let h = windows_core::HSTRING::from(js);
        let _ = wv.ExecuteScript(&h, None);
    }
}

fn extract_visual_rect(v: &serde_json::Value) -> Option<(f64, f64, f64, f64)> {
    Some((
        v.get("rx")?.as_f64()?,
        v.get("ry")?.as_f64()?,
        v.get("rw")?.as_f64()?,
        v.get("rh")?.as_f64()?,
    ))
}

fn maybe_capture_tab_preview(state_rc: &Rc<RefCell<AppState>>, tab_id: u64, min_age_secs: u64) {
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

fn show_tab_preview_overlay(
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

fn run_agent_act(
    state_rc: &Rc<RefCell<AppState>>,
    wv: ICoreWebView2,
    tab_id: u64,
    params: serde_json::Value,
    on_done: Box<dyn FnOnce(Result<serde_json::Value, String>) + 'static>,
) {
    let action = params
        .get("action")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let ref_id = params.get("ref").and_then(|v| v.as_str()).map(str::to_string);
    let selector = params
        .get("selector")
        .and_then(|v| v.as_str())
        .map(str::to_string);

    match action.as_str() {
        "click" | "dblclick" | "hover" => {
            let clicks = if action == "dblclick" { 2 } else { 1 };
            let is_hover = action == "hover";
            if let (Some(x), Some(y)) = (
                params.get("x").and_then(|v| v.as_f64()),
                params.get("y").and_then(|v| v.as_f64()),
            ) {
                if is_hover {
                    show_agent_visual(&wv, "Hovering", "", Some((x, y)), None, false);
                    let mv = serde_json::json!({ "type": "mouseMoved", "x": x, "y": y }).to_string();
                    crate::webview::call_cdp_method(&wv, "Input.dispatchMouseEvent", &mv, move |r| {
                        on_done(r.map(|_| serde_json::json!({ "ok": true, "action": "hover", "x": x, "y": y })));
                    });
                } else {
                    let act_lbl = action.clone();
                    let verb = if clicks == 2 { "Double-clicking" } else { "Clicking" };
                    show_agent_visual(&wv, verb, "", Some((x, y)), None, true);
                    dispatch_cdp_click(&wv, x, y, clicks, Box::new(move |r| {
                        on_done(r.map(|_| serde_json::json!({ "ok": true, "action": act_lbl, "x": x, "y": y })));
                    }));
                }
                return;
            }
            let js = crate::agent::build_resolve_target_js(ref_id.as_deref(), selector.as_deref());
            let wv_c = wv.clone();
            let act_lbl = action.clone();
            cdp_eval_json(&wv, &js, false, move |res| match res {
                Ok(v) if v.get("ok").and_then(|b| b.as_bool()) == Some(true) => {
                    let x = v.get("x").and_then(|n| n.as_f64()).unwrap_or(0.0);
                    let y = v.get("y").and_then(|n| n.as_f64()).unwrap_or(0.0);
                    let rect = extract_visual_rect(&v);
                    let lbl = v.get("label").and_then(|s| s.as_str()).unwrap_or("");
                    if is_hover {
                        show_agent_visual(&wv_c, "Hovering", lbl, Some((x, y)), rect, false);
                        let mv = serde_json::json!({ "type": "mouseMoved", "x": x, "y": y }).to_string();
                        crate::webview::call_cdp_method(&wv_c, "Input.dispatchMouseEvent", &mv, move |r| {
                            on_done(r.map(|_| serde_json::json!({ "ok": true, "action": act_lbl, "x": x, "y": y })));
                        });
                    } else {
                        let verb = if clicks == 2 { "Double-clicking" } else { "Clicking" };
                        show_agent_visual(&wv_c, verb, lbl, Some((x, y)), rect, true);
                        dispatch_cdp_click(&wv_c, x, y, clicks, Box::new(move |r| {
                            on_done(r.map(|_| serde_json::json!({ "ok": true, "action": act_lbl, "x": x, "y": y })));
                        }));
                    }
                }
                Ok(v) => on_done(Err(
                    v.get("error")
                        .and_then(|e| e.as_str())
                        .unwrap_or("Target not found.")
                        .to_string(),
                )),
                Err(e) => on_done(Err(e)),
            });
        }
        "fill" => {
            let text = params.get("text").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let submit = params.get("submit").and_then(|v| v.as_bool()).unwrap_or(false);
            let js = crate::agent::build_fill_js(ref_id.as_deref(), selector.as_deref(), &text);
            let wv_c = wv.clone();
            cdp_eval_json(&wv, &js, false, move |res| match res {
                Ok(v) if v.get("ok").and_then(|b| b.as_bool()) == Some(true) => {
                    let coords = v.get("x").and_then(|n| n.as_f64()).zip(v.get("y").and_then(|n| n.as_f64()));
                    let rect = extract_visual_rect(&v);
                    let lbl = v.get("label").and_then(|s| s.as_str()).unwrap_or("");
                    show_agent_visual(&wv_c, "Typing into", lbl, coords, rect, false);
                    if submit {
                        dispatch_cdp_key(&wv_c, "Enter", Box::new(move |r| {
                            on_done(r.map(|_| serde_json::json!({ "ok": true, "action": "fill", "submitted": true })));
                        }));
                    } else {
                        on_done(Ok(serde_json::json!({ "ok": true, "action": "fill" })));
                    }
                }
                Ok(v) => on_done(Err(
                    v.get("error").and_then(|e| e.as_str()).unwrap_or("Fill failed.").to_string()
                )),
                Err(e) => on_done(Err(e)),
            });
        }
        "type" => {
            let text = params.get("text").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let submit = params.get("submit").and_then(|v| v.as_bool()).unwrap_or(false);
            show_agent_visual(&wv, "Typing", "", None, None, false);
            let ins = serde_json::json!({ "text": text }).to_string();
            let wv_c = wv.clone();
            crate::webview::call_cdp_method(&wv, "Input.insertText", &ins, move |r| {
                if let Err(e) = r {
                    on_done(Err(e));
                    return;
                }
                if submit {
                    dispatch_cdp_key(&wv_c, "Enter", Box::new(move |kr| {
                        on_done(kr.map(|_| serde_json::json!({ "ok": true, "action": "type", "submitted": true })));
                    }));
                } else {
                    on_done(Ok(serde_json::json!({ "ok": true, "action": "type" })));
                }
            });
        }
        "press_key" => {
            let key = params.get("key").and_then(|v| v.as_str()).unwrap_or("Enter");
            let key_lbl = key.to_string();
            show_agent_visual(&wv, "Pressing", &key_lbl, None, None, false);
            dispatch_cdp_key(&wv, key, Box::new(move |r| {
                on_done(r.map(|_| serde_json::json!({ "ok": true, "action": "press_key", "key": key_lbl })));
            }));
        }
        "scroll" => {
            let dx = params.get("dx").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let dy = params.get("dy").and_then(|v| v.as_f64()).unwrap_or(500.0);
            show_agent_visual(&wv, "Scrolling", "", None, None, false);
            let js = format!("(() => {{ window.scrollBy({dx}, {dy}); return {{ ok: true, x: Math.round(window.scrollX), y: Math.round(window.scrollY) }}; }})()");
            cdp_eval_json(&wv, &js, false, on_done);
        }
        "select" => {
            let text = params.get("text").and_then(|v| v.as_str()).unwrap_or("");
            let js = crate::agent::build_select_js(ref_id.as_deref(), selector.as_deref(), text);
            let wv_c = wv.clone();
            cdp_eval_json(&wv, &js, false, move |res| match res {
                Ok(v) if v.get("ok").and_then(|b| b.as_bool()) == Some(true) => {
                    let coords = v.get("x").and_then(|n| n.as_f64()).zip(v.get("y").and_then(|n| n.as_f64()));
                    let rect = extract_visual_rect(&v);
                    let lbl = v.get("label").and_then(|s| s.as_str()).unwrap_or("");
                    show_agent_visual(&wv_c, "Selecting in", lbl, coords, rect, false);
                    on_done(Ok(v));
                }
                Ok(v) => on_done(Err(
                    v.get("error").and_then(|e| e.as_str()).unwrap_or("Select failed.").to_string()
                )),
                Err(e) => on_done(Err(e)),
            });
        }
        "set_viewport" => {
            let w = params.get("width").and_then(|v| v.as_i64()).unwrap_or(1280).clamp(320, 3840) as i32;
            let h = params.get("height").and_then(|v| v.as_i64()).unwrap_or(800).clamp(240, 2160) as i32;
            {
                let mut st = state_rc.borrow_mut();
                if let Some(tab) = st.tabs.iter_mut().find(|t| t.id == tab_id) {
                    tab.agent_viewport = (w, h);
                }
            }
            layout_webviews(state_rc);
            on_done(Ok(serde_json::json!({ "ok": true, "width": w, "height": h })));
        }
        other => on_done(Err(format!("Unknown action '{other}'."))),
    }
}

fn run_agent_batch_step(
    state_rc: Rc<RefCell<AppState>>,
    wv: ICoreWebView2,
    tab_id: u64,
    steps: Vec<serde_json::Value>,
    idx: usize,
    mut results: Vec<serde_json::Value>,
    return_snapshot: bool,
    rpc: std::sync::Arc<crate::agent::AgentRpcRequest>,
) {
    if idx >= steps.len() {
        if return_snapshot {
            let js = crate::agent::build_snapshot_js(true);
            cdp_eval_json(&wv, &js, false, move |res| match res {
                Ok(val) => {
                    let snap = crate::agent::format_snapshot_text(&val, 16_000);
                    rpc.reply_ok(serde_json::json!({ "results": results, "snapshot": snap }));
                }
                Err(e) => rpc.reply_ok(serde_json::json!({ "results": results, "snapshot_error": e })),
            });
        } else {
            rpc.reply_ok(serde_json::json!({ "results": results }));
        }
        return;
    }

    let step = steps[idx].clone();
    let is_wait = step.get("wait_for").is_some()
        || step.get("action").and_then(|v| v.as_str()) == Some("wait_for");
    let state_next = state_rc.clone();
    let wv_next = wv.clone();
    let rpc_next = rpc.clone();

    let cb: Box<dyn FnOnce(Result<serde_json::Value, String>) + 'static> = Box::new(move |res| match res {
        Ok(val) => {
            results.push(val);
            run_agent_batch_step(
                state_next,
                wv_next,
                tab_id,
                steps,
                idx + 1,
                results,
                return_snapshot,
                rpc_next,
            );
        }
        Err(err) => {
            rpc_next.reply_err(format!("Batch step {idx} failed: {err}"));
        }
    });

    if is_wait {
        let sel = step.get("selector").and_then(|v| v.as_str());
        let txt = step.get("text").and_then(|v| v.as_str());
        let timeout_ms = step.get("timeout_ms").and_then(|v| v.as_u64()).unwrap_or(10_000).clamp(200, 45_000);
        let js = crate::agent::build_wait_for_js(sel, txt, timeout_ms);
        cdp_eval_json(&wv, &js, true, move |res| match res {
            Ok(v) if v.get("ok").and_then(|b| b.as_bool()) == Some(true) => cb(Ok(v)),
            Ok(v) => cb(Err(v.get("error").and_then(|e| e.as_str()).unwrap_or("Wait failed").to_string())),
            Err(e) => cb(Err(e)),
        });
    } else {
        run_agent_act(&state_rc, wv, tab_id, step, cb);
    }
}

fn handle_agent_rpc(state_rc: &Rc<RefCell<AppState>>, rpc: crate::agent::AgentRpcRequest) {
    let rpc = std::sync::Arc::new(rpc);
    let method = rpc.req.method.clone();
    let params = rpc.req.params.clone();

    let (enabled, read_only, allow_eval, allow_file_urls, paused) = {
        let st = state_rc.borrow();
        (
            st.config.agent_enabled,
            st.config.agent_read_only,
            st.config.agent_allow_eval,
            st.config.agent_allow_file_urls,
            st.agent_paused,
        )
    };

    if !enabled {
        rpc.reply_err("AI Agent MCP server is disabled in Edgey Settings.");
        return;
    }
    if paused {
        rpc.reply_err("AI Agent is currently paused by the user.");
        return;
    }

    let is_mutating = matches!(
        method.as_str(),
        "create_workspace" | "open_tab" | "close_tab" | "move_tab" | "navigate" | "act" | "batch" | "eval_js"
    );
    if read_only && is_mutating {
        rpc.reply_err(format!("Tool '{method}' is blocked because AI Agent mode is set to Read-Only."));
        return;
    }

    match method.as_str() {
        "list_workspaces" => {
            let ws_list: Vec<serde_json::Value> = {
                let mut st = state_rc.borrow_mut();
                st.workspaces = st.storage.list_workspaces();
                st.workspaces
                    .iter()
                    .map(|w| {
                        let total = st.tabs.iter().filter(|t| t.workspace_id == w.id).count();
                        let agent = st
                            .tabs
                            .iter()
                            .filter(|t| t.workspace_id == w.id && t.agent_accessible)
                            .count();
                        serde_json::json!({
                            "id": w.id,
                            "name": w.name,
                            "active": w.id == st.active_workspace_id,
                            "isolated": w.isolated,
                            "tab_count": total,
                            "agent_tab_count": agent,
                        })
                    })
                    .collect()
            };
            rpc.reply_ok(serde_json::json!({ "workspaces": ws_list }));
        }
        "create_workspace" => {
            let name = params
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if name.is_empty() {
                rpc.reply_err("Workspace name must not be empty.");
                return;
            }
            let (id, created) = {
                let mut st = state_rc.borrow_mut();
                st.workspaces = st.storage.list_workspaces();
                if let Some(existing) = st
                    .workspaces
                    .iter()
                    .find(|w| w.name.eq_ignore_ascii_case(&name))
                {
                    (existing.id, false)
                } else {
                    let ws = st.storage.create_workspace(&name);
                    st.workspaces = st.storage.list_workspaces();
                    (ws.id, true)
                }
            };
            push_chrome_state(state_rc);
            broadcast_settings_state(state_rc);
            rpc.reply_ok(serde_json::json!({ "id": id, "name": name, "created": created }));
        }
        "list_tabs" => {
            let filter_ws = params.get("workspace").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty());
            let tabs_json: Vec<serde_json::Value> = {
                let st = state_rc.borrow();
                st.tabs
                    .iter()
                    .filter(|t| t.agent_accessible)
                    .filter(|t| {
                        let Some(f) = filter_ws else { return true };
                        if let Ok(fid) = f.parse::<i64>() {
                            if t.workspace_id == fid {
                                return true;
                            }
                        }
                        st.workspaces
                            .iter()
                            .find(|w| w.id == t.workspace_id)
                            .is_some_and(|w| w.name.eq_ignore_ascii_case(f))
                    })
                    .map(|t| {
                        let ws_name = st
                            .workspaces
                            .iter()
                            .find(|w| w.id == t.workspace_id)
                            .map(|w| w.name.clone())
                            .unwrap_or_else(|| "Main".to_string());
                        serde_json::json!({
                            "tab_id": t.id,
                            "workspace_id": t.workspace_id,
                            "workspace_name": ws_name,
                            "title": t.title,
                            "url": t.url,
                            "loading": t.is_loading,
                            "owned": t.agent_owned,
                            "viewport": { "width": t.agent_viewport.0, "height": t.agent_viewport.1 },
                        })
                    })
                    .collect()
            };
            rpc.reply_ok(serde_json::json!({ "tabs": tabs_json }));
        }
        "open_tab" => {
            let raw_url = params.get("url").and_then(|v| v.as_str()).unwrap_or("");
            let url = match crate::agent::validate_agent_url(raw_url, allow_file_urls) {
                Ok(u) => u,
                Err(e) => {
                    rpc.reply_err(e);
                    return;
                }
            };
            let ws_spec = params.get("workspace").and_then(|v| v.as_str());
            let create_ws = params.get("create_workspace").and_then(|v| v.as_bool()).unwrap_or(false);
            let activate = params.get("activate").and_then(|v| v.as_bool()).unwrap_or(false);
            let vp_w = params
                .pointer("/viewport/width")
                .and_then(|v| v.as_i64())
                .unwrap_or(crate::agent::DEFAULT_AGENT_VIEWPORT.0 as i64)
                .clamp(320, 3840) as i32;
            let vp_h = params
                .pointer("/viewport/height")
                .and_then(|v| v.as_i64())
                .unwrap_or(crate::agent::DEFAULT_AGENT_VIEWPORT.1 as i64)
                .clamp(240, 2160) as i32;

            let created = {
                let mut st = state_rc.borrow_mut();
                st.workspaces = st.storage.list_workspaces();
                let (ws_id, ws_name) = match resolve_agent_workspace(&mut st, ws_spec, create_ws) {
                    Ok(pair) => pair,
                    Err(e) => {
                        drop(st);
                        rpc.reply_err(e);
                        return;
                    }
                };
                let id = next_tab_id_global();
                let title = default_title_for_url(&url);
                let mut tab = make_tab(id, ws_id, url.clone(), title, false);
                tab.agent_accessible = true;
                tab.agent_owned = true;
                tab.agent_viewport = (vp_w, vp_h);
                st.tabs.push(tab);
                if activate {
                    st.active_workspace_id = ws_id;
                    st.active_tab_id = id;
                    record_tab_active(&mut st.tab_mru, id);
                }
                st.pending_agent_tab_waits.push(PendingAgentTabWait {
                    tab_id: id,
                    rpc: rpc.clone(),
                    wait_for_load: true,
                    deadline: Instant::now() + std::time::Duration::from_secs(20),
                });
                (id, ws_name)
            };
            set_agent_status(state_rc, format!("Opening {}", extract_host(&url)));
            ensure_tab_loaded(state_rc, created.0);
            layout_webviews(state_rc);
            push_chrome_state(state_rc);
            broadcast_settings_state(state_rc);
            save_session_now(state_rc);
        }
        "close_tab" => {
            let Some(tab_id) = params.get("tab_id").and_then(|v| v.as_u64()) else {
                rpc.reply_err("Missing tab_id.");
                return;
            };
            let allowed = state_rc
                .borrow()
                .tabs
                .iter()
                .find(|t| t.id == tab_id)
                .map(|t| t.agent_accessible);
            match allowed {
                Some(true) => {
                    handle_event(state_rc, AppEvent::CloseTab(Some(tab_id)));
                    rpc.reply_ok(serde_json::json!({ "ok": true, "closed_tab_id": tab_id }));
                }
                Some(false) => rpc.reply_err(format!("Tab {tab_id} is not accessible to AI agents.")),
                None => rpc.reply_err(format!("Tab {tab_id} not found.")),
            }
        }
        "move_tab" => {
            let Some(tab_id) = params.get("tab_id").and_then(|v| v.as_u64()) else {
                rpc.reply_err("Missing tab_id.");
                return;
            };
            let ws_spec = params.get("workspace").and_then(|v| v.as_str());
            let res = {
                let mut st = state_rc.borrow_mut();
                st.workspaces = st.storage.list_workspaces();
                let target_ws = match resolve_agent_workspace(&mut st, ws_spec, false) {
                    Ok(pair) => pair,
                    Err(e) => {
                        drop(st);
                        rpc.reply_err(e);
                        return;
                    }
                };
                if let Some(tab) = st.tabs.iter_mut().find(|t| t.id == tab_id) {
                    if !tab.agent_accessible {
                        Err(format!("Tab {tab_id} is not accessible to AI agents."))
                    } else {
                        tab.workspace_id = target_ws.0;
                        Ok(target_ws)
                    }
                } else {
                    Err(format!("Tab {tab_id} not found."))
                }
            };
            match res {
                Ok((ws_id, ws_name)) => {
                    push_chrome_state(state_rc);
                    broadcast_settings_state(state_rc);
                    save_session_now(state_rc);
                    rpc.reply_ok(serde_json::json!({ "ok": true, "tab_id": tab_id, "workspace_id": ws_id, "workspace_name": ws_name }));
                }
                Err(e) => rpc.reply_err(e),
            }
        }
        "navigate" => {
            let Some(tab_id) = params.get("tab_id").and_then(|v| v.as_u64()) else {
                rpc.reply_err("Missing tab_id.");
                return;
            };
            let raw_url = params.get("url").and_then(|v| v.as_str()).unwrap_or("");
            let url = match crate::agent::validate_agent_url(raw_url, allow_file_urls) {
                Ok(u) => u,
                Err(e) => {
                    rpc.reply_err(e);
                    return;
                }
            };
            let wait_until = params.get("wait_until").and_then(|v| v.as_str()).unwrap_or("load");
            let timeout_ms = params.get("timeout_ms").and_then(|v| v.as_u64()).unwrap_or(20_000).clamp(500, 45_000);
            let (wv, _, _) = match get_agent_tab_webview(state_rc, tab_id) {
                Ok(t) => t,
                Err(e) => {
                    rpc.reply_err(e);
                    return;
                }
            };
            set_agent_status(state_rc, format!("Navigating {}", extract_host(&url)));
            show_agent_visual(&wv, "Navigating…", &extract_host(&url), None, None, false);
            if wait_until == "load" {
                state_rc.borrow_mut().pending_agent_nav_waits.push(PendingAgentNavWait {
                    tab_id,
                    rpc: rpc.clone(),
                    deadline: Instant::now() + std::time::Duration::from_millis(timeout_ms),
                });
            }
            crate::webview::navigate_tab(&wv, &url);
            if wait_until != "load" {
                rpc.reply_ok(serde_json::json!({ "ok": true, "tab_id": tab_id, "url": url }));
            }
        }
        "wait_for" => {
            let Some(tab_id) = params.get("tab_id").and_then(|v| v.as_u64()) else {
                rpc.reply_err("Missing tab_id.");
                return;
            };
            let (wv, _, _) = match get_agent_tab_webview(state_rc, tab_id) {
                Ok(t) => t,
                Err(e) => {
                    rpc.reply_err(e);
                    return;
                }
            };
            let sel = params.get("selector").and_then(|v| v.as_str());
            let txt = params.get("text").and_then(|v| v.as_str());
            let timeout_ms = params.get("timeout_ms").and_then(|v| v.as_u64()).unwrap_or(10_000).clamp(200, 45_000);
            if sel.is_none() && txt.is_none() {
                let idle_ms = params.get("network_idle_ms").and_then(|v| v.as_u64()).unwrap_or(500).clamp(100, 10_000);
                let idle_now = state_rc
                    .borrow()
                    .tabs
                    .iter()
                    .find(|t| t.id == tab_id)
                    .map(|t| t.agent_inflight_requests == 0 && t.agent_last_network_activity.elapsed().as_millis() as u64 >= idle_ms)
                    .unwrap_or(true);
                if idle_now {
                    rpc.reply_ok(serde_json::json!({ "ok": true, "network_idle": true }));
                } else {
                    let wait_js = format!("new Promise(r => setTimeout(() => r({{ ok: true, network_idle: true }}), {idle_ms}))");
                    cdp_eval_json(&wv, &wait_js, true, move |res| match res {
                        Ok(v) => rpc.reply_ok(v),
                        Err(e) => rpc.reply_err(e),
                    });
                }
                return;
            }
            let js = crate::agent::build_wait_for_js(sel, txt, timeout_ms);
            show_agent_visual(&wv, "Waiting…", "", None, None, false);
            cdp_eval_json(&wv, &js, true, move |res| match res {
                Ok(v) if v.get("ok").and_then(|b| b.as_bool()) == Some(true) => rpc.reply_ok(v),
                Ok(v) => rpc.reply_err(v.get("error").and_then(|e| e.as_str()).unwrap_or("Timed out.")),
                Err(e) => rpc.reply_err(e),
            });
        }
        "snapshot" => {
            let Some(tab_id) = params.get("tab_id").and_then(|v| v.as_u64()) else {
                rpc.reply_err("Missing tab_id.");
                return;
            };
            let (wv, url, _) = match get_agent_tab_webview(state_rc, tab_id) {
                Ok(t) => t,
                Err(e) => {
                    rpc.reply_err(e);
                    return;
                }
            };
            let interactive_only = params.get("interactive_only").and_then(|v| v.as_bool()).unwrap_or(true);
            let max_chars = params.get("max_chars").and_then(|v| v.as_u64()).unwrap_or(16_000).clamp(500, 60_000) as usize;
            set_agent_status(state_rc, format!("Reading {}", extract_host(&url)));
            show_agent_visual(&wv, "Reading page", "", None, None, false);
            let js = crate::agent::build_snapshot_js(interactive_only);
            cdp_eval_json(&wv, &js, false, move |res| match res {
                Ok(val) => rpc.reply_ok(serde_json::Value::String(crate::agent::format_snapshot_text(&val, max_chars))),
                Err(e) => rpc.reply_err(e),
            });
        }
        "extract_markdown" => {
            let Some(tab_id) = params.get("tab_id").and_then(|v| v.as_u64()) else {
                rpc.reply_err("Missing tab_id.");
                return;
            };
            let (wv, url, _) = match get_agent_tab_webview(state_rc, tab_id) {
                Ok(t) => t,
                Err(e) => {
                    rpc.reply_err(e);
                    return;
                }
            };
            let max_chars = params.get("max_chars").and_then(|v| v.as_u64()).unwrap_or(24_000).clamp(500, 100_000) as usize;
            set_agent_status(state_rc, format!("Extracting {}", extract_host(&url)));
            show_agent_visual(&wv, "Extracting text", "", None, None, false);
            let js = crate::agent::build_extract_markdown_js(max_chars);
            cdp_eval_json(&wv, &js, false, move |res| match res {
                Ok(val) => rpc.reply_ok(val),
                Err(e) => rpc.reply_err(e),
            });
        }
        "screenshot" => {
            let Some(tab_id) = params.get("tab_id").and_then(|v| v.as_u64()) else {
                rpc.reply_err("Missing tab_id.");
                return;
            };
            let (wv, url, title) = match get_agent_tab_webview(state_rc, tab_id) {
                Ok(t) => t,
                Err(e) => {
                    rpc.reply_err(e);
                    return;
                }
            };
            let full_page = params.get("full_page").and_then(|v| v.as_bool()).unwrap_or(false);
            let quality = params.get("quality").and_then(|v| v.as_u64()).unwrap_or(75).clamp(20, 100);
            let annotate = params.get("annotate_refs").and_then(|v| v.as_bool()).unwrap_or(false);
            set_agent_status(state_rc, format!("Capturing {}", extract_host(&url)));

            let cdp_params = serde_json::json!({
                "format": "jpeg",
                "quality": quality,
                "captureBeyondViewport": full_page,
            })
            .to_string();

            if annotate {
                let wv_cap = wv.clone();
                let show_js = format!(
                    "(() => {{ {}; return true; }})()",
                    crate::agent::build_annotate_refs_js(true)
                );
                set_agent_visual_visible(&wv, false);
                cdp_eval_json(&wv, &show_js, false, move |_| {
                    let wv_rm = wv_cap.clone();
                    crate::webview::call_cdp_method(&wv_cap, "Page.captureScreenshot", &cdp_params, move |res| {
                        let hide_js = crate::agent::build_annotate_refs_js(false);
                        cdp_eval_json(&wv_rm, &hide_js, false, |_| {});
                        set_agent_visual_visible(&wv_rm, true);
                        match res {
                            Ok(val) => {
                                let b64 = val.get("data").and_then(|v| v.as_str()).unwrap_or("");
                                rpc.reply_ok(serde_json::json!({
                                    "__image_base64": b64,
                                    "url": url,
                                    "title": title,
                                    "annotated": true
                                }));
                            }
                            Err(e) => rpc.reply_err(e),
                        }
                    });
                });
            } else {
                let wv_restore = wv.clone();
                set_agent_visual_visible(&wv, false);
                crate::webview::call_cdp_method(&wv, "Page.captureScreenshot", &cdp_params, move |res| {
                    set_agent_visual_visible(&wv_restore, true);
                    match res {
                        Ok(val) => {
                            let b64 = val.get("data").and_then(|v| v.as_str()).unwrap_or("");
                            rpc.reply_ok(serde_json::json!({
                                "__image_base64": b64,
                                "url": url,
                                "title": title,
                            }));
                        }
                        Err(e) => rpc.reply_err(e),
                    }
                });
            }
        }
        "act" => {
            let Some(tab_id) = params.get("tab_id").and_then(|v| v.as_u64()) else {
                rpc.reply_err("Missing tab_id.");
                return;
            };
            let (wv, _, _) = match get_agent_tab_webview(state_rc, tab_id) {
                Ok(t) => t,
                Err(e) => {
                    rpc.reply_err(e);
                    return;
                }
            };
            let act_lbl = params.get("action").and_then(|v| v.as_str()).unwrap_or("act");
            set_agent_status(state_rc, format!("Action: {act_lbl}"));
            run_agent_act(
                state_rc,
                wv,
                tab_id,
                params,
                Box::new(move |res| match res {
                    Ok(v) => rpc.reply_ok(v),
                    Err(e) => rpc.reply_err(e),
                }),
            );
        }
        "batch" => {
            let Some(tab_id) = params.get("tab_id").and_then(|v| v.as_u64()) else {
                rpc.reply_err("Missing tab_id.");
                return;
            };
            let (wv, _, _) = match get_agent_tab_webview(state_rc, tab_id) {
                Ok(t) => t,
                Err(e) => {
                    rpc.reply_err(e);
                    return;
                }
            };
            let steps = params
                .get("steps")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            if steps.is_empty() {
                rpc.reply_err("Batch steps must not be empty.");
                return;
            }
            let return_snapshot = params.get("return_snapshot").and_then(|v| v.as_bool()).unwrap_or(false);
            set_agent_status(state_rc, format!("Batch ({} steps)", steps.len()));
            run_agent_batch_step(state_rc.clone(), wv, tab_id, steps, 0, Vec::new(), return_snapshot, rpc);
        }
        "eval_js" => {
            if !allow_eval {
                rpc.reply_err("eval_js is disabled in Edgey AI Agent settings.");
                return;
            }
            let Some(tab_id) = params.get("tab_id").and_then(|v| v.as_u64()) else {
                rpc.reply_err("Missing tab_id.");
                return;
            };
            let (wv, _, _) = match get_agent_tab_webview(state_rc, tab_id) {
                Ok(t) => t,
                Err(e) => {
                    rpc.reply_err(e);
                    return;
                }
            };
            let expr = params.get("expression").and_then(|v| v.as_str()).unwrap_or("");
            if expr.trim().is_empty() {
                rpc.reply_err("Expression must not be empty.");
                return;
            }
            cdp_eval_json(&wv, expr, true, move |res| match res {
                Ok(v) => rpc.reply_ok(serde_json::json!({ "result": v })),
                Err(e) => rpc.reply_err(e),
            });
        }
        "get_console_logs" => {
            let Some(tab_id) = params.get("tab_id").and_then(|v| v.as_u64()) else {
                rpc.reply_err("Missing tab_id.");
                return;
            };
            let level = params.get("level").and_then(|v| v.as_str()).map(|s| s.to_ascii_lowercase());
            let clear = params.get("clear").and_then(|v| v.as_bool()).unwrap_or(false);
            let logs = {
                let mut st = state_rc.borrow_mut();
                let Some(tab) = st.tabs.iter_mut().find(|t| t.id == tab_id) else {
                    rpc.reply_err(format!("Tab {tab_id} not found."));
                    return;
                };
                if !tab.agent_accessible {
                    rpc.reply_err(format!("Tab {tab_id} is not accessible to AI agents."));
                    return;
                }
                let out: Vec<_> = tab
                    .agent_console_logs
                    .iter()
                    .filter(|l| level.as_deref().is_none_or(|f| l.level.eq_ignore_ascii_case(f)))
                    .cloned()
                    .collect();
                if clear {
                    tab.agent_console_logs.clear();
                }
                out
            };
            rpc.reply_ok(serde_json::json!({ "logs": logs }));
        }
        "get_network_requests" => {
            let Some(tab_id) = params.get("tab_id").and_then(|v| v.as_u64()) else {
                rpc.reply_err("Missing tab_id.");
                return;
            };
            let filter = params.get("filter").and_then(|v| v.as_str()).map(|s| s.to_ascii_lowercase());
            let failed_only = params.get("failed_only").and_then(|v| v.as_bool()).unwrap_or(false);
            let clear = params.get("clear").and_then(|v| v.as_bool()).unwrap_or(false);
            let reqs = {
                let mut st = state_rc.borrow_mut();
                let Some(tab) = st.tabs.iter_mut().find(|t| t.id == tab_id) else {
                    rpc.reply_err(format!("Tab {tab_id} not found."));
                    return;
                };
                if !tab.agent_accessible {
                    rpc.reply_err(format!("Tab {tab_id} is not accessible to AI agents."));
                    return;
                }
                let out: Vec<_> = tab
                    .agent_network_requests
                    .iter()
                    .filter(|r| !failed_only || r.failed || r.status.is_some_and(|s| s >= 400))
                    .filter(|r| filter.as_deref().is_none_or(|f| r.url.to_ascii_lowercase().contains(f)))
                    .cloned()
                    .collect();
                if clear {
                    tab.agent_network_requests.clear();
                }
                out
            };
            rpc.reply_ok(serde_json::json!({ "requests": reqs }));
        }
        other => {
            rpc.reply_err(format!("Unknown MCP tool '{other}'."));
        }
    }
}

fn show_agent_pill_menu(state_rc: &Rc<RefCell<AppState>>, x_dip: f32, y_dip: f32) {
    let (dtos, actions) = {
        let st = state_rc.borrow();
        let mut dtos = Vec::new();
        let mut actions = Vec::new();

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

fn maybe_snapshot_session_cookies(state_rc: &Rc<RefCell<AppState>>, min_interval_secs: u64) {
    let target = {
        let Ok(mut st) = state_rc.try_borrow_mut() else {
            return;
        };
        if st.is_private || st.last_cookie_snapshot.elapsed().as_secs() < min_interval_secs {
            return;
        }
        st.last_cookie_snapshot = Instant::now();
        st.tabs.iter().find_map(|t| t.webview.clone())
    };
    if let Some(wv) = target {
        crate::webview::snapshot_session_cookies_async(&wv);
    }
}

fn maybe_apply_video_resume(state_rc: &Rc<RefCell<AppState>>, tab_id: u64) {
    let resume = {
        let Ok(st) = state_rc.try_borrow() else {
            return;
        };
        if st.is_private {
            return;
        }
        let Some(tab) = st.tabs.iter().find(|t| t.id == tab_id) else {
            return;
        };
        if crate::storage::url_has_explicit_timestamp(&tab.url) {
            return;
        }
        let Some(key) = crate::storage::normalize_video_key(&tab.url) else {
            return;
        };
        let Some(secs) = st.storage.get_video_resume(&key) else {
            return;
        };
        if secs < 5 {
            return;
        }
        tab.webview.clone().map(|wv| (wv, secs))
    };
    if let Some((wv, secs)) = resume {
        crate::webview::apply_video_resume(&wv, secs);
    }
}

fn sync_fullscreen_state(state_rc: &Rc<RefCell<AppState>>) {
    let (hwnd, want_fs, prev_saved) = {
        let mut st = state_rc.borrow_mut();
        let want = st.browser_fullscreen || st.html_fullscreen_tab_id == Some(st.active_tab_id);
        let prev = if !want {
            st.pre_fullscreen_state.take()
        } else {
            None
        };
        (st.hwnd, want, prev)
    };

    if want_fs {
        hide_overlay_if_open(state_rc);
        if let Some(saved) = crate::window::enter_window_fullscreen(hwnd) {
            state_rc.borrow_mut().pre_fullscreen_state = Some(saved);
        }
    } else if let Some(prev) = prev_saved {
        crate::window::exit_window_fullscreen(hwnd, prev);
    }
    layout_webviews(state_rc);
}

fn action_keeps_menu_open(act: &OverlayAction, kind: ActiveMenuKind) -> bool {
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

fn action_transitions_overlay(act: &OverlayAction) -> bool {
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
    fn close_returns_to_most_recently_active_tab() {
        let mut mru = Vec::new();
        record_tab_active(&mut mru, 1);
        record_tab_active(&mut mru, 3);
        record_tab_active(&mut mru, 2);
        assert_eq!(mru, vec![1, 3, 2]);

        record_tab_active(&mut mru, 1);
        assert_eq!(mru, vec![3, 2, 1]);

        mru.retain(|&id| id != 1);
        assert_eq!(pick_next_active_tab(&[2, 3], 0, &mru), Some(2));

        mru.retain(|&id| id != 2);
        assert_eq!(pick_next_active_tab(&[3], 0, &mru), Some(3));
    }

    #[test]
    fn close_falls_back_to_neighbor_when_no_mru_matches() {
        let mru: Vec<u64> = Vec::new();
        assert_eq!(pick_next_active_tab(&[10, 11, 12], 2, &mru), Some(11));
        assert_eq!(pick_next_active_tab(&[10, 11, 12], 0, &mru), Some(10));
        assert_eq!(pick_next_active_tab(&[], 0, &mru), None);
    }

    #[test]
    fn mru_ignores_stale_closed_ids() {
        let mru = vec![1, 99, 3, 88];
        assert_eq!(pick_next_active_tab(&[1, 2, 3], 1, &mru), Some(3));
    }

    #[test]
    fn bg_event_delivers_from_worker_thread() {
        // Ensure clean slate for this test
        if let Ok(mut q) = BG_EVENTS.lock() {
            q.clear();
        }
        std::thread::spawn(|| {
            enqueue_bg_event(BgEvent::VaultAuthCompleted {
                ok: true,
                pending_action: PendingVaultAction::JustUnlock,
            });
        })
        .join()
        .unwrap();

        let popped = BG_EVENTS.lock().unwrap().pop_front();
        assert!(matches!(
            popped,
            Some(BgEvent::VaultAuthCompleted {
                ok: true,
                pending_action: PendingVaultAction::JustUnlock
            })
        ));
    }

    #[test]
    fn overlay_action_keeps_overlay() {
        assert!(action_transitions_overlay(&OverlayAction::PromptNewWorkspace));
        assert!(action_transitions_overlay(&OverlayAction::PromptRenameWorkspace));
        assert!(action_transitions_overlay(&OverlayAction::OpenFind));
        assert!(!action_transitions_overlay(&OverlayAction::SwitchWorkspace(1)));
        assert!(!action_transitions_overlay(&OverlayAction::NewTab));
        assert!(!action_transitions_overlay(&OverlayAction::CopyText("x".into())));
    }

    #[test]
    fn multi_window_scope_and_event_routing() {
        let h1 = HWND(0x1111 as *mut _);
        let h2 = HWND(0x2222 as *mut _);
        let ov1 = HWND(0x3333 as *mut _);
        OVERLAY_TO_MAIN.with(|m| {
            m.borrow_mut().insert(ov1.0 as isize, h1.0 as isize);
        });
        assert_eq!(main_hwnd_for_overlay(ov1).map(|h| h.0 as isize), Some(h1.0 as isize));

        {
            let _g1 = enter_window_scope(h1);
            assert_eq!(CURRENT_HWND.with(|c| c.get()), h1.0 as isize);
            {
                let _g2 = enter_window_scope(h2);
                assert_eq!(CURRENT_HWND.with(|c| c.get()), h2.0 as isize);
            }
            assert_eq!(CURRENT_HWND.with(|c| c.get()), h1.0 as isize);
        }
        assert_eq!(CURRENT_HWND.with(|c| c.get()), 0);

        let id_a = next_tab_id_global();
        let id_b = next_tab_id_global();
        assert_ne!(id_a, id_b);

        OVERLAY_TO_MAIN.with(|m| {
            m.borrow_mut().remove(&(ov1.0 as isize));
        });
    }

    #[test]
    fn resolve_explorer_reveal_target_handles_files_dirs_and_missing() {
        let base = std::env::temp_dir().join(format!(
            "edgey_reveal_test_{}",
            std::process::id()
        ));
        let fallback = base.join("Downloads");
        let sub_dir = fallback.join("folder with spaces");
        let file_path = sub_dir.join("my file.zip");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&sub_dir).unwrap();
        std::fs::write(&file_path, b"hi").unwrap();

        assert_eq!(
            resolve_explorer_reveal_target(&format!("  \"{}\"  ", file_path.display()), &fallback),
            Some(ExplorerRevealTarget::SelectFile(file_path.clone()))
        );
        assert_eq!(
            resolve_explorer_reveal_target(&sub_dir.to_string_lossy(), &fallback),
            Some(ExplorerRevealTarget::OpenDir(sub_dir.clone()))
        );
        let missing = sub_dir.join("deleted.zip");
        assert_eq!(
            resolve_explorer_reveal_target(&missing.to_string_lossy(), &fallback),
            Some(ExplorerRevealTarget::OpenDir(sub_dir.clone()))
        );
        assert_eq!(
            resolve_explorer_reveal_target("", &fallback),
            Some(ExplorerRevealTarget::OpenDir(fallback.clone()))
        );
        assert_eq!(
            resolve_explorer_reveal_target("Z:\\definitely_missing_edgey_path\\x.bin", &fallback),
            Some(ExplorerRevealTarget::OpenDir(fallback.clone()))
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn bg_open_hint_is_consumed_once() {
        LAST_BG_OPEN_HINT_MS.store(0, Ordering::SeqCst);
        assert!(!consume_bg_open_hint(1200));
        mark_bg_open_hint();
        assert!(consume_bg_open_hint(1200));
        assert!(!consume_bg_open_hint(1200));
    }

    #[test]
    fn dev_menu_keeps_open_only_for_toggle_and_cycle_actions() {
        assert!(action_keeps_menu_open(
            &OverlayAction::CycleTabColorScheme,
            ActiveMenuKind::DevMore
        ));
        assert!(action_keeps_menu_open(
            &OverlayAction::CycleTabCpuThrottle,
            ActiveMenuKind::DevMore
        ));
        assert!(action_keeps_menu_open(
            &OverlayAction::ToggleTabViewportFrame,
            ActiveMenuKind::DevHud
        ));
        assert!(action_keeps_menu_open(
            &OverlayAction::ToggleTabTouchEmulation,
            ActiveMenuKind::DevMore
        ));
        assert!(action_keeps_menu_open(
            &OverlayAction::ToggleTabDisableCache,
            ActiveMenuKind::DevMore
        ));
        assert!(!action_keeps_menu_open(
            &OverlayAction::CaptureScreenshot {
                full_page: false,
                save_to_file: false,
            },
            ActiveMenuKind::DevMore
        ));
        assert!(!action_keeps_menu_open(
            &OverlayAction::ResetTabDevOverrides,
            ActiveMenuKind::DevMore
        ));
        assert!(!action_keeps_menu_open(
            &OverlayAction::CycleTabColorScheme,
            ActiveMenuKind::None
        ));
    }

    #[test]
    fn split_view_ratio_clamping_and_rects() {
        let sv = SplitViewState {
            left_tab_id: 1,
            right_tab_id: 2,
            ratio: 0.95,
        };
        let clamped = sv.ratio.clamp(0.20, 0.80);
        assert_eq!(clamped, 0.80);
        assert_eq!(0.05f32.clamp(0.20, 0.80), 0.20);
        assert_eq!(sv.left_tab_id, 1);
        assert_eq!(sv.right_tab_id, 2);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ExplorerRevealTarget {
    SelectFile(PathBuf),
    OpenDir(PathBuf),
}

fn resolve_explorer_reveal_target(
    raw_path: &str,
    fallback_dir: &std::path::Path,
) -> Option<ExplorerRevealTarget> {
    let trimmed = raw_path.trim().trim_matches('"').trim();
    if !trimmed.is_empty() {
        let normalized = trimmed.replace('/', "\\");
        let p = PathBuf::from(&normalized);
        if p.is_file() {
            return Some(ExplorerRevealTarget::SelectFile(p));
        }
        if p.is_dir() {
            return Some(ExplorerRevealTarget::OpenDir(p));
        }
        for anc in p.ancestors().skip(1) {
            if !anc.as_os_str().is_empty() && anc.is_dir() {
                return Some(ExplorerRevealTarget::OpenDir(anc.to_path_buf()));
            }
        }
    }
    if fallback_dir.is_dir() {
        Some(ExplorerRevealTarget::OpenDir(fallback_dir.to_path_buf()))
    } else {
        None
    }
}
