use crate::app::{enqueue_event, AppEvent, OverlayItemDto};
use crate::d2d::{
    parse_hex_color, pt_in_rect, rgb_f, rgba, shared_d2d, BitmapCache, D2dTargetPool, DrawCtx,
    NativeTextInput, TextInputColors,
};
use crate::permissions::{PermissionState, SitePermission};
use std::cell::RefCell;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_PER_PRIMITIVE;
use windows::Win32::Graphics::Gdi::InvalidateRect;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayListKind {
    Omnibox,
    Palette,
    Menu,
    Autofill,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PaletteFilter {
    #[default]
    All,
    Tabs,
    Audio,
    Pinned,
    Sleeping,
}

impl PaletteFilter {
    pub const ALL: [Self; 5] = [
        Self::All,
        Self::Tabs,
        Self::Audio,
        Self::Pinned,
        Self::Sleeping,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Tabs => "Tabs",
            Self::Audio => "Audio",
            Self::Pinned => "Pinned",
            Self::Sleeping => "Sleeping",
        }
    }

    pub fn cycle(self, delta: isize) -> Self {
        let idx = Self::ALL.iter().position(|f| *f == self).unwrap_or(0) as isize;
        let next = (idx + delta).rem_euclid(Self::ALL.len() as isize) as usize;
        Self::ALL[next]
    }
}

#[derive(Debug, Clone, Default)]
pub struct PaletteTabPreview {
    pub title: String,
    pub host: String,
    pub workspace_name: String,
    pub preview_data_url: String,
    pub favicon_uri: String,
    pub is_active: bool,
    pub is_audio: bool,
    pub is_muted: bool,
    pub is_pinned: bool,
    pub is_sleeping: bool,
}

#[derive(Debug, Clone)]
pub struct BrandWorkspaceItem {
    pub id: i64,
    pub name: String,
    pub isolated: bool,
    pub tab_count: usize,
}

#[derive(Debug, Clone)]
pub struct OverlayExtItem {
    pub id: String,
    pub name: String,
    pub version: String,
    pub enabled: bool,
    pub pinned: bool,
    pub has_popup: bool,
    pub has_options: bool,
    pub icon_data_uri: String,
}

#[derive(Debug, Clone)]
pub enum OverlayViewData {
    None,
    List {
        kind: OverlayListKind,
        items: Vec<OverlayItemDto>,
        selected: usize,
        scroll_y: f32,
        first_swatch: String,
        input: Option<NativeTextInput>,
        tab_previews: Vec<Option<PaletteTabPreview>>,
        palette_filter: PaletteFilter,
        palette_counts: [usize; 5],
    },
    BrandMenu {
        version: String,
        is_private: bool,
        active_workspace_id: i64,
        show_workspaces: bool,
        slide_t: f32,
        slide_from: f32,
        slide_to: f32,
        slide_started_at: Option<std::time::Instant>,
        workspaces: Vec<BrandWorkspaceItem>,
    },
    Find {
        input: NativeTextInput,
    },
    SaveLogin {
        title: String,
        sub: String,
    },
    Prompt {
        title: String,
        action: String,
        input: NativeTextInput,
    },
    QrCode {
        title: String,
        url: String,
        grid_size: usize,
        modules: Vec<bool>,
    },
    TabPreview {
        title: String,
        host: String,
        image_data_uri: String,
    },
    ExtensionsMenu {
        items: Vec<OverlayExtItem>,
        scroll_y: f32,
    },
    ShieldMenu {
        host: String,
        total_blocked: u32,
        rows: Vec<(crate::adblock::BlockedCategory, u32)>,
        top_domains: Vec<(String, u32)>,
        site_enabled: bool,
        tab_paused: bool,
    },
    DownloadsMenu {
        rows: Vec<crate::download_menu::DownloadRow>,
        scroll_y: f32,
    },
    SiteInfoMenu {
        host: String,
        scheme: String,
        is_https_exception: bool,
        https_only_enabled: bool,
        auto_dark: bool,
        disable_js: bool,
        mobile_ua: bool,
        zoom_pct: u32,
        has_custom_css: bool,
        page: SiteInfoPage,
        permissions: Option<Vec<SitePermission>>,
        cert_status: crate::cert::SiteCertStatus,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SiteInfoPage {
    #[default]
    Main,
    Certificate,
    Permissions,
}

fn permission_summary(permissions: Option<&[SitePermission]>) -> String {
    let count = |state| permissions.iter().copied().flatten().filter(|p| p.state == state).count();
    match (count(PermissionState::Allow), count(PermissionState::Block)) {
        (0, 0) => "Asks first".to_string(),
        (allowed, 0) => format!("{allowed} allowed"),
        (0, blocked) => format!("{blocked} blocked"),
        (allowed, blocked) => format!("{allowed} allowed, {blocked} blocked"),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OverlayHitAction {
    ListRow(usize),
    BrandLink(&'static str),
    BrandShowWorkspaces(bool),
    BrandSwitchWorkspace(i64),
    BrandToggleIso(i64),
    BrandRenameWorkspace(i64),
    BrandDeleteWorkspace(i64),
    BrandNewWorkspace,
    FindPrev,
    FindNext,
    FindClose,
    SaveConfirm,
    SaveCancel,
    PromptOk,
    PromptCancel,
    ExtOpenAction(String),
    ExtTogglePin(String),
    ExtToggleEnabled(String),
    ExtOpenOptions(String),
    ExtOpenManager,
    ShieldToggleSite,
    ShieldToggleTab,
    ShieldAllowDomain(String),
    ShieldZapElement,
    ShieldOpenSettings,
    SiteInfoToggleHttpsException,
    SiteInfoToggleAutoDark,
    SiteInfoToggleJs,
    SiteInfoToggleMobileUa,
    SiteInfoZoomOut,
    SiteInfoZoomReset,
    SiteInfoZoomIn,
    SiteInfoEditCss,
    SiteInfoClearData,
    SiteInfoShowPage(SiteInfoPage),
    SiteInfoSetPermission(&'static str, PermissionState),
    SiteInfoCopyCertFingerprint,
    SiteInfoCopyCertPem,
    SiteInfoOpenSystemCertViewer,
    Download(crate::download_menu::DownloadAction),
    PaletteFilterChip(PaletteFilter),
    PalettePreviewSwitch,
    PalettePreviewMute,
    PalettePreviewClose,
    Close,
}

#[derive(Debug, Clone)]
pub struct OverlayHitBox {
    pub rect: (f32, f32, f32, f32),
    pub action: OverlayHitAction,
}

pub struct OverlayUiState {
    pub view: OverlayViewData,
    pub hover: Option<OverlayHitAction>,
    pub hit_boxes: Vec<OverlayHitBox>,
    pub bitmaps: BitmapCache,
}

impl Default for OverlayUiState {
    fn default() -> Self {
        Self {
            view: OverlayViewData::None,
            hover: None,
            hit_boxes: Vec::new(),
            bitmaps: BitmapCache::default(),
        }
    }
}

impl OverlayUiState {
    pub fn active_input_mut(&mut self) -> Option<&mut NativeTextInput> {
        match &mut self.view {
            OverlayViewData::List { input, .. } => input.as_mut(),
            OverlayViewData::Find { input } => Some(input),
            OverlayViewData::Prompt { input, .. } => Some(input),
            _ => None,
        }
    }

    pub fn hit_test(&self, x: f32, y: f32) -> Option<OverlayHitAction> {
        for hb in self.hit_boxes.iter().rev() {
            if pt_in_rect(x, y, hb.rect) {
                return Some(hb.action.clone());
            }
        }
        None
    }

    pub fn ensure_selected_visible(&mut self, view_h_dip: f32) {
        if let OverlayViewData::List {
            kind,
            selected,
            scroll_y,
            ..
        } = &mut self.view
        {
            let row_h = match kind {
                OverlayListKind::Menu => 32.0,
                _ => 44.0,
            };
            let list_h = match kind {
                OverlayListKind::Palette => (view_h_dip - 102.0).max(40.0),
                _ => (view_h_dip - 10.0).max(40.0),
            };
            let top = *selected as f32 * row_h;
            let bot = top + row_h;
            if top < *scroll_y {
                *scroll_y = top;
            } else if bot > *scroll_y + list_h {
                *scroll_y = (bot - list_h).max(0.0);
            }
        }
    }

    pub fn scroll_by(&mut self, delta_px: f32, view_h_dip: f32) -> bool {
        match &mut self.view {
            OverlayViewData::List {
                kind,
                items,
                scroll_y,
                ..
            } => {
                let row_h = match kind {
                    OverlayListKind::Menu => 32.0,
                    _ => 44.0,
                };
                let list_h = match kind {
                    OverlayListKind::Palette => (view_h_dip - 102.0).max(40.0),
                    _ => (view_h_dip - 10.0).max(40.0),
                };
                let total = items.len() as f32 * row_h;
                let max_s = (total - list_h).max(0.0);
                let next = (*scroll_y - delta_px).clamp(0.0, max_s);
                if (next - *scroll_y).abs() > 0.1 {
                    *scroll_y = next;
                    return true;
                }
            }
            OverlayViewData::ExtensionsMenu { items, scroll_y } => {
                let row_h = 40.0;
                let list_h = (view_h_dip - 53.0).max(40.0);
                let total = items.len() as f32 * row_h;
                let max_s = (total - list_h).max(0.0);
                let next = (*scroll_y - delta_px).clamp(0.0, max_s);
                if (next - *scroll_y).abs() > 0.1 {
                    *scroll_y = next;
                    return true;
                }
            }
            OverlayViewData::DownloadsMenu { rows, scroll_y } => {
                let max_s = crate::download_menu::max_scroll(rows, view_h_dip);
                let next = (*scroll_y - delta_px).clamp(0.0, max_s);
                if (next - *scroll_y).abs() > 0.1 {
                    *scroll_y = next;
                    return true;
                }
            }
            _ => {}
        }
        false
    }

    pub fn move_selection(&mut self, delta: isize, view_h_dip: f32) -> bool {
        let len = match &self.view {
            OverlayViewData::List { items, .. } => items.len(),
            _ => return false,
        };
        if len == 0 {
            return false;
        }
        if let OverlayViewData::List { selected, .. } = &mut self.view {
            let cur = *selected as isize;
            let next = (cur + delta).rem_euclid(len as isize) as usize;
            *selected = next;
        }
        self.ensure_selected_visible(view_h_dip);
        true
    }

    pub fn tick_caret(&mut self) -> bool {
        if let Some(inp) = self.active_input_mut() {
            if inp.focused {
                inp.caret_visible = !inp.caret_visible;
                return true;
            }
        }
        false
    }

    pub fn start_brand_slide(&mut self, show: bool) {
        if let OverlayViewData::BrandMenu {
            show_workspaces,
            slide_t,
            slide_from,
            slide_to,
            slide_started_at,
            ..
        } = &mut self.view
        {
            *show_workspaces = show;
            *slide_from = *slide_t;
            *slide_to = if show { 1.0 } else { 0.0 };
            *slide_started_at = Some(std::time::Instant::now());
        }
    }

    pub fn tick_brand_slide(&mut self) -> bool {
        if let OverlayViewData::BrandMenu {
            slide_t,
            slide_from,
            slide_to,
            slide_started_at,
            ..
        } = &mut self.view
        {
            let Some(started) = *slide_started_at else {
                return false;
            };
            let u = (started.elapsed().as_secs_f32() / 0.20).clamp(0.0, 1.0);
            let e = 1.0 - (1.0 - u).powi(3);
            *slide_t = *slide_from + (*slide_to - *slide_from) * e;
            if u >= 1.0 {
                *slide_t = *slide_to;
                *slide_started_at = None;
                return false;
            }
            return true;
        }
        false
    }
}

thread_local! {
    static OV_D2D_TARGETS: RefCell<D2dTargetPool> = const { RefCell::new(D2dTargetPool::new()) };
}

pub fn remove_overlay_target(hwnd: HWND) {
    OV_D2D_TARGETS.with(|pool| pool.borrow_mut().remove(hwnd));
}

pub fn paint_overlay_d2d(
    ui: &mut OverlayUiState,
    hwnd: HWND,
    width_px: i32,
    height_px: i32,
    dpi: f32,
) {
    let Some(shared) = shared_d2d() else {
        return;
    };
    let w_px = width_px.max(1) as u32;
    let h_px = height_px.max(1) as u32;
    let scale = dpi.max(96.0) / 96.0;
    let w = w_px as f32 / scale;
    let h = h_px as f32 / scale;

    let recreated = !OV_D2D_TARGETS.with(|pool| {
        pool.borrow_mut().with_target(hwnd, w_px, h_px, dpi.max(96.0), &shared, |rt, brush| {
        let ctx = DrawCtx::from_cached(rt, &shared, brush);
        unsafe {
            rt.BeginDraw();
            rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            rt.Clear(Some(&rgb_f(20, 23, 30)));
        }

        ui.hit_boxes.clear();
        let hover = ui.hover.clone();
        // Outer subtle border
        ctx.stroke_rect(0.0, 0.0, w, h, rgba(255, 255, 255, 0.12), 1.0);

        match &mut ui.view {
            OverlayViewData::None => {}
            OverlayViewData::List {
                kind,
                items,
                selected,
                scroll_y,
                first_swatch,
                input,
                tab_previews,
                palette_filter,
                palette_counts,
            } => {
                let is_palette = *kind == OverlayListKind::Palette;
                let show_preview_pane = is_palette && w >= 540.0;
                let list_w = if show_preview_pane { w - 236.0 } else { w };
                let mut list_top = 5.0;
                if let Some(ref mut inp) = input {
                    ctx.fill_rect(1.0, 1.0, w - 1.0, 44.0, rgb_f(17, 20, 27));
                    ctx.draw_line(0.0, 44.0, w, 44.0, rgba(255, 255, 255, 0.08), 1.0);
                    inp.draw(
                        &ctx,
                        &shared.formats.ui_13,
                        (14.0, 4.0, w - 14.0, 42.0),
                        TextInputColors::DEFAULT_DARK,
                    );
                    list_top = 48.0;
                }

                // Filter chips bar for Ctrl+K Command Palette
                if is_palette {
                    ctx.fill_rect(1.0, 44.0, w - 1.0, 74.0, rgb_f(18, 21, 28));
                    ctx.draw_line(0.0, 74.0, w, 74.0, rgba(255, 255, 255, 0.07), 1.0);
                    let mut cx = 10.0;
                    for (idx, filt) in PaletteFilter::ALL.iter().enumerate() {
                        let cnt = palette_counts[idx];
                        let chip_lbl = format!("{} {cnt}", filt.label());
                        let cw = (ctx.measure_text_width(&chip_lbl, &shared.formats.ui_10_semi) + 16.0).max(46.0);
                        let cr = (cx, 49.0, cx + cw, 69.0);
                        let act = OverlayHitAction::PaletteFilterChip(*filt);
                        let active = *palette_filter == *filt;
                        let hov = hover.as_ref() == Some(&act);
                        let dimmed = cnt == 0 && !active && !matches!(filt, PaletteFilter::All | PaletteFilter::Tabs);
                        let (bg, bd, fg) = if active {
                            (
                                rgba(56, 189, 248, 0.18),
                                rgba(56, 189, 248, 0.55),
                                rgb_f(186, 230, 253),
                            )
                        } else if hov {
                            (
                                rgba(255, 255, 255, 0.10),
                                rgba(255, 255, 255, 0.14),
                                rgb_f(226, 232, 240),
                            )
                        } else {
                            (
                                rgba(255, 255, 255, 0.04),
                                rgba(255, 255, 255, 0.06),
                                if dimmed { rgb_f(82, 92, 108) } else { rgb_f(148, 163, 184) },
                            )
                        };
                        ctx.fill_rounded(cr.0, cr.1, cr.2, cr.3, 10.0, bg);
                        ctx.stroke_rounded(cr.0, cr.1, cr.2, cr.3, 10.0, bd, 1.0);
                        ctx.draw_text_center(&chip_lbl, &shared.formats.ui_10_semi, cr.0, cr.1, cr.2, cr.3, fg);
                        ui.hit_boxes.push(OverlayHitBox { rect: cr, action: act });
                        cx += cw + 6.0;
                    }
                    list_top = 74.0;
                }

                let row_h = match kind {
                    OverlayListKind::Menu => 32.0,
                    _ => 44.0,
                };
                let footer_h = if is_palette { 28.0 } else { 5.0 };
                let list_bot = (h - footer_h).max(list_top + 10.0);

                unsafe {
                    rt.PushAxisAlignedClip(
                        &crate::d2d::rect_f(1.0, list_top, list_w - 1.0, list_bot),
                        windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_ALIASED,
                    );
                }

                for (idx, item) in items.iter().enumerate() {
                    let y0 = list_top + idx as f32 * row_h - *scroll_y;
                    let y1 = y0 + row_h;
                    if y1 < list_top || y0 > list_bot {
                        continue;
                    }
                    let is_sel = idx == *selected;
                    let is_hov = hover.as_ref() == Some(&OverlayHitAction::ListRow(idx));
                    if is_sel || is_hov {
                        ctx.fill_rounded(
                            6.0,
                            y0 + 1.0,
                            list_w - 6.0,
                            y1 - 1.0,
                            5.0,
                            if is_sel {
                                rgb_f(35, 41, 56)
                            } else {
                                rgba(255, 255, 255, 0.05)
                            },
                        );
                    }

                    let mut right_edge = list_w - 12.0;
                    if !item.kind.is_empty() {
                        let kw = ctx.measure_text_width(item.kind, &shared.formats.ui_10_semi) + 12.0;
                        let kr = (right_edge - kw, y0 + (row_h - 18.0) * 0.5, right_edge, y0 + (row_h + 18.0) * 0.5);
                        ctx.fill_rounded(kr.0, kr.1, kr.2, kr.3, 3.0, rgba(255, 255, 255, 0.06));
                        ctx.draw_text(item.kind, &shared.formats.ui_10_semi, kr.0, kr.1, kr.2, kr.3, rgb_f(148, 163, 184));
                        right_edge = kr.0 - 6.0;
                    }
                    if is_palette {
                        if let Some(Some(prev)) = tab_previews.get(idx) {
                            let draw_badge = |rx: &mut f32, txt: &str, bg: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F, fg: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F| {
                                let bw = ctx.measure_text_width(txt, &shared.formats.ui_10_semi) + 8.0;
                                let br = (*rx - bw, y0 + (row_h - 16.0) * 0.5, *rx, y0 + (row_h + 16.0) * 0.5);
                                ctx.fill_rounded(br.0, br.1, br.2, br.3, 3.0, bg);
                                ctx.draw_text_center(txt, &shared.formats.ui_10_semi, br.0, br.1, br.2, br.3, fg);
                                *rx = br.0 - 4.0;
                            };
                            if prev.is_sleeping {
                                draw_badge(&mut right_edge, "Zzz", rgba(100, 116, 139, 0.22), rgb_f(148, 163, 184));
                            }
                            if prev.is_pinned {
                                draw_badge(&mut right_edge, "Pin", rgba(56, 189, 248, 0.16), rgb_f(125, 211, 252));
                            }
                            if prev.is_muted {
                                draw_badge(&mut right_edge, "Muted", rgba(251, 191, 36, 0.18), rgb_f(252, 211, 77));
                            } else if prev.is_audio {
                                draw_badge(&mut right_edge, "Audio", rgba(16, 185, 129, 0.18), rgb_f(110, 231, 183));
                            }
                        }
                    }
                    if idx == 0 && !first_swatch.is_empty() {
                        if let Some(sc) = parse_hex_color(first_swatch) {
                            let sr = (right_edge - 18.0, y0 + (row_h - 16.0) * 0.5, right_edge - 2.0, y0 + (row_h + 16.0) * 0.5);
                            ctx.fill_rounded(sr.0, sr.1, sr.2, sr.3, 4.0, sc);
                            ctx.stroke_rounded(sr.0, sr.1, sr.2, sr.3, 4.0, rgba(255, 255, 255, 0.25), 1.0);
                            right_edge = sr.0 - 8.0;
                        }
                    }

                    if item.sub.is_empty() || *kind == OverlayListKind::Menu {
                        ctx.draw_text(
                            &item.title,
                            &shared.formats.ui_12,
                            14.0,
                            y0,
                            right_edge,
                            y1,
                            if is_sel { rgb_f(248, 250, 252) } else { rgb_f(214, 220, 232) },
                        );
                    } else {
                        ctx.draw_text(
                            &item.title,
                            &shared.formats.ui_12_med,
                            14.0,
                            y0 + 3.0,
                            right_edge,
                            y0 + 23.0,
                            if is_sel { rgb_f(248, 250, 252) } else { rgb_f(226, 232, 240) },
                        );
                        ctx.draw_text(
                            &item.sub,
                            &shared.formats.ui_11,
                            14.0,
                            y0 + 22.0,
                            right_edge,
                            y1 - 3.0,
                            rgb_f(116, 128, 148),
                        );
                    }

                    let clipped_top = y0.max(list_top);
                    let clipped_bot = y1.min(list_bot);
                    if clipped_bot > clipped_top {
                        ui.hit_boxes.push(OverlayHitBox {
                            rect: (4.0, clipped_top, list_w - 4.0, clipped_bot),
                            action: OverlayHitAction::ListRow(idx),
                        });
                    }
                }

                unsafe {
                    rt.PopAxisAlignedClip();
                }

                // Right-hand live hover-to-preview pane for Palette
                if show_preview_pane {
                    ctx.draw_line(list_w + 0.5, list_top, list_w + 0.5, list_bot, rgba(255, 255, 255, 0.08), 1.0);
                    let pl = list_w + 12.0;
                    let pr = w - 12.0;
                    if let Some(Some(prev)) = tab_previews.get(*selected) {
                        let card_h = 132.0;
                        let card_r = (pl, list_top + 10.0, pr, list_top + 10.0 + card_h);
                        ctx.fill_rounded(card_r.0, card_r.1, card_r.2, card_r.3, 6.0, rgb_f(12, 14, 19));
                        if !prev.preview_data_url.is_empty() {
                            if let Some(bmp) = ui.bitmaps.get_or_decode(rt, &shared, &prev.preview_data_url) {
                                ctx.draw_bitmap(&bmp, card_r.0 + 1.0, card_r.1 + 1.0, card_r.2 - 1.0, card_r.3 - 1.0, 1.0);
                            }
                        } else {
                            let cx = (card_r.0 + card_r.2) * 0.5;
                            let cy = (card_r.1 + card_r.3) * 0.5;
                            if !prev.favicon_uri.is_empty() {
                                if let Some(fb) = ui.bitmaps.get_or_decode(rt, &shared, &prev.favicon_uri) {
                                    ctx.draw_bitmap(&fb, cx - 12.0, cy - 22.0, cx + 12.0, cy + 2.0, 0.9);
                                }
                            }
                            let host_lbl = if prev.host.is_empty() { "Internal page" } else { prev.host.as_str() };
                            ctx.draw_text_center(host_lbl, &shared.formats.ui_11, card_r.0 + 8.0, cy + 6.0, card_r.2 - 8.0, cy + 26.0, rgb_f(100, 116, 139));
                        }
                        ctx.stroke_rounded(card_r.0, card_r.1, card_r.2, card_r.3, 6.0, rgba(255, 255, 255, 0.10), 1.0);

                        let ty = card_r.3 + 10.0;
                        ctx.draw_text(&prev.title, &shared.formats.ui_12_semi, pl, ty, pr, ty + 20.0, rgb_f(241, 245, 249));
                        ctx.draw_text(
                            if prev.host.is_empty() { "edgey://" } else { prev.host.as_str() },
                            &shared.formats.ui_11,
                            pl,
                            ty + 18.0,
                            pr,
                            ty + 36.0,
                            rgb_f(148, 163, 184),
                        );

                        // Status chips inside preview
                        let mut sx = pl;
                        let sy = ty + 42.0;
                        let mut draw_tag = |txt: &str, bg: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F, fg: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F| {
                            let tw = ctx.measure_text_width(txt, &shared.formats.ui_10_semi) + 12.0;
                            if sx + tw <= pr {
                                ctx.fill_rounded(sx, sy, sx + tw, sy + 18.0, 4.0, bg);
                                ctx.draw_text_center(txt, &shared.formats.ui_10_semi, sx, sy, sx + tw, sy + 18.0, fg);
                                sx += tw + 5.0;
                            }
                        };
                        if !prev.workspace_name.is_empty() {
                            draw_tag(&prev.workspace_name, rgba(255, 255, 255, 0.08), rgb_f(203, 213, 225));
                        }
                        if prev.is_active {
                            draw_tag("Active", rgba(16, 185, 129, 0.18), rgb_f(110, 231, 183));
                        }
                        if prev.is_muted {
                            draw_tag("Muted", rgba(251, 191, 36, 0.18), rgb_f(252, 211, 77));
                        } else if prev.is_audio {
                            draw_tag("Audio", rgba(16, 185, 129, 0.18), rgb_f(110, 231, 183));
                        }
                        if prev.is_pinned {
                            draw_tag("Pinned", rgba(56, 189, 248, 0.18), rgb_f(125, 211, 252));
                        }
                        if prev.is_sleeping {
                            draw_tag("Sleeping", rgba(100, 116, 139, 0.22), rgb_f(148, 163, 184));
                        }

                        // Quick action buttons at bottom of preview pane
                        let by = (list_bot - 36.0).max(sy + 26.0);
                        let gap = 5.0;
                        let bw = ((pr - pl) - gap * 2.0) / 3.0;
                        let b_switch = (pl, by, pl + bw, by + 26.0);
                        let b_mute = (pl + bw + gap, by, pl + bw * 2.0 + gap, by + 26.0);
                        let b_close = (pl + bw * 2.0 + gap * 2.0, by, pr, by + 26.0);

                        let sw_hov = hover.as_ref() == Some(&OverlayHitAction::PalettePreviewSwitch);
                        ctx.fill_rounded(b_switch.0, b_switch.1, b_switch.2, b_switch.3, 5.0, if sw_hov { rgba(56, 189, 248, 0.28) } else { rgba(56, 189, 248, 0.16) });
                        ctx.draw_text_center("Switch", &shared.formats.ui_10_semi, b_switch.0, b_switch.1, b_switch.2, b_switch.3, rgb_f(186, 230, 253));
                        ui.hit_boxes.push(OverlayHitBox { rect: b_switch, action: OverlayHitAction::PalettePreviewSwitch });

                        let mu_hov = hover.as_ref() == Some(&OverlayHitAction::PalettePreviewMute);
                        ctx.fill_rounded(b_mute.0, b_mute.1, b_mute.2, b_mute.3, 5.0, if mu_hov { rgba(255, 255, 255, 0.14) } else { rgba(255, 255, 255, 0.06) });
                        ctx.draw_text_center(if prev.is_muted { "Unmute" } else { "Mute" }, &shared.formats.ui_10_semi, b_mute.0, b_mute.1, b_mute.2, b_mute.3, rgb_f(226, 232, 240));
                        ui.hit_boxes.push(OverlayHitBox { rect: b_mute, action: OverlayHitAction::PalettePreviewMute });

                        let cl_hov = hover.as_ref() == Some(&OverlayHitAction::PalettePreviewClose);
                        ctx.fill_rounded(b_close.0, b_close.1, b_close.2, b_close.3, 5.0, if cl_hov { rgba(244, 63, 94, 0.28) } else { rgba(244, 63, 94, 0.12) });
                        ctx.draw_text_center("Close", &shared.formats.ui_10_semi, b_close.0, b_close.1, b_close.2, b_close.3, rgb_f(253, 164, 175));
                        ui.hit_boxes.push(OverlayHitBox { rect: b_close, action: OverlayHitAction::PalettePreviewClose });
                    } else if let Some(item) = items.get(*selected) {
                        let py = list_top + 14.0;
                        if !item.kind.is_empty() {
                            let kw = ctx.measure_text_width(item.kind, &shared.formats.ui_10_semi) + 12.0;
                            ctx.fill_rounded(pl, py, pl + kw, py + 18.0, 4.0, rgba(255, 255, 255, 0.08));
                            ctx.draw_text_center(item.kind, &shared.formats.ui_10_semi, pl, py, pl + kw, py + 18.0, rgb_f(148, 163, 184));
                        }
                        ctx.draw_text(&item.title, &shared.formats.ui_12_semi, pl, py + 28.0, pr, py + 52.0, rgb_f(241, 245, 249));
                        if !item.sub.is_empty() {
                            ctx.draw_text(&item.sub, &shared.formats.ui_11, pl, py + 52.0, pr, py + 96.0, rgb_f(148, 163, 184));
                        }
                        ctx.draw_text("Press Enter to run or open", &shared.formats.ui_10_lead, pl, list_bot - 28.0, pr, list_bot - 10.0, rgb_f(100, 116, 139));
                    }
                }

                // Keyboard hints footer bar for Palette
                if is_palette {
                    ctx.fill_rect(1.0, list_bot, w - 1.0, h - 1.0, rgb_f(16, 19, 25));
                    ctx.draw_line(0.0, list_bot + 0.5, w, list_bot + 0.5, rgba(255, 255, 255, 0.08), 1.0);
                    ctx.draw_text(
                        "Enter Open   ·   Tab Filter   ·   Ctrl+W Close Tab   ·   Ctrl+M Mute   ·   Esc Close",
                        &shared.formats.ui_10_lead,
                        12.0,
                        list_bot + 2.0,
                        w - 12.0,
                        h - 2.0,
                        rgb_f(120, 130, 148),
                    );
                }
            }
            OverlayViewData::BrandMenu {
                version,
                is_private,
                active_workspace_id,
                show_workspaces,
                slide_t,
                workspaces,
                ..
            } => {
                unsafe {
                    rt.PushAxisAlignedClip(
                        &crate::d2d::rect_f(0.0, 0.0, w, h),
                        D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                    );
                }

                let draw_kbd = |text: &str, right_x: f32, cy: f32| {
                    let kw = (ctx.measure_text_width(text, &shared.formats.mono_10) + 10.0).max(24.0);
                    let kr = (right_x - kw, cy - 8.5, right_x, cy + 8.5);
                    ctx.fill_rounded(kr.0, kr.1, kr.2, kr.3, 4.0, rgba(255, 255, 255, 0.06));
                    ctx.stroke_rounded(kr.0, kr.1, kr.2, kr.3, 4.0, rgba(255, 255, 255, 0.07), 1.0);
                    ctx.draw_text(
                        text,
                        &shared.formats.mono_10,
                        kr.0,
                        kr.1,
                        kr.2,
                        kr.3,
                        rgb_f(148, 163, 184),
                    );
                };

                // --- PANE 1: Prism Studio Deck ---
                let dx1 = -(*slide_t) * w;
                if dx1 + w > -1.0 {
                    let push1 = !*show_workspaces;
                    // Header (0..56)
                    ctx.fill_rect(dx1, 0.0, dx1 + w, 56.0, rgb_f(24, 28, 39));
                    // Top shimmer accent line
                    ctx.draw_line(
                        dx1 + w * 0.14,
                        0.5,
                        dx1 + w * 0.56,
                        0.5,
                        rgba(226, 232, 240, 0.42),
                        1.0,
                    );
                    ctx.draw_line(
                        dx1 + w * 0.56,
                        0.5,
                        dx1 + w * 0.86,
                        0.5,
                        rgba(16, 185, 129, 0.36),
                        1.0,
                    );
                    ctx.draw_line(dx1, 55.5, dx1 + w, 55.5, rgba(255, 255, 255, 0.08), 1.0);

                    // 28x28 rounded-8 emblem box
                    let emb = (dx1 + 10.0, 14.0, dx1 + 38.0, 42.0);
                    ctx.fill_rounded(emb.0, emb.1, emb.2, emb.3, 8.0, rgba(226, 232, 240, 0.1));
                    ctx.stroke_rounded(emb.0, emb.1, emb.2, emb.3, 8.0, rgba(226, 232, 240, 0.18), 1.0);
                    ctx.draw_brand_logo((emb.0 + emb.2) * 0.5, (emb.1 + emb.3) * 0.5, rgb_f(248, 250, 252));

                    ctx.draw_text("Edgey", &shared.formats.ui_13_semi, dx1 + 47.0, 11.0, dx1 + 150.0, 28.0, rgb_f(248, 250, 252));

                    // Workspace sub-chip button
                    let active_ws = workspaces.iter().find(|ws| ws.id == *active_workspace_id);
                    let ws_name = if *is_private {
                        "Private"
                    } else {
                        active_ws.map(|ws| ws.name.as_str()).unwrap_or("Main")
                    };
                    let ws_iso = !*is_private && active_ws.is_some_and(|ws| ws.isolated);
                    let chip_tw = ctx.measure_text_width(ws_name, &shared.formats.ui_10_semi).min(86.0);
                    let chip_w = (chip_tw + if *is_private { 18.0 } else { 29.0 }).min(126.0);
                    let wsr = (dx1 + 44.0, 28.0, dx1 + 44.0 + chip_w, 45.0);
                    let ws_hov = !*is_private && hover.as_ref() == Some(&OverlayHitAction::BrandShowWorkspaces(true));
                    if ws_hov {
                        ctx.fill_rounded(wsr.0, wsr.1, wsr.2, wsr.3, 5.0, rgba(255, 255, 255, 0.08));
                        ctx.stroke_rounded(wsr.0, wsr.1, wsr.2, wsr.3, 5.0, rgba(255, 255, 255, 0.11), 1.0);
                    }
                    ctx.fill_circle(
                        wsr.0 + 7.5,
                        36.5,
                        2.8,
                        if ws_iso { rgb_f(16, 185, 129) } else { rgb_f(100, 116, 139) },
                    );
                    ctx.draw_text(
                        ws_name,
                        &shared.formats.ui_11,
                        wsr.0 + 14.0,
                        wsr.1,
                        wsr.2 - if *is_private { 4.0 } else { 13.0 },
                        wsr.3,
                        if ws_iso {
                            rgb_f(52, 211, 153)
                        } else if ws_hov {
                            rgb_f(226, 232, 240)
                        } else {
                            rgb_f(148, 163, 184)
                        },
                    );
                    if !*is_private {
                        ctx.draw_icon_chevron_right(
                            wsr.2 - 7.5,
                            36.5,
                            if ws_hov { rgb_f(226, 232, 240) } else { rgb_f(148, 163, 184) },
                        );
                        if push1 {
                            ui.hit_boxes.push(OverlayHitBox {
                                rect: wsr,
                                action: OverlayHitAction::BrandShowWorkspaces(true),
                            });
                        }
                    }

                    // 3 square 27x27 quick-action buttons (+, window, shield)
                    let qa: &[(&'static str, u8)] = &[
                        ("new_tab", 0),
                        ("new_window", 1),
                        ("new_private_window", 2),
                    ];
                    let mut qx = dx1 + w - 10.0 - 27.0 * 3.0 - 8.0;
                    for &(act_id, icon_kind) in qa {
                        let qr = (qx, 14.5, qx + 27.0, 41.5);
                        let qh = hover.as_ref() == Some(&OverlayHitAction::BrandLink(act_id));
                        ctx.fill_rounded(
                            qr.0,
                            qr.1,
                            qr.2,
                            qr.3,
                            7.0,
                            if qh { rgba(226, 232, 240, 0.14) } else { rgba(255, 255, 255, 0.04) },
                        );
                        ctx.stroke_rounded(
                            qr.0,
                            qr.1,
                            qr.2,
                            qr.3,
                            7.0,
                            if qh { rgba(226, 232, 240, 0.28) } else { rgba(255, 255, 255, 0.09) },
                            1.0,
                        );
                        let qcol = if qh { rgb_f(248, 250, 252) } else { rgb_f(203, 213, 225) };
                        let qcx = (qr.0 + qr.2) * 0.5;
                        let qcy = (qr.1 + qr.3) * 0.5;
                        match icon_kind {
                            0 => ctx.draw_icon_plus(qcx, qcy, qcol),
                            1 => ctx.draw_icon_window(qcx, qcy, qcol),
                            _ => ctx.draw_icon_shield(qcx, qcy, qcol),
                        }
                        if push1 {
                            ui.hit_boxes.push(OverlayHitBox {
                                rect: qr,
                                action: OverlayHitAction::BrandLink(act_id),
                            });
                        }
                        qx += 31.0;
                    }

                    // Body: 6 Library rows (36px)
                    let mut y = 61.0;
                    let lib_rows: &[(&'static str, &str, &str, u8, bool)] = &[
                        ("history", "History", "Ctrl+H", 0, false),
                        ("bookmarks", "Bookmarks", "Ctrl+⇧+O", 1, false),
                        ("read_later", "Read Later", "", 5, false),
                        ("downloads", "Downloads", "Ctrl+J", 2, true),
                        ("passwords", "Passwords", "Vault", 3, false),
                        ("extensions", "Extensions", "", 4, false),
                    ];
                    for &(id, label, kbd, ik, emerald) in lib_rows {
                        let rr = (dx1 + 6.0, y, dx1 + w - 6.0, y + 36.0);
                        let hov = hover.as_ref() == Some(&OverlayHitAction::BrandLink(id));
                        if hov {
                            ctx.fill_rounded(rr.0, rr.1, rr.2, rr.3, 7.0, rgba(203, 213, 225, 0.1));
                        }
                        let ib = (rr.0 + 9.0, y + 6.0, rr.0 + 33.0, y + 30.0);
                        ctx.fill_rounded(
                            ib.0,
                            ib.1,
                            ib.2,
                            ib.3,
                            6.0,
                            if emerald { rgba(16, 185, 129, 0.13) } else { rgba(255, 255, 255, 0.055) },
                        );
                        let icol = if emerald { rgb_f(52, 211, 153) } else { rgb_f(226, 232, 240) };
                        let (icx, icy) = ((ib.0 + ib.2) * 0.5, (ib.1 + ib.3) * 0.5);
                        match ik {
                            0 => ctx.draw_icon_clock(icx, icy, icol),
                            1 => ctx.draw_icon_bookmark(icx, icy, icol),
                            2 => ctx.draw_icon_download(icx, icy, icol),
                            3 => ctx.draw_icon_lock(icx, icy, icol),
                            5 => ctx.draw_icon_article(icx, icy, icol),
                            _ => ctx.draw_icon_puzzle(icx, icy, icol),
                        }
                        ctx.draw_text(
                            label,
                            &shared.formats.ui_12_med,
                            ib.2 + 9.0,
                            rr.1,
                            rr.2 - 72.0,
                            rr.3,
                            if hov { rgb_f(248, 250, 252) } else { rgb_f(226, 232, 240) },
                        );
                        if !kbd.is_empty() {
                            draw_kbd(kbd, rr.2 - 9.0, y + 18.0);
                        }
                        if push1 {
                            ui.hit_boxes.push(OverlayHitBox {
                                rect: rr,
                                action: OverlayHitAction::BrandLink(id),
                            });
                        }
                        y += 36.0;
                    }

                    // Divider
                    ctx.draw_line(dx1 + 12.0, y + 4.5, dx1 + w - 12.0, y + 4.5, rgba(255, 255, 255, 0.07), 1.0);
                    y += 9.0;

                    // 3 Utility rows (31px)
                    let util_rows: &[(&'static str, &str, &str, u8)] = &[
                        ("palette", "Command Palette", "Ctrl+K", 0),
                        ("automation", "Automation & Macros", "", 1),
                        ("settings", "Settings", "Ctrl+,", 2),
                    ];
                    for &(id, label, kbd, ik) in util_rows {
                        let rr = (dx1 + 6.0, y, dx1 + w - 6.0, y + 31.0);
                        let hov = hover.as_ref() == Some(&OverlayHitAction::BrandLink(id));
                        if hov {
                            ctx.fill_rounded(rr.0, rr.1, rr.2, rr.3, 6.0, rgba(203, 213, 225, 0.1));
                        }
                        let ib = (rr.0 + 9.0, y + 5.5, rr.0 + 29.0, y + 25.5);
                        ctx.fill_rounded(ib.0, ib.1, ib.2, ib.3, 5.0, rgba(255, 255, 255, 0.05));
                        let icol = rgb_f(203, 213, 225);
                        let (icx, icy) = ((ib.0 + ib.2) * 0.5, (ib.1 + ib.3) * 0.5);
                        match ik {
                            0 => ctx.draw_icon_terminal(icx, icy, icol),
                            1 => ctx.draw_icon_bolt(icx, icy, icol),
                            _ => ctx.draw_icon_gear(icx, icy, icol),
                        }
                        ctx.draw_text(
                            label,
                            &shared.formats.ui_12,
                            ib.2 + 9.0,
                            rr.1,
                            rr.2 - if kbd.is_empty() { 10.0 } else { 62.0 },
                            rr.3,
                            if hov { rgb_f(248, 250, 252) } else { rgb_f(203, 213, 225) },
                        );
                        if !kbd.is_empty() {
                            draw_kbd(kbd, rr.2 - 9.0, y + 15.5);
                        }
                        if push1 {
                            ui.hit_boxes.push(OverlayHitBox {
                                rect: rr,
                                action: OverlayHitAction::BrandLink(id),
                            });
                        }
                        y += 31.0;
                    }

                    // Footer (h-38..h)
                    let fy = h - 38.0;
                    ctx.fill_rect(dx1, fy, dx1 + w, h, rgb_f(16, 18, 24));
                    ctx.draw_line(dx1, fy + 0.5, dx1 + w, fy + 0.5, rgba(255, 255, 255, 0.07), 1.0);
                    let qr = (dx1 + 8.0, fy + 6.0, dx1 + 132.0, fy + 32.0);
                    let qh = hover.as_ref() == Some(&OverlayHitAction::BrandLink("close_all_windows"));
                    if qh {
                        ctx.fill_rounded(qr.0, qr.1, qr.2, qr.3, 5.0, rgba(203, 213, 225, 0.1));
                    }
                    ctx.draw_text(
                        "Close All Windows",
                        &shared.formats.ui_11_semi,
                        qr.0 + 8.0,
                        qr.1,
                        qr.2 - 6.0,
                        qr.3,
                        if qh { rgb_f(248, 250, 252) } else { rgb_f(148, 163, 184) },
                    );
                    if push1 {
                        ui.hit_boxes.push(OverlayHitBox {
                            rect: qr,
                            action: OverlayHitAction::BrandLink("close_all_windows"),
                        });
                    }
                    let ver_txt = format!("Ctrl+⇧+X · v{version}");
                    let vw = ctx.measure_text_width(&ver_txt, &shared.formats.mono_10) + 4.0;
                    ctx.draw_text(
                        &ver_txt,
                        &shared.formats.mono_10,
                        dx1 + w - 12.0 - vw,
                        fy,
                        dx1 + w - 10.0,
                        h,
                        rgb_f(100, 116, 139),
                    );
                }

                // --- PANE 2: Workspaces Manager ---
                let dx2 = (1.0 - *slide_t) * w;
                if dx2 < w + 1.0 {
                    let push2 = *show_workspaces;
                    // Header (0..56)
                    ctx.fill_rect(dx2, 0.0, dx2 + w, 56.0, rgb_f(24, 28, 39));
                    ctx.draw_line(
                        dx2 + w * 0.14,
                        0.5,
                        dx2 + w * 0.56,
                        0.5,
                        rgba(226, 232, 240, 0.42),
                        1.0,
                    );
                    ctx.draw_line(
                        dx2 + w * 0.56,
                        0.5,
                        dx2 + w * 0.86,
                        0.5,
                        rgba(16, 185, 129, 0.36),
                        1.0,
                    );
                    ctx.draw_line(dx2, 55.5, dx2 + w, 55.5, rgba(255, 255, 255, 0.08), 1.0);

                    let back_r = (dx2 + 8.0, 14.0, dx2 + 122.0, 42.0);
                    let bh = hover.as_ref() == Some(&OverlayHitAction::BrandShowWorkspaces(false));
                    if bh {
                        ctx.fill_rounded(back_r.0, back_r.1, back_r.2, back_r.3, 6.0, rgba(255, 255, 255, 0.08));
                    }
                    ctx.draw_icon_chevron_left(back_r.0 + 12.0, 28.0, rgb_f(226, 232, 240));
                    ctx.draw_text("Workspaces", &shared.formats.ui_12_semi, back_r.0 + 22.0, back_r.1, back_r.2 - 6.0, back_r.3, rgb_f(248, 250, 252));
                    if push2 {
                        ui.hit_boxes.push(OverlayHitBox {
                            rect: back_r,
                            action: OverlayHitAction::BrandShowWorkspaces(false),
                        });
                    }

                    let new_r = (dx2 + w - 70.0, 14.5, dx2 + w - 10.0, 41.5);
                    let nh = hover.as_ref() == Some(&OverlayHitAction::BrandNewWorkspace);
                    ctx.fill_rounded(
                        new_r.0,
                        new_r.1,
                        new_r.2,
                        new_r.3,
                        7.0,
                        if nh { rgba(226, 232, 240, 0.14) } else { rgba(255, 255, 255, 0.04) },
                    );
                    ctx.stroke_rounded(
                        new_r.0,
                        new_r.1,
                        new_r.2,
                        new_r.3,
                        7.0,
                        if nh { rgba(226, 232, 240, 0.28) } else { rgba(255, 255, 255, 0.09) },
                        1.0,
                    );
                    ctx.draw_icon_plus(new_r.0 + 14.0, 28.0, rgb_f(226, 232, 240));
                    ctx.draw_text("New", &shared.formats.ui_11_semi, new_r.0 + 23.0, new_r.1, new_r.2 - 6.0, new_r.3, rgb_f(226, 232, 240));
                    if push2 {
                        ui.hit_boxes.push(OverlayHitBox {
                            rect: new_r,
                            action: OverlayHitAction::BrandNewWorkspace,
                        });
                    }

                    // Body: workspace rows (40px)
                    let mut y = 62.0;
                    let can_delete = workspaces.len() > 1;
                    for ws in workspaces {
                        let is_act = ws.id == *active_workspace_id;
                        let rr = (dx2 + 6.0, y, dx2 + w - 6.0, y + 40.0);
                        let row_hov = matches!(
                            hover.as_ref(),
                            Some(OverlayHitAction::BrandSwitchWorkspace(id))
                                | Some(OverlayHitAction::BrandToggleIso(id))
                                | Some(OverlayHitAction::BrandRenameWorkspace(id))
                                | Some(OverlayHitAction::BrandDeleteWorkspace(id))
                                if *id == ws.id
                        );
                        if is_act {
                            ctx.fill_rounded(
                                rr.0,
                                rr.1,
                                rr.2,
                                rr.3,
                                7.0,
                                if ws.isolated { rgba(16, 185, 129, 0.12) } else { rgba(226, 232, 240, 0.1) },
                            );
                        } else if row_hov {
                            ctx.fill_rounded(rr.0, rr.1, rr.2, rr.3, 7.0, rgba(255, 255, 255, 0.07));
                        }
                        ctx.fill_circle(
                            rr.0 + 13.0,
                            y + 20.0,
                            3.0,
                            if ws.isolated { rgb_f(16, 185, 129) } else { rgb_f(100, 116, 139) },
                        );
                        let right_actions_w = if row_hov {
                            if can_delete { 104.0 } else { 80.0 }
                        } else {
                            58.0
                        };
                        ctx.draw_text(
                            &ws.name,
                            &shared.formats.ui_12_semi,
                            rr.0 + 23.0,
                            y + 4.0,
                            rr.2 - right_actions_w - 4.0,
                            y + 22.0,
                            rgb_f(241, 245, 249),
                        );
                        let tab_lbl = if ws.tab_count == 1 {
                            "1 tab".to_string()
                        } else {
                            format!("{} tabs", ws.tab_count)
                        };
                        ctx.draw_text(
                            &tab_lbl,
                            &shared.formats.ui_11,
                            rr.0 + 23.0,
                            y + 20.0,
                            rr.2 - right_actions_w - 4.0,
                            y + 36.0,
                            rgb_f(100, 116, 139),
                        );
                        if push2 {
                            ui.hit_boxes.push(OverlayHitBox {
                                rect: (rr.0, rr.1, rr.2 - right_actions_w, rr.3),
                                action: OverlayHitAction::BrandSwitchWorkspace(ws.id),
                            });
                        }

                        // Isolated / Shared pill chip
                        let iso_lbl = if ws.isolated { "Isolated" } else { "Shared" };
                        let chip_w = if ws.isolated { 52.0 } else { 48.0 };
                        let icons_space = if row_hov {
                            if can_delete { 50.0 } else { 26.0 }
                        } else {
                            4.0
                        };
                        let iso_r = (rr.2 - icons_space - chip_w, y + 10.0, rr.2 - icons_space, y + 30.0);
                        ctx.fill_rounded(
                            iso_r.0,
                            iso_r.1,
                            iso_r.2,
                            iso_r.3,
                            10.0,
                            if ws.isolated { rgba(16, 185, 129, 0.14) } else { rgba(255, 255, 255, 0.04) },
                        );
                        ctx.stroke_rounded(
                            iso_r.0,
                            iso_r.1,
                            iso_r.2,
                            iso_r.3,
                            10.0,
                            if ws.isolated { rgba(16, 185, 129, 0.45) } else { rgba(255, 255, 255, 0.11) },
                            1.0,
                        );
                        ctx.draw_text(
                            iso_lbl,
                            &shared.formats.ui_10_semi,
                            iso_r.0,
                            iso_r.1,
                            iso_r.2,
                            iso_r.3,
                            if ws.isolated { rgb_f(52, 211, 153) } else { rgb_f(148, 163, 184) },
                        );
                        if push2 {
                            ui.hit_boxes.push(OverlayHitBox {
                                rect: iso_r,
                                action: OverlayHitAction::BrandToggleIso(ws.id),
                            });
                        }

                        if row_hov {
                            let ren_x = if can_delete { rr.2 - 48.0 } else { rr.2 - 24.0 };
                            let ren_r = (ren_x, y + 9.0, ren_x + 22.0, y + 31.0);
                            if hover.as_ref() == Some(&OverlayHitAction::BrandRenameWorkspace(ws.id)) {
                                ctx.fill_rounded(ren_r.0, ren_r.1, ren_r.2, ren_r.3, 5.0, rgba(255, 255, 255, 0.12));
                            }
                            ctx.draw_icon_pencil((ren_r.0 + ren_r.2) * 0.5, y + 20.0, rgb_f(203, 213, 225));
                            if push2 {
                                ui.hit_boxes.push(OverlayHitBox {
                                    rect: ren_r,
                                    action: OverlayHitAction::BrandRenameWorkspace(ws.id),
                                });
                            }
                            if can_delete {
                                let del_r = (rr.2 - 24.0, y + 9.0, rr.2 - 2.0, y + 31.0);
                                let dh = hover.as_ref() == Some(&OverlayHitAction::BrandDeleteWorkspace(ws.id));
                                if dh {
                                    ctx.fill_rounded(del_r.0, del_r.1, del_r.2, del_r.3, 5.0, rgba(239, 68, 68, 0.2));
                                }
                                ctx.draw_icon_trash(
                                    (del_r.0 + del_r.2) * 0.5,
                                    y + 20.0,
                                    if dh { rgb_f(252, 165, 165) } else { rgb_f(148, 163, 184) },
                                );
                                if push2 {
                                    ui.hit_boxes.push(OverlayHitBox {
                                        rect: del_r,
                                        action: OverlayHitAction::BrandDeleteWorkspace(ws.id),
                                    });
                                }
                            }
                        }

                        y += 42.0;
                        if y > h - 42.0 {
                            break;
                        }
                    }

                    // Footer (h-38..h)
                    let fy = h - 38.0;
                    ctx.fill_rect(dx2, fy, dx2 + w, h, rgb_f(16, 18, 24));
                    ctx.draw_line(dx2, fy + 0.5, dx2 + w, fy + 0.5, rgba(255, 255, 255, 0.07), 1.0);
                    ctx.draw_text(
                        "Switch with Ctrl+Alt+1..9",
                        &shared.formats.ui_11,
                        dx2 + 12.0,
                        fy,
                        dx2 + w - 12.0,
                        h,
                        rgb_f(100, 116, 139),
                    );
                }

                unsafe {
                    rt.PopAxisAlignedClip();
                }
            }
            OverlayViewData::Find { input } => {
                input.draw(
                    &ctx,
                    &shared.formats.ui_12,
                    (12.0, 6.0, w - 92.0, h - 6.0),
                    TextInputColors::DEFAULT_DARK,
                );
                let prev_r = (w - 86.0, 8.0, w - 60.0, h - 8.0);
                let next_r = (w - 58.0, 8.0, w - 32.0, h - 8.0);
                let close_r = (w - 30.0, 8.0, w - 6.0, h - 8.0);
                for (r, act, txt) in [
                    (prev_r, OverlayHitAction::FindPrev, "↑"),
                    (next_r, OverlayHitAction::FindNext, "↓"),
                ] {
                    if hover.as_ref() == Some(&act) {
                        ctx.fill_rounded(r.0, r.1, r.2, r.3, 4.0, rgba(255, 255, 255, 0.08));
                    }
                    ctx.draw_text(txt, &shared.formats.ui_12_semi, r.0 + 8.0, r.1, r.2, r.3, rgb_f(203, 213, 225));
                    ui.hit_boxes.push(OverlayHitBox { rect: r, action: act });
                }
                if hover.as_ref() == Some(&OverlayHitAction::FindClose) {
                    ctx.fill_rounded(close_r.0, close_r.1, close_r.2, close_r.3, 4.0, rgba(255, 255, 255, 0.08));
                }
                ctx.draw_icon_close((close_r.0 + close_r.2) * 0.5, h * 0.5, 4.0, rgb_f(180, 190, 205));
                ui.hit_boxes.push(OverlayHitBox { rect: close_r, action: OverlayHitAction::FindClose });
            }
            OverlayViewData::SaveLogin { title, sub } => {
                ctx.draw_text(title, &shared.formats.ui_13_semi, 16.0, 14.0, w - 16.0, 38.0, rgb_f(241, 245, 249));
                ctx.draw_text(sub, &shared.formats.ui_12, 16.0, 40.0, w - 16.0, 64.0, rgb_f(148, 163, 184));
                let cancel_r = (w - 164.0, h - 42.0, w - 92.0, h - 12.0);
                let save_r = (w - 84.0, h - 42.0, w - 14.0, h - 12.0);
                ctx.fill_rounded(cancel_r.0, cancel_r.1, cancel_r.2, cancel_r.3, 5.0, rgba(255, 255, 255, 0.06));
                ctx.draw_text("Not now", &shared.formats.ui_12, cancel_r.0 + 12.0, cancel_r.1, cancel_r.2, cancel_r.3, rgb_f(203, 213, 225));
                ctx.fill_rounded(save_r.0, save_r.1, save_r.2, save_r.3, 5.0, rgb_f(16, 185, 129));
                ctx.draw_text("Save", &shared.formats.ui_12_semi, save_r.0 + 18.0, save_r.1, save_r.2, save_r.3, rgb_f(6, 20, 16));
                ui.hit_boxes.push(OverlayHitBox { rect: cancel_r, action: OverlayHitAction::SaveCancel });
                ui.hit_boxes.push(OverlayHitBox { rect: save_r, action: OverlayHitAction::SaveConfirm });
            }
            OverlayViewData::Prompt { title, input, .. } => {
                ctx.draw_text(title, &shared.formats.ui_12_semi, 14.0, 10.0, w - 14.0, 32.0, rgb_f(241, 245, 249));
                ctx.fill_rounded(14.0, 36.0, w - 14.0, 68.0, 5.0, rgb_f(14, 17, 24));
                ctx.stroke_rounded(14.0, 36.0, w - 14.0, 68.0, 5.0, rgba(226, 232, 240, 0.3), 1.0);
                input.draw(
                    &ctx,
                    &shared.formats.ui_12,
                    (22.0, 38.0, w - 22.0, 66.0),
                    TextInputColors::DEFAULT_DARK,
                );
                let cancel_r = (w - 152.0, h - 40.0, w - 82.0, h - 12.0);
                let ok_r = (w - 74.0, h - 40.0, w - 14.0, h - 12.0);
                ctx.fill_rounded(cancel_r.0, cancel_r.1, cancel_r.2, cancel_r.3, 5.0, rgba(255, 255, 255, 0.06));
                ctx.draw_text("Cancel", &shared.formats.ui_12, cancel_r.0 + 14.0, cancel_r.1, cancel_r.2, cancel_r.3, rgb_f(203, 213, 225));
                ctx.fill_rounded(ok_r.0, ok_r.1, ok_r.2, ok_r.3, 5.0, rgb_f(226, 232, 240));
                ctx.draw_text("OK", &shared.formats.ui_12_semi, ok_r.0 + 20.0, ok_r.1, ok_r.2, ok_r.3, rgb_f(15, 17, 23));
                ui.hit_boxes.push(OverlayHitBox { rect: cancel_r, action: OverlayHitAction::PromptCancel });
                ui.hit_boxes.push(OverlayHitBox { rect: ok_r, action: OverlayHitAction::PromptOk });
            }
            OverlayViewData::QrCode {
                title,
                url,
                grid_size,
                modules,
            } => {
                ctx.draw_text(title, &shared.formats.ui_13_semi, 16.0, 12.0, w - 40.0, 34.0, rgb_f(241, 245, 249));
                let cr = (w - 34.0, 10.0, w - 10.0, 34.0);
                ctx.draw_icon_close((cr.0 + cr.2) * 0.5, 22.0, 4.0, rgb_f(180, 190, 205));
                ui.hit_boxes.push(OverlayHitBox { rect: cr, action: OverlayHitAction::Close });

                let box_sz = (w - 48.0).min(h - 92.0).max(120.0);
                let bx = (w - box_sz) * 0.5;
                let by = 46.0;
                ctx.fill_rounded(bx, by, bx + box_sz, by + box_sz, 8.0, rgb_f(248, 250, 252));
                if *grid_size > 0 && modules.len() == (*grid_size) * (*grid_size) {
                    let quiet = 12.0;
                    let cell = (box_sz - quiet * 2.0) / (*grid_size as f32);
                    for gy in 0..*grid_size {
                        for gx in 0..*grid_size {
                            if modules[gy * *grid_size + gx] {
                                let mx = bx + quiet + gx as f32 * cell;
                                let my = by + quiet + gy as f32 * cell;
                                ctx.fill_rect(mx, my, mx + cell + 0.35, my + cell + 0.35, rgb_f(12, 14, 19));
                            }
                        }
                    }
                }
                ctx.draw_text(url, &shared.formats.ui_11, 16.0, by + box_sz + 10.0, w - 16.0, h - 10.0, rgb_f(148, 163, 184));
            }
            OverlayViewData::TabPreview {
                title,
                host,
                image_data_uri,
            } => {
                ctx.draw_text(title, &shared.formats.ui_12_semi, 12.0, 8.0, w - 12.0, 28.0, rgb_f(241, 245, 249));
                ctx.draw_text(host, &shared.formats.ui_11, 12.0, 27.0, w - 12.0, 44.0, rgb_f(148, 163, 184));
                if !image_data_uri.is_empty() && h > 80.0 {
                    if let Some(bmp) = ui.bitmaps.get_or_decode(rt, &shared, image_data_uri) {
                        ctx.draw_bitmap(&bmp, 8.0, 50.0, w - 8.0, h - 8.0, 1.0);
                        ctx.stroke_rect(8.0, 50.0, w - 8.0, h - 8.0, rgba(255, 255, 255, 0.08), 1.0);
                    }
                }
            }
            OverlayViewData::ExtensionsMenu { items, scroll_y } => {
                ctx.draw_text("Extensions", &shared.formats.ui_13_semi, 14.0, 10.0, w - 92.0, 34.0, rgb_f(241, 245, 249));
                let mgr_r = (w - 84.0, 11.0, w - 12.0, 33.0);
                let mgr_hov = hover.as_ref() == Some(&OverlayHitAction::ExtOpenManager);
                ctx.fill_rounded(
                    mgr_r.0,
                    mgr_r.1,
                    mgr_r.2,
                    mgr_r.3,
                    5.0,
                    if mgr_hov { rgba(255, 255, 255, 0.12) } else { rgba(255, 255, 255, 0.05) },
                );
                ctx.draw_text_center(
                    "Manage",
                    &shared.formats.ui_11_semi,
                    mgr_r.0,
                    mgr_r.1,
                    mgr_r.2,
                    mgr_r.3,
                    rgb_f(226, 232, 240),
                );
                ui.hit_boxes.push(OverlayHitBox {
                    rect: mgr_r,
                    action: OverlayHitAction::ExtOpenManager,
                });
                ctx.draw_line(10.0, 41.5, w - 10.0, 41.5, rgba(255, 255, 255, 0.08), 1.0);

                if items.is_empty() {
                    ctx.draw_text_center(
                        "No extensions installed",
                        &shared.formats.ui_12,
                        16.0,
                        58.0,
                        w - 16.0,
                        84.0,
                        rgb_f(148, 163, 184),
                    );
                    let btn_r = (48.0, 92.0, w - 48.0, 120.0);
                    let bh = hover.as_ref() == Some(&OverlayHitAction::ExtOpenManager);
                    ctx.fill_rounded(
                        btn_r.0,
                        btn_r.1,
                        btn_r.2,
                        btn_r.3,
                        6.0,
                        if bh { rgba(16, 185, 129, 0.25) } else { rgba(16, 185, 129, 0.16) },
                    );
                    ctx.stroke_rounded(
                        btn_r.0,
                        btn_r.1,
                        btn_r.2,
                        btn_r.3,
                        6.0,
                        rgba(16, 185, 129, 0.45),
                        1.0,
                    );
                    ctx.draw_text_center(
                        "Open Extensions Manager",
                        &shared.formats.ui_11_semi,
                        btn_r.0,
                        btn_r.1,
                        btn_r.2,
                        btn_r.3,
                        rgb_f(110, 231, 183),
                    );
                    ui.hit_boxes.push(OverlayHitBox {
                        rect: btn_r,
                        action: OverlayHitAction::ExtOpenManager,
                    });
                } else {
                    unsafe {
                        rt.PushAxisAlignedClip(
                            &crate::d2d::rect_f(1.0, 42.0, w - 1.0, (h - 4.0).max(46.0)),
                            windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_ALIASED,
                        );
                    }
                    let row_h = 40.0;
                    let mut y = 47.0 - *scroll_y;
                    for ext in items {
                        if y + row_h < 42.0 {
                            y += row_h;
                            continue;
                        }
                        if y > h - 6.0 {
                            break;
                        }
                        let rr = (6.0, y, w - 6.0, y + row_h - 2.0);
                        let act_open = OverlayHitAction::ExtOpenAction(ext.id.clone());
                        let act_pin = OverlayHitAction::ExtTogglePin(ext.id.clone());
                        let act_en = OverlayHitAction::ExtToggleEnabled(ext.id.clone());
                        let act_opt = OverlayHitAction::ExtOpenOptions(ext.id.clone());

                        let row_hov = hover.as_ref() == Some(&act_open);
                        if row_hov {
                            ctx.fill_rounded(rr.0, rr.1, rr.2, rr.3, 6.0, rgba(255, 255, 255, 0.06));
                        }

                        // Icon 20x20
                        let ix = rr.0 + 9.0;
                        let iy = (rr.1 + rr.3) * 0.5 - 10.0;
                        if let Some(bmp) = ui.bitmaps.get_or_decode(rt, &shared, &ext.icon_data_uri) {
                            ctx.draw_bitmap(&bmp, ix, iy, ix + 20.0, iy + 20.0, if ext.enabled { 1.0 } else { 0.45 });
                        } else {
                            let letter = ext
                                .name
                                .chars()
                                .find(|c| c.is_ascii_alphanumeric())
                                .unwrap_or('E')
                                .to_ascii_uppercase()
                                .to_string();
                            ctx.fill_rounded(ix, iy, ix + 20.0, iy + 20.0, 5.0, rgba(255, 255, 255, 0.09));
                            ctx.draw_text_center(
                                &letter,
                                &shared.formats.ui_11_semi,
                                ix,
                                iy,
                                ix + 20.0,
                                iy + 20.0,
                                if ext.enabled { rgb_f(226, 232, 240) } else { rgb_f(100, 116, 139) },
                            );
                        }

                        let right_controls_x = w - 12.0;
                        // Enable toggle pill (28x16)
                        let sw_r = (right_controls_x - 28.0, (rr.1 + rr.3) * 0.5 - 8.0, right_controls_x, (rr.1 + rr.3) * 0.5 + 8.0);
                        ctx.fill_rounded(
                            sw_r.0,
                            sw_r.1,
                            sw_r.2,
                            sw_r.3,
                            8.0,
                            if ext.enabled { rgb_f(16, 185, 129) } else { rgba(255, 255, 255, 0.16) },
                        );
                        let knob_cx = if ext.enabled { sw_r.2 - 8.0 } else { sw_r.0 + 8.0 };
                        ctx.fill_circle(knob_cx, (sw_r.1 + sw_r.3) * 0.5, 5.5, rgb_f(248, 250, 252));

                        // Pin button (24x24)
                        let pin_r = (sw_r.0 - 28.0, (rr.1 + rr.3) * 0.5 - 12.0, sw_r.0 - 4.0, (rr.1 + rr.3) * 0.5 + 12.0);
                        if hover.as_ref() == Some(&act_pin) {
                            ctx.fill_rounded(pin_r.0, pin_r.1, pin_r.2, pin_r.3, 5.0, rgba(255, 255, 255, 0.1));
                        }
                        let pin_col = if ext.pinned { rgb_f(125, 211, 252) } else { rgb_f(100, 116, 139) };
                        ctx.draw_icon_pin((pin_r.0 + pin_r.2) * 0.5, (pin_r.1 + pin_r.3) * 0.5, pin_col, ext.pinned);

                        let mut text_r = pin_r.0 - 4.0;
                        let opt_rect = if ext.has_options {
                            let or = (pin_r.0 - 26.0, (rr.1 + rr.3) * 0.5 - 12.0, pin_r.0 - 2.0, (rr.1 + rr.3) * 0.5 + 12.0);
                            if hover.as_ref() == Some(&act_opt) {
                                ctx.fill_rounded(or.0, or.1, or.2, or.3, 5.0, rgba(255, 255, 255, 0.1));
                            }
                            ctx.draw_icon_gear((or.0 + or.2) * 0.5, (or.1 + or.3) * 0.5, rgb_f(148, 163, 184));
                            text_r = or.0 - 4.0;
                            Some(or)
                        } else {
                            None
                        };

                        let name_col = if ext.enabled { rgb_f(241, 245, 249) } else { rgb_f(120, 130, 145) };
                        ctx.draw_text(&ext.name, &shared.formats.ui_12_med, ix + 28.0, rr.1 + 3.0, text_r, rr.1 + 21.0, name_col);
                        let sub = if ext.has_popup {
                            format!("v{} · popup", ext.version)
                        } else {
                            format!("v{}", ext.version)
                        };
                        ctx.draw_text(&sub, &shared.formats.ui_10_lead, ix + 28.0, rr.1 + 20.0, text_r, rr.3 - 2.0, rgb_f(100, 116, 139));

                        ui.hit_boxes.push(OverlayHitBox {
                            rect: (rr.0, rr.1, text_r, rr.3),
                            action: act_open,
                        });
                        if let Some(or) = opt_rect {
                            ui.hit_boxes.push(OverlayHitBox { rect: or, action: act_opt });
                        }
                        ui.hit_boxes.push(OverlayHitBox { rect: pin_r, action: act_pin });
                        ui.hit_boxes.push(OverlayHitBox { rect: sw_r, action: act_en });

                        y += row_h;
                    }
                    unsafe {
                        rt.PopAxisAlignedClip();
                    }
                }
            }
            OverlayViewData::DownloadsMenu { rows, scroll_y } => {
                crate::download_menu::paint(
                    &ctx,
                    rt,
                    &shared.formats,
                    rows,
                    *scroll_y,
                    (w, h),
                    hover.as_ref(),
                    &mut ui.hit_boxes,
                );
            }
            OverlayViewData::ShieldMenu {
                host,
                total_blocked,
                rows,
                top_domains,
                site_enabled,
                tab_paused,
            } => {
                let is_active = *site_enabled && !*tab_paused;
                let shield_col = if is_active {
                    rgb_f(16, 185, 129)
                } else {
                    rgb_f(251, 191, 36)
                };
                ctx.draw_icon_shield(20.0, 20.0, shield_col);
                ctx.draw_text(
                    "Ad Blocker",
                    &shared.formats.ui_13_semi,
                    34.0,
                    8.0,
                    w - 92.0,
                    30.0,
                    rgb_f(241, 245, 249),
                );

                // Status pill top-right
                let (pill_label, pill_bg, pill_border, pill_fg) = if is_active {
                    (
                        "Active",
                        rgba(16, 185, 129, 0.16),
                        rgba(16, 185, 129, 0.45),
                        rgb_f(110, 231, 183),
                    )
                } else if !*site_enabled && !*tab_paused {
                    (
                        "Site off",
                        rgba(251, 191, 36, 0.16),
                        rgba(251, 191, 36, 0.45),
                        rgb_f(252, 211, 77),
                    )
                } else if *site_enabled && *tab_paused {
                    (
                        "Tab off",
                        rgba(251, 191, 36, 0.16),
                        rgba(251, 191, 36, 0.45),
                        rgb_f(252, 211, 77),
                    )
                } else {
                    (
                        "Paused",
                        rgba(251, 191, 36, 0.16),
                        rgba(251, 191, 36, 0.45),
                        rgb_f(252, 211, 77),
                    )
                };
                let pw = (ctx.measure_text_width(pill_label, &shared.formats.ui_10_semi) + 16.0).max(52.0);
                let pr = (w - 12.0 - pw, 10.0, w - 12.0, 28.0);
                ctx.fill_rounded(pr.0, pr.1, pr.2, pr.3, 9.0, pill_bg);
                ctx.stroke_rounded(pr.0, pr.1, pr.2, pr.3, 9.0, pill_border, 1.0);
                ctx.draw_text_center(
                    pill_label,
                    &shared.formats.ui_10_semi,
                    pr.0,
                    pr.1,
                    pr.2,
                    pr.3,
                    pill_fg,
                );

                // Subtitle row: host + total blocked count
                let host_label = if host.is_empty() {
                    "Internal page"
                } else {
                    host.as_str()
                };
                let total_str = format!("{total_blocked} blocked");
                let tw = ctx.measure_text_width(&total_str, &shared.formats.mono_12);
                ctx.draw_text(
                    host_label,
                    &shared.formats.ui_11,
                    14.0,
                    30.0,
                    (w - 18.0 - tw).max(60.0),
                    48.0,
                    rgb_f(148, 163, 184),
                );
                ctx.draw_text(
                    &total_str,
                    &shared.formats.mono_12,
                    w - 14.0 - tw,
                    30.0,
                    w - 12.0,
                    48.0,
                    if *total_blocked > 0 {
                        rgb_f(226, 232, 240)
                    } else {
                        rgb_f(100, 116, 139)
                    },
                );
                ctx.draw_line(10.0, 54.5, w - 10.0, 54.5, rgba(255, 255, 255, 0.08), 1.0);

                // Breakdown rows
                let next_y = if rows.is_empty() {
                    let msg = if !is_active {
                        "Blocking is paused on this page"
                    } else {
                        "No ads or trackers blocked yet"
                    };
                    ctx.draw_text_center(
                        msg,
                        &shared.formats.ui_11,
                        14.0,
                        62.0,
                        w - 14.0,
                        84.0,
                        rgb_f(148, 163, 184),
                    );
                    92.0
                } else {
                    let max_cnt = rows.iter().map(|(_, c)| *c).max().unwrap_or(1).max(1) as f32;
                    let mut y = 62.0;
                    for (cat, cnt) in rows {
                        let (dot_r, dot_g, dot_b) = match cat {
                            crate::adblock::BlockedCategory::Scripts => (244u8, 63u8, 94u8),
                            crate::adblock::BlockedCategory::Trackers => (245, 158, 11),
                            crate::adblock::BlockedCategory::Images => (56, 189, 248),
                            crate::adblock::BlockedCategory::Media => (167, 139, 250),
                            crate::adblock::BlockedCategory::Frames => (129, 140, 248),
                            crate::adblock::BlockedCategory::Popups => (251, 146, 60),
                            crate::adblock::BlockedCategory::Other => (148, 163, 184),
                        };
                        ctx.fill_circle(18.0, y + 12.0, 3.5, rgb_f(dot_r, dot_g, dot_b));
                        ctx.draw_text(
                            cat.label(),
                            &shared.formats.ui_11,
                            28.0,
                            y,
                            w - 94.0,
                            y + 24.0,
                            rgb_f(226, 232, 240),
                        );

                        // Mini proportional bar
                        let bar_l = w - 88.0;
                        let bar_r = w - 42.0;
                        let bar_w = (bar_r - bar_l).max(10.0);
                        let fill_w = (bar_w * (*cnt as f32 / max_cnt)).max(3.0);
                        ctx.fill_rounded(
                            bar_l,
                            y + 10.0,
                            bar_r,
                            y + 14.0,
                            2.0,
                            rgba(255, 255, 255, 0.06),
                        );
                        ctx.fill_rounded(
                            bar_l,
                            y + 10.0,
                            bar_l + fill_w,
                            y + 14.0,
                            2.0,
                            rgba(dot_r, dot_g, dot_b, 0.75),
                        );

                        let c_str = cnt.to_string();
                        let cw = ctx.measure_text_width(&c_str, &shared.formats.mono_12);
                        ctx.draw_text(
                            &c_str,
                            &shared.formats.mono_12,
                            (w - 14.0 - cw).max(bar_r + 4.0),
                            y,
                            w - 12.0,
                            y + 24.0,
                            rgb_f(226, 232, 240),
                        );
                        y += 26.0;
                    }
                    y + 8.0
                };

                ctx.draw_line(10.0, next_y + 0.5, w - 10.0, next_y + 0.5, rgba(255, 255, 255, 0.08), 1.0);

                // Top blocked domains section with one-click Allow
                let mut cur_y = next_y + 6.0;
                if !top_domains.is_empty() {
                    ctx.draw_text(
                        "Top blocked domains",
                        &shared.formats.ui_10_semi,
                        14.0,
                        cur_y,
                        w - 14.0,
                        cur_y + 18.0,
                        rgb_f(100, 116, 139),
                    );
                    cur_y += 20.0;
                    for (dom, cnt) in top_domains {
                        let allow_r = (w - 58.0, cur_y + 2.0, w - 12.0, cur_y + 22.0);
                        let allow_act = OverlayHitAction::ShieldAllowDomain(dom.clone());
                        let allow_hov = hover.as_ref() == Some(&allow_act);
                        let c_str = format!("×{cnt}");
                        let cw = ctx.measure_text_width(&c_str, &shared.formats.mono_10);
                        ctx.draw_text(
                            dom,
                            &shared.formats.ui_11,
                            14.0,
                            cur_y,
                            (allow_r.0 - cw - 12.0).max(80.0),
                            cur_y + 24.0,
                            rgb_f(203, 213, 225),
                        );
                        ctx.draw_text(
                            &c_str,
                            &shared.formats.mono_10,
                            allow_r.0 - cw - 6.0,
                            cur_y,
                            allow_r.0 - 4.0,
                            cur_y + 24.0,
                            rgb_f(148, 163, 184),
                        );
                        ctx.fill_rounded(
                            allow_r.0,
                            allow_r.1,
                            allow_r.2,
                            allow_r.3,
                            4.0,
                            if allow_hov { rgba(16, 185, 129, 0.24) } else { rgba(255, 255, 255, 0.06) },
                        );
                        ctx.stroke_rounded(
                            allow_r.0,
                            allow_r.1,
                            allow_r.2,
                            allow_r.3,
                            4.0,
                            if allow_hov { rgba(16, 185, 129, 0.50) } else { rgba(255, 255, 255, 0.10) },
                            1.0,
                        );
                        ctx.draw_text_center(
                            "Allow",
                            &shared.formats.ui_10_semi,
                            allow_r.0,
                            allow_r.1,
                            allow_r.2,
                            allow_r.3,
                            if allow_hov { rgb_f(110, 231, 183) } else { rgb_f(226, 232, 240) },
                        );
                        ui.hit_boxes.push(OverlayHitBox { rect: allow_r, action: allow_act });
                        cur_y += 24.0;
                    }
                    cur_y += 5.0;
                    ctx.draw_line(10.0, cur_y + 0.5, w - 10.0, cur_y + 0.5, rgba(255, 255, 255, 0.08), 1.0);
                    cur_y += 6.0;
                } else {
                    cur_y += 5.0;
                }

                // Action buttons
                let btn_y = cur_y;
                let site_r = (12.0, btn_y, w - 12.0, btn_y + 32.0);
                let tab_r = (12.0, btn_y + 38.0, w - 12.0, btn_y + 70.0);

                let site_interactive = !host.is_empty();
                let site_label = if *site_enabled {
                    "Turn off for this site"
                } else {
                    "Turn on for this site"
                };
                let site_hov = site_interactive && hover.as_ref() == Some(&OverlayHitAction::ShieldToggleSite);
                let (s_bg, s_bd, s_fg) = if !site_interactive {
                    (
                        rgba(255, 255, 255, 0.03),
                        rgba(255, 255, 255, 0.06),
                        rgb_f(100, 116, 139),
                    )
                } else if !*site_enabled {
                    (
                        if site_hov { rgba(16, 185, 129, 0.26) } else { rgba(16, 185, 129, 0.16) },
                        rgba(16, 185, 129, 0.48),
                        rgb_f(110, 231, 183),
                    )
                } else {
                    (
                        if site_hov { rgba(255, 255, 255, 0.12) } else { rgba(255, 255, 255, 0.06) },
                        rgba(255, 255, 255, 0.12),
                        rgb_f(226, 232, 240),
                    )
                };
                ctx.fill_rounded(site_r.0, site_r.1, site_r.2, site_r.3, 6.0, s_bg);
                ctx.stroke_rounded(site_r.0, site_r.1, site_r.2, site_r.3, 6.0, s_bd, 1.0);
                ctx.draw_text_center(
                    site_label,
                    &shared.formats.ui_11_semi,
                    site_r.0,
                    site_r.1,
                    site_r.2,
                    site_r.3,
                    s_fg,
                );
                if site_interactive {
                    ui.hit_boxes.push(OverlayHitBox {
                        rect: site_r,
                        action: OverlayHitAction::ShieldToggleSite,
                    });
                }

                let tab_label = if *tab_paused {
                    "Turn on for this tab"
                } else {
                    "Turn off for this tab"
                };
                let tab_hov = hover.as_ref() == Some(&OverlayHitAction::ShieldToggleTab);
                let (t_bg, t_bd, t_fg) = if *tab_paused {
                    (
                        if tab_hov { rgba(16, 185, 129, 0.26) } else { rgba(16, 185, 129, 0.16) },
                        rgba(16, 185, 129, 0.48),
                        rgb_f(110, 231, 183),
                    )
                } else {
                    (
                        if tab_hov { rgba(255, 255, 255, 0.12) } else { rgba(255, 255, 255, 0.06) },
                        rgba(255, 255, 255, 0.12),
                        rgb_f(226, 232, 240),
                    )
                };
                ctx.fill_rounded(tab_r.0, tab_r.1, tab_r.2, tab_r.3, 6.0, t_bg);
                ctx.stroke_rounded(tab_r.0, tab_r.1, tab_r.2, tab_r.3, 6.0, t_bd, 1.0);
                ctx.draw_text_center(
                    tab_label,
                    &shared.formats.ui_11_semi,
                    tab_r.0,
                    tab_r.1,
                    tab_r.2,
                    tab_r.3,
                    t_fg,
                );
                ui.hit_boxes.push(OverlayHitBox {
                    rect: tab_r,
                    action: OverlayHitAction::ShieldToggleTab,
                });

                // Footer shortcuts row: Zap element + Filter settings
                let fy = tab_r.3 + 8.0;
                let fgap = 6.0;
                let fw = (w - 24.0 - fgap) * 0.5;
                let zap_r = (12.0, fy, 12.0 + fw, fy + 28.0);
                let set_r = (12.0 + fw + fgap, fy, w - 12.0, fy + 28.0);
                let zap_ok = !host.is_empty();
                let zap_hov = zap_ok && hover.as_ref() == Some(&OverlayHitAction::ShieldZapElement);
                ctx.fill_rounded(
                    zap_r.0,
                    zap_r.1,
                    zap_r.2,
                    zap_r.3,
                    5.0,
                    if !zap_ok {
                        rgba(255, 255, 255, 0.02)
                    } else if zap_hov {
                        rgba(255, 255, 255, 0.10)
                    } else {
                        rgba(255, 255, 255, 0.04)
                    },
                );
                ctx.draw_text_center(
                    "Zap element",
                    &shared.formats.ui_10_semi,
                    zap_r.0,
                    zap_r.1,
                    zap_r.2,
                    zap_r.3,
                    if zap_ok { rgb_f(203, 213, 225) } else { rgb_f(82, 92, 108) },
                );
                if zap_ok {
                    ui.hit_boxes.push(OverlayHitBox { rect: zap_r, action: OverlayHitAction::ShieldZapElement });
                }

                let set_hov = hover.as_ref() == Some(&OverlayHitAction::ShieldOpenSettings);
                ctx.fill_rounded(
                    set_r.0,
                    set_r.1,
                    set_r.2,
                    set_r.3,
                    5.0,
                    if set_hov { rgba(255, 255, 255, 0.10) } else { rgba(255, 255, 255, 0.04) },
                );
                ctx.draw_text_center(
                    "Filter settings",
                    &shared.formats.ui_10_semi,
                    set_r.0,
                    set_r.1,
                    set_r.2,
                    set_r.3,
                    rgb_f(203, 213, 225),
                );
                ui.hit_boxes.push(OverlayHitBox { rect: set_r, action: OverlayHitAction::ShieldOpenSettings });
            }
            OverlayViewData::SiteInfoMenu {
                host,
                scheme,
                is_https_exception,
                https_only_enabled,
                auto_dark,
                disable_js,
                mobile_ua,
                zoom_pct,
                has_custom_css,
                page,
                permissions,
                cert_status,
            } => {
                if *page == SiteInfoPage::Permissions {
                    let back_r = (8.0, 9.0, 128.0, 39.0);
                    let back = OverlayHitAction::SiteInfoShowPage(SiteInfoPage::Main);
                    if hover.as_ref() == Some(&back) {
                        ctx.fill_rounded(back_r.0, back_r.1, back_r.2, back_r.3, 6.0, rgba(255, 255, 255, 0.08));
                    }
                    ctx.draw_icon_chevron_left(back_r.0 + 12.0, 24.0, rgb_f(226, 232, 240));
                    ctx.draw_text("Permissions", &shared.formats.ui_13_semi, back_r.0 + 22.0, back_r.1, back_r.2 - 4.0, back_r.3, rgb_f(248, 250, 252));
                    ui.hit_boxes.push(OverlayHitBox { rect: back_r, action: back });
                    ctx.draw_line(10.0, 46.5, w - 10.0, 46.5, rgba(255, 255, 255, 0.08), 1.0);
                    let mut y = 52.0;
                    for &(kind, label, _) in &crate::permissions::KINDS[..crate::permissions::PANEL_KINDS] {
                        let now = permissions
                            .iter()
                            .flatten()
                            .find(|p| p.kind == kind)
                            .map_or(PermissionState::Ask, |p| p.state);
                        ctx.draw_text(label, &shared.formats.ui_12, 16.0, y, w - 160.0, y + 32.0, rgb_f(226, 232, 240));
                        let mut x = w - 156.0;
                        for (state, text) in [
                            (PermissionState::Ask, "Ask"),
                            (PermissionState::Allow, "Allow"),
                            (PermissionState::Block, "Block"),
                        ] {
                            let r = (x, y + 4.0, x + 46.0, y + 28.0);
                            let action = OverlayHitAction::SiteInfoSetPermission(kind, state);
                            let hov = hover.as_ref() == Some(&action);
                            let on = permissions.is_some() && now == state;
                            let (bg, fg) = match state {
                                PermissionState::Allow if on => (rgba(16, 185, 129, 0.24), rgb_f(110, 231, 183)),
                                PermissionState::Block if on => (rgba(244, 63, 94, 0.24), rgb_f(253, 164, 175)),
                                _ if on => (rgba(255, 255, 255, 0.18), rgb_f(248, 250, 252)),
                                _ if hov => (rgba(255, 255, 255, 0.12), rgb_f(226, 232, 240)),
                                _ => (rgba(255, 255, 255, 0.05), rgb_f(148, 163, 184)),
                            };
                            ctx.fill_rounded(r.0, r.1, r.2, r.3, 5.0, bg);
                            ctx.draw_text_center(text, &shared.formats.ui_11_semi, r.0, r.1, r.2, r.3, fg);
                            ui.hit_boxes.push(OverlayHitBox { rect: r, action });
                            x += 48.0;
                        }
                        y += 34.0;
                    }
                    ctx.draw_text(
                        "Reload the page if it doesn't notice a change.",
                        &shared.formats.ui_11,
                        16.0,
                        y + 4.0,
                        w - 14.0,
                        y + 30.0,
                        rgb_f(148, 163, 184),
                    );
                    return unsafe { rt.EndDraw(None, None).is_ok() };
                }
                if *page == SiteInfoPage::Certificate {
                    let back_r = (8.0, 9.0, 128.0, 39.0);
                    let bh = hover.as_ref() == Some(&OverlayHitAction::SiteInfoShowPage(SiteInfoPage::Main));
                    if bh {
                        ctx.fill_rounded(back_r.0, back_r.1, back_r.2, back_r.3, 6.0, rgba(255, 255, 255, 0.08));
                    }
                    ctx.draw_icon_chevron_left(back_r.0 + 12.0, 24.0, rgb_f(226, 232, 240));
                    ctx.draw_text("Certificate", &shared.formats.ui_13_semi, back_r.0 + 22.0, back_r.1, back_r.2 - 4.0, back_r.3, rgb_f(248, 250, 252));
                    ui.hit_boxes.push(OverlayHitBox {
                        rect: back_r,
                        action: OverlayHitAction::SiteInfoShowPage(SiteInfoPage::Main),
                    });

                    let (pill_txt, pill_fg, pill_bg, pill_bd) = match cert_status {
                        crate::cert::SiteCertStatus::Loaded(ci) => {
                            if ci.days_remaining.is_some_and(|d| d < 0) {
                                ("Expired", rgb_f(253, 164, 175), rgba(244, 63, 94, 0.16), rgba(244, 63, 94, 0.42))
                            } else {
                                ("Valid", rgb_f(110, 231, 183), rgba(16, 185, 129, 0.16), rgba(16, 185, 129, 0.42))
                            }
                        }
                        crate::cert::SiteCertStatus::Loading => {
                            ("Loading", rgb_f(253, 224, 71), rgba(251, 191, 36, 0.14), rgba(251, 191, 36, 0.36))
                        }
                        _ => ("Unavailable", rgb_f(148, 163, 184), rgba(255, 255, 255, 0.06), rgba(255, 255, 255, 0.14)),
                    };
                    let pw = ctx.measure_text_width(pill_txt, &shared.formats.ui_10_semi) + 16.0;
                    let pr = (w - 12.0 - pw, 14.0, w - 12.0, 34.0);
                    ctx.fill_rounded(pr.0, pr.1, pr.2, pr.3, 9.0, pill_bg);
                    ctx.stroke_rounded(pr.0, pr.1, pr.2, pr.3, 9.0, pill_bd, 1.0);
                    ctx.draw_text_center(pill_txt, &shared.formats.ui_10_semi, pr.0, pr.1, pr.2, pr.3, pill_fg);

                    ctx.draw_line(10.0, 47.5, w - 10.0, 47.5, rgba(255, 255, 255, 0.08), 1.0);

                    match cert_status {
                        crate::cert::SiteCertStatus::Loading => {
                            ctx.draw_text_center(
                                "Loading certificate details…",
                                &shared.formats.ui_12,
                                14.0,
                                72.0,
                                w - 14.0,
                                120.0,
                                rgb_f(148, 163, 184),
                            );
                        }
                        crate::cert::SiteCertStatus::Unavailable(msg) => {
                            ctx.draw_text_center(
                                msg,
                                &shared.formats.ui_12,
                                14.0,
                                72.0,
                                w - 14.0,
                                120.0,
                                rgb_f(148, 163, 184),
                            );
                        }
                        crate::cert::SiteCertStatus::NotApplicable => {
                            ctx.draw_text_center(
                                "No TLS certificate for this page.",
                                &shared.formats.ui_12,
                                14.0,
                                72.0,
                                w - 14.0,
                                120.0,
                                rgb_f(148, 163, 184),
                            );
                        }
                        crate::cert::SiteCertStatus::Loaded(ci) => {
                            let label_col = rgb_f(148, 163, 184);
                            let val_col = rgb_f(226, 232, 240);
                            let mut y = 55.0;

                            let draw_kv = |label: &str, value: &str, yy: f32, mono: bool, col| {
                                ctx.draw_text(label, &shared.formats.ui_10_semi, 14.0, yy, w - 14.0, yy + 14.0, label_col);
                                let fmt = if mono { &shared.formats.mono_10 } else { &shared.formats.ui_11 };
                                ctx.draw_text(value, fmt, 14.0, yy + 13.0, w - 14.0, yy + 30.0, col);
                            };

                            let issued_to = if !ci.subject_org.is_empty() && ci.subject_org != ci.subject_cn {
                                format!("{}  ·  {}", ci.subject_cn, ci.subject_org)
                            } else if !ci.subject_cn.is_empty() {
                                ci.subject_cn.clone()
                            } else {
                                host.clone()
                            };
                            draw_kv("ISSUED TO", &issued_to, y, false, val_col);
                            y += 33.0;

                            let issued_by = if !ci.issuer_org.is_empty() && ci.issuer_org != ci.issuer_cn {
                                format!("{}  ·  {}", ci.issuer_cn, ci.issuer_org)
                            } else if !ci.issuer_cn.is_empty() {
                                ci.issuer_cn.clone()
                            } else {
                                "Unknown issuer".to_string()
                            };
                            draw_kv("ISSUED BY", &issued_by, y, false, val_col);
                            y += 33.0;

                            let (val_text, val_tint) = match ci.days_remaining {
                                Some(d) if d < 0 => (
                                    format!("{}  →  {}  (expired {}d ago)", ci.valid_from, ci.valid_to, -d),
                                    rgb_f(253, 164, 175),
                                ),
                                Some(d) if d <= 14 => (
                                    format!("{}  →  {}  ({d}d left)", ci.valid_from, ci.valid_to),
                                    rgb_f(253, 224, 71),
                                ),
                                Some(d) => (
                                    format!("{}  →  {}  ({d}d left)", ci.valid_from, ci.valid_to),
                                    rgb_f(110, 231, 183),
                                ),
                                None => (format!("{}  →  {}", ci.valid_from, ci.valid_to), val_col),
                            };
                            draw_kv("VALIDITY (UTC)", &val_text, y, false, val_tint);
                            y += 33.0;

                            let conn_parts: Vec<&str> = [
                                ci.tls_protocol.as_str(),
                                ci.tls_cipher.as_str(),
                                ci.tls_key_exchange.as_str(),
                            ]
                            .into_iter()
                            .filter(|s| !s.is_empty())
                            .collect();
                            let conn = if conn_parts.is_empty() {
                                "HTTPS (TLS)".to_string()
                            } else {
                                conn_parts.join("  ·  ")
                            };
                            draw_kv("CONNECTION", &conn, y, false, val_col);
                            y += 33.0;

                            let alg_parts: Vec<&str> = [ci.public_key.as_str(), ci.signature_alg.as_str()]
                                .into_iter()
                                .filter(|s| !s.is_empty())
                                .collect();
                            let alg = if alg_parts.is_empty() { "Unknown".to_string() } else { alg_parts.join("  ·  ") };
                            draw_kv("KEY & SIGNATURE", &alg, y, false, val_col);
                            y += 33.0;

                            let san_str = if ci.san_dns.is_empty() {
                                "—".to_string()
                            } else if ci.san_dns.len() <= 3 {
                                ci.san_dns.join(", ")
                            } else {
                                format!("{} (+{} more)", ci.san_dns[..3].join(", "), ci.san_dns.len() - 3)
                            };
                            draw_kv("DOMAINS (SAN)", &san_str, y, false, val_col);
                            y += 33.0;

                            let chain_str = if ci.chain_subjects.is_empty() {
                                "—".to_string()
                            } else {
                                ci.chain_subjects.join("  ›  ")
                            };
                            draw_kv("CHAIN", &chain_str, y, false, val_col);
                            y += 33.0;

                            let serial = if ci.serial_hex.is_empty() { "—".to_string() } else { ci.serial_hex.clone() };
                            draw_kv("SERIAL NUMBER", &serial, y, true, val_col);
                            y += 33.0;

                            // Clickable SHA-256 fingerprint (2 lines)
                            let fp_r = (8.0, y - 2.0, w - 8.0, y + 48.0);
                            let fp_hov = hover.as_ref() == Some(&OverlayHitAction::SiteInfoCopyCertFingerprint);
                            if fp_hov {
                                ctx.fill_rounded(fp_r.0, fp_r.1, fp_r.2, fp_r.3, 6.0, rgba(255, 255, 255, 0.06));
                            }
                            ctx.draw_text("SHA-256 FINGERPRINT  (click to copy)", &shared.formats.ui_10_semi, 14.0, y, w - 14.0, y + 14.0, label_col);
                            let fp = &ci.sha256_fingerprint;
                            let split_idx = if fp.len() > 48 {
                                fp[..48].rfind(':').map(|i| i + 1).unwrap_or(48)
                            } else {
                                fp.len()
                            };
                            let line1 = fp[..split_idx].trim_end_matches(':');
                            let line2 = fp[split_idx..].trim_start_matches(':');
                            ctx.draw_text(line1, &shared.formats.mono_10, 14.0, y + 15.0, w - 14.0, y + 30.0, val_col);
                            if !line2.is_empty() {
                                ctx.draw_text(line2, &shared.formats.mono_10, 14.0, y + 30.0, w - 14.0, y + 45.0, val_col);
                            }
                            ui.hit_boxes.push(OverlayHitBox {
                                rect: fp_r,
                                action: OverlayHitAction::SiteInfoCopyCertFingerprint,
                            });

                            let fy_line = h - 46.0;
                            ctx.draw_line(10.0, fy_line, w - 10.0, fy_line, rgba(255, 255, 255, 0.08), 1.0);
                            let fy = fy_line + 8.0;
                            let gap = 6.0;
                            let bw = (w - 24.0 - gap * 2.0) / 3.0;
                            let btns = [
                                ((12.0, fy, 12.0 + bw, fy + 30.0), "Copy SHA-256", OverlayHitAction::SiteInfoCopyCertFingerprint),
                                ((12.0 + bw + gap, fy, 12.0 + bw * 2.0 + gap, fy + 30.0), "Copy PEM", OverlayHitAction::SiteInfoCopyCertPem),
                                ((12.0 + (bw + gap) * 2.0, fy, w - 12.0, fy + 30.0), "System Viewer", OverlayHitAction::SiteInfoOpenSystemCertViewer),
                            ];
                            for (br, lbl, act) in btns {
                                let bh = hover.as_ref() == Some(&act);
                                ctx.fill_rounded(
                                    br.0,
                                    br.1,
                                    br.2,
                                    br.3,
                                    5.0,
                                    if bh { rgba(255, 255, 255, 0.14) } else { rgba(255, 255, 255, 0.06) },
                                );
                                ctx.draw_text_center(lbl, &shared.formats.ui_10_semi, br.0, br.1, br.2, br.3, rgb_f(226, 232, 240));
                                ui.hit_boxes.push(OverlayHitBox { rect: br, action: act });
                            }
                        }
                    }
                    return unsafe { rt.EndDraw(None, None).is_ok() };
                }

                let is_https = scheme == "https";
                let is_http = scheme == "http";
                let lock_col = if is_https {
                    rgb_f(16, 185, 129)
                } else if is_http {
                    rgb_f(251, 191, 36)
                } else {
                    rgb_f(148, 163, 184)
                };
                ctx.draw_icon_lock(20.0, 20.0, lock_col);
                let title = if is_https {
                    "Connection is secure"
                } else if is_http {
                    "Not secure (HTTP)"
                } else {
                    "Internal Edgey page"
                };
                ctx.draw_text(title, &shared.formats.ui_13_semi, 34.0, 8.0, w - 104.0, 29.0, rgb_f(241, 245, 249));
                let host_lbl = if host.is_empty() { "edgey://" } else { host.as_str() };
                ctx.draw_text(host_lbl, &shared.formats.ui_11, 14.0, 30.0, w - 14.0, 48.0, rgb_f(148, 163, 184));

                if *https_only_enabled && !host.is_empty() {
                    let pill_lbl = if *is_https_exception { "Force HTTPS" } else { "Allow HTTP" };
                    let pw = ctx.measure_text_width(pill_lbl, &shared.formats.ui_10_semi) + 14.0;
                    let pr = (w - 12.0 - pw, 10.0, w - 12.0, 29.0);
                    let phov = hover.as_ref() == Some(&OverlayHitAction::SiteInfoToggleHttpsException);
                    ctx.fill_rounded(
                        pr.0,
                        pr.1,
                        pr.2,
                        pr.3,
                        9.0,
                        if *is_https_exception {
                            if phov { rgba(16, 185, 129, 0.28) } else { rgba(16, 185, 129, 0.16) }
                        } else if phov {
                            rgba(255, 255, 255, 0.12)
                        } else {
                            rgba(255, 255, 255, 0.06)
                        },
                    );
                    ctx.stroke_rounded(
                        pr.0,
                        pr.1,
                        pr.2,
                        pr.3,
                        9.0,
                        if *is_https_exception { rgba(16, 185, 129, 0.45) } else { rgba(255, 255, 255, 0.12) },
                        1.0,
                    );
                    ctx.draw_text_center(
                        pill_lbl,
                        &shared.formats.ui_10_semi,
                        pr.0,
                        pr.1,
                        pr.2,
                        pr.3,
                        if *is_https_exception { rgb_f(110, 231, 183) } else { rgb_f(203, 213, 225) },
                    );
                    ui.hit_boxes.push(OverlayHitBox {
                        rect: pr,
                        action: OverlayHitAction::SiteInfoToggleHttpsException,
                    });
                }

                ctx.draw_line(10.0, 54.5, w - 10.0, 54.5, rgba(255, 255, 255, 0.08), 1.0);
                if host.is_empty() {
                    ctx.draw_text_center(
                        "Site overrides apply to web pages.",
                        &shared.formats.ui_11,
                        14.0,
                        64.0,
                        w - 14.0,
                        92.0,
                        rgb_f(148, 163, 184),
                    );
                } else {
                    let mut y = 62.0;
                    if is_https {
                        let cr = (8.0, y, w - 8.0, y + 44.0);
                        let chov = hover.as_ref() == Some(&OverlayHitAction::SiteInfoShowPage(SiteInfoPage::Certificate));
                        if chov {
                            ctx.fill_rounded(cr.0, cr.1, cr.2, cr.3, 6.0, rgba(255, 255, 255, 0.07));
                        }
                        let (icon_col, top_lbl, sub_lbl) = match cert_status {
                            crate::cert::SiteCertStatus::Loaded(ci) => {
                                let expired = ci.days_remaining.is_some_and(|d| d < 0);
                                let issuer = if !ci.issuer_org.is_empty() {
                                    ci.issuer_org.as_str()
                                } else if !ci.issuer_cn.is_empty() {
                                    ci.issuer_cn.as_str()
                                } else {
                                    "Unknown CA"
                                };
                                let sub = if !ci.tls_protocol.is_empty() {
                                    format!("Issued by {issuer} · {}", ci.tls_protocol)
                                } else {
                                    format!("Issued by {issuer}")
                                };
                                (
                                    if expired { rgb_f(244, 63, 94) } else { rgb_f(16, 185, 129) },
                                    if expired { "Certificate expired" } else { "Certificate is valid" },
                                    sub,
                                )
                            }
                            crate::cert::SiteCertStatus::Loading => (
                                rgb_f(251, 191, 36),
                                "Certificate details",
                                "Loading certificate…".to_string(),
                            ),
                            _ => (
                                rgb_f(148, 163, 184),
                                "Certificate details",
                                "Click to inspect certificate".to_string(),
                            ),
                        };
                        ctx.draw_icon_shield(22.0, y + 22.0, icon_col);
                        ctx.draw_text(top_lbl, &shared.formats.ui_12_semi, 36.0, y + 4.0, w - 32.0, y + 22.0, rgb_f(241, 245, 249));
                        ctx.draw_text(&sub_lbl, &shared.formats.ui_11, 36.0, y + 22.0, w - 32.0, y + 40.0, rgb_f(148, 163, 184));
                        ctx.draw_icon_chevron_right(w - 20.0, y + 22.0, rgb_f(148, 163, 184));
                        ui.hit_boxes.push(OverlayHitBox {
                            rect: cr,
                            action: OverlayHitAction::SiteInfoShowPage(SiteInfoPage::Certificate),
                        });
                        y += 48.0;
                        ctx.draw_line(10.0, y + 0.5, w - 10.0, y + 0.5, rgba(255, 255, 255, 0.08), 1.0);
                        y += 6.0;
                    }
                    let perm_r = (8.0, y, w - 8.0, y + 32.0);
                    let perm_act = OverlayHitAction::SiteInfoShowPage(SiteInfoPage::Permissions);
                    if hover.as_ref() == Some(&perm_act) {
                        ctx.fill_rounded(perm_r.0, perm_r.1, perm_r.2, perm_r.3, 6.0, rgba(255, 255, 255, 0.06));
                    }
                    ctx.draw_text("Permissions", &shared.formats.ui_12, 16.0, y, w - 150.0, y + 32.0, rgb_f(226, 232, 240));
                    let summary = permission_summary(permissions.as_deref());
                    let sw = ctx.measure_text_width(&summary, &shared.formats.ui_11);
                    ctx.draw_text(&summary, &shared.formats.ui_11, w - 34.0 - sw, y, w - 30.0, y + 32.0, rgb_f(148, 163, 184));
                    ctx.draw_icon_chevron_right(w - 20.0, y + 16.0, rgb_f(148, 163, 184));
                    ui.hit_boxes.push(OverlayHitBox { rect: perm_r, action: perm_act });
                    y += 36.0;
                    let toggles = [
                        ("Auto-Dark Mode", *auto_dark, OverlayHitAction::SiteInfoToggleAutoDark),
                        ("JavaScript", !*disable_js, OverlayHitAction::SiteInfoToggleJs),
                        ("Mobile User-Agent", *mobile_ua, OverlayHitAction::SiteInfoToggleMobileUa),
                    ];
                    for (label, on, act) in toggles {
                        let rr = (8.0, y, w - 8.0, y + 32.0);
                        if hover.as_ref() == Some(&act) {
                            ctx.fill_rounded(rr.0, rr.1, rr.2, rr.3, 6.0, rgba(255, 255, 255, 0.06));
                        }
                        ctx.draw_text(label, &shared.formats.ui_12, 16.0, y, w - 58.0, y + 32.0, rgb_f(226, 232, 240));
                        let sw_r = (w - 44.0, y + 8.0, w - 16.0, y + 24.0);
                        ctx.fill_rounded(
                            sw_r.0,
                            sw_r.1,
                            sw_r.2,
                            sw_r.3,
                            8.0,
                            if on { rgb_f(16, 185, 129) } else { rgba(255, 255, 255, 0.16) },
                        );
                        let kx = if on { sw_r.2 - 8.0 } else { sw_r.0 + 8.0 };
                        ctx.fill_circle(kx, y + 16.0, 5.5, rgb_f(248, 250, 252));
                        ui.hit_boxes.push(OverlayHitBox { rect: rr, action: act });
                        y += 34.0;
                    }

                    // Page Zoom row
                    ctx.draw_text("Page Zoom", &shared.formats.ui_12, 16.0, y, w - 130.0, y + 32.0, rgb_f(226, 232, 240));
                    let zb_out = (w - 118.0, y + 4.0, w - 90.0, y + 28.0);
                    let zb_rst = (w - 86.0, y + 4.0, w - 46.0, y + 28.0);
                    let zb_in = (w - 42.0, y + 4.0, w - 14.0, y + 28.0);
                    for (zr, lbl, act) in [
                        (zb_out, "−".to_string(), OverlayHitAction::SiteInfoZoomOut),
                        (zb_rst, format!("{zoom_pct}%"), OverlayHitAction::SiteInfoZoomReset),
                        (zb_in, "+".to_string(), OverlayHitAction::SiteInfoZoomIn),
                    ] {
                        let zh = hover.as_ref() == Some(&act);
                        ctx.fill_rounded(
                            zr.0,
                            zr.1,
                            zr.2,
                            zr.3,
                            5.0,
                            if zh { rgba(255, 255, 255, 0.14) } else { rgba(255, 255, 255, 0.06) },
                        );
                        ctx.draw_text_center(&lbl, &shared.formats.ui_11_semi, zr.0, zr.1, zr.2, zr.3, rgb_f(226, 232, 240));
                        ui.hit_boxes.push(OverlayHitBox { rect: zr, action: act });
                    }
                    y += 40.0;

                    ctx.draw_line(10.0, y + 0.5, w - 10.0, y + 0.5, rgba(255, 255, 255, 0.08), 1.0);
                    let fy = y + 8.0;
                    let fgap = 6.0;
                    let fw = (w - 24.0 - fgap) * 0.5;
                    let css_r = (12.0, fy, 12.0 + fw, fy + 30.0);
                    let clr_r = (12.0 + fw + fgap, fy, w - 12.0, fy + 30.0);
                    let css_hov = hover.as_ref() == Some(&OverlayHitAction::SiteInfoEditCss);
                    ctx.fill_rounded(
                        css_r.0,
                        css_r.1,
                        css_r.2,
                        css_r.3,
                        5.0,
                        if css_hov { rgba(255, 255, 255, 0.12) } else { rgba(255, 255, 255, 0.05) },
                    );
                    if *has_custom_css {
                        ctx.fill_circle(css_r.0 + 14.0, fy + 15.0, 3.0, rgb_f(16, 185, 129));
                    }
                    ctx.draw_text_center("Per-site CSS", &shared.formats.ui_11_semi, css_r.0, css_r.1, css_r.2, css_r.3, rgb_f(226, 232, 240));
                    ui.hit_boxes.push(OverlayHitBox { rect: css_r, action: OverlayHitAction::SiteInfoEditCss });

                    let clr_hov = hover.as_ref() == Some(&OverlayHitAction::SiteInfoClearData);
                    ctx.fill_rounded(
                        clr_r.0,
                        clr_r.1,
                        clr_r.2,
                        clr_r.3,
                        5.0,
                        if clr_hov { rgba(244, 63, 94, 0.24) } else { rgba(255, 255, 255, 0.05) },
                    );
                    ctx.draw_text_center(
                        "Clear site data",
                        &shared.formats.ui_11_semi,
                        clr_r.0,
                        clr_r.1,
                        clr_r.2,
                        clr_r.3,
                        if clr_hov { rgb_f(253, 164, 175) } else { rgb_f(226, 232, 240) },
                    );
                    ui.hit_boxes.push(OverlayHitBox { rect: clr_r, action: OverlayHitAction::SiteInfoClearData });
                }
            }
        }

        unsafe { rt.EndDraw(None, None).is_ok() }
        })
    });

    if recreated {
        ui.bitmaps.clear();
        unsafe {
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
    }
}

pub fn handle_overlay_click(ui: &mut OverlayUiState, action: OverlayHitAction, new_tab: bool, background: bool, hwnd: HWND) {
    match action {
        OverlayHitAction::ListRow(idx) => {
            enqueue_event(AppEvent::OverlaySelect {
                index: idx,
                new_tab,
                background,
            });
        }
        OverlayHitAction::BrandLink(id) => {
            enqueue_event(AppEvent::BrandMenuAction {
                action: id.to_string(),
                workspace_id: None,
            });
        }
        OverlayHitAction::BrandShowWorkspaces(show) => {
            ui.start_brand_slide(show);
            crate::overlay::start_overlay_vsync(hwnd);
            unsafe {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
        }
        OverlayHitAction::BrandSwitchWorkspace(id) => {
            enqueue_event(AppEvent::BrandMenuAction {
                action: "switch_ws".to_string(),
                workspace_id: Some(id),
            });
        }
        OverlayHitAction::BrandToggleIso(id) => {
            enqueue_event(AppEvent::BrandMenuAction {
                action: "toggle_ws_isolated".to_string(),
                workspace_id: Some(id),
            });
        }
        OverlayHitAction::BrandRenameWorkspace(id) => {
            enqueue_event(AppEvent::BrandMenuAction {
                action: "rename_ws".to_string(),
                workspace_id: Some(id),
            });
        }
        OverlayHitAction::BrandDeleteWorkspace(id) => {
            enqueue_event(AppEvent::BrandMenuAction {
                action: "delete_ws".to_string(),
                workspace_id: Some(id),
            });
        }
        OverlayHitAction::BrandNewWorkspace => {
            enqueue_event(AppEvent::BrandMenuAction {
                action: "new_ws".to_string(),
                workspace_id: None,
            });
        }
        OverlayHitAction::FindPrev => {
            if let OverlayViewData::Find { input } = &ui.view {
                enqueue_event(AppEvent::FindQuery {
                    query: input.text.clone(),
                    backwards: true,
                });
            }
        }
        OverlayHitAction::FindNext => {
            if let OverlayViewData::Find { input } = &ui.view {
                enqueue_event(AppEvent::FindQuery {
                    query: input.text.clone(),
                    backwards: false,
                });
            }
        }
        OverlayHitAction::FindClose | OverlayHitAction::SaveCancel | OverlayHitAction::PromptCancel | OverlayHitAction::Close => {
            enqueue_event(AppEvent::HideOverlay);
        }
        OverlayHitAction::SaveConfirm => {
            enqueue_event(AppEvent::SaveLoginConfirm);
        }
        OverlayHitAction::PromptOk => {
            if let OverlayViewData::Prompt { action, input, .. } = &ui.view {
                enqueue_event(AppEvent::OverlayPromptSubmit {
                    action: action.clone(),
                    value: input.text.clone(),
                });
            }
        }
        OverlayHitAction::ExtOpenAction(id) => {
            enqueue_event(AppEvent::ActivateExtensionAction {
                id,
                anchor_right_dip: -1.0,
            });
        }
        OverlayHitAction::ExtTogglePin(id) => {
            enqueue_event(AppEvent::ExtensionTogglePin { id });
        }
        OverlayHitAction::ExtToggleEnabled(id) => {
            enqueue_event(AppEvent::ExtensionToggleEnabledFromMenu { id });
        }
        OverlayHitAction::ExtOpenOptions(id) => {
            enqueue_event(AppEvent::ExtensionOpenOptions { id });
        }
        OverlayHitAction::ExtOpenManager => {
            enqueue_event(AppEvent::OpenExtensions);
        }
        OverlayHitAction::Download(action) => {
            enqueue_event(AppEvent::DownloadMenu(action));
        }
        OverlayHitAction::ShieldToggleSite => {
            enqueue_event(AppEvent::ToggleShield);
        }
        OverlayHitAction::ShieldToggleTab => {
            enqueue_event(AppEvent::ToggleShieldForTab);
        }
        OverlayHitAction::ShieldAllowDomain(domain) => {
            enqueue_event(AppEvent::ShieldAllowDomain(domain));
        }
        OverlayHitAction::ShieldZapElement => {
            enqueue_event(AppEvent::HideOverlay);
            enqueue_event(AppEvent::StartElementZapper);
        }
        OverlayHitAction::ShieldOpenSettings => {
            enqueue_event(AppEvent::OpenAdblockSettings);
        }
        OverlayHitAction::SiteInfoToggleHttpsException => {
            enqueue_event(AppEvent::ToggleSiteHttpsException);
        }
        OverlayHitAction::SiteInfoToggleAutoDark => {
            enqueue_event(AppEvent::ToggleSiteAutoDark);
        }
        OverlayHitAction::SiteInfoToggleJs => {
            enqueue_event(AppEvent::ToggleSiteDisableJs);
        }
        OverlayHitAction::SiteInfoToggleMobileUa => {
            enqueue_event(AppEvent::ToggleMobileUa);
        }
        OverlayHitAction::SiteInfoZoomOut => {
            enqueue_event(AppEvent::ZoomDelta(-0.1));
        }
        OverlayHitAction::SiteInfoZoomReset => {
            enqueue_event(AppEvent::ZoomReset);
        }
        OverlayHitAction::SiteInfoZoomIn => {
            enqueue_event(AppEvent::ZoomDelta(0.1));
        }
        OverlayHitAction::SiteInfoEditCss => {
            enqueue_event(AppEvent::HideOverlay);
            enqueue_event(AppEvent::OpenSiteCssForCurrentHost);
        }
        OverlayHitAction::SiteInfoClearData => {
            enqueue_event(AppEvent::HideOverlay);
            enqueue_event(AppEvent::ClearSiteDataActive);
        }
        OverlayHitAction::SiteInfoShowPage(page) => {
            enqueue_event(AppEvent::SiteInfoShowPage(page));
        }
        OverlayHitAction::SiteInfoSetPermission(kind, state) => {
            enqueue_event(AppEvent::SiteInfoSetPermission { kind, state });
        }
        OverlayHitAction::SiteInfoCopyCertFingerprint => {
            enqueue_event(AppEvent::SiteInfoCopyCertFingerprint);
        }
        OverlayHitAction::SiteInfoCopyCertPem => {
            enqueue_event(AppEvent::SiteInfoCopyCertPem);
        }
        OverlayHitAction::SiteInfoOpenSystemCertViewer => {
            enqueue_event(AppEvent::SiteInfoOpenSystemCertViewer);
        }
        OverlayHitAction::PaletteFilterChip(f) => {
            enqueue_event(AppEvent::PaletteSetFilter(f));
        }
        OverlayHitAction::PalettePreviewSwitch => {
            if let OverlayViewData::List { selected, .. } = &ui.view {
                enqueue_event(AppEvent::OverlaySelect {
                    index: *selected,
                    new_tab: false,
                    background: false,
                });
            }
        }
        OverlayHitAction::PalettePreviewMute => {
            enqueue_event(AppEvent::PaletteMuteSelectedTab);
        }
        OverlayHitAction::PalettePreviewClose => {
            enqueue_event(AppEvent::PaletteCloseSelectedTab);
        }
    }
}
