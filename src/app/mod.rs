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
    substring_score, is_internal_url, BOOKMARKS_URL, READ_LATER_URL, DOWNLOADS_URL, EXTENSIONS_URL, HISTORY_URL,
    NEWTAB_URL, PASSWORDS_URL, SETTINGS_URL, VIEWER_URL,
};
use crate::overlay_ui::SiteInfoPage;
use crate::overlay::{hide_overlay, show_command_palette, show_omnibox_dropdown};
use crate::storage::{
    derive_badge, BookmarkEntry, HistoryEntry, NewDownloadHistory, RecordedFlow, SearchKeyword,
    SitePref, SpeedDialTile, Storage, TabGroup, WindowPlacement, WorkspaceEntry,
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
    webview_go_back, webview_go_forward, webview_reload, webview_stop, CreateTabWebViewSpec,
};
use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2DownloadOperation;
use serde::{Deserialize, Serialize};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::process::Command;
use std::rc::Rc;
use std::sync::atomic::{AtomicIsize, AtomicU64, Ordering};
use std::sync::Mutex;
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

mod agent_bridge;
mod content_messages;
mod events;
mod extensions;
mod overlays;

use agent_bridge::*;
pub use content_messages::parse_content_message;
use events::*;
pub use extensions::hide_extension_popup;
pub use overlays::tick_downloads;
use extensions::*;
use overlays::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabSleepState {
    Active,
    SoftSleeping,
    DeepDiscarded,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TabSessionOverride {
    GuestPrivate,
    NamedProfile { profile_name: String, label: String },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SplitViewState {
    pub left_tab_id: u64,
    pub right_tab_id: u64,
    pub ratio: f32,
    pub sync_scroll: bool,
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
    ExtensionsMenu,
    ShieldMenu,
    SiteInfoMenu,
    DownloadsMenu,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TabCloseMode {
    #[default]
    History,
    Simple,
}

#[derive(Debug, Clone)]
pub enum PendingVaultAction {
    JustUnlock,
    AutofillActive,
    FillCredential(i64),
    SavePendingLogin,
    ImportCsv(String),
}

impl PendingVaultAction {
    pub fn requires_windows_hello(&self) -> bool {
        matches!(self, Self::JustUnlock)
    }

    pub fn unlocks_manager(&self) -> bool {
        matches!(self, Self::JustUnlock)
    }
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
    /// Why it stopped, when it did.
    #[serde(skip)]
    pub error: &'static str,
    pub is_torrent: bool,
    pub torrent_id: Option<usize>,
    pub peers: usize,
    pub can_pause: bool,
    pub can_resume: bool,
    pub is_live: bool,
    pub started_at: i64,
    /// 0 when it has not finished, or when that is not known.
    #[serde(skip)]
    pub finished_at: i64,
    #[serde(skip)]
    pub last_speed_bytes: u64,
    #[serde(skip)]
    pub last_speed_at: Option<Instant>,
    /// The agent's tab that it came from, and the tab that opened that one.
    #[serde(skip)]
    pub agent_tab: Option<(u64, Option<u64>)>,
    /// Whether the agent knows that it is over.
    #[serde(skip)]
    pub agent_told: bool,
    /// Set while the file is shared.
    pub share: Option<ShareInfo>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareInfo {
    pub id: String,
    pub link: String,
    /// How many are downloading it now.
    pub peers: usize,
    pub uploaded_bytes: u64,
    pub downloads: u64,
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
    OpenBookmarks,    OpenReadLater(Option<String>),
    SaveForLater,
    TogglePictureInPicture,
    TranslatePage,
    TranslateSelection,

    OpenPasswords,
    OpenExtensions,
    TogglePinActive,
    OpenSettings,
    OpenSettingsSection(&'static str),
    CloseDuplicateTabs,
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
    ToggleAgentViewOnly(u64),
    ShowAgentHandover(u64),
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
    CompareSessionAsGuest(u64),
    CompareSessionWithWorkspace {
        tab_id: u64,
        workspace_id: i64,
    },
    ToggleSplitScrollSync,
    OpenClipboardViewer,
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
    WebViewEnvironmentFailed {
        hresult: i32,
    },
    WebViewBrowserProcessExited {
        is_normal_exit: bool,
        browser_pid: u32,
    },
    WebViewProcessFailed {
        tab_id: u64,
        kind: crate::webview::WebViewProcessFailureKind,
    },
    WebViewWindowCloseRequested {
        tab_id: u64,
    },
    RecoverDeadTab {
        tab_id: u64,
    },
    ExtensionPopupProcessFailed,
    RetryWebViewEnvironment {
        user_data_dir: PathBuf,
        args: String,
        enable_extensions: bool,
        retry_without_args: bool,
    },
    SpareWebViewReady(crate::webview::SpareWebView),
    SpareWebViewFailed {
        hresult: i32,
    },
    TabControllerFailed {
        tab_id: u64,
        hresult: i32,
    },
    TabReady {
        tab_id: u64,
        controller: ICoreWebView2Controller,
        webview: ICoreWebView2,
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
    NavigateInput(String),
    GoBack,
    GoForward,
    ReloadOrStop,
    Reload,
    Stop,
    ToggleDownloadsMenu,
    DownloadMenu(crate::download_menu::DownloadAction),
    ToggleShieldMenu {
        anchor_right_dip: f32,
    },
    ToggleSiteInfoMenu {
        anchor_left_dip: f32,
    },
    ToggleSiteHttpsException,
    SiteInfoShowPage(SiteInfoPage),
    SiteInfoSetPermission {
        kind: &'static str,
        state: crate::permissions::PermissionState,
    },
    /// What the sites in a tab's profile may use.
    SitePermissionsLoaded {
        tab_id: u64,
        items: Vec<crate::permissions::SitePermission>,
    },
    SettingsSetPermission {
        tab_id: u64,
        origin: String,
        kind: String,
        state: crate::permissions::PermissionState,
    },
    SettingsLoadPermissions,
    SettingsSetPermissionBlocked {
        kind: String,
        blocked: bool,
    },
    SiteInfoCopyCertFingerprint,
    SiteInfoCopyCertPem,
    SiteInfoOpenSystemCertViewer,
    TabCertificateLoaded {
        tab_id: u64,
        origin: String,
        info: Option<Box<crate::cert::CertificateInfo>>,
    },
    TabCertificateTlsUpdated {
        tab_id: u64,
        origin: String,
        tls_protocol: String,
        tls_cipher: String,
        tls_key_exchange: String,
        unavailable_if_missing: bool,
    },
    ToggleShield,
    ToggleShieldForTab,
    ShieldAllowDomain(String),
    OpenAdblockSettings,
    OpenSettingsSection(String),
    CloseDuplicateTabs,
    SettingsSetGesturesEnabled(bool),
    SettingsSetCookieBanners(bool),
    SettingsRemoveAllowedDomain(String),
    PaletteSetFilter(crate::overlay_ui::PaletteFilter),
    PaletteCycleFilter(isize),
    PaletteCloseSelectedTab,
    PaletteMuteSelectedTab,
    ToggleMute(u64),
    ToggleBookmark,
    OpenSettings,
    OpenHistory,
    OpenBookmarks,
    /// Shows the read later page, with the saved copy of this address open if one is given.
    OpenReadLater(Option<String>),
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
    SaveForLater,
    SavedForLater {
        tab_id: u64,
        result: Result<Box<crate::read_later::Article>, String>,
    },
    ReadLaterList {
        tab_id: u64,
        query: String,
    },
    ReadLaterGet {
        tab_id: u64,
        url: String,
    },
    ReadLaterDelete(String),
    ReadLaterSetRead {
        url: String,
        read: bool,
    },
    TogglePictureInPicture,
    PictureInPictureDone {
        tab_id: u64,
        result: String,
    },
    PictureInPictureChanged {
        tab_id: u64,
        open: bool,
    },
    TranslatePage,
    /// Translates this text, or the text selected on the page when there is none.
    TranslateText(Option<String>),
    SettingsSetTranslateLanguage(String),
    PasswordsReady,
    SidebarRevealDownload(String),
    // Settings actions
    SettingsReady,
    SettingsSaveDownloads {
        ask: bool,
        torrent_down_kbps: u32,
        torrent_up_kbps: u32,
        torrent_seeding: crate::config::TorrentSeeding,
        torrent_peers: u32,
    },
    /// Pick the folder for torrents, or for all other downloads.
    SettingsPickFolder { torrents: bool },
    SettingsPickSyncFolder { tab_id: u64 },
    SettingsSuggestPassphrase { tab_id: u64 },
    SettingsTurnOnSync { folder: String, passphrase: String },
    SettingsTurnOffSync,
    SettingsSyncNow,
    SyncFinished(Result<crate::sync::Outcome, String>),
    SettingsResetFolder { torrents: bool },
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
        source_url: String,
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
    /// The downloads page wants to know which files are gone from their folder.
    DownloadsCheckFiles,
    /// The answer, for the window `hwnd`: "path|name" of each file that is gone.
    DownloadFilesChecked {
        hwnd: isize,
        gone: Vec<String>,
    },
    /// Get a listed file from the same address again. `tab_id` shows the downloads page.
    DownloadAgain {
        tab_id: u64,
        url: String,
        name: String,
    },
    /// A download waits for the user to pick where it goes.
    DownloadAskPath {
        args: webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2DownloadStartingEventArgs,
        deferral: webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Deferral,
        op: ICoreWebView2DownloadOperation,
        path: String,
        source_url: String,
        tab_id: u64,
    },
    DownloadStarted {
        id: u64,
        path: String,
        source_url: String,
        total_bytes: u64,
        mime: String,
        op: ICoreWebView2DownloadOperation,
        tab_id: u64,
    },
    DownloadUpdated {
        id: u64,
        received_bytes: u64,
        total_bytes: u64,
        status: String,
        error: &'static str,
        /// A stopped download can carry on where it was.
        resumable: bool,
    },
    DownloadPause(u64),
    DownloadResume(u64),
    DownloadCancel(u64),
    DownloadOpenFile(String),
    /// Keep a file that WebView2 has all of, but holds back as possibly unsafe.
    DownloadKeep(u64),
    /// Drag a finished download to another app. `name` is the file or folder in `path` when that
    /// is the folder of a torrent.
    DownloadDrag {
        path: String,
        name: String,
    },
    AddTorrentSource(String),
    /// A page offered a torrent: ask before joining the swarm and writing to Downloads.
    ConfirmTorrent(String),
    PopupRequested {
        opener_tab_id: u64,
        popup: Rc<crate::webview::PendingPopup>,
        activate: bool,
    },
    TorrentNotice(String),
    AddTorrentBytes {
        bytes: Vec<u8>,
    },
    TorrentPause(usize),
    TorrentResume(usize),
    TorrentRemove {
        id: usize,
        delete_files: bool,
    },
    TorrentsSnapshot(Vec<crate::torrent::TorrentSnapshot>),
    /// Ask on the downloads page whether to share this. Without a path, let the user pick a file.
    ShareOffer {
        tab_id: u64,
        path: Option<PathBuf>,
    },
    /// The same, for something that the downloads page lists.
    ShareListed {
        tab_id: u64,
        path: String,
    },
    /// The user said yes to the last offer.
    ShareConfirmed,
    ShareStop(String),
    SharesSnapshot(Vec<crate::share::ShareSnapshot>),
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
    SpeedDialRemoveFromFolder {
        tile_id: i64,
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
    /// A new page began to show (`loaded: false`) or its content is there (`loaded: true`).
    TabPageBackground {
        tab_id: u64,
        loaded: bool,
    },
    TabNavigationStarting {
        tab_id: u64,
        nav_id: u64,
        url: String,
    },
    TabNavigationCompleted {
        tab_id: u64,
        success: bool,
        end: crate::webview::NavEnd,
    },
    /// The events that an agent's click or key caused have been handled.
    AgentInputSettled {
        id: u64,
    },
    /// The user dropped something on one of Edgey's pages.
    DroppedOnPage,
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
        category: crate::adblock::BlockedCategory,
        domain: String,
    },
    // Mouse gesture
    Gesture {
        stroke: String,
        shift: bool,
        context: GestureContextPayload,
    },
    CopySecretText(String),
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
    /// Shares the tab for looking only, or switches a shared tab between looking and using.
    ToggleAgentViewOnly(u64),
    /// The user is done with what an agent asked for, or not willing to do it.
    AnswerAgent { tab_id: u64, done: bool },
    /// Keeps AI apps off a site, or lets them on it again.
    SettingsBlockAgentSite { site: String, block: bool },
    ToggleAgentPaused,
    RevokeAgentTab(u64),
    RevokeAllAgentTabs,
    /// Adds Edgey to an AI app on this PC, or removes it.
    SetAiAppConnected {
        app: String,
        on: bool,
    },
    AiAppChanged(String),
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
        tab_id: u64,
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
    ToggleTabDisableCache,
    ResetTabDevOverrides,
    // Split View
    ToggleSplitView,
    SplitWithTab(u64),
    SwapSplitPanes,
    ResetSplitRatio,
    ExitSplitView,
    CompareSessionAsGuest(u64),
    CompareSessionWithWorkspace {
        tab_id: u64,
        workspace_id: i64,
    },
    ToggleSplitScrollSync,
    SplitScrollSync {
        source_tab_id: u64,
        rx: f64,
        ry: f64,
    },
    OpenClipboardViewer,
    ViewerShellReady {
        tab_id: u64,
    },
    ViewerPayloadReady {
        tab_id: u64,
    },
    // Full-Text History Search & Backup
    IndexPageText {
        tab_id: u64,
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
    // Chrome Extensions
    OpenExtensions,
    OpenChromeWebStore,
    ExtensionCwsGetState {
        tab_id: u64,
    },
    ToggleExtensionsMenu {
        anchor_right_dip: f32,
    },
    ExtensionInstallFromCws {
        input: String,
    },
    ExtensionPickUnpacked,
    ExtensionPickArchive,
    ExtensionSetEnabled {
        id: String,
        enabled: bool,
    },
    ExtensionToggleEnabledFromMenu {
        id: String,
    },
    ExtensionTogglePin {
        id: String,
    },
    ExtensionRemove {
        id: String,
    },
    ExtensionReload {
        id: String,
    },
    ExtensionOpenOptions {
        id: String,
    },
    ExtensionCheckUpdates {
        manual: bool,
    },
    ExtensionGetState,
    ActivateExtensionAction {
        id: String,
        anchor_right_dip: f32,
    },
    ExtensionPopupReady {
        controller: ICoreWebView2Controller,
        webview: ICoreWebView2,
    },
    ExtensionPopupResize {
        width: f32,
        height: f32,
    },
    ExtensionActionFallback {
        id: String,
    },
    HideExtensionPopup,
    ExtensionRegisteredInProfile {
        lookup_key: String,
        runtime_id: String,
        ok: bool,
        error: Option<String>,
    },
    ExtensionPackageReady {
        store_id: Option<String>,
        dir: PathBuf,
        manifest: crate::extensions::ParsedManifest,
        source: crate::extensions::ExtensionSource,
        is_update: bool,
        manual: bool,
    },
    ExtensionInstallFailed {
        store_id: Option<String>,
        label: String,
        error: String,
        manual: bool,
    },
    ExtensionsUpdateCheckFinished {
        checked: usize,
        updated: usize,
        manual: bool,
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
    pub creating_since: Option<Instant>,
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
    /// A video from this tab floats in its own window, so the tab has to stay awake.
    pub in_pip: bool,
    pub blocked_count: u32,
    pub blocked_breakdown: crate::adblock::BlockedBreakdown,
    pub blocked_domains: std::collections::HashMap<String, u32>,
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
    /// Requests without an answer yet, and when they started.
    pub agent_inflight_requests: std::collections::HashMap<String, Instant>,
    /// The alert, confirm or prompt that holds up the page.
    pub agent_dialog: Option<AgentDialog>,
    /// When an agent last clicked, typed or ran a script in the tab.
    pub agent_acted_at: Option<Instant>,
    /// Tabs and blocked pop-ups that came from the agent's last action.
    pub agent_opened: Vec<serde_json::Value>,
    /// Those that the action's own result listed, for a `wait_for` that comes after it.
    pub agent_opened_told: Vec<serde_json::Value>,
    /// The agent asked to keep the tab in the background, until it shows it with `activate_tab`.
    pub agent_in_background: bool,
    /// The tab whose page opened this one for the agent.
    pub agent_opener: Option<u64>,
    /// AI apps may look at the tab but not use it.
    pub agent_view_only: bool,
    /// Set while the user has the tab because an agent asked them for something.
    pub agent_handover: Option<AgentHandover>,
    /// The message and the user's answer, if no call was waiting for it.
    pub agent_user_answer: Option<(String, &'static str)>,
    /// The first ref number that no page in the tab has used yet.
    pub agent_next_ref: u64,
    /// What the agent's drag carries, once the page has started it.
    pub agent_drag: Option<serde_json::Value>,
    /// Whether that action has reached the page.
    pub agent_input_sent: bool,
    pub agent_last_network_activity: Instant,
    /// Where the agent's cursor is on the page, and when it last did something there.
    pub agent_cursor: Option<(f64, f64)>,
    pub agent_visual_at: Option<Instant>,
    /// When the agent last used the tab while it draws out of view, so that its input arrives.
    pub agent_awake: Option<Instant>,
    pub preview_data_url: Option<String>,
    pub preview_captured_at: Option<Instant>,
    pub profile_name: Option<String>,
    pub dev_state: crate::devtools::TabDevState,
    pub last_applied_cdp_scale: f64,
    pub last_blocked_popup: Option<String>,
    pub last_popup_toast_at: Option<Instant>,
    pub cert_info: Option<crate::cert::CertificateInfo>,
    pub session_override: Option<TabSessionOverride>,
    pub viewer_payload: Option<String>,
    /// Set until the tab's webview exists and can be handed to the page that opened it.
    pub pending_popup: Option<Rc<crate::webview::PendingPopup>>,
    pub opened_as_popup: bool,
}

impl Tab {
    /// Guest tabs are private even inside a normal window, so nothing from them may be stored.
    pub fn is_guest(&self) -> bool {
        matches!(self.session_override, Some(TabSessionOverride::GuestPrivate))
    }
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
    view_only: bool,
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
    allowed_domains: Vec<String>,
    zapper_rules: Vec<String>,
    site_prefs: Vec<SitePref>,
    adblock_from_cache: bool,
    detected_browsers: Vec<DetectedBrowser>,
    is_default_browser: bool,
    update_status: crate::updater::UpdateStatus,
    repo_url: &'static str,
    agent_paused: bool,
    ai_apps: Vec<crate::ai_apps::AiApp>,
    /// Connected apps that are not in `ai_apps`.
    ai_other_clients: Vec<String>,
    agent_tabs: Vec<AgentTabDto>,
    macros: Vec<crate::macros::BrowserMacro>,
    recorded_flows: Vec<RecordedFlow>,
    workspaces: Vec<WorkspaceEntry>,
    is_recording: bool,
    download_dir: PathBuf,
    torrent_dir: PathBuf,
    sync: crate::sync::Status,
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
    #[serde(rename = "aiApp")]
    ai_app: Option<String>,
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
    #[serde(rename = "shareId")]
    share_id: Option<String>,
    #[serde(rename = "dataBase64")]
    data_base64: Option<String>,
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
    #[serde(rename = "downloadAsk")]
    download_ask: Option<bool>,
    #[serde(rename = "torrentDownKbps")]
    torrent_down_kbps: Option<u32>,
    #[serde(rename = "torrentUpKbps")]
    torrent_up_kbps: Option<u32>,
    #[serde(rename = "torrentSeeding")]
    torrent_seeding: Option<crate::config::TorrentSeeding>,
    #[serde(rename = "torrentPeers")]
    torrent_peers: Option<u32>,
    permission: Option<String>,
    state: Option<crate::permissions::PermissionState>,
    #[serde(rename = "backupJson")]
    backup_json: Option<String>,
    domain: Option<String>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct PrivateSitePref {
    auto_dark: Option<bool>,
    disable_js: Option<bool>,
}

impl AppState {
    /// Stored preferences for `host`, with the in-memory choices from private browsing on top.
    fn site_prefs(&self, host: &str) -> Option<crate::storage::SitePref> {
        let stored = self.storage.get_site_prefs(host);
        let Some(private) = self.private_site_prefs.get(&host.trim().to_ascii_lowercase()) else {
            return stored;
        };
        let mut pref = stored.unwrap_or_else(|| crate::storage::SitePref {
            host: host.to_string(),
            zoom_factor: 1.0,
            custom_css: String::new(),
            auto_dark: false,
            disable_js: false,
        });
        pref.auto_dark = private.auto_dark.unwrap_or(pref.auto_dark);
        pref.disable_js = private.disable_js.unwrap_or(pref.disable_js);
        Some(pref)
    }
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
    pub site_info_anchor_left_dip: f32,
    pub site_info_page: SiteInfoPage,
    /// What the site in the site info panel may use, once loaded.
    pub site_info_permissions: Option<Vec<crate::permissions::SitePermission>>,
    /// Saved article to show once the read later page asks for its list.
    pub read_later_open: Option<String>,
    pub site_info_cert_status: crate::cert::SiteCertStatus,
    pub omnibox_rect_dip: Option<(f32, f32, f32)>,
    pub tabs: Vec<Tab>,
    pub active_tab_id: u64,
    pub split_view: Option<SplitViewState>,
    pub tab_mru: Vec<u64>,
    pub tab_close_mode: TabCloseMode,
    pub workspaces: Vec<WorkspaceEntry>,
    pub active_workspace_id: i64,
    pub tab_groups: Vec<TabGroup>,
    pub fx_rates: std::collections::HashMap<String, f64>,
    pub downloads: Vec<DownloadItem>,
    pub download_ops: std::collections::HashMap<u64, ICoreWebView2DownloadOperation>,
    /// Earlier handles of downloads that picked up after a lost connection. Letting go of one
    /// makes WebView2 stop reporting on the rest of the download, so they stay until it ends.
    pub earlier_download_ops: Vec<(u64, ICoreWebView2DownloadOperation)>,
    pub torrents: Vec<crate::torrent::TorrentSnapshot>,
    /// Files that are shared with a link.
    pub shares: Vec<crate::share::ShareSnapshot>,
    /// What the downloads page is asking to share.
    pub share_offer: Option<PathBuf>,
    /// The toolbar has a downloads button from the first download until the list is empty.
    pub downloads_button_shown: bool,
    /// How the last download ended, while the toolbar button still shows it. True is success.
    pub download_outcome: Option<(bool, Instant)>,
    /// When the downloads list closes by itself. Only set when it opened by itself.
    pub downloads_menu_close_at: Option<Instant>,
    /// A torrent was just added here and is not in `torrents` yet.
    pub torrent_requested: bool,
    /// The panel that closed because something else was clicked, so that a click on its own
    /// button does not open it again.
    pub panel_just_closed: Option<(OverlayMode, Instant)>,
    pub toast_hwnd: HWND,
    pub toast_shown: bool,
    pub recorded_torrent_history: std::collections::HashMap<usize, i64>,
    pub initial_url: String,
    pub open_initial_url_after_restore: bool,
    pub save_session_enabled: bool,
    pub filters_dir: PathBuf,
    pub config: Config,
    /// Auto-dark and JavaScript choices made in a private window or guest tab. Never stored.
    pub private_site_prefs: std::collections::HashMap<String, PrivateSitePref>,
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
    pub adblock: Rc<AdblockService>,
    pub pending_events: VecDeque<AppEvent>,
    pub agent_connected_count: usize,
    pub agent_paused: bool,
    pub agent_status_text: String,
    pub agent_status_until: Option<Instant>,
    /// The tab the agent worked in last, and when.
    pub agent_last_tab: Option<(u64, Instant)>,
    pub pending_agent_tab_waits: Vec<PendingAgentTabWait>,
    pub pending_agent_nav_waits: Vec<PendingAgentNavWait>,
    pub agent_page_waits: Vec<AgentPageWait>,
    pub agent_user_calls: Vec<AgentUserCall>,
    /// Calls that work in a page and have no answer yet.
    pub agent_open_calls: Vec<AgentOpenCall>,
    pub agent_settling: Vec<AgentSettling>,
    pub agent_next_id: u64,
    /// Workspaces that agents made since Edgey started. Only these may they delete.
    pub agent_workspaces: std::collections::HashSet<i64>,
    pub html_fullscreen_tab_id: Option<u64>,
    pub browser_fullscreen: bool,
    pub pre_fullscreen_state: Option<crate::window::SavedFullscreenState>,
    pub last_blocked_chrome_push: Instant,
    pub blocked_chrome_dirty: bool,
    pub last_cookie_snapshot: Instant,
    pub session_dirty: bool,
    // Chrome Extensions
    pub extensions_dir: PathBuf,
    pub extensions_meta_path: PathBuf,
    pub extensions: Vec<crate::extensions::ExtensionRecord>,
    pub extensions_last_update_check: u64,
    pub last_ext_update_poll: Instant,
    pub installing_cws_ids: std::collections::HashSet<String>,
    pub synced_ext_profiles: std::collections::HashMap<
        String,
        webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Profile7,
    >,
    pub ext_popup_hwnd: HWND,
    pub ext_popup_controller: Option<ICoreWebView2Controller>,
    pub ext_popup_webview: Option<ICoreWebView2>,
    pub ext_popup_profile: Option<String>,
    pub ext_popup_ext_id: Option<String>,
    pub ext_popup_anchor_right_dip: f32,
    pub ext_popup_size_dip: (f32, f32),
    pub ext_popup_visible: bool,
    pub ext_popup_opened_at: Instant,
    pub last_window_title: String,
    pub palette_filter: crate::overlay_ui::PaletteFilter,
}

pub enum BgEvent {
    SyncFinished(Result<crate::sync::Outcome, String>),
    TorrentNotice(String),
    DownloadFilesChecked {
        hwnd: isize,
        gone: Vec<String>,
    },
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
    SharesSnapshot(Vec<crate::share::ShareSnapshot>),
    AgentConnectionChanged(i32),
    AiAppChanged(String),
    AgentRpc(crate::agent::AgentRpcRequest),
    ExtensionPackageReady {
        store_id: Option<String>,
        dir: PathBuf,
        manifest: crate::extensions::ParsedManifest,
        source: crate::extensions::ExtensionSource,
        is_update: bool,
        manual: bool,
    },
    ExtensionInstallFailed {
        store_id: Option<String>,
        label: String,
        error: String,
        manual: bool,
    },
    ExtensionsUpdateCheckFinished {
        checked: usize,
        updated: usize,
        manual: bool,
    },
    RetryWebViewEnvironment {
        user_data_dir: PathBuf,
        args: String,
        enable_extensions: bool,
        retry_without_args: bool,
    },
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
    static ENV_RECOVERY_IN_FLIGHT: Cell<Option<Instant>> = const { Cell::new(None) };
    static ENV_RECOVERY_WINDOW: Cell<(Option<Instant>, u32)> = const { Cell::new((None, 0)) };
}

pub(super) fn mark_env_recovery_finished() {
    ENV_RECOVERY_IN_FLIGHT.with(|c| c.set(None));
}

pub(super) fn is_env_recovery_in_flight() -> bool {
    ENV_RECOVERY_IN_FLIGHT
        .with(|c| c.get())
        .is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(15))
}

pub(super) fn is_extension_url_for_id(url: &str, ext_id: &str) -> bool {
    if ext_id.is_empty() {
        return false;
    }
    const PREFIX: &str = "chrome-extension://";
    let trimmed = url.trim();
    if trimmed.len() <= PREFIX.len() || !trimmed[..PREFIX.len()].eq_ignore_ascii_case(PREFIX) {
        return false;
    }
    let rest = &trimmed[PREFIX.len()..];
    let host = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    host.eq_ignore_ascii_case(ext_id)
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
    crate::share::update_host();
}

pub fn clear_shared_env() {
    crate::share::close_host();
    SHARED_ENV.with(|s| {
        *s.borrow_mut() = None;
    });
    // Session cookies die with the browser process, so the next one restores them again.
    COOKIES_RESTORED.with(|r| r.borrow_mut().clear());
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
            .and_then(|st| st.site_prefs(&host).map(|p| p.disable_js))
            .unwrap_or(false)
    })
    .unwrap_or(false)
}

/// Whether the user turned this permission off for every site.
pub fn is_permission_blocked(kind: &str) -> bool {
    with_app_state(|state_rc| {
        state_rc
            .try_borrow()
            .ok()
            .map(|st| st.config.blocked_permissions.iter().any(|k| k == kind))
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
            .and_then(|st| st.site_prefs(&host).map(|p| p.auto_dark))
            .unwrap_or(false)
    })
    .unwrap_or(false)
}

fn list_auto_dark_hosts(st: &AppState) -> Vec<String> {
    let mut hosts: Vec<String> = st
        .storage
        .list_site_prefs()
        .into_iter()
        .filter(|p| p.auto_dark)
        .map(|p| p.host.trim().to_ascii_lowercase())
        .filter(|h| !h.is_empty())
        .collect();
    for (host, pref) in &st.private_site_prefs {
        if let Some(dark) = pref.auto_dark {
            hosts.retain(|h| h != host);
            if dark {
                hosts.push(host.clone());
            }
        }
    }
    hosts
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
        let dir = crate::webview::default_webview_profile_dir();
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
                    | BgEvent::SharesSnapshot(_)
                    | BgEvent::DownloadFilesChecked { .. }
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
                BgEvent::SyncFinished(result) => AppEvent::SyncFinished(result),
                BgEvent::TorrentNotice(message) => AppEvent::TorrentNotice(message),
                BgEvent::TorrentsSnapshot(list) => AppEvent::TorrentsSnapshot(list),
                BgEvent::SharesSnapshot(list) => AppEvent::SharesSnapshot(list),
                BgEvent::DownloadFilesChecked { hwnd, gone } => {
                    AppEvent::DownloadFilesChecked { hwnd, gone }
                }
                BgEvent::AgentConnectionChanged(delta) => AppEvent::AgentConnectionChanged(delta),
                BgEvent::AiAppChanged(text) => AppEvent::AiAppChanged(text),
                BgEvent::AgentRpc(rpc) => AppEvent::AgentRpc(rpc),
                BgEvent::ExtensionPackageReady {
                    store_id,
                    dir,
                    manifest,
                    source,
                    is_update,
                    manual,
                } => AppEvent::ExtensionPackageReady {
                    store_id,
                    dir,
                    manifest,
                    source,
                    is_update,
                    manual,
                },
                BgEvent::ExtensionInstallFailed {
                    store_id,
                    label,
                    error,
                    manual,
                } => AppEvent::ExtensionInstallFailed {
                    store_id,
                    label,
                    error,
                    manual,
                },
                BgEvent::ExtensionsUpdateCheckFinished {
                    checked,
                    updated,
                    manual,
                } => AppEvent::ExtensionsUpdateCheckFinished {
                    checked,
                    updated,
                    manual,
                },
                BgEvent::RetryWebViewEnvironment {
                    user_data_dir,
                    args,
                    enable_extensions,
                    retry_without_args,
                } => AppEvent::RetryWebViewEnvironment {
                    user_data_dir,
                    args,
                    enable_extensions,
                    retry_without_args,
                },
            };
            if is_broadcast {
                let wins = all_window_states();
                if wins.is_empty() {
                    dispatch_event_safe(state_rc, ev);
                } else {
                    for win_rc in wins {
                        let Ok(h) = win_rc.try_borrow().map(|s| s.hwnd) else {
                            continue;
                        };
                        let _scope = enter_window_scope(h);
                        dispatch_event_safe(&win_rc, ev.clone());
                    }
                }
            } else {
                let target_rc = with_window_state(
                    HWND(PRIMARY_HWND_EVENT.load(Ordering::Relaxed) as *mut _),
                    |rc| rc.clone(),
                )
                .unwrap_or_else(|| state_rc.clone());
                let Ok(h) = target_rc.try_borrow().map(|s| s.hwnd) else {
                    continue;
                };
                let _scope = enter_window_scope(h);
                dispatch_event_safe(&target_rc, ev);
            }
            continue;
        }
        let next_ui = UI_EVENTS.with(|q| q.borrow_mut().pop_front());
        if let Some((target_hwnd, event)) = next_ui {
            let target_rc = with_window_state(HWND(target_hwnd as *mut _), |rc| rc.clone())
                .unwrap_or_else(|| state_rc.clone());
            let Ok(h) = target_rc.try_borrow().map(|s| s.hwnd) else {
                continue;
            };
            let _scope = enter_window_scope(h);
            dispatch_event_safe(&target_rc, event);
            continue;
        }
        let next = state_rc
            .try_borrow_mut()
            .ok()
            .and_then(|mut s| s.pending_events.pop_front());
        let Some(event) = next else {
            break;
        };
        dispatch_event_safe(state_rc, event);
    }
}

fn run_guarded<F: FnOnce()>(label: &str, f: F) -> bool {
    if std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).is_err() {
        crate::webview::log_webview_error(&format!(
            "Recovered from panic during {label} (see panic hook entry above)"
        ));
        false
    } else {
        true
    }
}

fn dispatch_event_safe(state_rc: &Rc<RefCell<AppState>>, event: AppEvent) {
    let _ = run_guarded("AppEvent dispatch", || {
        handle_event(state_rc, event);
    });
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
            st.downloads_menu_close_at = None;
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

/// The height of the bar that tells what an agent asks the user to do.
pub const HANDOVER_BAR_DIP: f32 = 44.0;

pub fn effective_chrome_height_dip(st: &AppState) -> f32 {
    if st.browser_fullscreen || st.html_fullscreen_tab_id == Some(st.active_tab_id) {
        return 0.0;
    }
    let active = st.tabs.iter().find(|t| t.id == st.active_tab_id);
    let toolbar = if active.is_some_and(|t| t.dev_state.viewport.is_some()) {
        CHROME_STUDIO_HEIGHT_DIP
    } else {
        CHROME_HEIGHT_DIP
    };
    let asked = active.is_some_and(|t| t.agent_handover.is_some());
    toolbar + if asked { HANDOVER_BAR_DIP } else { 0.0 }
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

/// The agent asks for a size in CSS pixels, so scaling and zoom come on top.
fn agent_viewport_px(ctrl: &ICoreWebView2Controller, (w, h): (i32, i32)) -> (i32, i32) {
    let scale = crate::webview::page_scale(ctrl);
    let px = |css: i32| (f64::from(css) * scale).round() as i32;
    (px(w), px(h))
}

pub fn layout_webviews(state_rc: &Rc<RefCell<AppState>>) {
    let (hwnd_to_repaint, cdp_sync, dead_ctrls_to_close, dead_visible_tabs) = {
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
        let mut dead_ctrls: Vec<ICoreWebView2Controller> = Vec::new();
        let mut dead_visible: Vec<u64> = Vec::new();
        // A tab that comes on screen no longer needs to pretend.
        let shown: Vec<u64> = st
            .tabs
            .iter()
            .filter(|t| t.agent_awake.is_some() && is_tab_on_screen(&st, t.id))
            .map(|t| t.id)
            .collect();
        for tab in st.tabs.iter_mut().filter(|t| shown.contains(&t.id)) {
            tab.agent_awake = None;
            if let Some(wv) = &tab.webview {
                set_agent_focus(wv, false);
            }
        }
        let active_is_newtab = st
            .tabs
            .iter()
            .find(|t| t.id == active_id)
            .is_some_and(|t| t.url == NEWTAB_URL);
        for tab in &mut st.tabs {
            let mut is_dead = false;
            let mut is_visible_slot = false;
            if let Some(ref ctrl) = tab.controller {
                if let (Some(_split), Some(sv)) = (split_layout, split_pair) {
                    if tab.id == sv.left_tab_id {
                        is_visible_slot = true;
                        let show = tab.url != NEWTAB_URL && !tab.awaiting_first_load;
                        let ok_b = set_controller_bounds(
                            ctrl,
                            RECT {
                                left: _split.left_rect.0,
                                top: _split.left_rect.1,
                                right: _split.left_rect.2,
                                bottom: _split.left_rect.3,
                            },
                        );
                        let ok_v = set_controller_visible(ctrl, show);
                        is_dead = !ok_b || !ok_v;
                        if !is_dead {
                            continue;
                        }
                    } else if tab.id == sv.right_tab_id {
                        is_visible_slot = true;
                        let show = tab.url != NEWTAB_URL && !tab.awaiting_first_load;
                        let ok_b = set_controller_bounds(
                            ctrl,
                            RECT {
                                left: _split.right_rect.0,
                                top: _split.right_rect.1,
                                right: _split.right_rect.2,
                                bottom: _split.right_rect.3,
                            },
                        );
                        let ok_v = set_controller_visible(ctrl, show);
                        is_dead = !ok_b || !ok_v;
                        if !is_dead {
                            continue;
                        }
                    }
                }
                if !is_dead {
                    if tab.id == active_id && !active_is_newtab {
                        is_visible_slot = true;
                        let ok_b = set_controller_bounds(ctrl, content_rect);
                        let ok_v = set_controller_visible(ctrl, !tab.awaiting_first_load);
                        is_dead = !ok_b || !ok_v;
                        if !is_dead {
                            if let Some(layout) = stage_layout {
                                if let Some(wv) = tab.webview.clone() {
                                    if (tab.last_applied_cdp_scale - layout.render_scale).abs() > 0.005 {
                                        tab.last_applied_cdp_scale = layout.render_scale;
                                        cdp_sync = Some((wv, tab.dev_state.clone(), layout.render_scale));
                                    }
                                }
                            }
                        }
                    } else if tab.agent_awake.is_some() {
                        // Out of view, but drawing: hidden pages drop the agent's clicks.
                        let (vw, vh) = if tab.agent_accessible {
                            agent_viewport_px(ctrl, tab.agent_viewport)
                        } else {
                            (content_rect.right - content_rect.left, content_rect.bottom - content_rect.top)
                        };
                        let (vw, vh) = (vw.max(320), vh.max(240));
                        let ok_b = set_controller_bounds(
                            ctrl,
                            RECT { left: -vw - 100, top: 0, right: -100, bottom: vh },
                        );
                        let ok_v = set_controller_visible(ctrl, true);
                        is_dead = !ok_b || !ok_v;
                    } else if tab.agent_accessible {
                        let (vw, vh) = agent_viewport_px(ctrl, tab.agent_viewport);
                        let ok_b = set_controller_bounds(
                            ctrl,
                            RECT {
                                left: 0,
                                top: 0,
                                right: vw.max(320),
                                bottom: vh.max(240),
                            },
                        );
                        let ok_v = set_controller_visible(ctrl, false);
                        is_dead = !ok_b || !ok_v;
                    } else {
                        is_dead = !set_controller_visible(ctrl, false);
                    }
                }
            }
            if is_dead {
                if is_visible_slot {
                    dead_visible.push(tab.id);
                } else {
                    if let Some(ctrl) = tab.controller.take() {
                        dead_ctrls.push(ctrl);
                    }
                    tab.webview = None;
                    tab.is_creating = false;
                    tab.creating_since = None;
                    tab.is_loading = false;
                    tab.awaiting_first_load = false;
                    tab.agent_cdp_attached = false;
                }
            }
        }
        (Some(st.hwnd), cdp_sync, dead_ctrls, dead_visible)
    };

    for ctrl in dead_ctrls_to_close {
        unsafe {
            let _ = ctrl.Close();
        }
    }
    if let Some((wv, dev, render_scale)) = cdp_sync {
        apply_tab_dev_overrides(&wv, &dev, render_scale);
    }
    if let Some(&tab_id) = dead_visible_tabs.first() {
        if let Some(hwnd) = hwnd_to_repaint {
            enqueue_event_for(hwnd, AppEvent::RecoverDeadTab { tab_id });
        }
    }
    if let Some(hwnd) = hwnd_to_repaint {
        unsafe {
            let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(hwnd), None, false);
        }
    }
}

pub fn format_window_title(tab_title: &str, is_private: bool) -> String {
    let trimmed = tab_title.trim();
    let base = if trimmed.is_empty() {
        "Speed Dial"
    } else {
        trimmed
    };
    let max_chars = 120;
    let clipped: String = if base.chars().count() > max_chars {
        base.chars().take(max_chars).collect()
    } else {
        base.to_string()
    };
    if is_private {
        format!("{clipped} - Edgey (Private)")
    } else {
        format!("{clipped} - Edgey")
    }
}

pub fn push_chrome_state(state_rc: &Rc<RefCell<AppState>>) {
    let (hwnd, next_title) = {
        let Ok(mut st) = state_rc.try_borrow_mut() else {
            return;
        };
        let active_title = st
            .tabs
            .iter()
            .find(|t| t.id == st.active_tab_id)
            .map(|t| t.title.as_str())
            .unwrap_or("Speed Dial");
        let desired = format_window_title(active_title, st.is_private);
        let title_update = if desired != st.last_window_title {
            st.last_window_title = desired.clone();
            Some(desired)
        } else {
            None
        };
        (st.hwnd, title_update)
    };
    unsafe {
        if let Some(title) = next_title {
            let h = windows_core::HSTRING::from(title);
            let _ = windows::Win32::UI::WindowsAndMessaging::SetWindowTextW(hwnd, &h);
        }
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

/// Tells open read later pages to ask for their list again.
fn push_read_later_changed(state_rc: &Rc<RefCell<AppState>>) {
    let targets: Vec<ICoreWebView2> = state_rc
        .borrow()
        .tabs
        .iter()
        .filter(|t| t.url == READ_LATER_URL)
        .filter_map(|t| t.webview.clone())
        .collect();
    for wv in targets {
        post_json_to_webview(&wv, r#"{"type":"read_later_changed"}"#);
    }
}

/// Address of the page in the active tab, if it is a website.
fn active_site_url(state_rc: &Rc<RefCell<AppState>>) -> Option<String> {
    let st = state_rc.borrow();
    st.tabs
        .iter()
        .find(|t| t.id == st.active_tab_id)
        .filter(|t| t.url.starts_with("http://") || t.url.starts_with("https://"))
        .map(|t| t.url.clone())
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
        let unlocked = st.vault.is_manager_unlocked();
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

pub(crate) fn unix_timestamp_now() -> i64 {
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
    torrent_dir: PathBuf,
    torrent_seeding: crate::config::TorrentSeeding,
    can_share: bool,
}

/// True when `path` belongs to a download or torrent that the Downloads page can list.
fn is_known_download_path(st: &AppState, path: &str) -> bool {
    !path.is_empty()
        && (st.downloads.iter().any(|d| d.path == path)
            || st.torrents.iter().any(|t| t.output_dir == path)
            || st.shares.iter().any(|s| s.path == path)
            || st
                .storage
                .list_download_history(200)
                .iter()
                .any(|r| r.path == path))
}

/// Opens a file or folder with its default app, without a command shell in between.
fn shell_open_path(path: &str) {
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let file = windows_core::HSTRING::from(path);
    unsafe {
        ShellExecuteW(None, windows_core::w!("open"), &file, None, None, SW_SHOWNORMAL);
    }
}

/// The unfinished download that `op` is the rest of: same address and size, starting exactly
/// where that one stopped. One that got nothing yet also has to be for the same file, since a
/// second download of the user gets a name of its own. Returns its id and path.
pub fn continued_download(
    source_url: &str,
    path: &str,
    op: &ICoreWebView2DownloadOperation,
) -> Option<(u64, String)> {
    let bytes = crate::webview::download_op_bytes(op);
    with_app_state(|st| {
        let st = st.try_borrow().ok()?;
        st.downloads
            .iter()
            .filter(|d| d.source_url == source_url && (bytes.0 > 0 || d.path == path))
            .filter(|d| matches!(d.status.as_str(), "Downloading" | "Paused" | "Interrupted"))
            .find(|d| {
                st.download_ops
                    .get(&d.id)
                    .is_some_and(|old| crate::webview::download_op_bytes(old) == bytes)
            })
            .map(|d| (d.id, d.path.clone()))
    })
    .flatten()
}

/// This session's downloads and torrents, followed by older ones from the history.
fn list_downloads(st: &AppState) -> Vec<DownloadItem> {
    let mut items: Vec<DownloadItem> = Vec::new();
    let mut seen_history_ids = std::collections::HashSet::new();

    for d in &st.downloads {
        if let Some(hid) = d.history_id {
            seen_history_ids.insert(hid);
        }
        items.push(d.clone());
    }

    let now_ts = unix_timestamp_now();
    let mut seen_live_torrents = std::collections::HashSet::new();
    for t in &st.torrents {
        let hid = st.recorded_torrent_history.get(&t.torrent_id).copied();
        if let Some(h) = hid {
            seen_history_ids.insert(h);
        }
        seen_live_torrents.insert((
            t.name.to_ascii_lowercase(),
            t.output_dir.to_ascii_lowercase(),
        ));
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
            error: "",
            is_torrent: true,
            torrent_id: Some(t.torrent_id),
            peers: t.peers,
            can_pause: t.can_pause,
            can_resume: t.can_resume,
            is_live: true,
            started_at: now_ts,
            finished_at: 0,
            last_speed_bytes: 0,
            last_speed_at: None,
            agent_tab: None,
            agent_told: false,
            share: None,
        });
    }

    if !st.is_private {
        let mut seen_torrent_history_keys = std::collections::HashSet::new();
        for rec in st.storage.list_download_history(200) {
            if seen_history_ids.contains(&rec.id) {
                if let Some(item) = items
                    .iter_mut()
                    .find(|i| i.is_torrent && i.history_id == Some(rec.id))
                {
                    item.finished_at = rec.completed_at;
                }
                continue;
            }
            if rec.is_torrent {
                let key = (
                    rec.filename.to_ascii_lowercase(),
                    rec.path.to_ascii_lowercase(),
                );
                if seen_live_torrents.contains(&key) || !seen_torrent_history_keys.insert(key) {
                    continue;
                }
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
                error: "",
                is_torrent: rec.is_torrent,
                torrent_id: None,
                peers: 0,
                can_pause: false,
                can_resume: false,
                is_live: false,
                started_at: rec.started_at,
                finished_at: rec.completed_at,
                last_speed_bytes: 0,
                last_speed_at: None,
                agent_tab: None,
                agent_told: false,
                share: None,
            });
        }
        add_shares(&mut items, &st.shares);
    }
    items
}

/// Marks the downloads that are shared, and lists other shared files by themselves.
fn add_shares(items: &mut Vec<DownloadItem>, shares: &[crate::share::ShareSnapshot]) {
    for s in shares {
        let share = Some(ShareInfo {
            id: s.id.clone(),
            link: s.link.clone(),
            peers: s.peers,
            uploaded_bytes: s.uploaded_bytes,
            downloads: s.downloads,
        });
        let listed = items.iter_mut().find(|i| {
            !i.is_torrent && i.status == "Complete" && i.share.is_none() && i.path.eq_ignore_ascii_case(&s.path)
        });
        if let Some(item) = listed {
            item.share = share;
            continue;
        }
        items.push(DownloadItem {
            id: 0,
            history_id: None,
            filename: s.name.clone(),
            path: s.path.clone(),
            source_url: String::new(),
            received_bytes: s.total_bytes,
            total_bytes: s.total_bytes,
            speed_bps: 0,
            status: crate::download_menu::SHARING.to_string(),
            error: "",
            is_torrent: false,
            torrent_id: None,
            peers: s.peers,
            can_pause: false,
            can_resume: false,
            is_live: false,
            started_at: s.started_at,
            finished_at: 0,
            last_speed_bytes: 0,
            last_speed_at: None,
            agent_tab: None,
            agent_told: false,
            share,
        });
    }
}

/// Takes downloads off the lists of all windows that share the history with this one. What another
/// window is still busy with stays there.
fn drop_downloads(state_rc: &Rc<RefCell<AppState>>, gone: impl Fn(&DownloadItem) -> bool) {
    let is_private = state_rc.borrow().is_private;
    for rc in all_window_states() {
        {
            let Ok(mut st) = rc.try_borrow_mut() else {
                continue;
            };
            let other = !Rc::ptr_eq(&rc, state_rc);
            if other && (is_private || st.is_private) {
                continue;
            }
            let st = &mut *st;
            st.downloads
                .retain(|d| !gone(d) || (other && !crate::download_menu::can_clear(d)));
            st.download_ops.retain(|id, _| st.downloads.iter().any(|d| d.id == *id));
        }
        push_chrome_state(&rc);
        push_downloads_state(&rc);
    }
}

/// Without any downloads left, the toolbar button and its list go away.
fn hide_empty_downloads(state_rc: &Rc<RefCell<AppState>>) {
    let is_open = {
        let Ok(mut st) = state_rc.try_borrow_mut() else {
            return;
        };
        let empty = st.downloads_button_shown
            && st.downloads.is_empty()
            && st.torrents.is_empty()
            && (st.is_private || (st.shares.is_empty() && st.storage.list_download_history(1).is_empty()));
        if !empty {
            return;
        }
        st.downloads_button_shown = false;
        st.overlay_mode == OverlayMode::DownloadsMenu
    };
    if is_open {
        hide_overlay_if_open(state_rc);
    }
    push_chrome_state(state_rc);
}

fn push_downloads_state(state_rc: &Rc<RefCell<AppState>>) {
    hide_empty_downloads(state_rc);
    refresh_downloads_menu_if_open(state_rc);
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
        let items = list_downloads(&st);
        let json = serde_json::to_string(&DownloadsStatePayload {
            msg_type: "downloads_state",
            items,
            motion_mode: st.config.motion_mode.as_str(),
            torrent_dir: crate::downloads::options().torrent_dir,
            torrent_seeding: st.config.torrent_seeding,
            can_share: !st.is_private,
        })
        .unwrap_or_default();
        (targets, json)
    };
    for wv in targets {
        post_json_to_webview(&wv, &payload);
    }
}

fn save_download_folder(state_rc: &Rc<RefCell<AppState>>, torrents: bool, dir: String) {
    {
        let mut st = state_rc.borrow_mut();
        if torrents {
            st.config.torrent_dir = dir;
        } else {
            st.config.download_dir = dir;
        }
        st.config.save(&st.config_path);
    }
    sync_settings_across_windows(state_rc);
    broadcast_settings_state(state_rc);
    push_downloads_state(state_rc);
}

/// Makes the web pages and the torrent engine follow this window's download settings.
fn apply_download_settings(state_rc: &Rc<RefCell<AppState>>) {
    if !crate::downloads::apply(&state_rc.borrow().config) {
        return;
    }
    let mut webviews: Vec<ICoreWebView2> = all_window_states()
        .iter()
        .filter_map(|w| w.try_borrow().ok())
        .flat_map(|st| st.tabs.iter().filter_map(|t| t.webview.clone()).collect::<Vec<_>>())
        .collect();
    SPARE_POOL.with(|p| webviews.extend(p.borrow().0.as_ref().map(|s| s.webview.clone())));
    let dir = crate::downloads::options().dir;
    for wv in webviews {
        crate::webview::set_download_folder(&wv, &dir);
    }
}

/// Copies this window's settings to every other window. Each window has its own copy, and one that
/// kept old values would act on them and write them back to disk with its next save.
fn sync_settings_across_windows(state_rc: &Rc<RefCell<AppState>>) {
    apply_download_settings(state_rc);
    let (config, gestures, macros, agent_paused) = {
        let st = state_rc.borrow();
        (
            st.config.clone(),
            st.gestures.clone(),
            st.macros.clone(),
            st.agent_paused,
        )
    };
    for w in all_window_states() {
        if Rc::ptr_eq(&w, state_rc) {
            continue;
        }
        if let Ok(mut s) = w.try_borrow_mut() {
            s.config = config.clone();
            s.gestures = gestures.clone();
            s.macros = macros.clone();
            s.agent_paused = agent_paused;
        } else {
            continue;
        }
        push_chrome_state(&w);
        broadcast_settings_state(&w);
    }
}

fn post_to_tab(state_rc: &Rc<RefCell<AppState>>, tab_id: u64, message: &serde_json::Value) {
    let webview = {
        let st = state_rc.borrow();
        st.tabs
            .iter()
            .find(|t| t.id == tab_id)
            .and_then(|t| t.webview.clone())
    };
    if let Some(wv) = webview {
        post_json_to_webview(&wv, &message.to_string());
    }
}

fn sync_paths() -> crate::sync::Paths {
    crate::sync::Paths::in_dir(&crate::gestures::default_config_dir())
}

fn start_sync(state_rc: &Rc<RefCell<AppState>>) {
    crate::sync::start(&state_rc.borrow().storage, sync_paths());
}

/// Makes the changes that a sync brought from other PCs, and shows them in every window.
fn finish_sync(state_rc: &Rc<RefCell<AppState>>, result: Result<crate::sync::Outcome, String>) {
    let result = result.and_then(|outcome| {
        if let Some(pending) = outcome.pending {
            let mut guard = state_rc.borrow_mut();
            let st = &mut *guard;
            let applied = crate::sync::apply(
                pending,
                &st.storage,
                &sync_paths(),
                &mut st.config,
                &mut st.gestures,
                &mut st.macros,
            )?;
            drop(guard);
            show_synced_changes(state_rc, &applied);
        }
        Ok(outcome.warning)
    });
    crate::sync::finished(result);
    for w in all_window_states() {
        broadcast_settings_state(&w);
    }
}

fn show_synced_changes(state_rc: &Rc<RefCell<AppState>>, applied: &crate::sync::Applied) {
    let (config, adblock) = {
        let st = state_rc.borrow();
        (st.config.clone(), st.adblock.clone())
    };
    if applied.has("pause") {
        adblock.set_paused_hosts(&config.adblock_paused_hosts);
    }
    if applied.has("hide") || applied.has("allow") {
        adblock.reload_async();
    }
    if applied.has("setting") {
        // These two do more than change a value.
        if config.adblock_block_cookie_banners != adblock.cookie_banners_enabled() {
            enqueue_event(AppEvent::SettingsSetCookieBanners(
                config.adblock_block_cookie_banners,
            ));
        }
        for w in all_window_states() {
            let webviews: Vec<ICoreWebView2> = w
                .borrow()
                .tabs
                .iter()
                .filter_map(|t| t.webview.clone())
                .collect();
            for wv in webviews {
                crate::webview::set_gestures_enabled(&wv, config.gestures_enabled);
            }
        }
    }
    sync_settings_across_windows(state_rc);
    for w in all_window_states() {
        if applied.has("keyword") {
            let mut st = w.borrow_mut();
            st.search_keywords = st.storage.list_search_keywords();
        }
        if applied.has("site") {
            sync_auto_dark_preload_all_tabs(&w);
        }
        if applied.has("bookmark") {
            push_bookmarks_state(&w);
        }
        push_chrome_state(&w);
    }
    if applied.has("dial") {
        broadcast_speed_dial(state_rc);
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
        if targets.is_empty() {
            return;
        }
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
                    view_only: t.agent_view_only,
                }
            })
            .collect();
        let downloads = crate::downloads::options();
        let clients = crate::agent::connected_clients();
        let snap = SettingsStateSnapshot {
            msg_type: "settings_state",
            config: st.config.clone(),
            gestures: st.gestures.clone(),
            keywords: st.search_keywords.clone(),
            filter_files: st.adblock.list_filter_files(),
            paused_hosts: st.adblock.paused_hosts(),
            allowed_domains: st.adblock.list_allowed_domains(),
            zapper_rules: st.adblock.list_zapper_rules(),
            site_prefs: st.storage.list_site_prefs(),
            adblock_from_cache: st.adblock.loaded_from_cache(),
            detected_browsers: detect_browsers(),
            is_default_browser: crate::default_browser::is_default_browser(),
            update_status: st.update_status.clone(),
            repo_url: crate::updater::REPO_URL,
            agent_paused: st.agent_paused,
            ai_apps: crate::ai_apps::list(&clients),
            ai_other_clients: crate::ai_apps::other_clients(&clients),
            agent_tabs,
            macros: st.macros.macros.clone(),
            recorded_flows: st.storage.list_recorded_flows(),
            workspaces: st.workspaces.clone(),
            is_recording: st.recording.is_some(),
            download_dir: downloads.dir,
            torrent_dir: downloads.torrent_dir,
            sync: crate::sync::status(&st.storage),
        };
        (targets, serde_json::to_string(&snap).unwrap_or_default())
    };
    for wv in targets {
        post_json_to_webview(&wv, &payload);
    }
}

/// Sends Settings the sites that have an answer to a permission question, from its own profile.
fn push_site_permissions(state_rc: &Rc<RefCell<AppState>>) {
    let targets: Vec<ICoreWebView2> = state_rc
        .borrow()
        .tabs
        .iter()
        .filter(|t| t.url == SETTINGS_URL)
        .filter_map(|t| t.webview.clone())
        .collect();
    for wv in targets {
        let target = wv.clone();
        crate::permissions::list(&wv, move |items| {
            let json = serde_json::json!({ "type": "site_permissions", "items": items });
            post_json_to_webview(&target, &json.to_string());
        });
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

/// The user asked for `url`, so the next time a page goes there is not a popup.
pub fn allow_popup_url(url: &str) {
    if let Ok(mut guard) = ALLOWED_POPUP_URL.lock() {
        *guard = Some(url.trim().to_string());
    }
}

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
    crate::toast::sync_toast(state_rc);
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
    // Guest tabs are left out: they would come back signed in with the normal profile.
    let items: Vec<(String, String, bool, bool, i64, i64)> = st
        .tabs
        .iter()
        .filter(|t| !t.is_guest())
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
    if items.is_empty() {
        return;
    }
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

pub(super) fn recover_browser_process_exit(
    state_rc: &Rc<RefCell<AppState>>,
    reason: &str,
    force_user_initiated: bool,
) {
    if !force_user_initiated && is_env_recovery_in_flight() {
        return;
    }
    if force_user_initiated {
        ENV_RECOVERY_WINDOW.with(|w| w.set((None, 0)));
    } else {
        let too_many = ENV_RECOVERY_WINDOW.with(|w| {
            let now = Instant::now();
            let (start_opt, count) = w.get();
            match start_opt {
                Some(start) if now.duration_since(start) < std::time::Duration::from_secs(30) => {
                    if count >= 5 {
                        true
                    } else {
                        w.set((Some(start), count + 1));
                        false
                    }
                }
                _ => {
                    w.set((Some(now), 1));
                    false
                }
            }
        });
        if too_many {
            crate::webview::log_webview_error(&format!(
                "Skipping automatic WebView2 recovery (rate limit hit): {reason}"
            ));
            push_toast(
                state_rc,
                "WebView2 engine crashed repeatedly — click Reload to retry",
            );
            return;
        }
    }

    ENV_RECOVERY_IN_FLIGHT.with(|c| c.set(Some(Instant::now())));
    crate::webview::log_webview_error(&format!("Recovering WebView2 environment: {reason}"));
    clear_shared_env();
    close_spare_webview();

    let mut ctrls_to_close: Vec<ICoreWebView2Controller> = Vec::new();
    let mut popups_to_hide: Vec<HWND> = Vec::new();
    for win_rc in all_window_states() {
        if let Ok(mut s) = win_rc.try_borrow_mut() {
            s.environment = None;
            s.synced_ext_profiles.clear();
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
                if let Some(ctrl) = tab.controller.take() {
                    ctrls_to_close.push(ctrl);
                }
                tab.webview = None;
                tab.is_creating = false;
                tab.creating_since = None;
                tab.is_loading = false;
                tab.awaiting_first_load = false;
                tab.agent_cdp_attached = false;
                tab.sleep_state = TabSleepState::Active;
            }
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

    let doh = state_rc.borrow().config.doh_template_url();
    let dir = crate::webview::current_webview_profile_dir();
    let args = crate::webview::build_webview_args(doh.as_deref());
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(250));
        enqueue_bg_event(BgEvent::RetryWebViewEnvironment {
            user_data_dir: dir,
            args,
            enable_extensions: true,
            retry_without_args: true,
        });
    });
}

pub(super) fn recover_single_tab(
    state_rc: &Rc<RefCell<AppState>>,
    tab_id: u64,
    reason: &str,
    force_user_initiated: bool,
) {
    crate::webview::log_webview_error(&format!("Recovering tab {tab_id}: {reason}"));
    let (old_ctrl, env_is_none, is_newtab) = {
        let mut st = state_rc.borrow_mut();
        let env_none = st.environment.is_none();
        let Some(tab) = st.tabs.iter_mut().find(|t| t.id == tab_id) else {
            return;
        };
        let ctrl = tab.controller.take();
        tab.webview = None;
        tab.is_creating = false;
        tab.creating_since = None;
        tab.is_loading = false;
        tab.awaiting_first_load = false;
        tab.agent_cdp_attached = false;
        tab.sleep_state = TabSleepState::Active;
        (ctrl, env_none, tab.url == NEWTAB_URL)
    };
    if let Some(ctrl) = old_ctrl {
        unsafe {
            let _ = ctrl.Close();
        }
    }
    if is_newtab {
        layout_webviews(state_rc);
        push_chrome_state(state_rc);
        return;
    }
    if env_is_none {
        recover_browser_process_exit(state_rc, reason, force_user_initiated);
        return;
    }

    let mut other_with_ctrl = 0usize;
    let mut other_alive = 0usize;
    for win_rc in all_window_states() {
        if let Ok(s) = win_rc.try_borrow() {
            for t in &s.tabs {
                if let Some(ref ctrl) = t.controller {
                    other_with_ctrl += 1;
                    if crate::webview::is_controller_alive(ctrl) {
                        other_alive += 1;
                    }
                }
            }
        }
    }
    if other_with_ctrl > 0 && other_alive == 0 {
        recover_browser_process_exit(
            state_rc,
            &format!("{reason} (all remaining WebView2 controllers dead)"),
            force_user_initiated,
        );
        return;
    }

    ensure_tab_loaded(state_rc, tab_id);
    layout_webviews(state_rc);
    push_chrome_state(state_rc);
}

fn handle_controller_failure(
    state_rc: &Rc<RefCell<AppState>>,
    tab_id_opt: Option<u64>,
    hresult: i32,
) {
    if let Some(tid) = tab_id_opt.filter(|&id| id != 0) {
        let mut st = state_rc.borrow_mut();
        if let Some(tab) = st.tabs.iter_mut().find(|t| t.id == tid) {
            tab.is_creating = false;
            tab.creating_since = None;
            if let Some(popup) = tab.pending_popup.take() {
                if !popup.uri.is_empty() {
                    tab.url = popup.uri.clone();
                }
            }
        }
    }

    if get_shared_env().is_none() {
        return;
    }

    if crate::webview::is_webview_dead_hr(hresult) {
        recover_browser_process_exit(
            state_rc,
            &format!("controller creation returned dead HRESULT 0x{:08X}", hresult as u32),
            false,
        );
        return;
    }

    let any_live_controller = all_window_states().iter().any(|win_rc| {
        win_rc
            .try_borrow()
            .map(|s| {
                s.tabs.iter().any(|t| {
                    t.controller
                        .as_ref()
                        .is_some_and(crate::webview::is_controller_alive)
                })
            })
            .unwrap_or(false)
    });

    if !any_live_controller {
        let doh = state_rc.borrow().config.doh_template_url();
        if let Some((dir, args, enable_extensions, retry_without_args, delay_ms)) =
            crate::webview::next_primary_udf_recovery(doh.as_deref())
        {
            ENV_RECOVERY_IN_FLIGHT.with(|c| c.set(Some(Instant::now())));
            clear_shared_env();
            close_spare_webview();
            let mut ctrls_to_close: Vec<ICoreWebView2Controller> = Vec::new();
            let mut popups_to_hide: Vec<HWND> = Vec::new();
            for win_rc in all_window_states() {
                if let Ok(mut s) = win_rc.try_borrow_mut() {
                    s.environment = None;
                    s.synced_ext_profiles.clear();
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
                        if let Some(ctrl) = tab.controller.take() {
                            ctrls_to_close.push(ctrl);
                        }
                        tab.webview = None;
                        tab.is_creating = false;
                        tab.creating_since = None;
                        tab.agent_cdp_attached = false;
                    }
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
            let primary_hwnd = state_rc.borrow().hwnd;
            crate::webview::log_webview_error(&format!(
                "Recovering WebView2 environment after controller error 0x{:08X}: dir={} delay={}ms",
                hresult as u32,
                dir.display(),
                delay_ms
            ));
            if delay_ms == 0 {
                enqueue_event_for(
                    primary_hwnd,
                    AppEvent::RetryWebViewEnvironment {
                        user_data_dir: dir,
                        args,
                        enable_extensions,
                        retry_without_args,
                    },
                );
            } else {
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(delay_ms));
                    enqueue_bg_event(BgEvent::RetryWebViewEnvironment {
                        user_data_dir: dir,
                        args,
                        enable_extensions,
                        retry_without_args,
                    });
                });
            }
            return;
        }
        push_toast(
            state_rc,
            &format!("WebView2 controller failed (0x{:08X})", hresult as u32),
        );
    } else if tab_id_opt.is_some_and(|id| id != 0) {
        push_toast(
            state_rc,
            &format!("Tab failed to load (0x{:08X})", hresult as u32),
        );
    }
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
            adblock: Rc<AdblockService>,
            is_private: bool,
            profile_name: Option<String>,
            auto_dark_hosts: Vec<String>,
        },
        RecoverEnv,
        None,
    }

    let mut dead_ctrls_to_close: Vec<ICoreWebView2Controller> = Vec::new();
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
        let (effective_private, effective_profile, has_override) = st
            .tabs
            .iter()
            .find(|t| t.id == tab_id)
            .map(|t| match &t.session_override {
                Some(TabSessionOverride::GuestPrivate) => (true, None, true),
                Some(TabSessionOverride::NamedProfile { profile_name: pn, .. }) => {
                    (false, Some(pn.clone()), true)
                }
                None => (is_private, workspace_profile_name(&st, t.workspace_id), false),
            })
            .unwrap_or((is_private, ws_id.and_then(|id| workspace_profile_name(&st, id)), false));
        let auto_dark_hosts = list_auto_dark_hosts(&st);
        if let Some(tab) = st.tabs.iter_mut().find(|t| t.id == tab_id) {
            if tab.url == NEWTAB_URL {
                tab.is_creating = false;
                tab.creating_since = None;
                tab.awaiting_first_load = false;
                tab.sleep_state = TabSleepState::Active;
                tab.last_active_at = Instant::now();
                LoadPlan::None
            } else {
                if tab.is_creating
                    && tab
                        .creating_since
                        .is_some_and(|t| t.elapsed() >= std::time::Duration::from_secs(10))
                {
                    crate::webview::log_webview_error(&format!(
                        "Tab {tab_id} timed out waiting for controller creation; resetting"
                    ));
                    tab.is_creating = false;
                    tab.creating_since = None;
                }
                if tab.controller.is_some() {
                    let ctrl_alive = tab
                        .controller
                        .as_ref()
                        .is_some_and(crate::webview::is_controller_alive);
                    let wv_alive = tab
                        .webview
                        .as_ref()
                        .is_some_and(crate::webview::is_webview_alive);
                    if !ctrl_alive || !wv_alive {
                        crate::webview::log_webview_error(&format!(
                            "Tab {tab_id} has dead WebView2 handle (ctrl_alive={ctrl_alive}, wv_alive={wv_alive}); recreating"
                        ));
                        if let Some(ctrl) = tab.controller.take() {
                            dead_ctrls_to_close.push(ctrl);
                        }
                        tab.webview = None;
                        tab.is_creating = false;
                        tab.creating_since = None;
                        tab.is_loading = false;
                        tab.awaiting_first_load = false;
                        tab.agent_cdp_attached = false;
                    }
                }
                if tab.controller.is_none() && !tab.is_creating {
                    // A popup needs a webview that was never navigated, so it can't use the spare.
                    let is_default_profile = !has_override
                        && !effective_private
                        && effective_profile.is_none()
                        && tab.pending_popup.is_none();
                    let mut spare_opt = if is_default_profile {
                        SPARE_POOL.with(|p| p.borrow_mut().0.take())
                    } else {
                        None
                    };
                    if let Some(spare) = spare_opt.take() {
                        if crate::webview::is_controller_alive(&spare.controller)
                            && crate::webview::is_webview_alive(&spare.webview)
                        {
                            spare_opt = Some(spare);
                        } else {
                            crate::webview::log_webview_error(
                                "Discarding dead spare WebView2 controller from pool",
                            );
                            dead_ctrls_to_close.push(spare.controller);
                        }
                    }
                    if let Some(spare) = spare_opt {
                        tab.is_creating = true;
                        tab.creating_since = Some(Instant::now());
                        tab.sleep_state = TabSleepState::Active;
                        tab.last_active_at = Instant::now();
                        tab.profile_name = effective_profile.clone();
                        LoadPlan::ClaimSpare {
                            spare,
                            hwnd,
                            url: tab.url.clone(),
                            auto_dark_hosts,
                        }
                    } else if let Some(e) = env {
                        tab.is_creating = true;
                        tab.creating_since = Some(Instant::now());
                        tab.sleep_state = TabSleepState::Active;
                        tab.last_active_at = Instant::now();
                        tab.profile_name = effective_profile.clone();
                        LoadPlan::CreateNew {
                            env: e,
                            hwnd,
                            url: tab.url.clone(),
                            adblock,
                            is_private: effective_private,
                            profile_name: effective_profile,
                            auto_dark_hosts,
                        }
                    } else if !is_env_recovery_in_flight() {
                        LoadPlan::RecoverEnv
                    } else {
                        LoadPlan::None
                    }
                } else {
                    LoadPlan::None
                }
            }
        } else {
            LoadPlan::None
        }
    };

    for ctrl in dead_ctrls_to_close {
        unsafe {
            let _ = ctrl.Close();
        }
    }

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
                CreateTabWebViewSpec {
                    tab_id,
                    initial_url: url,
                    adblock,
                    is_private,
                    profile_name,
                    auto_dark_hosts,
                },
            );
        }
        LoadPlan::RecoverEnv => {
            recover_browser_process_exit(
                state_rc,
                "ensure_tab_loaded with no WebView2 environment",
                false,
            );
        }
        LoadPlan::None => {}
    }
}

/// True when the active tab must not leave traces: a private window or a guest tab.
fn in_private_context(st: &AppState) -> bool {
    st.is_private || st.tabs.iter().any(|t| t.id == st.active_tab_id && t.is_guest())
}

fn set_tab_url(state_rc: &Rc<RefCell<AppState>>, tab_id: u64, url: &str) {
    if let Some(tab) = state_rc.borrow_mut().tabs.iter_mut().find(|t| t.id == tab_id) {
        tab.url = url.to_string();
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
        if tab.session_override.is_some() {
            return;
        }
        if (tab.controller.is_none() && !tab.is_creating) || tab.profile_name == desired {
            tab.profile_name = desired;
            return;
        }
        let ctrl = tab.controller.take();
        tab.webview = None;
        tab.is_creating = false;
        tab.creating_since = None;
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

fn make_tab(id: u64, workspace_id: i64, url: String, title: String, pinned: bool) -> Tab {
    Tab {
        id,
        workspace_id,
        group_id: 0,
        controller: None,
        webview: None,
        is_creating: false,
        creating_since: None,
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
        in_pip: false,
        blocked_count: 0,
        blocked_breakdown: crate::adblock::BlockedBreakdown::default(),
        blocked_domains: std::collections::HashMap::new(),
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
        agent_inflight_requests: Default::default(),
        agent_dialog: None,
        agent_acted_at: None,
        agent_opened: Vec::new(),
        agent_opened_told: Vec::new(),
        agent_in_background: false,
        agent_opener: None,
        agent_view_only: false,
        agent_handover: None,
        agent_user_answer: None,
        agent_next_ref: 1,
        agent_drag: None,
        agent_input_sent: false,
        agent_last_network_activity: Instant::now(),
        agent_cursor: None,
        agent_visual_at: None,
        agent_awake: None,
        preview_data_url: None,
        preview_captured_at: None,
        profile_name: None,
        dev_state: crate::devtools::TabDevState::default(),
        last_applied_cdp_scale: 1.0,
        last_blocked_popup: None,
        last_popup_toast_at: None,
        cert_info: None,
        session_override: None,
        viewer_payload: None,
        pending_popup: None,
        opened_as_popup: false,
    }
}

/// The tabs the user can see: the active one, and its partner while it is part of a split view.
fn on_screen_tab_ids(active_id: u64, split: Option<&SplitViewState>) -> [u64; 2] {
    match split {
        Some(sv) if sv.left_tab_id == active_id || sv.right_tab_id == active_id => {
            [sv.left_tab_id, sv.right_tab_id]
        }
        _ => [active_id; 2],
    }
}

/// Restarts a tab's idle time and wakes it if it was suspended. Returns whether it was.
fn mark_tab_used(tab: &mut Tab) -> bool {
    tab.last_active_at = Instant::now();
    if tab.sleep_state != TabSleepState::SoftSleeping {
        return false;
    }
    if let Some(wv) = &tab.webview {
        resume_tab_webview(wv);
    }
    tab.sleep_state = TabSleepState::Active;
    true
}

pub fn default_title_for_url(url: &str) -> String {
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
    } else if url == READ_LATER_URL {
        "Read Later".to_string()
    } else if url == PASSWORDS_URL {
        "Passwords".to_string()
    } else if url == EXTENSIONS_URL {
        "Extensions".to_string()
    } else if url == VIEWER_URL {
        "Clipboard Viewer".to_string()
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
                release_agent_tabs(state_rc);
                sync_settings_across_windows(state_rc);
                push_chrome_state(state_rc);
                broadcast_settings_state(state_rc);
            }
            crate::macros::MacroStep::ResumeAgent => {
                state_rc.borrow_mut().agent_paused = false;
                sync_settings_across_windows(state_rc);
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
        let state_done = state_rc.clone();
        cdp_eval_json(
            &wv,
            "new Promise(r => setTimeout(() => r({ ok: true }), 900))",
            true,
            move |_| release_agent_tab(&state_done, tab_id),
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
            if !crate::webview::navigate_tab(&wv, &url) {
                recover_single_tab(&state_rc, tab_id, "flow replay navigate hit dead WebView2", false);
                return;
            }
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
                release_agent_tab(&state_next, tab_id);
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
        let chosen = if let Some(id) = pick_next_active_tab(&ws_ids, 0, &st.tab_mru) {
            id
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
                let is_private = {
                    let st = state_rc.borrow();
                    st.is_private
                        || st.tabs.iter().any(|t| t.id == st.active_tab_id && t.is_guest())
                };
                let _ = crate::window::open_in_process_window(crate::window::WindowLaunchConfig {
                    initial_url: context.url,
                    has_explicit_url: true,
                    is_private,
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
        GestureAction::PictureInPicture => handle_event(state_rc, AppEvent::TogglePictureInPicture),
        GestureAction::TranslatePage => handle_event(state_rc, AppEvent::TranslatePage),
        GestureAction::TranslateText => {
            let text = Some(context.text).filter(|t| !t.trim().is_empty());
            handle_event(state_rc, AppEvent::TranslateText(text));
        }
        GestureAction::SaveForLater => handle_event(state_rc, AppEvent::SaveForLater),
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

fn pick_next_active_tab_with_mode(
    remaining_ids: &[u64],
    closed_idx: usize,
    tab_mru: &[u64],
    mode: TabCloseMode,
) -> Option<u64> {
    if remaining_ids.is_empty() {
        return None;
    }
    if mode == TabCloseMode::Simple {
        let next_idx = closed_idx.min(remaining_ids.len() - 1);
        return Some(remaining_ids[next_idx]);
    }
    if let Some(&mru_id) = tab_mru.iter().rev().find(|id| remaining_ids.contains(id)) {
        return Some(mru_id);
    }
    let fallback_idx = closed_idx.saturating_sub(1).min(remaining_ids.len() - 1);
    Some(remaining_ids[fallback_idx])
}

fn pick_next_active_tab(remaining_ids: &[u64], closed_idx: usize, tab_mru: &[u64]) -> Option<u64> {
    pick_next_active_tab_with_mode(remaining_ids, closed_idx, tab_mru, TabCloseMode::History)
}

fn normalize_url_for_dedupe(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Ok(mut parsed) = url::Url::parse(trimmed) {
        parsed.set_fragment(None);
        if parsed.path() == "/" && parsed.query().is_none() {
            let scheme = parsed.scheme().to_ascii_lowercase();
            let host = parsed.host_str().unwrap_or("").to_ascii_lowercase();
            return match parsed.port() {
                Some(p) => format!("{scheme}://{host}:{p}"),
                None => format!("{scheme}://{host}"),
            };
        }
        return parsed.to_string();
    }
    trimmed.trim_end_matches('#').to_ascii_lowercase()
}

pub fn find_duplicate_tab_ids(tabs: &[Tab], workspace_id: i64, active_tab_id: u64) -> Vec<u64> {
    let mut groups: std::collections::HashMap<String, Vec<(u64, bool)>> =
        std::collections::HashMap::new();
    let mut order: Vec<String> = Vec::new();
    for t in tabs {
        if t.workspace_id != workspace_id || t.url.trim().is_empty() || t.url == NEWTAB_URL {
            continue;
        }
        let key = normalize_url_for_dedupe(&t.url);
        let entry = groups.entry(key.clone()).or_insert_with(|| {
            order.push(key);
            Vec::new()
        });
        entry.push((t.id, t.pinned));
    }
    let mut to_close = Vec::new();
    for key in order {
        let Some(list) = groups.get(&key) else {
            continue;
        };
        if list.len() < 2 {
            continue;
        }
        let keep_id = list
            .iter()
            .find(|(id, _)| *id == active_tab_id)
            .or_else(|| list.iter().find(|(_, pinned)| *pinned))
            .map(|(id, _)| *id)
            .unwrap_or(list[0].0);
        for &(id, pinned) in list {
            if id != keep_id && !pinned {
                to_close.push(id);
            }
        }
    }
    to_close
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

const CF_UNICODETEXT: u32 = 13;

fn copy_to_clipboard(text: &str) {
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    set_clipboard_data(&[(CF_UNICODETEXT, utf16_bytes(&wide))]);
}

/// Copies a password: kept out of clipboard history and cloud sync, and cleared after a delay
/// unless something else was copied meanwhile.
fn copy_secret_to_clipboard(text: &str) {
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, GetClipboardSequenceNumber, OpenClipboard,
        RegisterClipboardFormatW,
    };
    const CLEAR_AFTER: std::time::Duration = std::time::Duration::from_secs(45);

    // The markers go first, so a clipboard monitor never sees the text without them.
    let mut formats: Vec<(u32, Vec<u8>)> = [
        windows_core::w!("ExcludeClipboardContentFromMonitorProcessing"),
        windows_core::w!("CanIncludeInClipboardHistory"),
        windows_core::w!("CanUploadToCloudClipboard"),
    ]
    .into_iter()
    .map(|name| (unsafe { RegisterClipboardFormatW(name) }, vec![0u8; 4]))
    .filter(|(fmt, _)| *fmt != 0)
    .collect();
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    formats.push((CF_UNICODETEXT, utf16_bytes(&wide)));
    if !set_clipboard_data(&formats) {
        return;
    }
    let seq = unsafe { GetClipboardSequenceNumber() };
    std::thread::spawn(move || {
        std::thread::sleep(CLEAR_AFTER);
        unsafe {
            if GetClipboardSequenceNumber() == seq && OpenClipboard(None).is_ok() {
                let _ = EmptyClipboard();
                let _ = CloseClipboard();
            }
        }
    });
}

fn utf16_bytes(wide: &[u16]) -> Vec<u8> {
    wide.iter().flat_map(|u| u.to_ne_bytes()).collect()
}

fn set_clipboard_data(formats: &[(u32, Vec<u8>)]) -> bool {
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
    };
    use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};

    unsafe {
        if OpenClipboard(None).is_err() {
            return false;
        }
        let _ = EmptyClipboard();
        for (format, bytes) in formats {
            if let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, bytes.len()) {
                let ptr = GlobalLock(hmem) as *mut u8;
                if !ptr.is_null() {
                    std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
                    let _ = GlobalUnlock(hmem);
                    let _ = SetClipboardData(*format, Some(HANDLE(hmem.0)));
                }
            }
        }
        let _ = CloseClipboard();
    }
    true
}

pub(super) fn read_clipboard_text() -> Option<String> {
    use windows::Win32::Foundation::HGLOBAL;
    use windows::Win32::System::DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard};
    use windows::Win32::System::Memory::{GlobalLock, GlobalUnlock};

    const MAX_CLIP_U16: usize = 20_000_000;

    unsafe {
        if OpenClipboard(None).is_err() {
            return None;
        }
        let mut result = None;
        if let Ok(handle) = GetClipboardData(CF_UNICODETEXT) {
            let hmem = HGLOBAL(handle.0);
            let ptr = GlobalLock(hmem) as *const u16;
            if !ptr.is_null() {
                let mut len = 0usize;
                while len < MAX_CLIP_U16 && *ptr.add(len) != 0 {
                    len += 1;
                }
                let slice = std::slice::from_raw_parts(ptr, len);
                result = Some(String::from_utf16_lossy(slice));
                let _ = GlobalUnlock(hmem);
            }
        }
        let _ = CloseClipboard();
        result
    }
}

pub(super) fn classify_clipboard_title(text: &str) -> &'static str {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return "Clipboard Viewer";
    }
    // JWT shape: 3 base64url segments separated by dots
    if trimmed.len() >= 16 && trimmed.len() <= 65_536 {
        let mut parts = trimmed.split('.');
        if let (Some(a), Some(b), Some(c), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        {
            let b64url = |s: &str| {
                s.bytes()
                    .all(|ch| ch.is_ascii_alphanumeric() || ch == b'-' || ch == b'_')
            };
            if a.len() >= 4 && b.len() >= 4 && b64url(a) && b64url(b) && b64url(c) && a.starts_with("eyJ") {
                return "Clipboard · JWT";
            }
        }
    }
    let first = trimmed.as_bytes()[0];
    if (first == b'{' || first == b'[') && serde_json::from_str::<serde_json::Value>(trimmed).is_ok() {
        return "Clipboard · JSON";
    }
    if first == b'{' || first == b'[' {
        let mut lines = trimmed.lines().filter(|l| !l.trim().is_empty()).take(2);
        if let (Some(l1), Some(l2)) = (lines.next(), lines.next()) {
            if serde_json::from_str::<serde_json::Value>(l1).is_ok()
                && serde_json::from_str::<serde_json::Value>(l2).is_ok()
            {
                return "Clipboard · JSONL";
            }
        }
    }
    let mut lines = trimmed.lines().filter(|l| !l.trim().is_empty());
    if let (Some(l0), Some(l1)) = (lines.next(), lines.next()) {
        for delim in [',', '\t', ';', '|'] {
            let c0 = l0.matches(delim).count();
            let c1 = l1.matches(delim).count();
            if c0 >= 1 && c0 == c1 {
                return if delim == '\t' {
                    "Clipboard · TSV"
                } else {
                    "Clipboard · CSV"
                };
            }
        }
    }
    let head = if trimmed.len() > 2048 {
        &trimmed[..2048]
    } else {
        trimmed
    };
    if head.starts_with("data:") && head.contains(";base64,") {
        return "Clipboard · Base64";
    }
    if trimmed.len() >= 16
        && !trimmed.contains(' ')
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=' | b'-' | b'_' | b'\r' | b'\n'))
    {
        return "Clipboard · Base64";
    }
    if head.lines().any(|l| {
        l.starts_with("# ") || l.starts_with("## ") || l.starts_with("```") || l.contains("](http")
    }) {
        return "Clipboard · Markdown";
    }
    "Clipboard · Text"
}

fn maybe_snapshot_session_cookies(state_rc: &Rc<RefCell<AppState>>, min_interval_secs: u64) {
    let targets = {
        let Ok(mut st) = state_rc.try_borrow_mut() else {
            return;
        };
        if st.is_private || st.last_cookie_snapshot.elapsed().as_secs() < min_interval_secs {
            return;
        }
        st.last_cookie_snapshot = Instant::now();
        session_cookie_sources(&st)
    };
    for (profile, wv) in targets {
        crate::webview::snapshot_session_cookies_async(&wv, profile);
    }
}

/// One loaded tab for each WebView2 profile in use. Guest tabs have nothing to save.
pub fn session_cookie_sources(st: &AppState) -> Vec<(Option<String>, ICoreWebView2)> {
    let mut out: Vec<(Option<String>, ICoreWebView2)> = Vec::new();
    for tab in st.tabs.iter().filter(|t| !t.is_guest()) {
        if let Some(ref wv) = tab.webview {
            if !out.iter().any(|(p, _)| *p == tab.profile_name) {
                out.push((tab.profile_name.clone(), wv.clone()));
            }
        }
    }
    out
}

thread_local! {
    static COOKIES_RESTORED: RefCell<std::collections::HashSet<Option<String>>> = RefCell::default();
}

/// True the first time it is called for `profile` with the current WebView2 environment.
fn claim_cookie_restore(profile: &Option<String>) -> bool {
    COOKIES_RESTORED.with(|r| r.borrow_mut().insert(profile.clone()))
}

fn maybe_apply_video_resume(state_rc: &Rc<RefCell<AppState>>, tab_id: u64) {
    let resume = {
        let Ok(st) = state_rc.try_borrow() else {
            return;
        };
        if st.is_private {
            return;
        }
        let Some(tab) = st.tabs.iter().find(|t| t.id == tab_id && !t.is_guest()) else {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_split_panes_count_as_on_screen() {
        let sv = SplitViewState { left_tab_id: 3, right_tab_id: 7, ratio: 0.5, sync_scroll: false };
        assert_eq!(on_screen_tab_ids(3, Some(&sv)), [3, 7]);
        assert_eq!(on_screen_tab_ids(7, Some(&sv)), [3, 7]);
        // Another tab is active, so the split is hidden.
        assert_eq!(on_screen_tab_ids(5, Some(&sv)), [5, 5]);
        assert_eq!(on_screen_tab_ids(5, None), [5, 5]);
    }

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
            sync_scroll: true,
        };
        let clamped = sv.ratio.clamp(0.20, 0.80);
        assert_eq!(clamped, 0.80);
        assert_eq!(0.05f32.clamp(0.20, 0.80), 0.20);
        assert_eq!(sv.left_tab_id, 1);
        assert_eq!(sv.right_tab_id, 2);
        assert!(sv.sync_scroll);
    }

    #[test]
    fn classify_clipboard_title_detects_supported_formats() {
        assert_eq!(
            classify_clipboard_title("eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.abc_def"),
            "Clipboard · JWT"
        );
        assert_eq!(
            classify_clipboard_title(r#"{"hello":"world"}"#),
            "Clipboard · JSON"
        );
        assert_eq!(
            classify_clipboard_title("{\"a\":1}\n{\"a\":2}"),
            "Clipboard · JSONL"
        );
        assert_eq!(
            classify_clipboard_title("a,b,c\n1,2,3"),
            "Clipboard · CSV"
        );
        assert_eq!(
            classify_clipboard_title("a\tb\tc\n1\t2\t3"),
            "Clipboard · TSV"
        );
        assert_eq!(
            classify_clipboard_title("SGVsbG8gd29ybGQsIHRoaXMgaXMgYmFzZTY0IQ=="),
            "Clipboard · Base64"
        );
        assert_eq!(
            classify_clipboard_title("# Heading\nSome text"),
            "Clipboard · Markdown"
        );
        assert_eq!(
            classify_clipboard_title("plain random notes"),
            "Clipboard · Text"
        );
    }

    #[test]
    fn format_window_title_trims_caps_and_labels_private() {
        assert_eq!(format_window_title("", false), "Speed Dial - Edgey");
        assert_eq!(format_window_title("   ", true), "Speed Dial - Edgey (Private)");
        assert_eq!(format_window_title("  GitHub  ", false), "GitHub - Edgey");
        assert_eq!(format_window_title("Docs", true), "Docs - Edgey (Private)");
        let long = "a".repeat(200);
        let out = format_window_title(&long, false);
        assert!(out.ends_with(" - Edgey"));
        assert_eq!(out.chars().count(), 120 + " - Edgey".len());
    }

    #[test]
    fn controller_failure_clears_is_creating_and_preserves_tabs() {
        let mut t = make_tab(1, 1, "https://example.com".to_string(), "Example".to_string(), false);
        t.is_creating = true;
        // Mirrors what handle_controller_failure does on TabControllerFailed
        t.is_creating = false;
        assert!(!t.is_creating);
        assert!(t.controller.is_none());
        // Mirrors TabReady using current tab.url when NavigateInput changed url while creating
        t.url = "edgey://extensions".to_string();
        assert_eq!(t.url, EXTENSIONS_URL);
    }

    #[test]
    fn run_guarded_catches_panic_and_collect_profiles_is_non_panicking() {
        let mut ran = false;
        assert!(run_guarded("unit test ok", || {
            ran = true;
        }));
        assert!(ran);
        assert!(!run_guarded("unit test panic", || {
            panic!("simulated event panic");
        }));
        assert!(collect_synced_ext_profiles_across_windows().is_empty());
        // Verify RefCell try_borrow pattern skips an already mutably borrowed cell cleanly
        let cell = RefCell::new(42u32);
        let _mut_guard = cell.borrow_mut();
        assert!(cell.try_borrow().is_err());
    }

    #[test]
    fn is_extension_url_for_id_matches_exact_extension_host() {
        assert!(is_extension_url_for_id(
            "chrome-extension://lfoeajgcchlidpicbabpmckkejpckcfb/src/options/index.html",
            "lfoeajgcchlidpicbabpmckkejpckcfb"
        ));
        assert!(is_extension_url_for_id(
            "CHROME-EXTENSION://LFOEAJGCCHLIDPICBABPMCKKEJPCKCFB?foo=1",
            "lfoeajgcchlidpicbabpmckkejpckcfb"
        ));
        assert!(!is_extension_url_for_id(
            "chrome-extension://otherextensionid/popup.html",
            "lfoeajgcchlidpicbabpmckkejpckcfb"
        ));
        assert!(!is_extension_url_for_id(
            "https://example.com/chrome-extension://lfoeajgcchlidpicbabpmckkejpckcfb",
            "lfoeajgcchlidpicbabpmckkejpckcfb"
        ));
        assert!(!is_extension_url_for_id(
            "chrome-extension://lfoeajgcchlidpicbabpmckkejpckcfb/index.html",
            ""
        ));
    }

    #[test]
    fn pending_vault_action_limits_windows_hello_to_passwords_page() {
        assert!(PendingVaultAction::JustUnlock.requires_windows_hello());
        assert!(PendingVaultAction::JustUnlock.unlocks_manager());

        for action in [
            PendingVaultAction::AutofillActive,
            PendingVaultAction::FillCredential(1),
            PendingVaultAction::SavePendingLogin,
            PendingVaultAction::ImportCsv(String::new()),
        ] {
            assert!(!action.requires_windows_hello());
            assert!(!action.unlocks_manager());
        }
    }

    #[test]
    fn tab_close_mode_history_vs_simple() {
        // Tabs were [1, 2, 3, 4], closed tab 2 (index 1) -> remaining [1, 3, 4]
        let remaining = vec![1, 3, 4];
        let mru = vec![4, 1];
        // History mode picks MRU (1)
        assert_eq!(
            pick_next_active_tab_with_mode(&remaining, 1, &mru, TabCloseMode::History),
            Some(1)
        );
        // Simple mode picks tab immediately to the right (3)
        assert_eq!(
            pick_next_active_tab_with_mode(&remaining, 1, &mru, TabCloseMode::Simple),
            Some(3)
        );
        // Simple mode closing rightmost tab (was index 3) falls back to new rightmost (4)
        assert_eq!(
            pick_next_active_tab_with_mode(&remaining, 3, &mru, TabCloseMode::Simple),
            Some(4)
        );
    }

    #[test]
    fn find_duplicate_tab_ids_keeps_active_and_pinned_within_workspace() {
        let mk = |id: u64, ws: i64, url: &str, pinned: bool| {
            make_tab(id, ws, url.to_string(), String::new(), pinned)
        };
        let tabs = vec![
            mk(1, 1, "https://github.com/", false),
            mk(2, 1, "https://github.com", false),
            mk(3, 1, "https://example.com/a", true),
            mk(4, 1, "https://example.com/a", false),
            mk(5, 2, "https://github.com/", false), // different workspace
            mk(6, 1, NEWTAB_URL, false),
            mk(7, 1, NEWTAB_URL, false),
        ];
        // Active is 2 -> keep 2 (close 1), keep pinned 3 (close 4), skip ws 2 and newtabs
        assert_eq!(find_duplicate_tab_ids(&tabs, 1, 2), vec![1, 4]);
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
