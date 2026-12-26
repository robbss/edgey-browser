use crate::app::{
    active_device_stage_layout, active_split_layout, effective_chrome_height_dip, enqueue_event,
    AppEvent, AppState,
};
use crate::d2d::{
    pt_in_rect, rgb_f, rgba, shared_d2d, BitmapCache, D2dTargetPool, DrawCtx, NativeTextInput,
    TextInputColors,
};
use crate::devtools::{DeviceFrameKind, DragHandleAxis};
use crate::omnibox::NEWTAB_URL;
use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;
use windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_PER_PRIMITIVE;
use windows::Win32::UI::WindowsAndMessaging::IsZoomed;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChromeHitAction {
    BrandMenu,
    TabGroup(i64),
    Tab(u64),
    TabAudio(u64),
    TabClose(u64),
    NewTab,
    DragSpacer,
    UpdatePill,
    WinMin,
    WinMax,
    WinClose,
    NavBack,
    NavFwd,
    NavReload,
    SiteInfo,
    Omnibox,
    Bookmark,
    RecPill,
    Downloads,
    AgentPill,
    AgentDone(u64),
    AgentCancel(u64),
    DevHudPill,
    SplitSyncPill,
    Shield,
    ExtensionsMenu,
    ExtensionButton(String),
    DevPreset,
    DevWidth,
    DevHeight,
    DevZoom,
    DevDpr,
    DevNetwork,
    DevRotate,
    DevMore,
    DevExit,
}

#[derive(Debug, Clone)]
pub struct ChromeHitBox {
    pub rect: (f32, f32, f32, f32),
    pub action: ChromeHitAction,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ChromeFocusedInput {
    #[default]
    None,
    Omnibox,
    DevWidth,
    DevHeight,
}

#[derive(Debug, Clone)]
pub struct ChromeToast {
    pub text: String,
    pub action_label: Option<String>,
    pub action_id: Option<String>,
    pub expires_at: Instant,
}

#[derive(Debug, Clone)]
pub struct TabDragState {
    pub tab_id: u64,
    pub grab_offset_x: f32,
    pub start_x: f32,
    pub start_y: f32,
    pub current_x: f32,
    pub active: bool,
}

pub const OMNIBOX_TEXT_INSET_X: f32 = 26.0;
const TOOL_W: f32 = 28.0;
/// Room kept for the address bar and status pills before pinned extensions move to the menu.
const ADDRESS_ROOM: f32 = 420.0;

/// How many pinned extensions fit beside the puzzle button. The menu lists all of them.
fn pinned_extension_room(width_dip: f32) -> usize {
    // Back, forward and reload on the left; the menu and downloads buttons on the right.
    let free = width_dip - 104.0 - ADDRESS_ROOM - 2.0 * TOOL_W - 10.0;
    (free / TOOL_W).max(0.0) as usize
}

pub fn toast_action_event(id: &str) -> Option<AppEvent> {
    match id {
        "allow_last_popup" => Some(AppEvent::AllowLastBlockedPopup),
        "read_later" => Some(AppEvent::OpenReadLater(None)),
        _ => None,
    }
}

pub struct ChromeUiState {
    pub omnibox: NativeTextInput,
    pub dev_width_input: NativeTextInput,
    pub dev_height_input: NativeTextInput,
    pub active_input: ChromeFocusedInput,
    pub omnibox_rect_dip: (f32, f32, f32, f32),
    pub hover_action: Option<ChromeHitAction>,
    pub pressed_action: Option<ChromeHitAction>,
    pub hit_boxes: Vec<ChromeHitBox>,
    pub drag_tab: Option<TabDragState>,
    pub tab_anim_x: std::collections::HashMap<u64, f32>,
    pub tab_slots: Vec<(u64, bool, f32, f32)>,
    pub tab_strip_bounds: (f32, f32),
    pub last_anim_at: Option<Instant>,
    pub hover_tab_id: Option<(u64, f32, f32, Instant)>,
    pub preview_shown_for: Option<u64>,
    pub toast: Option<ChromeToast>,
    pub mouse_selecting: bool,
    pub omnibox_pending_drag: Option<(f32, usize)>,
    pub omnibox_last_click: Option<(Instant, f32, u8)>,
    pub bitmaps: BitmapCache,
}

impl Default for ChromeUiState {
    fn default() -> Self {
        Self {
            omnibox: NativeTextInput::new("Search Google or enter address…"),
            dev_width_input: NativeTextInput::new("W"),
            dev_height_input: NativeTextInput::new("H"),
            active_input: ChromeFocusedInput::None,
            omnibox_rect_dip: (100.0, 39.0, 700.0, 65.0),
            hover_action: None,
            pressed_action: None,
            hit_boxes: Vec::new(),
            drag_tab: None,
            tab_anim_x: std::collections::HashMap::new(),
            tab_slots: Vec::new(),
            tab_strip_bounds: (38.0, 800.0),
            last_anim_at: None,
            hover_tab_id: None,
            preview_shown_for: None,
            toast: None,
            mouse_selecting: false,
            omnibox_pending_drag: None,
            omnibox_last_click: None,
            bitmaps: BitmapCache::default(),
        }
    }
}

thread_local! {
    static MAIN_D2D_TARGETS: RefCell<D2dTargetPool> = const { RefCell::new(D2dTargetPool::new()) };
}

pub fn remove_main_target(hwnd: HWND) {
    MAIN_D2D_TARGETS.with(|pool| pool.borrow_mut().remove(hwnd));
}

fn group_accent_color(color: &str) -> D2D1_COLOR_F {
    match color {
        "slate" => rgb_f(148, 163, 184),
        "sage" => rgb_f(52, 211, 153),
        "amber" => rgb_f(251, 191, 36),
        "rose" => rgb_f(251, 113, 133),
        "violet" => rgb_f(167, 139, 250),
        _ => rgb_f(56, 189, 248), // ice
    }
}

fn split_url_parts(raw: &str) -> (&str, &str, &str) {
    if raw == NEWTAB_URL || raw.is_empty() {
        return ("", "", "");
    }
    if let Some(rest) = raw.strip_prefix("https://") {
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        return ("https://", &rest[..end], &rest[end..]);
    }
    if let Some(rest) = raw.strip_prefix("http://") {
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        return ("http://", &rest[..end], &rest[end..]);
    }
    if let Some(rest) = raw.strip_prefix("edgey://") {
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        return ("edgey://", &rest[..end], &rest[end..]);
    }
    ("", raw, "")
}

impl ChromeUiState {
    pub fn show_toast(
        &mut self,
        text: &str,
        action_label: Option<&str>,
        action_id: Option<&str>,
    ) {
        let dur_ms = if action_label.is_some() { 4500 } else { 2600 };
        self.toast = Some(ChromeToast {
            text: text.to_string(),
            action_label: action_label.map(|s| s.to_string()),
            action_id: action_id.map(|s| s.to_string()),
            expires_at: Instant::now() + Duration::from_millis(dur_ms),
        });
    }

    pub fn expire_toast(&mut self) -> bool {
        if let Some(ref t) = self.toast {
            if Instant::now() >= t.expires_at {
                self.toast = None;
                return true;
            }
        }
        false
    }

    pub fn focus_omnibox(&mut self, active_url: &str, preserve_if_focused: bool) {
        if preserve_if_focused && self.active_input == ChromeFocusedInput::Omnibox && self.omnibox.focused {
            return;
        }
        self.dev_width_input.focused = false;
        self.dev_height_input.focused = false;
        self.active_input = ChromeFocusedInput::Omnibox;
        self.omnibox.focused = true;
        self.omnibox.caret_visible = true;
        let initial = if active_url == NEWTAB_URL {
            ""
        } else {
            active_url
        };
        self.omnibox.set_text(initial);
        self.omnibox.select_all();
    }

    pub fn blur_all_inputs(&mut self) {
        self.active_input = ChromeFocusedInput::None;
        self.omnibox.focused = false;
        self.dev_width_input.focused = false;
        self.dev_height_input.focused = false;
        self.mouse_selecting = false;
        self.omnibox_pending_drag = None;
    }

    pub fn hit_test(&self, x: f32, y: f32) -> Option<ChromeHitAction> {
        // Iterate in reverse so top-most drawn controls (e.g., tab close button over tab) win
        for hb in self.hit_boxes.iter().rev() {
            if pt_in_rect(x, y, hb.rect) {
                return Some(hb.action.clone());
            }
        }
        None
    }

    pub fn tick_caret_blink(&mut self) -> bool {
        match self.active_input {
            ChromeFocusedInput::Omnibox => {
                self.omnibox.caret_visible = !self.omnibox.caret_visible;
                true
            }
            ChromeFocusedInput::DevWidth => {
                self.dev_width_input.caret_visible = !self.dev_width_input.caret_visible;
                true
            }
            ChromeFocusedInput::DevHeight => {
                self.dev_height_input.caret_visible = !self.dev_height_input.caret_visible;
                true
            }
            ChromeFocusedInput::None => false,
        }
    }

    pub fn active_text_input_mut(&mut self) -> Option<&mut NativeTextInput> {
        match self.active_input {
            ChromeFocusedInput::Omnibox => Some(&mut self.omnibox),
            ChromeFocusedInput::DevWidth => Some(&mut self.dev_width_input),
            ChromeFocusedInput::DevHeight => Some(&mut self.dev_height_input),
            ChromeFocusedInput::None => None,
        }
    }

    pub fn step_tab_animations(&mut self) -> bool {
        let now = Instant::now();
        let dt = self
            .last_anim_at
            .map(|prev| now.duration_since(prev).as_secs_f32())
            .unwrap_or(1.0 / 60.0)
            .clamp(0.001, 0.05);
        self.last_anim_at = Some(now);
        let alpha = 1.0 - (-dt * 24.0).exp();
        let dragged_id = self.drag_tab.as_ref().filter(|d| d.active).map(|d| d.tab_id);
        let mut animating = dragged_id.is_some();
        for &(tid, _, target_x, _) in &self.tab_slots {
            if Some(tid) == dragged_id {
                continue;
            }
            let cur = self.tab_anim_x.entry(tid).or_insert(target_x);
            let diff = target_x - *cur;
            if diff.abs() < 0.35 {
                *cur = target_x;
            } else {
                *cur += diff * alpha;
                animating = true;
            }
        }
        if !animating {
            self.last_anim_at = None;
        }
        animating
    }
}

pub fn paint_window_d2d(
    state_rc: &Rc<RefCell<AppState>>,
    hwnd: HWND,
    width_px: i32,
    height_px: i32,
    active_dev_drag: Option<(DragHandleAxis, u32, u32)>,
    split_dragging: bool,
) {
    let Some(shared) = shared_d2d() else {
        return;
    };
    let w_px = width_px.max(1) as u32;
    let h_px = height_px.max(1) as u32;
    let dpi = {
        let Ok(st) = state_rc.try_borrow() else {
            return;
        };
        st.dpi.max(96) as f32
    };
    let scale = dpi / 96.0;
    let width_dip = w_px as f32 / scale;
    let height_dip = h_px as f32 / scale;

    let recreated = !MAIN_D2D_TARGETS.with(|pool| {
        pool.borrow_mut().with_target(hwnd, w_px, h_px, dpi, &shared, |rt, brush| {
        let Ok(mut st) = state_rc.try_borrow_mut() else {
            return true;
        };
        let ctx = DrawCtx::from_cached(rt, &shared, brush);

        unsafe {
            rt.BeginDraw();
            rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            rt.Clear(Some(&rgb_f(16, 18, 23)));
        }

        let is_fs = st.browser_fullscreen || st.html_fullscreen_tab_id == Some(st.active_tab_id);
        let maximized = unsafe { IsZoomed(hwnd).as_bool() };
        let chrome_h_dip = effective_chrome_height_dip(&st);
        let stage_layout = active_device_stage_layout(&st, width_px, height_px);
        let split_layout = if stage_layout.is_none() {
            active_split_layout(&st, width_px, height_px)
        } else {
            None
        };

        // Snapshot minimal data before mutating st.chrome_ui
        let ws_tabs: Vec<_> = st
            .tabs
            .iter()
            .filter(|t| t.workspace_id == st.active_workspace_id)
            .map(|t| {
                let host = crate::omnibox::extract_host(&t.url);
                (
                    t.id,
                    t.title.clone(),
                    t.url.clone(),
                    t.favicon_uri.clone(),
                    t.pinned,
                    t.group_id,
                    t.is_playing_audio,
                    t.is_muted,
                    t.sleep_state != crate::app::TabSleepState::Active,
                    t.agent_accessible,
                    t.blocked_count,
                    st.adblock.is_enabled_for(t.id, &host),
                    t.is_loading,
                    t.can_go_back,
                    t.can_go_forward,
                    t.session_override.as_ref().map(|ov| match ov {
                        crate::app::TabSessionOverride::GuestPrivate => ("Guest".to_string(), true),
                        crate::app::TabSessionOverride::NamedProfile { label, .. } => {
                            (label.clone(), false)
                        }
                    }),
                )
            })
            .collect();
        let groups = st.tab_groups.clone();
        let active_id = st.active_tab_id;
        let is_private = st.is_private;
        let workspace_name = st
            .workspaces
            .iter()
            .find(|w| w.id == st.active_workspace_id)
            .map(|w| w.name.clone())
            .unwrap_or_else(|| "Main".to_string());
        let build_sd_workspaces = |st: &AppState| -> Vec<crate::speed_dial_ui::SdWorkspaceItem> {
            st.workspaces
                .iter()
                .map(|w| crate::speed_dial_ui::SdWorkspaceItem {
                    id: w.id,
                    name: w.name.clone(),
                    isolated: w.isolated,
                    tab_count: st.tabs.iter().filter(|t| t.workspace_id == w.id).count(),
                    active: w.id == st.active_workspace_id,
                })
                .collect()
        };
        let split_view = st.split_view;
        let update_ready = matches!(
            &st.update_status,
            crate::updater::UpdateStatus::ReadyToRestart { .. }
        );
        let update_ver = match &st.update_status {
            crate::updater::UpdateStatus::ReadyToRestart { version, .. } => version.clone(),
            _ => String::new(),
        };
        let running: Vec<(u64, u64)> = st
            .downloads
            .iter()
            .map(|d| (&d.status, d.received_bytes, d.total_bytes))
            .chain(st.torrents.iter().map(|t| (&t.status, t.received_bytes, t.total_bytes)))
            .filter(|(status, _, _)| crate::download_menu::is_running(status))
            .map(|(_, received, total)| (received, total))
            .collect();
        // Stays until the list is empty.
        st.downloads_button_shown |= !st.downloads.is_empty()
            || !st.torrents.is_empty()
            || (!st.is_private && !st.shares.is_empty());
        let downloads_button = st.downloads_button_shown.then(|| {
            let unconfirmed = st.downloads.iter().any(|d| d.status == crate::download_menu::UNCONFIRMED);
            crate::download_menu::button_state(&running, unconfirmed, st.download_outcome.map(|o| o.0))
        });
        let downloads_menu_open = st.overlay_mode == crate::app::OverlayMode::DownloadsMenu;
        let agent_conn = st.agent_connected_count;
        let agent_tabs = st.tabs.iter().filter(|t| t.agent_accessible).count();
        let agent_paused = st.agent_paused;
        let agent_status = st.agent_status_text.clone();
        let agent_needs_user = st.tabs.iter().any(|t| t.agent_handover.is_some());
        let handover = st
            .tabs
            .iter()
            .find(|t| t.id == st.active_tab_id)
            .and_then(|t| Some((t.id, t.agent_handover.clone()?)))
            .filter(|_| !is_fs);
        let rec_steps = st.recording.as_ref().map(|r| r.steps.len());

        let active_tab_ref = ws_tabs.iter().find(|t| t.0 == active_id).or_else(|| ws_tabs.first());
        let active_url = active_tab_ref.map(|t| t.2.clone()).unwrap_or_default();
        let can_back = active_tab_ref.is_some_and(|t| t.13);
        let can_fwd = active_tab_ref.is_some_and(|t| t.14);
        let is_loading = active_tab_ref.is_some_and(|t| t.12);
        let blocked_cnt = active_tab_ref.map(|t| t.10).unwrap_or(0);
        let shield_on = active_tab_ref.is_some_and(|t| t.11);

        let dev_state_opt = st
            .tabs
            .iter()
            .find(|t| t.id == active_id)
            .map(|t| t.dev_state.clone());
        let dev_hud_badge = dev_state_opt.as_ref().and_then(|d| d.badge_text());
        let show_dev_hud =
            dev_hud_badge.is_some() || crate::devtools::is_localhost_url(&active_url);
        let is_private_win = st.is_private;
        let can_bookmark = active_url.starts_with("http://") || active_url.starts_with("https://");
        let is_bookmarked = can_bookmark && st.storage.is_bookmarked(&active_url);
        let extensions_menu_open = st.overlay_mode == crate::app::OverlayMode::ExtensionsMenu;
        let shield_menu_open = st.overlay_mode == crate::app::OverlayMode::ShieldMenu;
        let site_info_open = st.overlay_mode == crate::app::OverlayMode::SiteInfoMenu;
        let active_ext_popup_id = if st.ext_popup_visible {
            st.ext_popup_ext_id.clone()
        } else {
            None
        };
        let pinned_exts: Vec<(String, String, String)> = if is_private_win {
            Vec::new()
        } else {
            st.extensions
                .iter()
                .filter(|e| e.enabled && e.pinned)
                .take(pinned_extension_room(width_dip))
                .map(|e| (e.id.clone(), e.name.clone(), e.icon_data_uri.clone()))
                .collect()
        };

        let dev_bar_info = stage_layout.zip(dev_state_opt.as_ref()).map(|(l, d)| {
            (
                l.preset.display_label().to_string(),
                l.preset.short_label().to_string(),
                l.logical_w,
                l.logical_h,
                l.dpr,
                l.rotated,
                l.frame_kind != DeviceFrameKind::Monitor,
                d.viewport_scale_mode.label(),
                (l.render_scale * 100.0).round() as u32,
                d.network
                    .map(|n| n.short_label().to_string())
                    .unwrap_or_else(|| "Online".to_string()),
                d.network.is_some(),
                d.cpu_throttle,
                d.disable_cache,
            )
        });

        let ui = &mut st.chrome_ui;
        ui.hit_boxes.clear();

        if !is_fs {
            let hover = ui.hover_action.clone();
            let pressed = ui.pressed_action.clone();

            // --- 1. TAB STRIP (0..34) ---
            ctx.fill_rect(0.0, 0.0, width_dip, 34.0, rgb_f(16, 18, 23));

            // Brand menu button
            let brand_rect = (8.0, 4.0, 38.0, 32.0);
            if hover.as_ref() == Some(&ChromeHitAction::BrandMenu) {
                ctx.fill_rounded(brand_rect.0, brand_rect.1, brand_rect.2, brand_rect.3, 5.0, rgba(255, 255, 255, 0.09));
            }
            ctx.draw_brand_logo(23.0, 18.0, rgb_f(226, 232, 240));
            ui.hit_boxes.push(ChromeHitBox {
                rect: if maximized { (brand_rect.0, 0.0, brand_rect.2, 33.0) } else { brand_rect },
                action: ChromeHitAction::BrandMenu,
            });

            let mut x = 42.0;

            if is_private {
                let pr = (x, 7.0, x + 54.0, 27.0);
                ctx.fill_rounded(pr.0, pr.1, pr.2, pr.3, 3.0, rgba(203, 213, 225, 0.12));
                ctx.stroke_rounded(pr.0, pr.1, pr.2, pr.3, 3.0, rgba(203, 213, 225, 0.25), 1.0);
                ctx.draw_text("Private", &shared.formats.ui_11_semi, pr.0 + 7.0, pr.1, pr.2, pr.3, rgb_f(226, 232, 240));
                x += 60.0;
            }

            // Right-side window controls + update pill
            let win_w = 44.0;
            let wc_start = width_dip - win_w * 3.0;
            let r_min = (wc_start, 0.0, wc_start + win_w, 33.0);
            let r_max = (wc_start + win_w, 0.0, wc_start + win_w * 2.0, 33.0);
            let r_cls = (wc_start + win_w * 2.0, 0.0, width_dip, 33.0);
            if hover.as_ref() == Some(&ChromeHitAction::WinMin) {
                ctx.fill_rect(r_min.0, r_min.1, r_min.2, r_min.3, rgba(255, 255, 255, 0.08));
            }
            if hover.as_ref() == Some(&ChromeHitAction::WinMax) {
                ctx.fill_rect(r_max.0, r_max.1, r_max.2, r_max.3, rgba(255, 255, 255, 0.08));
            }
            if hover.as_ref() == Some(&ChromeHitAction::WinClose) {
                ctx.fill_rect(r_cls.0, r_cls.1, r_cls.2, r_cls.3, rgb_f(225, 29, 72));
            }
            let min_col = if hover.as_ref() == Some(&ChromeHitAction::WinMin) { rgb_f(248, 250, 252) } else { rgb_f(143, 152, 168) };
            let max_col = if hover.as_ref() == Some(&ChromeHitAction::WinMax) { rgb_f(248, 250, 252) } else { rgb_f(143, 152, 168) };
            let cls_col = if hover.as_ref() == Some(&ChromeHitAction::WinClose) { rgb_f(255, 255, 255) } else { rgb_f(143, 152, 168) };
            ctx.draw_icon_win_min((r_min.0 + r_min.2) * 0.5, 16.5, min_col);
            ctx.draw_icon_win_max((r_max.0 + r_max.2) * 0.5, 16.5, maximized, max_col);
            ctx.draw_icon_win_close((r_cls.0 + r_cls.2) * 0.5, 16.5, cls_col);
            ui.hit_boxes.push(ChromeHitBox { rect: r_min, action: ChromeHitAction::WinMin });
            ui.hit_boxes.push(ChromeHitBox { rect: r_max, action: ChromeHitAction::WinMax });
            ui.hit_boxes.push(ChromeHitBox { rect: r_cls, action: ChromeHitAction::WinClose });

            let mut right_limit = wc_start - 6.0;
            if update_ready && !update_ver.is_empty() {
                let lbl = "Restart to update";
                let pw = ctx.measure_text_width(lbl, &shared.formats.ui_11_semi) + 18.0;
                let ur = (right_limit - pw, 6.0, right_limit, 28.0);
                let is_hov = hover.as_ref() == Some(&ChromeHitAction::UpdatePill);
                ctx.fill_rounded(
                    ur.0,
                    ur.1,
                    ur.2,
                    ur.3,
                    11.0,
                    if is_hov { rgb_f(52, 211, 153) } else { rgb_f(16, 185, 129) },
                );
                ctx.draw_text(lbl, &shared.formats.ui_11_semi, ur.0 + 9.0, ur.1, ur.2 - 9.0, ur.3, rgb_f(6, 20, 16));
                ui.hit_boxes.push(ChromeHitBox { rect: ur, action: ChromeHitAction::UpdatePill });
                right_limit = ur.0 - 8.0;
            }

            // Compute tab widths (200px default, shrinking smoothly down to 44px; pinned 36px)
            let new_btn_reserve = 36.0;
            let avail_tabs_w = (right_limit - x - new_btn_reserve - 28.0).max(80.0);
            let mut seen_groups: Vec<i64> = Vec::new();
            let mut group_pills_w = 0.0f32;
            let mut visible_count = 0usize;
            let mut pinned_count = 0usize;
            for t in &ws_tabs {
                let grp = groups.iter().find(|g| g.id == t.5);
                if let Some(g) = grp {
                    if !seen_groups.contains(&g.id) {
                        seen_groups.push(g.id);
                        group_pills_w += ctx.measure_text_width(&g.name, &shared.formats.ui_11_semi) + 26.0;
                    }
                    if g.collapsed && t.0 != active_id {
                        continue;
                    }
                }
                if t.4 {
                    pinned_count += 1;
                } else {
                    visible_count += 1;
                }
            }
            let norm_avail = (avail_tabs_w - group_pills_w - pinned_count as f32 * 38.0).max(44.0);
            let tab_w = if visible_count > 0 {
                (norm_avail / visible_count as f32).clamp(44.0, 200.0)
            } else {
                200.0
            };

            // Full-width tab-strip bottom divider (drawn BEFORE active tab so active tab merges into nav strip)
            ctx.draw_line(0.0, 33.5, width_dip, 33.5, rgba(255, 255, 255, 0.09), 1.0);

            let strip_min_x = x;
            let strip_max_x = (right_limit - new_btn_reserve).max(strip_min_x + 44.0);
            ui.tab_strip_bounds = (strip_min_x, strip_max_x);
            let mut new_slots: Vec<(u64, bool, f32, f32)> = Vec::new();

            struct TabDrawItem {
                idx_in_ws: usize,
                tx: f32,
                target_x: f32,
                tw: f32,
                is_dragged: bool,
                grp_color: Option<D2D1_COLOR_F>,
            }
            let mut draw_items: Vec<TabDrawItem> = Vec::new();
            let drag_snapshot = ui.drag_tab.clone();
            let mut drawn_groups: Vec<i64> = Vec::new();
            let mut needs_tab_anim = false;

            for (idx_in_ws, t) in ws_tabs.iter().enumerate() {
                let (tid, _, _, _, pinned, gid, _, _, _, _, _, _, _, _, _, _) = *t;
                let grp = groups.iter().find(|g| g.id == gid);
                if let Some(g) = grp {
                    if !drawn_groups.contains(&g.id) {
                        drawn_groups.push(g.id);
                        let gw = ctx.measure_text_width(&g.name, &shared.formats.ui_11_semi) + 22.0;
                        let gr = (x, 7.0, x + gw, 28.0);
                        let col = group_accent_color(&g.color);
                        ctx.fill_rounded(gr.0, gr.1, gr.2, gr.3, 5.0, rgba(255, 255, 255, 0.06));
                        ctx.stroke_rounded(gr.0, gr.1, gr.2, gr.3, 5.0, rgba(255, 255, 255, 0.12), 1.0);
                        ctx.fill_circle(gr.0 + 8.0, 17.5, 3.0, col);
                        ctx.draw_text(&g.name, &shared.formats.ui_11_semi, gr.0 + 15.0, gr.1, gr.2 - 5.0, gr.3, rgb_f(226, 232, 240));
                        ui.hit_boxes.push(ChromeHitBox {
                            rect: if maximized { (gr.0, 0.0, gr.2, 33.0) } else { gr },
                            action: ChromeHitAction::TabGroup(g.id),
                        });
                        x += gw + 4.0;
                    }
                    if g.collapsed && tid != active_id {
                        continue;
                    }
                }

                let tw = if pinned { 36.0 } else { tab_w };
                if x + tw > strip_max_x + 0.5 {
                    break;
                }
                let target_x = x;
                new_slots.push((tid, pinned, target_x, tw));
                let is_dragged = drag_snapshot
                    .as_ref()
                    .is_some_and(|d| d.active && d.tab_id == tid);
                let tx = *ui.tab_anim_x.entry(tid).or_insert(target_x);
                if !is_dragged && (tx - target_x).abs() >= 0.35 {
                    needs_tab_anim = true;
                }
                draw_items.push(TabDrawItem {
                    idx_in_ws,
                    tx,
                    target_x,
                    tw,
                    is_dragged,
                    grp_color: grp.map(|g| group_accent_color(&g.color)),
                });
                x += tw + 2.0;
            }
            ui.tab_slots = new_slots;
            ui.tab_anim_x
                .retain(|id, _| ui.tab_slots.iter().any(|s| s.0 == *id));
            if needs_tab_anim {
                if ui.last_anim_at.is_none() {
                    ui.last_anim_at = Some(Instant::now());
                }
                crate::window::start_chrome_vsync(hwnd);
            }
            if let Some(ref d) = drag_snapshot {
                if d.active {
                    let (min_x, max_r) =
                        same_pinned_drag_bounds(&ui.tab_slots, d.tab_id, (strip_min_x, strip_max_x));
                    for item in &mut draw_items {
                        if item.is_dragged {
                            item.tx = (d.current_x - d.grab_offset_x)
                                .clamp(min_x, (max_r - item.tw).max(min_x));
                        }
                    }
                }
            }

            // Push hit boxes using logical target slots for rock-solid hit-testing
            let draw_one_tab = |item: &TabDrawItem, ui: &mut ChromeUiState| {
                let t = &ws_tabs[item.idx_in_ws];
                let (tid, ref title, ref url, ref fav, pinned, _, playing, muted, sleeping, agent_ok, _, _, _, _, _, _) = *t;
                let is_active = tid == active_id;
                let tx = item.tx;
                let tw = item.tw;
                let top_y = if maximized {
                    0.0
                } else if is_active || item.is_dragged {
                    3.0
                } else {
                    4.0
                };
                let bot_y = if is_active || item.is_dragged { 34.0 } else { 33.0 };
                let tr = (tx, top_y, tx + tw, bot_y);
                let is_hov = !item.is_dragged
                    && matches!(
                        hover.as_ref(),
                        Some(ChromeHitAction::Tab(id)) | Some(ChromeHitAction::TabClose(id)) | Some(ChromeHitAction::TabAudio(id)) if *id == tid
                    );

                if item.is_dragged {
                    ctx.fill_rounded(tr.0, tr.1, tr.2, tr.3, 4.0, rgb_f(28, 32, 44));
                    ctx.stroke_rounded(tr.0, tr.1, tr.2, tr.3, 4.0, rgba(255, 255, 255, 0.16), 1.0);
                    if let Some(gc) = item.grp_color {
                        ctx.fill_rect(tr.0 + 5.0, tr.1, tr.2 - 5.0, tr.1 + 2.0, gc);
                    }
                } else if is_active {
                    if maximized {
                        ctx.fill_rect(tr.0, 0.0, tr.2, tr.3 + 1.0, rgb_f(22, 25, 34));
                        let edge = rgba(255, 255, 255, 0.09);
                        ctx.draw_line(tr.0 + 0.5, 0.0, tr.0 + 0.5, 34.0, edge, 1.0);
                        ctx.draw_line(tr.2 - 0.5, 0.0, tr.2 - 0.5, 34.0, edge, 1.0);
                        if let Some(gc) = item.grp_color {
                            ctx.fill_rect(tr.0, 0.0, tr.2, 2.5, gc);
                        }
                    } else {
                        ctx.fill_rounded(tr.0, tr.1, tr.2, tr.3 + 2.0, 3.0, rgb_f(22, 25, 34));
                        // Flat bottom seamlessly blends into the #161922 nav strip, covering the y=33.5 hairline
                        ctx.fill_rect(tr.0, 27.0, tr.2, 34.5, rgb_f(22, 25, 34));
                        let edge = rgba(255, 255, 255, 0.09);
                        ctx.draw_line(tr.0 + 0.5, tr.1 + 2.0, tr.0 + 0.5, 34.0, edge, 1.0);
                        ctx.draw_line(tr.0 + 2.0, tr.1 + 0.5, tr.2 - 2.0, tr.1 + 0.5, edge, 1.0);
                        ctx.draw_line(tr.2 - 0.5, tr.1 + 2.0, tr.2 - 0.5, 34.0, edge, 1.0);
                        if let Some(gc) = item.grp_color {
                            ctx.fill_rect(tr.0 + 5.0, tr.1 + 0.5, tr.2 - 5.0, tr.1 + 2.5, gc);
                        }
                    }
                } else {
                    if is_hov {
                        if maximized {
                            ctx.fill_rect(tr.0, 0.0, tr.2, tr.3, rgba(255, 255, 255, 0.045));
                        } else {
                            ctx.fill_rounded(tr.0, tr.1, tr.2, tr.3, 3.0, rgba(255, 255, 255, 0.045));
                        }
                    }
                    if let Some(gc) = item.grp_color {
                        ctx.fill_rect(
                            if maximized { tr.0 } else { tr.0 + 5.0 },
                            if maximized { 0.0 } else { tr.1 + 0.5 },
                            if maximized { tr.2 } else { tr.2 - 5.0 },
                            if maximized { 2.5 } else { tr.1 + 2.5 },
                            gc,
                        );
                    }
                }

                ui.hit_boxes.push(ChromeHitBox {
                    rect: (item.target_x, if maximized { 0.0 } else { 3.0 }, item.target_x + tw, 34.0),
                    action: ChromeHitAction::Tab(tid),
                });

                let fav_x = if pinned { tr.0 + 10.0 } else { tr.0 + 9.0 };
                let fav_y = 10.5;
                let bmp = if sleeping {
                    ui.bitmaps.get_or_decode_grayscale(rt, &shared, fav)
                } else {
                    ui.bitmaps.get_or_decode(rt, &shared, fav)
                };
                if let Some(bmp) = bmp {
                    ctx.draw_bitmap(
                        &bmp,
                        fav_x,
                        fav_y,
                        fav_x + 16.0,
                        fav_y + 16.0,
                        if sleeping { 0.60 } else { 1.0 },
                    );
                } else {
                    let ch = title
                        .chars()
                        .find(|c| c.is_ascii_alphanumeric())
                        .or_else(|| crate::omnibox::extract_host(url).chars().find(|c| c.is_ascii_alphanumeric()))
                        .unwrap_or('E')
                        .to_ascii_uppercase();
                    let letter = ch.to_string();
                    ctx.fill_rounded(
                        fav_x,
                        fav_y,
                        fav_x + 16.0,
                        fav_y + 16.0,
                        3.0,
                        if sleeping {
                            rgba(255, 255, 255, 0.04)
                        } else if is_active {
                            rgba(255, 255, 255, 0.13)
                        } else {
                            rgba(255, 255, 255, 0.06)
                        },
                    );
                    ctx.draw_text(
                        &letter,
                        &shared.formats.ui_10_semi,
                        fav_x,
                        fav_y,
                        fav_x + 16.0,
                        fav_y + 16.0,
                        if sleeping {
                            rgba(148, 163, 184, 0.55)
                        } else if is_active {
                            rgb_f(248, 250, 252)
                        } else {
                            rgb_f(203, 213, 225)
                        },
                    );
                }

                if !pinned {
                    let mut text_l = fav_x + 22.0;
                    if agent_ok {
                        ctx.fill_circle(text_l + 2.5, 18.5, 2.5, rgb_f(125, 211, 252));
                        text_l += 9.0;
                    }
                    let mut text_r = tr.2 - 8.0;
                    let show_close = (is_active || is_hov) && tw >= 56.0 && !item.is_dragged;
                    if show_close {
                        let cr = (tr.2 - 23.0, 9.5, tr.2 - 5.0, 27.5);
                        let close_hov = hover.as_ref() == Some(&ChromeHitAction::TabClose(tid));
                        let close_prs = pressed.as_ref() == Some(&ChromeHitAction::TabClose(tid));
                        if close_prs && close_hov {
                            ctx.fill_rounded(cr.0, cr.1, cr.2, cr.3, 3.0, rgba(244, 63, 94, 0.45));
                        } else if close_hov {
                            ctx.fill_rounded(cr.0, cr.1, cr.2, cr.3, 3.0, rgba(255, 255, 255, 0.14));
                        }
                        let ccol = if close_hov {
                            rgb_f(248, 250, 252)
                        } else {
                            rgb_f(176, 185, 200)
                        };
                        ctx.draw_icon_close((cr.0 + cr.2) * 0.5, 18.5, 3.4, ccol);
                        ui.hit_boxes.push(ChromeHitBox { rect: cr, action: ChromeHitAction::TabClose(tid) });
                        text_r = cr.0 - 2.0;
                    }
                    if playing && text_r - text_l > 24.0 {
                        let ar = (text_r - 18.0, 9.5, text_r, 27.5);
                        if hover.as_ref() == Some(&ChromeHitAction::TabAudio(tid)) {
                            ctx.fill_rounded(ar.0, ar.1, ar.2, ar.3, 3.0, rgba(255, 255, 255, 0.14));
                        }
                        ctx.draw_icon_audio(
                            (ar.0 + ar.2) * 0.5,
                            18.5,
                            muted,
                            if muted { rgb_f(124, 133, 150) } else { rgb_f(226, 232, 240) },
                        );
                        ui.hit_boxes.push(ChromeHitBox { rect: ar, action: ChromeHitAction::TabAudio(tid) });
                        text_r = ar.0 - 2.0;
                    }
                    if let Some(sv) = split_view {
                        let tag = if sv.left_tab_id == tid {
                            Some("L")
                        } else if sv.right_tab_id == tid {
                            Some("R")
                        } else {
                            None
                        };
                        if let Some(lbl) = tag {
                            if text_r - text_l > 20.0 {
                                let sr = (text_r - 15.0, 11.5, text_r - 1.0, 25.5);
                                ctx.fill_rounded(sr.0, sr.1, sr.2, sr.3, 3.0, rgba(96, 165, 250, 0.16));
                                ctx.draw_text(lbl, &shared.formats.mono_10, sr.0, sr.1, sr.2, sr.3, rgb_f(147, 197, 253));
                                text_r = sr.0 - 4.0;
                            }
                        }
                    }
                    if let Some((ref badge_lbl, is_guest)) = ws_tabs[item.idx_in_ws].15 {
                        if text_r - text_l > 54.0 {
                            let short = if badge_lbl.chars().count() > 10 {
                                let mut s: String = badge_lbl.chars().take(9).collect();
                                s.push('…');
                                s
                            } else {
                                badge_lbl.clone()
                            };
                            let bw = ctx.measure_text_width(&short, &shared.formats.ui_10_semi) + 10.0;
                            let br = (text_r - bw, 11.5, text_r, 25.5);
                            let (bg, fg) = if is_guest {
                                (rgba(167, 139, 250, 0.20), rgb_f(196, 181, 253))
                            } else {
                                (rgba(56, 189, 248, 0.18), rgb_f(125, 211, 252))
                            };
                            ctx.fill_rounded(br.0, br.1, br.2, br.3, 3.0, bg);
                            ctx.draw_text_center(&short, &shared.formats.ui_10_semi, br.0, br.1, br.2, br.3, fg);
                            text_r = br.0 - 4.0;
                        }
                    }

                    let label = if !title.is_empty() {
                        title.as_str()
                    } else if url == NEWTAB_URL {
                        "Speed Dial"
                    } else {
                        url.as_str()
                    };
                    let tcol = if sleeping {
                        rgba(148, 163, 184, 0.55)
                    } else if is_active || item.is_dragged {
                        rgb_f(248, 250, 252)
                    } else if is_hov {
                        rgb_f(226, 232, 240)
                    } else {
                        rgb_f(124, 133, 150)
                    };
                    let tfmt = if is_active || item.is_dragged {
                        &shared.formats.ui_12_med
                    } else {
                        &shared.formats.ui_12
                    };
                    ctx.draw_text(label, tfmt, text_l, top_y, text_r, bot_y, tcol);
                }
            };

            // Pass 1: subtle separators between adjacent non-active, non-hovered, non-dragged tabs
            for pair in draw_items.windows(2) {
                let a = &pair[0];
                let b = &pair[1];
                let a_id = ws_tabs[a.idx_in_ws].0;
                let b_id = ws_tabs[b.idx_in_ws].0;
                let a_hov = matches!(hover.as_ref(), Some(ChromeHitAction::Tab(id)) | Some(ChromeHitAction::TabClose(id)) if *id == a_id);
                let b_hov = matches!(hover.as_ref(), Some(ChromeHitAction::Tab(id)) | Some(ChromeHitAction::TabClose(id)) if *id == b_id);
                if a_id != active_id && b_id != active_id && !a_hov && !b_hov && !a.is_dragged && !b.is_dragged {
                    let sx = (a.tx + a.tw + 1.0).round() + 0.5;
                    ctx.draw_line(sx, 10.0, sx, 26.0, rgba(255, 255, 255, 0.06), 1.0);
                }
            }
            // Pass 2: draw all non-dragged tabs
            for item in &draw_items {
                if !item.is_dragged {
                    draw_one_tab(item, ui);
                }
            }
            // Pass 3: draw actively dragged tab ON TOP of all siblings
            for item in &draw_items {
                if item.is_dragged {
                    draw_one_tab(item, ui);
                }
            }

            // + New Tab button glides alongside animating tabs and never overlaps them
            let visual_end_x = draw_items
                .iter()
                .filter(|it| !it.is_dragged)
                .map(|it| it.tx + it.tw + 2.0)
                .fold(x, f32::max)
                .min((right_limit - 30.0).max(x));
            let nr = (visual_end_x + 2.0, 6.0, visual_end_x + 28.0, 30.0);
            if hover.as_ref() == Some(&ChromeHitAction::NewTab) {
                ctx.fill_rounded(nr.0, nr.1, nr.2, nr.3, 4.0, rgba(255, 255, 255, 0.08));
            }
            ctx.draw_icon_plus((nr.0 + nr.2) * 0.5, 18.0, rgb_f(166, 174, 189));
            ui.hit_boxes.push(ChromeHitBox {
                rect: if maximized { (nr.0, 0.0, nr.2, 33.0) } else { nr },
                action: ChromeHitAction::NewTab,
            });

            // Drag spacer covers empty tab strip area up to right_limit
            if nr.2 + 4.0 < right_limit {
                ui.hit_boxes.push(ChromeHitBox {
                    rect: (nr.2 + 4.0, 0.0, right_limit, 33.0),
                    action: ChromeHitAction::DragSpacer,
                });
            }

            // --- 2. NAV STRIP (34..70) ---
            ctx.fill_rect(0.0, 34.0, width_dip, 70.0, rgb_f(22, 25, 34));
            ctx.draw_line(0.0, 69.5, width_dip, 69.5, rgba(255, 255, 255, 0.09), 1.0);

            let nav_btn = |rect: (f32, f32, f32, f32), act: ChromeHitAction, enabled: bool| -> D2D1_COLOR_F {
                let is_hov = enabled && hover.as_ref() == Some(&act);
                let is_prs = enabled && pressed.as_ref() == Some(&act);
                if is_prs {
                    ctx.fill_rounded(rect.0, rect.1, rect.2, rect.3, 4.0, rgba(255, 255, 255, 0.14));
                } else if is_hov {
                    ctx.fill_rounded(rect.0, rect.1, rect.2, rect.3, 4.0, rgba(255, 255, 255, 0.08));
                }
                if enabled {
                    rgb_f(226, 232, 240)
                } else {
                    rgba(148, 163, 184, 0.35)
                }
            };
            let rb = (8.0, 39.0, 36.0, 65.0);
            let rf = (38.0, 39.0, 66.0, 65.0);
            let rr = (68.0, 39.0, 96.0, 65.0);
            let c_b = nav_btn(rb, ChromeHitAction::NavBack, can_back);
            let c_f = nav_btn(rf, ChromeHitAction::NavFwd, can_fwd);
            let c_r = nav_btn(rr, ChromeHitAction::NavReload, true);
            ctx.draw_icon_back(22.0, 52.0, c_b);
            ctx.draw_icon_forward(52.0, 52.0, c_f);
            if is_loading {
                ctx.draw_icon_stop(82.0, 52.0, c_r);
            } else {
                ctx.draw_icon_reload(82.0, 52.0, c_r);
            }
            ui.hit_boxes.push(ChromeHitBox { rect: rb, action: ChromeHitAction::NavBack });
            ui.hit_boxes.push(ChromeHitBox { rect: rf, action: ChromeHitAction::NavFwd });
            ui.hit_boxes.push(ChromeHitBox { rect: rr, action: ChromeHitAction::NavReload });

            // Right side: downloads, extensions, then the status pills
            let mut rx = width_dip - 8.0;
            let tool_bg = |rect: (f32, f32, f32, f32), open: bool, act: &ChromeHitAction| {
                if open {
                    ctx.fill_rounded(rect.0, rect.1, rect.2, rect.3, 4.0, rgba(255, 255, 255, 0.14));
                } else if hover.as_ref() == Some(act) {
                    ctx.fill_rounded(rect.0, rect.1, rect.2, rect.3, 4.0, rgba(255, 255, 255, 0.08));
                }
            };
            if let Some(state) = downloads_button {
                let dr = (rx - TOOL_W, 38.0, rx, 66.0);
                tool_bg(dr, downloads_menu_open, &ChromeHitAction::Downloads);
                crate::download_menu::paint_button(&ctx, &shared.formats, state, (dr.0 + dr.2) * 0.5, 52.0);
                ui.hit_boxes.push(ChromeHitBox { rect: dr, action: ChromeHitAction::Downloads });
                rx = dr.0 - 2.0;
            }

            if !is_private_win {
                // Extensions Puzzle button
                let pz_r = (rx - 26.0, 39.0, rx, 65.0);
                tool_bg(pz_r, extensions_menu_open, &ChromeHitAction::ExtensionsMenu);
                let pz_col = if !pinned_exts.is_empty() {
                    rgb_f(226, 232, 240)
                } else {
                    rgb_f(148, 163, 184)
                };
                ctx.draw_icon_puzzle((pz_r.0 + pz_r.2) * 0.5, 52.0, pz_col);
                ui.hit_boxes.push(ChromeHitBox {
                    rect: pz_r,
                    action: ChromeHitAction::ExtensionsMenu,
                });
                rx = pz_r.0 - 2.0;

                // Pinned extension icons (drawn left of Puzzle button)
                for (eid, ename, icon_uri) in pinned_exts.iter().rev() {
                    let er = (rx - 26.0, 39.0, rx, 65.0);
                    let act = ChromeHitAction::ExtensionButton(eid.clone());
                    let is_open = active_ext_popup_id.as_deref() == Some(eid.as_str());
                    tool_bg(er, is_open, &act);
                    let ix = (er.0 + er.2) * 0.5 - 8.0;
                    let iy = 44.0;
                    if let Some(bmp) = ui.bitmaps.get_or_decode(rt, &shared, icon_uri) {
                        ctx.draw_bitmap(&bmp, ix, iy, ix + 16.0, iy + 16.0, 1.0);
                    } else {
                        let letter = ename
                            .chars()
                            .find(|c| c.is_ascii_alphanumeric())
                            .unwrap_or('E')
                            .to_ascii_uppercase()
                            .to_string();
                        ctx.fill_rounded(ix, iy, ix + 16.0, iy + 16.0, 4.0, rgba(255, 255, 255, 0.12));
                        ctx.draw_text_center(
                            &letter,
                            &shared.formats.ui_10_semi,
                            ix,
                            iy,
                            ix + 16.0,
                            iy + 16.0,
                            rgb_f(226, 232, 240),
                        );
                    }
                    ui.hit_boxes.push(ChromeHitBox { rect: er, action: act });
                    rx = er.0 - 2.0;
                }
                rx -= 4.0;
            }

            let draw_pill = |rx: &mut f32, label: &str, act: ChromeHitAction, bg: D2D1_COLOR_F, border: D2D1_COLOR_F, fg: D2D1_COLOR_F, hit_boxes: &mut Vec<ChromeHitBox>| {
                let w = ctx.measure_text_width(label, &shared.formats.ui_11_semi) + 16.0;
                let pr = (*rx - w, 41.0, *rx, 63.0);
                ctx.fill_rounded(pr.0, pr.1, pr.2, pr.3, 11.0, bg);
                ctx.stroke_rounded(pr.0, pr.1, pr.2, pr.3, 11.0, border, 1.0);
                ctx.draw_text(label, &shared.formats.ui_11_semi, pr.0 + 8.0, pr.1, pr.2 - 8.0, pr.3, fg);
                hit_boxes.push(ChromeHitBox { rect: pr, action: act });
                *rx = pr.0 - 6.0;
            };

            if let Some(sv) = split_view {
                let on = sv.sync_scroll;
                draw_pill(
                    &mut rx,
                    if on { "Sync On" } else { "Sync" },
                    ChromeHitAction::SplitSyncPill,
                    if on { rgba(16, 185, 129, 0.18) } else { rgba(255, 255, 255, 0.06) },
                    if on { rgba(16, 185, 129, 0.48) } else { rgba(255, 255, 255, 0.12) },
                    if on { rgb_f(110, 231, 183) } else { rgb_f(148, 163, 184) },
                    &mut ui.hit_boxes,
                );
            }
            if show_dev_hud {
                let label = dev_hud_badge.unwrap_or_else(|| "Dev".to_string());
                let active = label != "Dev";
                draw_pill(
                    &mut rx,
                    &label,
                    ChromeHitAction::DevHudPill,
                    if active { rgba(251, 191, 36, 0.14) } else { rgba(255, 255, 255, 0.06) },
                    if active { rgba(251, 191, 36, 0.45) } else { rgba(255, 255, 255, 0.12) },
                    if active { rgb_f(252, 211, 77) } else { rgb_f(203, 213, 225) },
                    &mut ui.hit_boxes,
                );
            }
            if agent_conn > 0 || agent_tabs > 0 || agent_paused {
                let label = if agent_needs_user {
                    "Agent needs you".to_string()
                } else if agent_paused {
                    "Agent Paused".to_string()
                } else if !agent_status.is_empty() {
                    agent_status
                } else {
                    format!("Agent · {agent_tabs} tab{}", if agent_tabs == 1 { "" } else { "s" })
                };
                draw_pill(
                    &mut rx,
                    &label,
                    ChromeHitAction::AgentPill,
                    if agent_paused || agent_needs_user { rgba(251, 191, 36, 0.14) } else { rgba(56, 189, 248, 0.14) },
                    if agent_paused || agent_needs_user { rgba(251, 191, 36, 0.45) } else { rgba(56, 189, 248, 0.45) },
                    if agent_paused || agent_needs_user { rgb_f(252, 211, 77) } else { rgb_f(125, 211, 252) },
                    &mut ui.hit_boxes,
                );
            }
            if let Some(steps) = rec_steps {
                draw_pill(
                    &mut rx,
                    &format!("Rec ({steps})"),
                    ChromeHitAction::RecPill,
                    rgba(244, 63, 94, 0.18),
                    rgba(244, 63, 94, 0.55),
                    rgb_f(253, 164, 175),
                    &mut ui.hit_boxes,
                );
            }

            // Address bar, with the site's own controls inside
            let omni_r = (104.0, 39.0, (rx - 2.0).max(200.0), 65.0);
            ui.omnibox_rect_dip = omni_r;
            let omni_focused = ui.active_input == ChromeFocusedInput::Omnibox && ui.omnibox.focused;
            ctx.fill_rounded(omni_r.0, omni_r.1, omni_r.2, omni_r.3, 6.0, rgb_f(14, 17, 24));
            if omni_focused {
                ctx.stroke_rounded(omni_r.0, omni_r.1, omni_r.2, omni_r.3, 6.0, rgba(226, 232, 240, 0.36), 1.0);
            } else if hover.as_ref() == Some(&ChromeHitAction::Omnibox) {
                ctx.stroke_rounded(omni_r.0, omni_r.1, omni_r.2, omni_r.3, 6.0, rgba(255, 255, 255, 0.12), 1.0);
            }
            let lock_r = (omni_r.0 + 1.0, omni_r.1 + 1.0, omni_r.0 + 25.0, omni_r.3 - 1.0);
            let lock_hov = hover.as_ref() == Some(&ChromeHitAction::SiteInfo);
            if site_info_open {
                ctx.fill_rounded(lock_r.0, lock_r.1, lock_r.2, lock_r.3, 3.0, rgba(255, 255, 255, 0.14));
            } else if lock_hov {
                ctx.fill_rounded(lock_r.0, lock_r.1, lock_r.2, lock_r.3, 3.0, rgba(255, 255, 255, 0.08));
            }
            let lock_col = if active_url.starts_with("https://") {
                rgb_f(16, 185, 129)
            } else if active_url.starts_with("http://") {
                rgb_f(251, 191, 36)
            } else {
                rgb_f(130, 140, 158)
            };
            ctx.draw_icon_lock(omni_r.0 + 13.0, 52.0, lock_col);
            let text_l = omni_r.0 + OMNIBOX_TEXT_INSET_X;

            let mut ix = omni_r.2 - 2.0;
            let star_r = can_bookmark.then(|| {
                let r = (ix - 24.0, omni_r.1 + 2.0, ix, omni_r.3 - 2.0);
                tool_bg(r, false, &ChromeHitAction::Bookmark);
                let color = if is_bookmarked { rgb_f(251, 191, 36) } else { rgb_f(148, 163, 184) };
                ctx.draw_icon_star((r.0 + r.2) * 0.5, 52.0, color, is_bookmarked);
                ix = r.0 - 1.0;
                r
            });
            let shield_count = if shield_on && blocked_cnt > 0 { blocked_cnt.to_string() } else { String::new() };
            let count_w = ctx.measure_text_width(&shield_count, &shared.formats.ui_11);
            let shield_w = if shield_count.is_empty() { 24.0 } else { 29.0 + count_w };
            let shield_r = (ix - shield_w, omni_r.1 + 2.0, ix, omni_r.3 - 2.0);
            tool_bg(shield_r, shield_menu_open, &ChromeHitAction::Shield);
            let shield_col = if shield_on { rgb_f(148, 163, 184) } else { rgb_f(100, 116, 139) };
            let shield_cx = shield_r.0 + 12.0;
            ctx.draw_icon_shield(shield_cx, 52.0, shield_col);
            if !shield_on {
                ctx.draw_line_round(shield_cx - 5.4, 57.0, shield_cx + 5.4, 47.0, shield_col, 1.4);
            }
            ctx.draw_text(&shield_count, &shared.formats.ui_11, shield_r.0 + 22.0, 39.0, shield_r.2 + 2.0, 65.0, shield_col);

            let text_r = shield_r.0 - 6.0;
            if omni_focused {
                ui.omnibox.draw(
                    &ctx,
                    &shared.formats.ui_13,
                    (text_l, omni_r.1, text_r, omni_r.3),
                    TextInputColors::DEFAULT_DARK,
                );
            } else {
                let (scheme, host, rest) = split_url_parts(&active_url);
                if scheme.is_empty() && host.is_empty() {
                    ctx.draw_text(
                        "Search Google or enter address…",
                        &shared.formats.ui_13,
                        text_l,
                        omni_r.1,
                        text_r,
                        omni_r.3,
                        rgb_f(100, 116, 139),
                    );
                } else {
                    let mut ux = text_l;
                    if !scheme.is_empty() {
                        let sw = ctx.measure_text_width(scheme, &shared.formats.ui_13);
                        ctx.draw_text(scheme, &shared.formats.ui_13, ux, omni_r.1, text_r, omni_r.3, rgb_f(107, 114, 128));
                        ux += sw;
                    }
                    let hw = ctx.measure_text_width(host, &shared.formats.ui_13);
                    ctx.draw_text(host, &shared.formats.ui_13, ux, omni_r.1, text_r, omni_r.3, rgb_f(238, 242, 248));
                    ux += hw;
                    if !rest.is_empty() && ux < text_r {
                        ctx.draw_text(rest, &shared.formats.ui_13, ux, omni_r.1, text_r, omni_r.3, rgb_f(120, 129, 145));
                    }
                }
            }
            ui.hit_boxes.push(ChromeHitBox { rect: omni_r, action: ChromeHitAction::Omnibox });
            ui.hit_boxes.push(ChromeHitBox { rect: lock_r, action: ChromeHitAction::SiteInfo });
            ui.hit_boxes.push(ChromeHitBox { rect: shield_r, action: ChromeHitAction::Shield });
            if let Some(rect) = star_r {
                ui.hit_boxes.push(ChromeHitBox { rect, action: ChromeHitAction::Bookmark });
            }

            if is_loading {
                ctx.fill_rect(0.0, 68.0, width_dip * 0.62, 70.0, rgb_f(148, 163, 184));
            }

            // --- 3. OPTION A DEVICE EMULATION BAR (70..106) ---
            if let Some((_disp_lbl, short_lbl, lw, lh, dpr, rotated, can_rotate, scale_lbl, scale_pct, net_lbl, net_active, cpu_rate, no_cache)) = dev_bar_info {
                ctx.fill_rect(0.0, 70.0, width_dip, 106.0, rgb_f(22, 25, 32));
                ctx.draw_line(0.0, 105.5, width_dip, 105.5, rgb_f(38, 43, 54), 1.0);

                if ui.active_input != ChromeFocusedInput::DevWidth {
                    ui.dev_width_input.set_text(&lw.to_string());
                }
                if ui.active_input != ChromeFocusedInput::DevHeight {
                    ui.dev_height_input.set_text(&lh.to_string());
                }

                let zoom_txt = if scale_lbl == "Fit" {
                    format!("Fit ({scale_pct}%)")
                } else {
                    scale_lbl
                };
                let dpr_txt = format!("DPR {}x", if dpr >= 2.8 { 3 } else if dpr >= 1.8 { 2 } else { 1 });
                let preset_w = (ctx.measure_text_width(&short_lbl, &shared.formats.ui_11) + 32.0).max(118.0);
                let zoom_w = (ctx.measure_text_width(&zoom_txt, &shared.formats.ui_11) + 28.0).max(76.0);
                let dpr_w = 68.0;
                let net_w = (ctx.measure_text_width(&net_lbl, &shared.formats.ui_11) + 26.0).max(68.0);
                let total_center = preset_w + 6.0 + 50.0 + 16.0 + 50.0 + 6.0 + zoom_w + 6.0 + dpr_w + 6.0 + net_w + 6.0 + 26.0;
                let mut cx = ((width_dip - total_center) * 0.5).max(10.0);

                let draw_select = |x: &mut f32, w: f32, txt: &str, act: ChromeHitAction, amber: bool, hit_boxes: &mut Vec<ChromeHitBox>| {
                    let sr = (*x, 76.0, *x + w, 100.0);
                    let hov = hover.as_ref() == Some(&act);
                    let bg = if amber {
                        rgb_f(43, 34, 22)
                    } else if hov {
                        rgb_f(36, 41, 52)
                    } else {
                        rgb_f(29, 33, 43)
                    };
                    let bdr = if amber {
                        rgb_f(77, 58, 32)
                    } else if hov {
                        rgb_f(75, 85, 106)
                    } else {
                        rgb_f(47, 54, 68)
                    };
                    let fg = if amber { rgb_f(246, 196, 109) } else { rgb_f(221, 227, 238) };
                    ctx.fill_rounded(sr.0, sr.1, sr.2, sr.3, 4.0, bg);
                    ctx.stroke_rounded(sr.0, sr.1, sr.2, sr.3, 4.0, bdr, 1.0);
                    ctx.draw_text(txt, &shared.formats.ui_11, sr.0 + 7.0, sr.1, sr.2 - 18.0, sr.3, fg);
                    ctx.draw_icon_chevron_down(sr.2 - 10.0, 88.0, rgb_f(148, 163, 184));
                    hit_boxes.push(ChromeHitBox { rect: sr, action: act });
                    *x += w + 6.0;
                };

                draw_select(&mut cx, preset_w, &short_lbl, ChromeHitAction::DevPreset, false, &mut ui.hit_boxes);

                let wr = (cx, 76.0, cx + 50.0, 100.0);
                let wfoc = ui.active_input == ChromeFocusedInput::DevWidth;
                ctx.fill_rounded(wr.0, wr.1, wr.2, wr.3, 4.0, rgb_f(29, 33, 43));
                ctx.stroke_rounded(wr.0, wr.1, wr.2, wr.3, 4.0, if wfoc { rgb_f(107, 157, 242) } else { rgb_f(47, 54, 68) }, 1.0);
                let dev_inp_colors = TextInputColors {
                    text: rgb_f(238, 242, 248),
                    ..TextInputColors::DEFAULT_DARK
                };
                ui.dev_width_input.draw(&ctx, &shared.formats.ui_11, (wr.0 + 6.0, wr.1, wr.2 - 6.0, wr.3), dev_inp_colors);
                ui.hit_boxes.push(ChromeHitBox { rect: wr, action: ChromeHitAction::DevWidth });
                cx += 50.0;

                ctx.draw_text("×", &shared.formats.ui_11, cx, 76.0, cx + 16.0, 100.0, rgb_f(105, 115, 135));
                cx += 16.0;

                let hr = (cx, 76.0, cx + 50.0, 100.0);
                let hfoc = ui.active_input == ChromeFocusedInput::DevHeight;
                ctx.fill_rounded(hr.0, hr.1, hr.2, hr.3, 4.0, rgb_f(29, 33, 43));
                ctx.stroke_rounded(hr.0, hr.1, hr.2, hr.3, 4.0, if hfoc { rgb_f(107, 157, 242) } else { rgb_f(47, 54, 68) }, 1.0);
                ui.dev_height_input.draw(&ctx, &shared.formats.ui_11, (hr.0 + 6.0, hr.1, hr.2 - 6.0, hr.3), dev_inp_colors);
                ui.hit_boxes.push(ChromeHitBox { rect: hr, action: ChromeHitAction::DevHeight });
                cx += 56.0;

                draw_select(&mut cx, zoom_w, &zoom_txt, ChromeHitAction::DevZoom, false, &mut ui.hit_boxes);
                draw_select(&mut cx, dpr_w, &dpr_txt, ChromeHitAction::DevDpr, false, &mut ui.hit_boxes);
                draw_select(&mut cx, net_w, &net_lbl, ChromeHitAction::DevNetwork, net_active, &mut ui.hit_boxes);

                let rotr = (cx, 76.0, cx + 26.0, 100.0);
                if rotated {
                    ctx.fill_rounded(rotr.0, rotr.1, rotr.2, rotr.3, 4.0, rgb_f(39, 50, 68));
                    ctx.stroke_rounded(rotr.0, rotr.1, rotr.2, rotr.3, 4.0, rgb_f(54, 71, 99), 1.0);
                } else if can_rotate && hover.as_ref() == Some(&ChromeHitAction::DevRotate) {
                    ctx.fill_rounded(rotr.0, rotr.1, rotr.2, rotr.3, 4.0, rgb_f(34, 39, 51));
                }
                ctx.draw_text(
                    "↻",
                    &shared.formats.ui_12_semi,
                    rotr.0 + 7.0,
                    rotr.1,
                    rotr.2,
                    rotr.3,
                    if !can_rotate {
                        rgba(148, 163, 184, 0.35)
                    } else if rotated {
                        rgb_f(138, 180, 248)
                    } else {
                        rgb_f(199, 206, 219)
                    },
                );
                if can_rotate {
                    ui.hit_boxes.push(ChromeHitBox { rect: rotr, action: ChromeHitAction::DevRotate });
                }

                // Right side: badges + More + Exit
                let mut dx = width_dip - 10.0;
                let exr = (dx - 24.0, 76.0, dx, 100.0);
                if hover.as_ref() == Some(&ChromeHitAction::DevExit) {
                    ctx.fill_rounded(exr.0, exr.1, exr.2, exr.3, 4.0, rgb_f(58, 32, 36));
                }
                ctx.draw_icon_close((exr.0 + exr.2) * 0.5, 88.0, 4.0, if hover.as_ref() == Some(&ChromeHitAction::DevExit) { rgb_f(252, 165, 165) } else { rgb_f(199, 206, 219) });
                ui.hit_boxes.push(ChromeHitBox { rect: exr, action: ChromeHitAction::DevExit });
                dx = exr.0 - 4.0;

                let morer = (dx - 26.0, 76.0, dx, 100.0);
                if hover.as_ref() == Some(&ChromeHitAction::DevMore) {
                    ctx.fill_rounded(morer.0, morer.1, morer.2, morer.3, 4.0, rgb_f(34, 39, 51));
                }
                ctx.draw_text("⋯", &shared.formats.ui_13_semi, morer.0 + 6.0, morer.1, morer.2, morer.3, rgb_f(199, 206, 219));
                ui.hit_boxes.push(ChromeHitBox { rect: morer, action: ChromeHitAction::DevMore });
                dx = morer.0 - 6.0;

                if no_cache {
                    let bw = ctx.measure_text_width("No Cache", &shared.formats.ui_10_semi) + 12.0;
                    let br = (dx - bw, 78.0, dx, 98.0);
                    ctx.fill_rounded(br.0, br.1, br.2, br.3, 4.0, rgb_f(51, 39, 23));
                    ctx.stroke_rounded(br.0, br.1, br.2, br.3, 4.0, rgb_f(77, 58, 32), 1.0);
                    ctx.draw_text("No Cache", &shared.formats.ui_10_semi, br.0, br.1, br.2, br.3, rgb_f(246, 196, 109));
                    dx = br.0 - 4.0;
                }
                if cpu_rate > 1 {
                    let lbl = format!("CPU {cpu_rate}x");
                    let bw = ctx.measure_text_width(&lbl, &shared.formats.ui_10_semi) + 12.0;
                    let br = (dx - bw, 78.0, dx, 98.0);
                    ctx.fill_rounded(br.0, br.1, br.2, br.3, 4.0, rgb_f(51, 39, 23));
                    ctx.stroke_rounded(br.0, br.1, br.2, br.3, 4.0, rgb_f(77, 58, 32), 1.0);
                    ctx.draw_text(&lbl, &shared.formats.ui_10_semi, br.0, br.1, br.2, br.3, rgb_f(246, 196, 109));
                }
            }
        }

        // What an agent asks the user to do in this tab
        if let Some((tab_id, asked)) = &handover {
            let (top, bottom) = (chrome_h_dip - crate::app::HANDOVER_BAR_DIP, chrome_h_dip);
            ctx.fill_rect(0.0, top, width_dip, bottom, rgb_f(43, 34, 22));
            ctx.fill_rect(0.0, bottom - 1.0, width_dip, bottom, rgb_f(77, 58, 32));
            let mut right = width_dip - 12.0;
            for (label, act, main) in [
                ("Done", ChromeHitAction::AgentDone(*tab_id), true),
                ("Cancel", ChromeHitAction::AgentCancel(*tab_id), false),
            ] {
                let w = ctx.measure_text_width(label, &shared.formats.ui_12_semi) + 28.0;
                let br = (right - w, top + 8.0, right, top + 36.0);
                let hov = ui.hover_action.as_ref() == Some(&act);
                let (bg, fg) = match (main, hov) {
                    (true, false) => (rgb_f(246, 196, 109), rgb_f(28, 22, 12)),
                    (true, true) => (rgb_f(252, 211, 138), rgb_f(28, 22, 12)),
                    (false, false) => (rgba(255, 255, 255, 0.06), rgb_f(240, 226, 202)),
                    (false, true) => (rgba(255, 255, 255, 0.14), rgb_f(240, 226, 202)),
                };
                ctx.fill_rounded(br.0, br.1, br.2, br.3, 5.0, bg);
                let text_w = ctx.measure_text_width(label, &shared.formats.ui_12_semi);
                let tx = br.0 + (w - text_w) * 0.5;
                ctx.draw_text(label, &shared.formats.ui_12_semi, tx, br.1, br.2, br.3, fg);
                ui.hit_boxes.push(ChromeHitBox { rect: br, action: act });
                right = br.0 - 8.0;
            }
            let who = format!("{} asks you:", asked.app);
            let who_w = ctx.measure_text_width(&who, &shared.formats.ui_13_semi);
            ctx.draw_text(&who, &shared.formats.ui_13_semi, 16.0, top, (16.0 + who_w + 2.0).min(right), bottom, rgb_f(246, 196, 109));
            if 16.0 + who_w + 8.0 < right {
                ctx.draw_text(&asked.message, &shared.formats.ui_13, 16.0 + who_w + 8.0, top, right - 8.0, bottom, rgb_f(240, 226, 202));
            }
        }

        // --- 4. STAGE AREA BELOW CHROME ---
        if let Some(layout) = stage_layout {
            let stage_top = chrome_h_dip;
            ctx.fill_rect(0.0, stage_top, width_dip, height_dip, rgb_f(17, 19, 24));
            let bl = layout.bezel_px.0 as f32 / scale;
            let bt = layout.bezel_px.1 as f32 / scale;
            let br = layout.bezel_px.2 as f32 / scale;
            let bb = layout.bezel_px.3 as f32 / scale;
            let vl = layout.viewport_px.0 as f32 / scale;
            let vt = layout.viewport_px.1 as f32 / scale;
            let vr = layout.viewport_px.2 as f32 / scale;
            let vb = layout.viewport_px.3 as f32 / scale;

            if layout.show_frame && layout.frame_kind != DeviceFrameKind::None {
                let rad = layout.bezel_radius_px as f32 / scale;
                ctx.fill_rounded(bl, bt, br, bb, rad, rgb_f(30, 34, 42));
                ctx.stroke_rounded(bl, bt, br, bb, rad, rgb_f(56, 63, 77), 1.0);
                ctx.stroke_rect(vl - 1.0, vt - 1.0, vr + 1.0, vb + 1.0, rgb_f(12, 14, 18), 1.0);
                match layout.frame_kind {
                    DeviceFrameKind::PhoneIPhone => {
                        if !layout.rotated {
                            let ix = (bl + br - 66.0) * 0.5;
                            let iy = bt + (vt - bt - 12.0) * 0.5;
                            ctx.fill_rounded(ix, iy, ix + 66.0, iy + 12.0, 6.0, rgb_f(12, 14, 18));
                            let bx = (bl + br - 84.0) * 0.5;
                            let by = vb + (bb - vb - 3.0) * 0.5;
                            ctx.fill_rounded(bx, by, bx + 84.0, by + 3.0, 1.5, rgb_f(78, 86, 102));
                        } else {
                            let ix = bl + (vl - bl - 12.0) * 0.5;
                            let iy = (bt + bb - 64.0) * 0.5;
                            ctx.fill_rounded(ix, iy, ix + 12.0, iy + 64.0, 6.0, rgb_f(12, 14, 18));
                        }
                    }
                    DeviceFrameKind::PhonePixel | DeviceFrameKind::Tablet => {
                        let (cx, cy) = if !layout.rotated {
                            ((bl + br) * 0.5, bt + (vt - bt) * 0.5)
                        } else {
                            (bl + (vl - bl) * 0.5, (bt + bb) * 0.5)
                        };
                        ctx.fill_circle(cx, cy, 3.5, rgb_f(48, 56, 70));
                    }
                    DeviceFrameKind::Monitor => {
                        let nx = (bl + br - 44.0) * 0.5;
                        ctx.fill_rect(nx, bb, nx + 44.0, bb + 16.0, rgb_f(38, 43, 53));
                        let bx = (bl + br - 164.0) * 0.5;
                        ctx.fill_rounded(bx, bb + 15.0, bx + 164.0, bb + 21.0, 3.0, rgb_f(38, 43, 53));
                    }
                    DeviceFrameKind::None => {}
                }
            } else {
                ctx.stroke_rect(bl, bt, br, bb, rgb_f(45, 51, 64), 1.0);
            }

            if layout.show_handles {
                let draw_h = |h: (i32, i32, i32, i32), axis: DragHandleAxis| {
                    let l = h.0 as f32 / scale;
                    let t = h.1 as f32 / scale;
                    let r = h.2 as f32 / scale;
                    let b = h.3 as f32 / scale;
                    let dragging = active_dev_drag.is_some_and(|d| d.0 == axis);
                    ctx.fill_rect(l, t, r, b, if dragging { rgb_f(34, 40, 54) } else { rgb_f(23, 26, 34) });
                    ctx.stroke_rect(l, t, r, b, rgb_f(37, 43, 55), 1.0);
                    let cx = (l + r) * 0.5;
                    let cy = (t + b) * 0.5;
                    match axis {
                        DragHandleAxis::Right => ctx.fill_rect(cx - 1.0, cy - 14.0, cx + 1.0, cy + 14.0, rgb_f(78, 88, 110)),
                        DragHandleAxis::Bottom => ctx.fill_rect(cx - 14.0, cy - 1.0, cx + 14.0, cy + 1.0, rgb_f(78, 88, 110)),
                        DragHandleAxis::Corner => {
                            ctx.draw_line(r - 3.0, t + 3.0, r - 3.0, b - 3.0, rgb_f(96, 108, 133), 1.4);
                            ctx.draw_line(r - 3.0, b - 3.0, l + 3.0, b - 3.0, rgb_f(96, 108, 133), 1.4);
                        }
                    }
                };
                draw_h(layout.handle_r_px, DragHandleAxis::Right);
                draw_h(layout.handle_b_px, DragHandleAxis::Bottom);
                draw_h(layout.handle_c_px, DragHandleAxis::Corner);
            }

            if let Some((_, dw, dh)) = active_dev_drag {
                let txt = format!("{dw} × {dh}");
                let pw = ctx.measure_text_width(&txt, &shared.formats.ui_11_semi) + 20.0;
                let px = (width_dip - pw) * 0.5;
                let py = stage_top + 6.0;
                ctx.fill_rounded(px, py, px + pw, py + 24.0, 6.0, rgb_f(20, 24, 32));
                ctx.stroke_rounded(px, py, px + pw, py + 24.0, 6.0, rgb_f(60, 70, 90), 1.0);
                ctx.draw_text(&txt, &shared.formats.ui_11_semi, px + 10.0, py, px + pw - 10.0, py + 24.0, rgb_f(241, 245, 249));
            }
        } else if let Some(split) = split_layout {
            let st_top = split.stage_top as f32 / scale;
            let dl = split.divider_rect.0 as f32 / scale;
            let dr = split.divider_rect.2 as f32 / scale;
            let act_col = rgb_f(96, 165, 250);
            let inact_col = rgb_f(22, 25, 32);
            ctx.fill_rect(0.0, st_top, dl, st_top + 2.0, if split.active_is_left { act_col } else { inact_col });
            ctx.fill_rect(dr, st_top, width_dip, st_top + 2.0, if split.active_is_left { inact_col } else { act_col });
            ctx.fill_rect(dl, st_top, dr, height_dip, if split_dragging { rgb_f(36, 42, 56) } else { rgb_f(22, 25, 32) });
            ctx.draw_line(dl + 0.5, st_top, dl + 0.5, height_dip, rgb_f(38, 43, 54), 1.0);
            ctx.draw_line(dr - 0.5, st_top, dr - 0.5, height_dip, rgb_f(38, 43, 54), 1.0);
            let cx = (dl + dr) * 0.5;
            let cy = (st_top + height_dip) * 0.5;
            ctx.fill_rect(cx - 1.0, cy - 18.0, cx + 1.0, cy + 18.0, rgb_f(78, 88, 110));

            let left_is_nt = split_view.is_some_and(|sv| {
                ws_tabs.iter().any(|t| t.0 == sv.left_tab_id && t.2 == NEWTAB_URL)
                    || st.tabs.iter().any(|t| t.id == sv.left_tab_id && t.url == NEWTAB_URL)
            });
            let right_is_nt = split_view.is_some_and(|sv| {
                ws_tabs.iter().any(|t| t.0 == sv.right_tab_id && t.2 == NEWTAB_URL)
                    || st.tabs.iter().any(|t| t.id == sv.right_tab_id && t.url == NEWTAB_URL)
            });
            let s_ref = &mut *st;
            if left_is_nt || right_is_nt {
                let sd_workspaces = build_sd_workspaces(s_ref);
                if left_is_nt {
                    crate::speed_dial_ui::paint_speed_dial(
                        &mut s_ref.speed_dial_ui,
                        &ctx,
                        rt,
                        &shared,
                        &mut s_ref.chrome_ui.bitmaps,
                        &s_ref.speed_dial_tiles,
                        &s_ref.speed_dial_suggestions,
                        &s_ref.speed_dial_closed,
                        &s_ref.speed_dial_recent,
                        &sd_workspaces,
                        &workspace_name,
                        is_private,
                        (0.0, st_top, dl, height_dip),
                    );
                }
                if right_is_nt {
                    crate::speed_dial_ui::paint_speed_dial(
                        &mut s_ref.speed_dial_ui,
                        &ctx,
                        rt,
                        &shared,
                        &mut s_ref.chrome_ui.bitmaps,
                        &s_ref.speed_dial_tiles,
                        &s_ref.speed_dial_suggestions,
                        &s_ref.speed_dial_closed,
                        &s_ref.speed_dial_recent,
                        &sd_workspaces,
                        &workspace_name,
                        is_private,
                        (dr, st_top, width_dip, height_dip),
                    );
                }
                if s_ref.speed_dial_ui.needs_animation() {
                    crate::window::start_chrome_vsync(hwnd);
                }
            } else {
                s_ref.speed_dial_ui.hit_boxes.clear();
            }
        } else {
            let show_native_sd = active_url == NEWTAB_URL || ws_tabs.is_empty();
            if show_native_sd {
                let s_ref = &mut *st;
                let sd_workspaces = build_sd_workspaces(s_ref);
                crate::speed_dial_ui::paint_speed_dial(
                    &mut s_ref.speed_dial_ui,
                    &ctx,
                    rt,
                    &shared,
                    &mut s_ref.chrome_ui.bitmaps,
                    &s_ref.speed_dial_tiles,
                    &s_ref.speed_dial_suggestions,
                    &s_ref.speed_dial_closed,
                    &s_ref.speed_dial_recent,
                    &sd_workspaces,
                    &workspace_name,
                    is_private,
                    (0.0, chrome_h_dip, width_dip, height_dip),
                );
                if s_ref.speed_dial_ui.needs_animation() {
                    crate::window::start_chrome_vsync(hwnd);
                }
            } else {
                st.speed_dial_ui.hit_boxes.clear();
                ctx.fill_rect(0.0, chrome_h_dip, width_dip, height_dip, rgb_f(12, 14, 19));
            }
        }

        let end = unsafe { rt.EndDraw(None, None) };
        if end.is_err() {
            return false;
        }
        true
        })
    });

    if recreated {
        if let Ok(mut st) = state_rc.try_borrow_mut() {
            st.chrome_ui.bitmaps.clear();
        }
        unsafe {
            let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(hwnd), None, false);
        }
    }
}

pub fn same_pinned_drag_bounds(
    slots: &[(u64, bool, f32, f32)],
    drag_tab_id: u64,
    fallback: (f32, f32),
) -> (f32, f32) {
    let Some((_, pinned, _, _)) = slots.iter().find(|sl| sl.0 == drag_tab_id).copied() else {
        return fallback;
    };
    let mut min_x = f32::INFINITY;
    let mut max_r = f32::NEG_INFINITY;
    for &(_, p, x, w) in slots {
        if p == pinned {
            min_x = min_x.min(x);
            max_r = max_r.max(x + w);
        }
    }
    if min_x.is_finite() && max_r.is_finite() {
        (min_x, max_r)
    } else {
        fallback
    }
}

pub fn compute_tab_drag_swap(
    slots: &[(u64, bool, f32, f32)],
    drag_tab_id: u64,
    drag_left: f32,
) -> Option<(usize, usize)> {
    let (_, pinned, _, drag_w) = slots.iter().find(|sl| sl.0 == drag_tab_id).copied()?;
    let same: Vec<(usize, (u64, bool, f32, f32))> = slots
        .iter()
        .copied()
        .enumerate()
        .filter(|(_, sl)| sl.1 == pinned)
        .collect();
    let cur_pos = same.iter().position(|(_, sl)| sl.0 == drag_tab_id)?;
    let hyst = (drag_w * 0.1).min(8.0);
    if cur_pos + 1 < same.len() {
        let (_, (_, _, next_x, next_w)) = same[cur_pos + 1];
        if drag_left + drag_w > next_x + next_w * 0.5 + hyst {
            return Some((same[cur_pos].0, same[cur_pos + 1].0));
        }
    }
    if cur_pos > 0 {
        let (_, (_, _, prev_x, prev_w)) = same[cur_pos - 1];
        if drag_left < prev_x + prev_w * 0.5 - hyst {
            return Some((same[cur_pos].0, same[cur_pos - 1].0));
        }
    }
    None
}

pub fn handle_chrome_click(action: ChromeHitAction, x_dip: f32, y_dip: f32, rect: (f32, f32, f32, f32)) {
    match action {
        ChromeHitAction::BrandMenu => enqueue_event(AppEvent::OpenBrandMenu {
            x: rect.0,
            y: rect.3 + 4.0,
        }),
        ChromeHitAction::TabGroup(gid) => enqueue_event(AppEvent::ToggleTabGroupCollapse(gid)),
        ChromeHitAction::Tab(tid) => enqueue_event(AppEvent::SwitchTab(tid)),
        ChromeHitAction::TabAudio(tid) => enqueue_event(AppEvent::ToggleMute(tid)),
        ChromeHitAction::TabClose(tid) => enqueue_event(AppEvent::CloseTab(Some(tid))),
        ChromeHitAction::NewTab => enqueue_event(AppEvent::NewTab {
            url: NEWTAB_URL.to_string(),
            activate: true,
        }),
        ChromeHitAction::UpdatePill => enqueue_event(AppEvent::ApplyUpdateAndRestart),
        ChromeHitAction::WinMin => enqueue_event(AppEvent::WindowMinimize),
        ChromeHitAction::WinMax => enqueue_event(AppEvent::WindowToggleMaximize),
        ChromeHitAction::WinClose => enqueue_event(AppEvent::WindowClose),
        ChromeHitAction::NavBack => enqueue_event(AppEvent::GoBack),
        ChromeHitAction::NavFwd => enqueue_event(AppEvent::GoForward),
        ChromeHitAction::NavReload => enqueue_event(AppEvent::ReloadOrStop),
        ChromeHitAction::Bookmark => enqueue_event(AppEvent::ToggleBookmark),
        ChromeHitAction::RecPill => enqueue_event(AppEvent::StopRecordingAndPrompt),
        ChromeHitAction::Downloads => enqueue_event(AppEvent::ToggleDownloadsMenu),
        ChromeHitAction::AgentPill => enqueue_event(AppEvent::AgentPillMenu {
            x: rect.0,
            y: rect.3 + 4.0,
        }),
        ChromeHitAction::AgentDone(tab_id) => enqueue_event(AppEvent::AnswerAgent { tab_id, done: true }),
        ChromeHitAction::AgentCancel(tab_id) => enqueue_event(AppEvent::AnswerAgent { tab_id, done: false }),
        ChromeHitAction::DevHudPill => enqueue_event(AppEvent::OpenDevHudMenu {
            x: rect.0,
            y: rect.3 + 4.0,
        }),
        ChromeHitAction::SplitSyncPill => enqueue_event(AppEvent::ToggleSplitScrollSync),
        ChromeHitAction::SiteInfo => enqueue_event(AppEvent::ToggleSiteInfoMenu {
            anchor_left_dip: rect.0,
        }),
        ChromeHitAction::Shield => enqueue_event(AppEvent::ToggleShieldMenu {
            anchor_right_dip: rect.2,
        }),
        ChromeHitAction::ExtensionsMenu => enqueue_event(AppEvent::ToggleExtensionsMenu {
            anchor_right_dip: rect.2,
        }),
        ChromeHitAction::ExtensionButton(id) => enqueue_event(AppEvent::ActivateExtensionAction {
            id,
            anchor_right_dip: rect.2,
        }),
        ChromeHitAction::DevPreset => enqueue_event(AppEvent::OpenDevPresetMenu {
            x: rect.0,
            y: rect.3 + 4.0,
        }),
        ChromeHitAction::DevZoom => enqueue_event(AppEvent::OpenDevZoomMenu {
            x: rect.0,
            y: rect.3 + 4.0,
        }),
        ChromeHitAction::DevDpr => enqueue_event(AppEvent::OpenDevDprMenu {
            x: rect.0,
            y: rect.3 + 4.0,
        }),
        ChromeHitAction::DevNetwork => enqueue_event(AppEvent::OpenDevNetworkMenu {
            x: rect.0,
            y: rect.3 + 4.0,
        }),
        ChromeHitAction::DevRotate => enqueue_event(AppEvent::ToggleTabViewportRotate),
        ChromeHitAction::DevMore => enqueue_event(AppEvent::OpenDevMoreMenu {
            x: (rect.2 - 220.0).max(8.0),
            y: rect.3 + 4.0,
        }),
        ChromeHitAction::DevExit => enqueue_event(AppEvent::SetTabViewport(None)),
        ChromeHitAction::Omnibox
        | ChromeHitAction::DevWidth
        | ChromeHitAction::DevHeight
        | ChromeHitAction::DragSpacer => {
            let _ = (x_dip, y_dip);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pinned_extensions_give_way_to_the_address_bar() {
        assert_eq!(pinned_extension_room(500.0), 0);
        assert_eq!(pinned_extension_room(800.0), 7);
        assert!(pinned_extension_room(1600.0) > 20);
    }

    #[test]
    fn drag_swap_works_in_both_directions_for_two_tabs() {
        let slots = vec![(1, false, 38.0, 200.0), (2, false, 240.0, 200.0)];
        // Drag left tab (id 1) right past midpoint of slot 1 (340 + 8 = 348 -> drag_left > 148)
        assert_eq!(compute_tab_drag_swap(&slots, 1, 140.0), None);
        assert_eq!(compute_tab_drag_swap(&slots, 1, 149.0), Some((0, 1)));
        // Drag right tab (id 2) left past midpoint of slot 0 (138 - 8 = 130 -> drag_left < 130)
        assert_eq!(compute_tab_drag_swap(&slots, 2, 135.0), None);
        assert_eq!(compute_tab_drag_swap(&slots, 2, 120.0), Some((1, 0)));
        assert_eq!(compute_tab_drag_swap(&slots, 2, 38.0), Some((1, 0)));
    }

    #[test]
    fn drag_swap_hysteresis_prevents_oscillation() {
        // Right after tab 2 swaps left into slot 0 at drag_left = 129.0
        let after_left_swap = vec![(2, false, 38.0, 200.0), (1, false, 240.0, 200.0)];
        assert_eq!(compute_tab_drag_swap(&after_left_swap, 2, 129.0), None);
        // Right after tab 1 swaps right into slot 1 at drag_left = 149.0
        let after_right_swap = vec![(2, false, 38.0, 200.0), (1, false, 240.0, 200.0)];
        assert_eq!(compute_tab_drag_swap(&after_right_swap, 1, 149.0), None);
    }

    #[test]
    fn pinned_and_unpinned_tabs_do_not_cross_swap() {
        let slots = vec![(10, true, 38.0, 36.0), (20, false, 76.0, 200.0)];
        assert_eq!(compute_tab_drag_swap(&slots, 10, 200.0), None);
        assert_eq!(compute_tab_drag_swap(&slots, 20, 38.0), None);
        assert_eq!(same_pinned_drag_bounds(&slots, 10, (0.0, 800.0)), (38.0, 74.0));
        assert_eq!(same_pinned_drag_bounds(&slots, 20, (0.0, 800.0)), (76.0, 276.0));
    }

    #[test]
    fn tab_anim_converges_after_closing_non_end_tab() {
        let mut ui = ChromeUiState::default();
        // Before closing tab 1, tab 2 sat at x = 244.0
        ui.tab_anim_x.insert(1, 42.0);
        ui.tab_anim_x.insert(2, 244.0);
        // After closing tab 1, tab 2's logical slot moves to x = 42.0
        ui.tab_slots = vec![(2, false, 42.0, 200.0)];
        ui.tab_anim_x
            .retain(|id, _| ui.tab_slots.iter().any(|s| s.0 == *id));
        assert!(!ui.tab_anim_x.contains_key(&1));

        let mut converged = false;
        for _ in 0..80 {
            ui.last_anim_at = Some(Instant::now() - Duration::from_millis(16));
            if !ui.step_tab_animations() {
                converged = true;
                break;
            }
        }
        assert!(converged);
        assert_eq!(ui.tab_anim_x.get(&2).copied(), Some(42.0));
    }
}
