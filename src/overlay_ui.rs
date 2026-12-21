use crate::app::{enqueue_event, AppEvent, OverlayItemDto};
use crate::d2d::{
    create_hwnd_target, create_target_brush, parse_hex_color, pt_in_rect, resize_hwnd_target,
    rgb_f, rgba, shared_d2d, BitmapCache, D2dShared, DrawCtx, NativeTextInput,
};
use std::cell::RefCell;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::{
    ID2D1HwndRenderTarget, ID2D1SolidColorBrush, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
};
use windows::Win32::Graphics::Gdi::InvalidateRect;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayListKind {
    Omnibox,
    Palette,
    Menu,
    Autofill,
}

#[derive(Debug, Clone)]
pub struct BrandWorkspaceItem {
    pub id: i64,
    pub name: String,
    pub isolated: bool,
    pub tab_count: usize,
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
                OverlayListKind::Palette => (view_h_dip - 48.0).max(40.0),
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
        if let OverlayViewData::List {
            kind,
            items,
            scroll_y,
            ..
        } = &mut self.view
        {
            let row_h = match kind {
                OverlayListKind::Menu => 32.0,
                _ => 44.0,
            };
            let list_h = match kind {
                OverlayListKind::Palette => (view_h_dip - 48.0).max(40.0),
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

struct OvTargetEntry {
    hwnd: isize,
    rt: ID2D1HwndRenderTarget,
    brush: ID2D1SolidColorBrush,
    w: u32,
    h: u32,
    dpi: f32,
}

thread_local! {
    static OV_D2D_TARGETS: RefCell<Vec<OvTargetEntry>> = const { RefCell::new(Vec::new()) };
}

pub fn remove_overlay_target(hwnd: HWND) {
    OV_D2D_TARGETS.with(|list| {
        list.borrow_mut().retain(|e| e.hwnd != hwnd.0 as isize);
    });
}

fn with_ov_target<F>(hwnd: HWND, w_px: u32, h_px: u32, dpi: f32, shared: &D2dShared, f: F) -> bool
where
    F: FnOnce(&ID2D1HwndRenderTarget, &ID2D1SolidColorBrush) -> bool,
{
    OV_D2D_TARGETS.with(|list| {
        let mut entries = list.borrow_mut();
        let key = hwnd.0 as isize;
        let idx = if let Some(i) = entries.iter().position(|e| e.hwnd == key) {
            if entries[i].w != w_px || entries[i].h != h_px || (entries[i].dpi - dpi).abs() > 0.5 {
                resize_hwnd_target(&entries[i].rt, w_px, h_px, dpi);
                entries[i].w = w_px;
                entries[i].h = h_px;
                entries[i].dpi = dpi;
            }
            i
        } else {
            let Some(rt) = create_hwnd_target(shared, hwnd, w_px, h_px, dpi) else {
                return false;
            };
            let Some(brush) = create_target_brush(&rt) else {
                return false;
            };
            entries.push(OvTargetEntry {
                hwnd: key,
                rt,
                brush,
                w: w_px,
                h: h_px,
                dpi,
            });
            entries.len() - 1
        };
        let ok = f(&entries[idx].rt, &entries[idx].brush);
        if !ok {
            entries.remove(idx);
        }
        ok
    })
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

    let recreated = !with_ov_target(hwnd, w_px, h_px, dpi.max(96.0), &shared, |rt, brush| {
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
            } => {
                let mut list_top = 5.0;
                if let Some(ref mut inp) = input {
                    ctx.fill_rect(1.0, 1.0, w - 1.0, 44.0, rgb_f(17, 20, 27));
                    ctx.draw_line(0.0, 44.0, w, 44.0, rgba(255, 255, 255, 0.08), 1.0);
                    inp.draw(
                        &ctx,
                        &shared.formats.ui_13,
                        14.0,
                        4.0,
                        w - 14.0,
                        42.0,
                        rgb_f(241, 245, 249),
                        rgb_f(100, 116, 139),
                        rgba(96, 165, 250, 0.35),
                        rgb_f(241, 245, 249),
                    );
                    list_top = 48.0;
                }

                let row_h = match kind {
                    OverlayListKind::Menu => 32.0,
                    _ => 44.0,
                };
                let list_bot = (h - 5.0).max(list_top + 10.0);

                unsafe {
                    rt.PushAxisAlignedClip(
                        &crate::d2d::rect_f(1.0, list_top, w - 1.0, list_bot),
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
                            w - 6.0,
                            y1 - 1.0,
                            5.0,
                            if is_sel {
                                rgb_f(35, 41, 56)
                            } else {
                                rgba(255, 255, 255, 0.05)
                            },
                        );
                    }

                    let mut right_edge = w - 14.0;
                    if !item.kind.is_empty() {
                        let kw = ctx.measure_text_width(item.kind, &shared.formats.ui_10_semi) + 12.0;
                        let kr = (right_edge - kw, y0 + (row_h - 18.0) * 0.5, right_edge, y0 + (row_h + 18.0) * 0.5);
                        ctx.fill_rounded(kr.0, kr.1, kr.2, kr.3, 3.0, rgba(255, 255, 255, 0.06));
                        ctx.draw_text(item.kind, &shared.formats.ui_10_semi, kr.0, kr.1, kr.2, kr.3, rgb_f(148, 163, 184));
                        right_edge = kr.0 - 8.0;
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
                            rect: (4.0, clipped_top, w - 4.0, clipped_bot),
                            action: OverlayHitAction::ListRow(idx),
                        });
                    }
                }

                unsafe {
                    rt.PopAxisAlignedClip();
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

                    // Body: 4 Library rows (36px)
                    let mut y = 61.0;
                    let lib_rows: &[(&'static str, &str, &str, u8, bool)] = &[
                        ("history", "History", "Ctrl+H", 0, false),
                        ("bookmarks", "Bookmarks", "Ctrl+⇧+O", 1, false),
                        ("downloads", "Downloads", "Ctrl+J", 2, true),
                        ("passwords", "Passwords", "Vault", 3, false),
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
                            _ => ctx.draw_icon_lock(icx, icy, icol),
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
                        draw_kbd(kbd, rr.2 - 9.0, y + 18.0);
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
                    12.0,
                    6.0,
                    w - 92.0,
                    h - 6.0,
                    rgb_f(241, 245, 249),
                    rgb_f(100, 116, 139),
                    rgba(96, 165, 250, 0.35),
                    rgb_f(241, 245, 249),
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
                    22.0,
                    38.0,
                    w - 22.0,
                    66.0,
                    rgb_f(241, 245, 249),
                    rgb_f(100, 116, 139),
                    rgba(96, 165, 250, 0.35),
                    rgb_f(241, 245, 249),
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
        }

        unsafe { rt.EndDraw(None, None).is_ok() }
    });

    if recreated {
        ui.bitmaps.clear();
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
    }
}
