use crate::app::SpeedDialSuggestion;
use crate::d2d::{pt_in_rect, rgb_f, rgba, BitmapCache, D2dShared, DrawCtx, NativeTextInput, TextInputColors};
use crate::storage::SpeedDialTile;
use std::time::{SystemTime, UNIX_EPOCH};
use windows::Win32::Graphics::Direct2D::ID2D1HwndRenderTarget;
use windows::Win32::Graphics::DirectWrite::IDWriteTextFormat;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContinueItem {
    pub url: String,
    pub title: String,
    pub host: String,
    pub badge: String,
    pub favicon_data: String,
    pub timestamp: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SdWorkspaceItem {
    pub id: i64,
    pub name: String,
    pub isolated: bool,
    pub tab_count: usize,
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SdHitAction {
    Tile(i64, String),
    TileEdit(i64),
    TileRemove(i64),
    Folder(String),
    FolderBackdrop,
    FolderModalBody,
    FolderRenameStart,
    FolderRenameInput,
    FolderRenameSubmit,
    FolderClose,
    AddTile,
    WorkspaceBadge,
    WsMenuBackdrop,
    WsMenuBody,
    WsSelect(i64),
    WsNewInput,
    WsNewSubmit,
    ContinueItem(String),
    FormBackdrop,
    FormModalBody,
    FormTitle,
    FormUrl,
    FormFolder,
    FormSubmit,
    FormCancel,
    SuggestionFill { title: String, url: String },
    SuggestionQuickAdd { title: String, url: String },
}

#[derive(Debug, Clone)]
pub struct SdHitBox {
    pub rect: (f32, f32, f32, f32),
    pub action: SdHitAction,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SdFormField {
    #[default]
    None,
    Title,
    Url,
    Folder,
    FolderRename,
    WorkspaceNew,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum SdEntryKey {
    Tile(i64),
    Folder(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SdDragKind {
    Tile(i64),
    Folder(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SdDragTarget {
    Reorder(usize),
    MergeTile(i64),
    AddToFolder(String),
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SdGridLayout {
    pub x0: f32,
    pub y0: f32,
    pub tile_w: f32,
    pub tile_h: f32,
    pub gap: f32,
    pub cols: usize,
    pub count: usize,
}

#[derive(Debug, Clone)]
pub struct SdGestureState {
    pub last_x: f32,
    pub last_y: f32,
    pub stroke: String,
    pub moved: bool,
    pub shift: bool,
    pub context_kind: String,
    pub context_url: String,
}

#[derive(Debug, Clone)]
pub struct SdDragState {
    pub kind: SdDragKind,
    pub grab_offset_x: f32,
    pub grab_offset_y: f32,
    pub start_x: f32,
    pub start_y: f32,
    pub cur_x: f32,
    pub cur_y: f32,
    pub active: bool,
    pub from_root_idx: usize,
    pub preview_idx: usize,
    pub target: SdDragTarget,
    pub in_folder_modal: bool,
}

pub fn compute_drag_target(
    layout: &SdGridLayout,
    root_keys: &[SdEntryKey],
    dragged_kind: &SdDragKind,
    current_preview_idx: usize,
    drag_cx: f32,
    drag_cy: f32,
) -> (usize, SdDragTarget) {
    if layout.cols == 0 || layout.count == 0 || root_keys.is_empty() {
        return (current_preview_idx, SdDragTarget::Reorder(current_preview_idx));
    }
    let dragged_key = match dragged_kind {
        SdDragKind::Tile(id) => SdEntryKey::Tile(*id),
        SdDragKind::Folder(name) => SdEntryKey::Folder(name.clone()),
    };
    let mut others: Vec<&SdEntryKey> = root_keys.iter().filter(|k| **k != dragged_key).collect();
    let cur_idx = current_preview_idx.min(others.len());
    others.insert(cur_idx, &dragged_key);

    let step_x = (layout.tile_w + layout.gap).max(1.0);
    let step_y = (layout.tile_h + layout.gap).max(1.0);
    let max_row = (layout.count - 1) / layout.cols;
    let col = ((drag_cx - layout.x0) / step_x)
        .floor()
        .clamp(0.0, (layout.cols - 1) as f32) as usize;
    let row = ((drag_cy - layout.y0) / step_y)
        .floor()
        .clamp(0.0, max_row as f32) as usize;
    let slot_idx = (row * layout.cols + col).min(layout.count - 1);

    let cell_x = layout.x0 + col as f32 * step_x;
    let cell_y = layout.y0 + row as f32 * step_y;
    let rx = (drag_cx - cell_x) / layout.tile_w.max(1.0);
    let ry = (drag_cy - cell_y) / layout.tile_h.max(1.0);

    if matches!(dragged_kind, SdDragKind::Tile(_)) {
        if let Some(&hovered_key) = others.get(slot_idx) {
            if *hovered_key != dragged_key
                && (0.20..=0.80).contains(&rx)
                && (0.18..=0.82).contains(&ry)
            {
                return match hovered_key {
                    SdEntryKey::Tile(tid) => (cur_idx, SdDragTarget::MergeTile(*tid)),
                    SdEntryKey::Folder(fname) => (cur_idx, SdDragTarget::AddToFolder(fname.clone())),
                };
            }
        }
        // Prevent premature jitter on the near edge when moving toward a neighbor
        if (rx < 0.20 && slot_idx > cur_idx) || (rx > 0.80 && slot_idx < cur_idx) {
            return (cur_idx, SdDragTarget::Reorder(cur_idx));
        }
    }
    let next_idx = slot_idx.min(others.len().saturating_sub(1));
    (next_idx, SdDragTarget::Reorder(next_idx))
}

#[derive(Debug, Clone)]
pub enum SdRootEntry<'a> {
    Tile(&'a SpeedDialTile),
    Folder { name: String, items: Vec<&'a SpeedDialTile> },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpeedDialMetrics {
    pub pad_x: f32,
    pub pad_y: f32,
    pub wrap_w: f32,
    pub scale: f32,
    pub two_col: bool,
    pub col_gap: f32,
    pub rail_w: f32,
    pub left_w: f32,
    pub cols: usize,
    pub tile_h: f32,
    pub gap: f32,
    pub rail_row_h: f32,
    pub max_closed: usize,
    pub max_recent_with_closed: usize,
    pub max_recent_only: usize,
}

pub fn compute_speed_dial_metrics(cw: f32, ch: f32) -> SpeedDialMetrics {
    let pad_x = (cw * 0.04).clamp(20.0, 64.0);
    let pad_y = (ch * 0.045).clamp(24.0, 56.0);
    let wrap_w = (cw * 0.80)
        .clamp(240.0, 1560.0)
        .min((cw - pad_x * 2.0).max(240.0));
    let scale = ((cw / 1060.0).min(ch / 660.0)).clamp(1.0, 1.36);
    let two_col = wrap_w >= 640.0;
    let col_gap = (20.0 * scale).round();
    let rail_w = if two_col {
        (wrap_w * 0.26).clamp(248.0, 396.0).round()
    } else {
        wrap_w
    };
    let left_w = if two_col {
        (wrap_w - rail_w - col_gap * 2.0 - 1.0).max(240.0)
    } else {
        wrap_w
    };
    let cols = grid_columns_for_width(left_w);
    let tile_h = (88.0 * scale).round();
    let gap = (8.0 * scale).round();
    let rail_row_h = (42.0 * scale).round();
    let (max_closed, max_recent_with_closed, max_recent_only) = if ch < 640.0 {
        (2, 3, 5)
    } else if ch < 840.0 {
        (3, 4, 7)
    } else {
        (3, 5, 8)
    };
    SpeedDialMetrics {
        pad_x,
        pad_y,
        wrap_w,
        scale,
        two_col,
        col_gap,
        rail_w,
        left_w,
        cols,
        tile_h,
        gap,
        rail_row_h,
        max_closed,
        max_recent_with_closed,
        max_recent_only,
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct PopAnim {
    pub progress: f32,
    pub target: f32,
    pub last_tick: Option<std::time::Instant>,
}

impl PopAnim {
    pub fn animate_to(&mut self, target: f32) {
        let clamped = target.clamp(0.0, 1.0);
        if (self.target - clamped).abs() > 0.001 {
            self.target = clamped;
            self.last_tick = Some(std::time::Instant::now());
        }
    }

    pub fn snap_to(&mut self, v: f32) {
        let clamped = v.clamp(0.0, 1.0);
        self.progress = clamped;
        self.target = clamped;
        self.last_tick = None;
    }

    pub fn is_animating(&self) -> bool {
        (self.progress - self.target).abs() > 0.001
    }

    pub fn is_visible(&self) -> bool {
        self.target > 0.5 || self.progress > 0.001
    }

    pub fn eased(&self) -> f32 {
        let t = self.progress.clamp(0.0, 1.0);
        1.0 - (1.0 - t).powi(3)
    }

    pub fn step(&mut self, now: std::time::Instant, open_ms: f32, close_ms: f32) -> bool {
        if !self.is_animating() {
            self.progress = self.target;
            self.last_tick = None;
            return false;
        }
        let dt_ms = self
            .last_tick
            .map(|prev| now.saturating_duration_since(prev).as_secs_f32() * 1000.0)
            .unwrap_or(16.0)
            .clamp(0.0, 50.0);
        self.last_tick = Some(now);
        let dur = if self.target > self.progress {
            open_ms.max(1.0)
        } else {
            close_ms.max(1.0)
        };
        let delta = dt_ms / dur;
        if self.target > self.progress {
            self.progress = (self.progress + delta).min(self.target);
        } else {
            self.progress = (self.progress - delta).max(self.target);
        }
        if !self.is_animating() {
            self.progress = self.target;
            self.last_tick = None;
            return false;
        }
        true
    }
}

pub struct SpeedDialUiState {
    pub hit_boxes: Vec<SdHitBox>,
    pub hover_action: Option<SdHitAction>,
    pub hover_tile_id: Option<i64>,
    pub open_folder: Option<String>,
    pub rendered_folder: Option<String>,
    pub folder_anim: PopAnim,
    pub folder_renaming: bool,
    pub folder_rename_input: NativeTextInput,
    pub folder_modal_rect: (f32, f32, f32, f32),
    pub scroll_y: f32,
    pub max_scroll_y: f32,
    pub last_rect: (f32, f32, f32, f32),
    pub drag_tile: Option<SdDragState>,
    pub gesture: Option<SdGestureState>,
    pub grid_layout: SdGridLayout,
    pub root_keys: Vec<SdEntryKey>,
    pub entry_anim_pos: std::collections::HashMap<SdEntryKey, (f32, f32)>,
    pub entry_target_pos: std::collections::HashMap<SdEntryKey, (f32, f32)>,
    pub last_grid_anim_at: Option<std::time::Instant>,
    pub form_open: bool,
    pub form_anim: PopAnim,
    pub editing_id: Option<i64>,
    pub title_input: NativeTextInput,
    pub url_input: NativeTextInput,
    pub folder_input: NativeTextInput,
    pub ws_menu_open: bool,
    pub ws_anim: PopAnim,
    pub ws_new_input: NativeTextInput,
    pub focused_field: SdFormField,
    pub last_clock_minute: Option<u16>,
    pub root_shortcuts: Vec<SdHitAction>,
}

impl Default for SpeedDialUiState {
    fn default() -> Self {
        Self {
            hit_boxes: Vec::new(),
            hover_action: None,
            hover_tile_id: None,
            open_folder: None,
            rendered_folder: None,
            folder_anim: PopAnim::default(),
            folder_renaming: false,
            folder_rename_input: NativeTextInput::new("Folder name"),
            folder_modal_rect: (0.0, 0.0, 0.0, 0.0),
            scroll_y: 0.0,
            max_scroll_y: 0.0,
            last_rect: (0.0, 0.0, 0.0, 0.0),
            drag_tile: None,
            gesture: None,
            grid_layout: SdGridLayout::default(),
            root_keys: Vec::new(),
            entry_anim_pos: std::collections::HashMap::new(),
            entry_target_pos: std::collections::HashMap::new(),
            last_grid_anim_at: None,
            form_open: false,
            form_anim: PopAnim::default(),
            editing_id: None,
            title_input: NativeTextInput::new("Title (e.g. Docs)"),
            url_input: NativeTextInput::new("URL (e.g. docs.rs)"),
            folder_input: NativeTextInput::new("Folder (optional)"),
            ws_menu_open: false,
            ws_anim: PopAnim::default(),
            ws_new_input: NativeTextInput::new("New workspace…"),
            focused_field: SdFormField::None,
            last_clock_minute: None,
            root_shortcuts: Vec::new(),
        }
    }
}

impl SpeedDialUiState {
    pub fn blur_form(&mut self) {
        self.focused_field = SdFormField::None;
        self.title_input.focused = false;
        self.url_input.focused = false;
        self.folder_input.focused = false;
        self.folder_rename_input.focused = false;
        self.ws_new_input.focused = false;
    }

    pub fn focus_field(&mut self, field: SdFormField) {
        self.focused_field = field;
        self.title_input.focused = field == SdFormField::Title;
        self.url_input.focused = field == SdFormField::Url;
        self.folder_input.focused = field == SdFormField::Folder;
        self.folder_rename_input.focused = field == SdFormField::FolderRename;
        self.ws_new_input.focused = field == SdFormField::WorkspaceNew;
        if let Some(inp) = self.active_input_mut() {
            inp.caret_visible = true;
        }
    }

    pub fn active_input_mut(&mut self) -> Option<&mut NativeTextInput> {
        match self.focused_field {
            SdFormField::Title => Some(&mut self.title_input),
            SdFormField::Url => Some(&mut self.url_input),
            SdFormField::Folder => Some(&mut self.folder_input),
            SdFormField::FolderRename => Some(&mut self.folder_rename_input),
            SdFormField::WorkspaceNew => Some(&mut self.ws_new_input),
            SdFormField::None => None,
        }
    }

    pub fn start_folder_rename(&mut self) {
        if let Some(name) = self.open_folder.clone() {
            self.folder_renaming = true;
            self.folder_rename_input.set_text(&name);
            self.focus_field(SdFormField::FolderRename);
            self.folder_rename_input.select_all();
        }
    }

    pub fn cancel_folder_rename(&mut self) {
        self.folder_renaming = false;
        self.blur_form();
    }

    pub fn commit_folder_rename(&mut self) -> Option<(String, String)> {
        let old_name = self.open_folder.clone()?;
        let new_name = self.folder_rename_input.text.trim().to_string();
        self.folder_renaming = false;
        self.blur_form();
        if !new_name.is_empty() && new_name != old_name {
            self.open_folder = Some(new_name.clone());
            self.rendered_folder = Some(new_name.clone());
            Some((old_name, new_name))
        } else {
            None
        }
    }

    pub fn open_folder_popout(&mut self, name: String) {
        self.form_open = false;
        self.form_anim.snap_to(0.0);
        self.ws_menu_open = false;
        self.ws_anim.snap_to(0.0);
        self.folder_renaming = false;
        self.blur_form();
        self.open_folder = Some(name.clone());
        self.rendered_folder = Some(name);
        self.folder_anim.animate_to(1.0);
    }

    pub fn close_folder_popout(&mut self) {
        self.folder_renaming = false;
        self.blur_form();
        if self.open_folder.take().is_some() {
            self.folder_anim.animate_to(0.0);
        }
    }

    pub fn open_ws_menu(&mut self) {
        self.form_open = false;
        self.form_anim.snap_to(0.0);
        self.open_folder = None;
        self.rendered_folder = None;
        self.folder_renaming = false;
        self.folder_anim.snap_to(0.0);
        self.ws_menu_open = true;
        self.ws_new_input.set_text("");
        self.blur_form();
        self.ws_anim.animate_to(1.0);
    }

    pub fn close_ws_menu(&mut self) {
        if self.ws_menu_open {
            self.ws_menu_open = false;
            self.ws_anim.animate_to(0.0);
        }
        self.blur_form();
    }

    pub fn open_add_form(&mut self, default_folder: &str) {
        self.ws_menu_open = false;
        self.ws_anim.snap_to(0.0);
        self.open_folder = None;
        self.rendered_folder = None;
        self.folder_renaming = false;
        self.folder_anim.snap_to(0.0);
        self.editing_id = None;
        self.title_input.set_text("");
        self.url_input.set_text("");
        self.folder_input.set_text(default_folder);
        self.form_open = true;
        self.form_anim.animate_to(1.0);
        self.focus_field(SdFormField::Title);
    }

    pub fn open_edit_form(&mut self, tile: &SpeedDialTile) {
        self.ws_menu_open = false;
        self.ws_anim.snap_to(0.0);
        self.open_folder = None;
        self.rendered_folder = None;
        self.folder_renaming = false;
        self.folder_anim.snap_to(0.0);
        self.editing_id = Some(tile.id);
        self.title_input.set_text(&tile.title);
        self.url_input.set_text(&tile.url);
        self.folder_input.set_text(&tile.folder_name);
        self.form_open = true;
        self.form_anim.animate_to(1.0);
        self.focus_field(SdFormField::Title);
        self.title_input.select_all();
    }

    pub fn close_form(&mut self) {
        if self.form_open {
            self.form_open = false;
            self.form_anim.animate_to(0.0);
        }
        self.blur_form();
    }

    pub fn dismiss_transient_overlays(&mut self) {
        self.open_folder = None;
        self.rendered_folder = None;
        self.folder_renaming = false;
        self.folder_anim.snap_to(0.0);
        self.form_open = false;
        self.form_anim.snap_to(0.0);
        self.ws_menu_open = false;
        self.ws_anim.snap_to(0.0);
        self.drag_tile = None;
        self.gesture = None;
        self.blur_form();
    }

    pub fn begin_gesture(&mut self, x_dip: f32, y_dip: f32, shift: bool) {
        let (context_kind, context_url) = match self.hit_test(x_dip, y_dip) {
            Some(SdHitAction::Tile(_, url)) | Some(SdHitAction::ContinueItem(url)) => {
                ("link".to_string(), url)
            }
            _ => ("page".to_string(), String::new()),
        };
        self.gesture = Some(SdGestureState {
            last_x: x_dip,
            last_y: y_dip,
            stroke: String::new(),
            moved: false,
            shift,
            context_kind,
            context_url,
        });
    }

    pub fn update_gesture(&mut self, x_dip: f32, y_dip: f32) {
        const DEADZONE: f32 = 18.0;
        let Some(ref mut g) = self.gesture else {
            return;
        };
        let dx = x_dip - g.last_x;
        let dy = y_dip - g.last_y;
        if dx.hypot(dy) < DEADZONE {
            return;
        }
        g.moved = true;
        let dir = if dx.abs() >= dy.abs() {
            if dx > 0.0 { 'R' } else { 'L' }
        } else if dy > 0.0 {
            'D'
        } else {
            'U'
        };
        if !g.stroke.ends_with(dir) {
            g.stroke.push(dir);
        }
        g.last_x = x_dip;
        g.last_y = y_dip;
    }

    pub fn finish_gesture(&mut self, shift_now: bool) -> Option<(String, bool, String, String)> {
        let g = self.gesture.take()?;
        if g.moved && !g.stroke.is_empty() {
            Some((g.stroke, g.shift || shift_now, g.context_kind, g.context_url))
        } else {
            None
        }
    }

    pub fn begin_root_drag(&mut self, kind: SdDragKind, x_dip: f32, y_dip: f32) {
        let key = match &kind {
            SdDragKind::Tile(id) => SdEntryKey::Tile(*id),
            SdDragKind::Folder(name) => SdEntryKey::Folder(name.clone()),
        };
        let from_root_idx = self.root_keys.iter().position(|k| *k == key).unwrap_or(0);
        let (grab_offset_x, grab_offset_y) = if let Some(&(ax, ay)) = self.entry_anim_pos.get(&key) {
            (
                (x_dip - ax).clamp(0.0, self.grid_layout.tile_w.max(1.0)),
                (y_dip - ay).clamp(0.0, self.grid_layout.tile_h.max(1.0)),
            )
        } else {
            (
                self.grid_layout.tile_w * 0.5,
                self.grid_layout.tile_h * 0.5,
            )
        };
        self.drag_tile = Some(SdDragState {
            kind,
            grab_offset_x,
            grab_offset_y,
            start_x: x_dip,
            start_y: y_dip,
            cur_x: x_dip,
            cur_y: y_dip,
            active: false,
            from_root_idx,
            preview_idx: from_root_idx,
            target: SdDragTarget::Reorder(from_root_idx),
            in_folder_modal: false,
        });
    }

    pub fn update_drag_position(&mut self, x_dip: f32, y_dip: f32) {
        let Some(ref mut drag) = self.drag_tile else {
            return;
        };
        drag.cur_x = x_dip;
        drag.cur_y = y_dip;
        if !drag.active
            && ((x_dip - drag.start_x).abs() > 8.0 || (y_dip - drag.start_y).abs() > 8.0)
        {
            drag.active = true;
        }
        if drag.active && !drag.in_folder_modal {
            let drag_cx = (drag.cur_x - drag.grab_offset_x) + self.grid_layout.tile_w * 0.5;
            let drag_cy = (drag.cur_y - drag.grab_offset_y) + self.grid_layout.tile_h * 0.5;
            let (next_idx, target) = compute_drag_target(
                &self.grid_layout,
                &self.root_keys,
                &drag.kind,
                drag.preview_idx,
                drag_cx,
                drag_cy,
            );
            drag.preview_idx = next_idx;
            drag.target = target;
        }
    }

    fn grid_entries_animating(&self) -> bool {
        self.entry_target_pos.iter().any(|(k, &(tx, ty))| {
            self.entry_anim_pos
                .get(k)
                .is_some_and(|&(ax, ay)| (ax - tx).abs() >= 0.35 || (ay - ty).abs() >= 0.35)
        })
    }

    pub fn needs_animation(&self) -> bool {
        self.folder_anim.is_animating()
            || self.form_anim.is_animating()
            || self.ws_anim.is_animating()
            || self.grid_entries_animating()
    }

    pub fn step_animations(&mut self) -> bool {
        let now = std::time::Instant::now();
        let f_anim = self.folder_anim.step(now, 180.0, 130.0);
        let m_anim = self.form_anim.step(now, 180.0, 130.0);
        let w_anim = self.ws_anim.step(now, 160.0, 120.0);
        if self.open_folder.is_none() && !self.folder_anim.is_visible() {
            self.rendered_folder = None;
        }

        let mut g_anim = false;
        let dt = self
            .last_grid_anim_at
            .map(|prev| now.saturating_duration_since(prev).as_secs_f32().clamp(0.0, 0.05))
            .unwrap_or(0.016);
        let k = 1.0 - (-20.0 * dt).exp();
        for (key, &(tx, ty)) in &self.entry_target_pos {
            let entry = self.entry_anim_pos.entry(key.clone()).or_insert((tx, ty));
            let dx = tx - entry.0;
            let dy = ty - entry.1;
            if dx.abs() < 0.35 && dy.abs() < 0.35 {
                entry.0 = tx;
                entry.1 = ty;
            } else {
                entry.0 += dx * k;
                entry.1 += dy * k;
                g_anim = true;
            }
        }
        self.last_grid_anim_at = if g_anim { Some(now) } else { None };

        f_anim || m_anim || w_anim || g_anim
    }

    pub fn cycle_field(&mut self, backwards: bool) {
        let next = match (self.focused_field, backwards) {
            (SdFormField::Title, false) => SdFormField::Url,
            (SdFormField::Url, false) => SdFormField::Folder,
            (SdFormField::Folder, false) => SdFormField::Title,
            (SdFormField::Title, true) => SdFormField::Folder,
            (SdFormField::Url, true) => SdFormField::Title,
            (SdFormField::Folder, true) => SdFormField::Url,
            (SdFormField::WorkspaceNew, _) => SdFormField::WorkspaceNew,
            (SdFormField::FolderRename, _) => SdFormField::FolderRename,
            (SdFormField::None, _) => SdFormField::Title,
        };
        self.focus_field(next);
    }

    pub fn hit_test(&self, x: f32, y: f32) -> Option<SdHitAction> {
        self.hit_boxes
            .iter()
            .rev()
            .find(|hb| pt_in_rect(x, y, hb.rect))
            .map(|hb| hb.action.clone())
    }

    pub fn scroll_by(&mut self, delta_y: f32) -> bool {
        let next = (self.scroll_y + delta_y).clamp(0.0, self.max_scroll_y);
        if (next - self.scroll_y).abs() > 0.1 {
            self.scroll_y = next;
            true
        } else {
            false
        }
    }

    pub fn tick_caret_blink(&mut self) -> bool {
        if let Some(inp) = self.active_input_mut() {
            if inp.focused {
                inp.caret_visible = !inp.caret_visible;
                return true;
            }
        }
        false
    }

    pub fn filtered_suggestions<'a>(
        &self,
        suggestions: &'a [SpeedDialSuggestion],
    ) -> Vec<&'a SpeedDialSuggestion> {
        if self.editing_id.is_some() || !self.form_anim.is_visible() {
            return Vec::new();
        }
        let qt = self.title_input.text.trim().to_ascii_lowercase();
        let qu = self.url_input.text.trim().to_ascii_lowercase();
        let filter = if !qu.is_empty() { &qu } else { &qt };
        suggestions
            .iter()
            .filter(|s| {
                filter.is_empty()
                    || s.title.to_ascii_lowercase().contains(filter.as_str())
                    || s.url.to_ascii_lowercase().contains(filter.as_str())
            })
            .take(5)
            .collect()
    }
}

#[repr(C)]
#[allow(non_snake_case)]
struct WinSystemTime {
    wYear: u16,
    wMonth: u16,
    wDayOfWeek: u16,
    wDay: u16,
    wHour: u16,
    wMinute: u16,
    wSecond: u16,
    wMilliseconds: u16,
}

#[link(name = "kernel32")]
extern "system" {
    fn GetLocalTime(lp_system_time: *mut WinSystemTime);
}

fn read_local_time() -> WinSystemTime {
    let mut st = WinSystemTime {
        wYear: 2026,
        wMonth: 1,
        wDayOfWeek: 0,
        wDay: 1,
        wHour: 0,
        wMinute: 0,
        wSecond: 0,
        wMilliseconds: 0,
    };
    unsafe {
        GetLocalTime(&mut st);
    }
    st
}

pub fn current_local_minute_key() -> u16 {
    let st = read_local_time();
    st.wHour.saturating_mul(60).saturating_add(st.wMinute)
}

fn current_local_clock() -> (String, String, u16) {
    let st = read_local_time();
    let time_str = format!("{:02}:{:02}", st.wHour, st.wMinute);
    let weekday = match st.wDayOfWeek {
        0 => "Sunday",
        1 => "Monday",
        2 => "Tuesday",
        3 => "Wednesday",
        4 => "Thursday",
        5 => "Friday",
        6 => "Saturday",
        _ => "",
    };
    let month = match st.wMonth {
        1 => "Jan",
        2 => "Feb",
        3 => "Mar",
        4 => "Apr",
        5 => "May",
        6 => "Jun",
        7 => "Jul",
        8 => "Aug",
        9 => "Sep",
        10 => "Oct",
        11 => "Nov",
        12 => "Dec",
        _ => "",
    };
    let date_str = format!("{weekday}, {month} {}", st.wDay);
    let minute_key = st.wHour.saturating_mul(60).saturating_add(st.wMinute);
    (time_str, date_str, minute_key)
}

fn unix_now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn format_relative_time(ts: i64, now: i64) -> String {
    if ts <= 0 {
        return String::new();
    }
    let diff = now.saturating_sub(ts);
    if diff < 60 {
        "Just now".to_string()
    } else if diff < 3600 {
        format!("{}m ago", diff / 60)
    } else if diff < 86400 {
        format!("{}h ago", diff / 3600)
    } else if diff < 172_800 {
        "Yesterday".to_string()
    } else {
        format!("{}d ago", diff / 86400)
    }
}

pub fn tile_accent_color(host: &str) -> (u8, u8, u8) {
    let h = host.trim().to_ascii_lowercase();
    let h = h.strip_prefix("www.").unwrap_or(&h);
    match h {
        "youtube.com" | "youtu.be" | "m.youtube.com" => (239, 68, 68),
        "github.com" => (203, 213, 225),
        "reddit.com" | "old.reddit.com" => (251, 146, 60),
        "news.ycombinator.com" => (245, 158, 11),
        "linear.app" => (129, 140, 248),
        "google.com" => (96, 165, 250),
        "en.wikipedia.org" | "wikipedia.org" => (226, 232, 240),
        "docs.rs" => (52, 211, 153),
        "crates.io" => (251, 191, 36),
        "doc.rust-lang.org" => (249, 115, 22),
        "developer.mozilla.org" => (56, 189, 248),
        "x.com" | "twitter.com" => (226, 232, 240),
        "tailwindcss.com" => (56, 189, 248),
        "sqlite.org" => (96, 165, 250),
        "learn.microsoft.com" => (96, 165, 250),
        _ => {
            const PALETTE: [(u8, u8, u8); 8] = [
                (96, 165, 250),
                (129, 140, 248),
                (52, 211, 153),
                (56, 189, 248),
                (251, 191, 36),
                (251, 146, 60),
                (244, 114, 182),
                (203, 213, 225),
            ];
            let mut hash: u32 = 2166136261;
            for b in h.bytes() {
                hash ^= b as u32;
                hash = hash.wrapping_mul(16777619);
            }
            PALETTE[(hash as usize) % PALETTE.len()]
        }
    }
}

pub fn group_speed_dial_entries(tiles: &[SpeedDialTile]) -> Vec<SdRootEntry<'_>> {
    let mut entries: Vec<SdRootEntry<'_>> = Vec::new();
    let mut folder_idx: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for t in tiles {
        let fname = t.folder_name.trim();
        if !fname.is_empty() {
            if let Some(&idx) = folder_idx.get(fname) {
                if let SdRootEntry::Folder { items, .. } = &mut entries[idx] {
                    items.push(t);
                }
            } else {
                let idx = entries.len();
                folder_idx.insert(fname.to_string(), idx);
                entries.push(SdRootEntry::Folder {
                    name: fname.to_string(),
                    items: vec![t],
                });
            }
        } else {
            entries.push(SdRootEntry::Tile(t));
        }
    }
    entries
}

pub fn grid_columns_for_width(col_w: f32) -> usize {
    if col_w < 380.0 {
        2
    } else if col_w < 660.0 {
        3
    } else if col_w < 940.0 {
        4
    } else {
        5
    }
}

fn display_url(url: &str) -> &str {
    let s = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url);
    s.strip_suffix('/').unwrap_or(s)
}

fn display_host(url: &str) -> String {
    let host = crate::omnibox::extract_host(url);
    if !host.is_empty() {
        host.strip_prefix("www.").unwrap_or(&host).to_string()
    } else {
        display_url(url).to_string()
    }
}

fn draw_tile_action_buttons(
    ui: &mut SpeedDialUiState,
    ctx: &DrawCtx<'_>,
    tile_id: i64,
    dr: (f32, f32, f32, f32),
    btn_size: f32,
    hover_act: Option<&SdHitAction>,
) {
    let pad = 6.0;
    let gap = 3.0;
    let rm_r = (dr.2 - pad - btn_size, dr.1 + pad, dr.2 - pad, dr.1 + pad + btn_size);
    let ed_r = (rm_r.0 - gap - btn_size, dr.1 + pad, rm_r.0 - gap, dr.1 + pad + btn_size);
    let ed_hov = matches!(hover_act, Some(SdHitAction::TileEdit(id)) if *id == tile_id);
    let rm_hov = matches!(hover_act, Some(SdHitAction::TileRemove(id)) if *id == tile_id);

    ctx.fill_rounded(
        ed_r.0,
        ed_r.1,
        ed_r.2,
        ed_r.3,
        4.0,
        if ed_hov { rgba(255, 255, 255, 0.16) } else { rgba(12, 14, 19, 0.75) },
    );
    ctx.stroke_rounded(ed_r.0, ed_r.1, ed_r.2, ed_r.3, 4.0, rgba(255, 255, 255, 0.10), 1.0);
    ctx.draw_icon_pencil(
        (ed_r.0 + ed_r.2) * 0.5,
        (ed_r.1 + ed_r.3) * 0.5,
        if ed_hov { rgb_f(248, 250, 252) } else { rgb_f(148, 163, 184) },
    );

    ctx.fill_rounded(
        rm_r.0,
        rm_r.1,
        rm_r.2,
        rm_r.3,
        4.0,
        if rm_hov { rgba(255, 255, 255, 0.16) } else { rgba(12, 14, 19, 0.75) },
    );
    ctx.stroke_rounded(rm_r.0, rm_r.1, rm_r.2, rm_r.3, 4.0, rgba(255, 255, 255, 0.10), 1.0);
    ctx.draw_icon_close(
        (rm_r.0 + rm_r.2) * 0.5,
        (rm_r.1 + rm_r.3) * 0.5,
        (btn_size * 0.17).clamp(3.4, 4.2),
        if rm_hov { rgb_f(248, 250, 252) } else { rgb_f(148, 163, 184) },
    );

    ui.hit_boxes.push(SdHitBox {
        rect: ed_r,
        action: SdHitAction::TileEdit(tile_id),
    });
    ui.hit_boxes.push(SdHitBox {
        rect: rm_r,
        action: SdHitAction::TileRemove(tile_id),
    });
}

#[allow(clippy::too_many_arguments)]
fn draw_icon_well(
    ctx: &DrawCtx<'_>,
    rt: &ID2D1HwndRenderTarget,
    shared: &D2dShared,
    bitmaps: &mut BitmapCache,
    cx: f32,
    cy: f32,
    well_size: f32,
    radius: f32,
    host: &str,
    badge: &str,
    favicon_data: &str,
    badge_fmt: &IDWriteTextFormat,
    badge_centered: bool,
) {
    let half = well_size * 0.5;
    let wl = cx - half;
    let wt = cy - half;
    let wr = cx + half;
    let wb = cy + half;

    if !favicon_data.is_empty() {
        if let Some(bmp) = bitmaps.get_or_decode(rt, shared, favicon_data) {
            ctx.fill_rounded(wl, wt, wr, wb, radius, rgba(255, 255, 255, 0.04));
            ctx.stroke_rounded(wl, wt, wr, wb, radius, rgba(255, 255, 255, 0.08), 1.0);
            let pad = (well_size * 0.16).round().max(3.0);
            ctx.draw_bitmap(&bmp, wl + pad, wt + pad, wr - pad, wb - pad, 1.0);
            return;
        }
    }

    let (ar, ag, ab) = tile_accent_color(host);
    ctx.fill_rounded(wl, wt, wr, wb, radius, rgba(ar, ag, ab, 0.14));
    ctx.stroke_rounded(wl, wt, wr, wb, radius, rgba(ar, ag, ab, 0.22), 1.0);
    let label = if badge.is_empty() { "E" } else { badge };
    if badge_centered {
        // Formats like mono_10 already have DWRITE_TEXT_ALIGNMENT_CENTER
        ctx.draw_text(label, badge_fmt, wl, wt, wr, wb, rgb_f(ar, ag, ab));
    } else {
        ctx.draw_text_center(label, badge_fmt, wl, wt, wr, wb, rgb_f(ar, ag, ab));
    }
}

#[allow(clippy::too_many_arguments)]
pub fn paint_speed_dial(
    ui: &mut SpeedDialUiState,
    ctx: &DrawCtx<'_>,
    rt: &ID2D1HwndRenderTarget,
    shared: &D2dShared,
    bitmaps: &mut BitmapCache,
    tiles: &[SpeedDialTile],
    suggestions: &[SpeedDialSuggestion],
    closed_items: &[ContinueItem],
    recent_items: &[ContinueItem],
    workspaces: &[SdWorkspaceItem],
    workspace_name: &str,
    is_private: bool,
    content_rect: (f32, f32, f32, f32),
) {
    let (cl, ct, cr, cb) = content_rect;
    let cw = (cr - cl).max(1.0);
    let ch = (cb - ct).max(1.0);
    ui.last_rect = content_rect;
    ui.hit_boxes.clear();
    ui.root_shortcuts.clear();

    // Base Carbon Matte canvas
    ctx.fill_rect(cl, ct, cr, cb, rgb_f(12, 14, 19));

    let (clock_time, clock_date, minute_key) = current_local_clock();
    ui.last_clock_minute = Some(minute_key);
    let now_ts = unix_now_secs();

    let m = compute_speed_dial_metrics(cw, ch);
    let large = m.scale >= 1.16;
    let wrap_x = cl + (cw - m.wrap_w) * 0.5;
    let divider_w = 1.0;

    // Scaled typography
    let clock_fmt = if large {
        &shared.formats.mono_36_med
    } else {
        &shared.formats.mono_28_med
    };
    let date_fmt = if large {
        &shared.formats.ui_13
    } else {
        &shared.formats.ui_12
    };
    let tile_title_fmt = if large {
        &shared.formats.ui_13_semi
    } else {
        &shared.formats.ui_11_semi
    };
    let meta_fmt = if large {
        &shared.formats.ui_11
    } else {
        &shared.formats.ui_10_lead
    };
    let tile_badge_fmt = if large {
        &shared.formats.mono_14
    } else {
        &shared.formats.mono_12
    };
    let rail_title_fmt = if large {
        &shared.formats.ui_12_semi
    } else {
        &shared.formats.ui_11_semi
    };
    let pill_fmt = if large {
        &shared.formats.ui_12
    } else {
        &shared.formats.ui_11
    };

    let tile_w = ((m.left_w - m.gap * (m.cols as f32 - 1.0)) / m.cols as f32).max(96.0);
    let entries = group_speed_dial_entries(tiles);
    let grid_rows = entries.len().div_ceil(m.cols);
    let grid_h = if grid_rows > 0 {
        grid_rows as f32 * m.tile_h + (grid_rows as f32 - 1.0) * m.gap
    } else {
        0.0
    };

    // Validate rendered_folder still exists (keeps name alive during close animation)
    let active_folder_name: Option<String> = ui
        .open_folder
        .clone()
        .or_else(|| {
            if ui.folder_anim.is_visible() {
                ui.rendered_folder.clone()
            } else {
                None
            }
        });
    let folder_items: Vec<&SpeedDialTile> = active_folder_name
        .as_deref()
        .map(|fname| {
            tiles
                .iter()
                .filter(|t| t.folder_name.trim() == fname)
                .collect()
        })
        .unwrap_or_default();
    if ui.open_folder.is_some() && folder_items.is_empty() {
        ui.open_folder = None;
        ui.rendered_folder = None;
        ui.folder_anim.snap_to(0.0);
    }

    let clock_h = (30.0 * m.scale).round();
    let date_h = (18.0 * m.scale).round();
    let header_h = clock_h + (2.0 * m.scale).round() + date_h;
    let header_mb = (16.0 * m.scale).round();
    let add_row_mt = (10.0 * m.scale).round();
    let add_row_h = (30.0 * m.scale).round();
    let tile_radius = (8.0 * m.scale).round().min(10.0);
    let well_size = (32.0 * m.scale).round();
    let well_radius = (6.0 * m.scale).round().min(8.0);
    let action_btn_size = (20.0 * m.scale).round().min(24.0);
    let mini_size = (30.0 * m.scale).round();

    let mut left_h = header_h + header_mb + grid_h;
    if grid_h > 0.0 {
        left_h += add_row_mt;
    }
    left_h += add_row_h;

    // Rail height computation
    let shown_closed = &closed_items[..closed_items.len().min(m.max_closed)];
    let recent_limit = if shown_closed.is_empty() {
        m.max_recent_only
    } else {
        m.max_recent_with_closed
    };
    let shown_recent = &recent_items[..recent_items.len().min(recent_limit)];
    let rail_header_h = (20.0 * m.scale).round();
    let rail_row_gap = (2.0 * m.scale).round();
    let rail_group_gap = (12.0 * m.scale).round();
    let rail_icon_size = (24.0 * m.scale).round();

    let group_h = |n: usize| -> f32 {
        if n == 0 {
            0.0
        } else {
            rail_header_h + 4.0 + n as f32 * m.rail_row_h + n.saturating_sub(1) as f32 * rail_row_gap
        }
    };
    let closed_h = group_h(shown_closed.len());
    let recent_h = group_h(shown_recent.len());
    let rail_h = if shown_closed.is_empty() && shown_recent.is_empty() {
        36.0
    } else {
        let mut h = closed_h + recent_h;
        if closed_h > 0.0 && recent_h > 0.0 {
            h += rail_group_gap * 2.0 + 1.0;
        }
        h
    };

    let total_content_h = if m.two_col {
        left_h.max(rail_h)
    } else {
        left_h + 24.0 + 1.0 + 20.0 + rail_h
    };

    let avail_h = (ch - m.pad_y * 2.0).max(1.0);
    ui.max_scroll_y = (total_content_h - avail_h).max(0.0);
    ui.scroll_y = ui.scroll_y.clamp(0.0, ui.max_scroll_y);

    let start_y = if total_content_h < avail_h {
        ct + (ch - total_content_h) * 0.5
    } else {
        ct + m.pad_y - ui.scroll_y
    };

    unsafe {
        rt.PushAxisAlignedClip(
            &crate::d2d::rect_f(cl, ct, cr, cb),
            windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
        );
    }

    let folder_open = ui.open_folder.is_some() && !ui.form_open && (!ui.ws_menu_open || is_private);
    let overlay_open = ui.form_open || (ui.ws_menu_open && !is_private) || folder_open;
    let overlay_hover_act = ui.hover_action.clone();
    let hover_act = if overlay_open {
        None
    } else {
        ui.hover_action.clone()
    };
    let root_drag = ui
        .drag_tile
        .as_ref()
        .filter(|d| d.active && !d.in_folder_modal)
        .cloned();
    let root_drag_key = root_drag.as_ref().map(|d| match &d.kind {
        SdDragKind::Tile(id) => SdEntryKey::Tile(*id),
        SdDragKind::Folder(name) => SdEntryKey::Folder(name.clone()),
    });

    // --- Left Column ---
    let left_x = wrap_x;
    let mut y = start_y;

    // Header: clock + date on left, workspace pill bottom-aligned on right
    let ws_label = if is_private {
        "Private"
    } else if workspace_name.trim().is_empty() {
        "Main"
    } else {
        workspace_name.trim()
    };
    let ws_h = (22.0 * m.scale).round();
    let chevron_space = if is_private { 0.0 } else { 14.0 };
    let ws_w = (ctx.measure_text_width(ws_label, pill_fmt)
        + (16.0 * m.scale).round()
        + chevron_space)
        .clamp(46.0, 196.0);
    let ws_r = (left_x + m.left_w - ws_w, y + header_h - ws_h, left_x + m.left_w, y + header_h);
    let ws_active = ui.ws_menu_open && !is_private;
    let ws_hov = !is_private && (ws_active || hover_act.as_ref() == Some(&SdHitAction::WorkspaceBadge));

    ctx.draw_text(
        &clock_time,
        clock_fmt,
        left_x,
        y,
        (ws_r.0 - 12.0).max(left_x + 80.0),
        y + clock_h,
        rgb_f(241, 245, 249),
    );
    ctx.draw_text(
        &clock_date,
        date_fmt,
        left_x,
        y + clock_h + (2.0 * m.scale).round(),
        (ws_r.0 - 12.0).max(left_x + 80.0),
        y + header_h,
        rgb_f(124, 133, 150),
    );

    ctx.fill_rounded(
        ws_r.0,
        ws_r.1,
        ws_r.2,
        ws_r.3,
        4.0,
        if ws_hov { rgba(255, 255, 255, 0.10) } else { rgba(255, 255, 255, 0.04) },
    );
    ctx.stroke_rounded(
        ws_r.0,
        ws_r.1,
        ws_r.2,
        ws_r.3,
        4.0,
        if ws_hov { rgba(203, 213, 225, 0.30) } else { rgba(255, 255, 255, 0.07) },
        1.0,
    );
    let ws_fg = if ws_hov {
        rgb_f(238, 242, 248)
    } else {
        rgb_f(148, 163, 184)
    };
    if is_private {
        ctx.draw_text_center(
            ws_label,
            pill_fmt,
            ws_r.0 + 4.0,
            ws_r.1,
            ws_r.2 - 4.0,
            ws_r.3,
            ws_fg,
        );
    } else {
        ctx.draw_text(
            ws_label,
            pill_fmt,
            ws_r.0 + (8.0 * m.scale).round(),
            ws_r.1,
            ws_r.2 - 18.0,
            ws_r.3,
            ws_fg,
        );
        ctx.draw_icon_chevron_down(ws_r.2 - 10.5, (ws_r.1 + ws_r.3) * 0.5 + 0.5, ws_fg);
        ui.hit_boxes.push(SdHitBox {
            rect: ws_r,
            action: SdHitAction::WorkspaceBadge,
        });
    }

    y += header_h + header_mb;

    // Symmetrical Tile / Folder Grid with 2D glide animations & merge-to-folder drag
    let prev_layout = ui.grid_layout;
    let new_layout = SdGridLayout {
        x0: left_x,
        y0: y,
        tile_w,
        tile_h: m.tile_h,
        gap: m.gap,
        cols: m.cols,
        count: entries.len(),
    };
    let resize_snap = prev_layout.count > 0
        && ((prev_layout.tile_w - tile_w).abs() > 1.0
            || prev_layout.cols != m.cols
            || (prev_layout.x0 - left_x).abs() > 2.0);
    ui.grid_layout = new_layout;

    // Update base root keys
    ui.root_keys = entries
        .iter()
        .map(|e| match e {
            SdRootEntry::Tile(t) => SdEntryKey::Tile(t.id),
            SdRootEntry::Folder { name, .. } => SdEntryKey::Folder(name.clone()),
        })
        .collect();

    // Build visual display order (moves non-dragged entries out of the dragged item's preview slot)
    let mut display_indices: Vec<usize> = (0..entries.len()).collect();
    if let (Some(ref rd), Some(ref dk)) = (&root_drag, &root_drag_key) {
        if let Some(pos) = display_indices.iter().position(|&i| ui.root_keys[i] == *dk) {
            let orig = display_indices.remove(pos);
            let ins = rd.preview_idx.min(display_indices.len());
            display_indices.insert(ins, orig);
        }
    }

    // Update target positions and prune removed entries
    ui.entry_target_pos.clear();
    let mut root_anim_dirty = false;
    for (slot_idx, &entry_idx) in display_indices.iter().enumerate() {
        let col = slot_idx % m.cols;
        let row = slot_idx / m.cols;
        let tx = left_x + col as f32 * (tile_w + m.gap);
        let ty = y + row as f32 * (m.tile_h + m.gap);
        let key = ui.root_keys[entry_idx].clone();
        ui.entry_target_pos.insert(key.clone(), (tx, ty));
        let cur = ui.entry_anim_pos.entry(key).or_insert((tx, ty));
        if resize_snap {
            *cur = (tx, ty);
        } else if (cur.0 - tx).abs() >= 0.35 || (cur.1 - ty).abs() >= 0.35 {
            root_anim_dirty = true;
        }
    }
    ui.entry_anim_pos.retain(|k, _| ui.entry_target_pos.contains_key(k));
    if root_anim_dirty && ui.last_grid_anim_at.is_none() {
        ui.last_grid_anim_at = Some(std::time::Instant::now());
    }

    // Record 1-9 root shortcuts in logical base order
    for entry in entries.iter().take(9) {
        match entry {
            SdRootEntry::Tile(t) => ui.root_shortcuts.push(SdHitAction::Tile(t.id, t.url.clone())),
            SdRootEntry::Folder { name, .. } => ui.root_shortcuts.push(SdHitAction::Folder(name.clone())),
        }
    }

    // Draw subtle drop placeholder when dragging for reorder
    if let Some(ref rd) = root_drag {
        if let SdDragTarget::Reorder(slot_idx) = rd.target {
            if slot_idx < entries.len() {
                let col = slot_idx % m.cols;
                let row = slot_idx / m.cols;
                let px = left_x + col as f32 * (tile_w + m.gap);
                let py = y + row as f32 * (m.tile_h + m.gap);
                ctx.fill_rounded(
                    px,
                    py,
                    px + tile_w,
                    py + m.tile_h,
                    tile_radius,
                    rgba(147, 197, 253, 0.06),
                );
                ctx.stroke_rounded(
                    px,
                    py,
                    px + tile_w,
                    py + m.tile_h,
                    tile_radius,
                    rgba(147, 197, 253, 0.32),
                    1.0,
                );
            }
        }
    }

    let draw_entry_visual = |bitmaps: &mut BitmapCache,
                             entry: &SdRootEntry<'_>,
                             dr: (f32, f32, f32, f32),
                             shortcut_lbl: Option<&str>,
                             is_hovered: bool,
                             is_open: bool,
                             merge_pill: Option<&str>,
                             elevated: bool| {
        let bg = if merge_pill.is_some() {
            rgb_f(28, 36, 54)
        } else if is_hovered || is_open || elevated {
            rgb_f(27, 32, 45)
        } else {
            rgb_f(20, 23, 32)
        };
        let border = if merge_pill.is_some() {
            rgb_f(147, 197, 253)
        } else if elevated {
            rgba(203, 213, 225, 0.44)
        } else if is_hovered || is_open {
            rgba(203, 213, 225, 0.34)
        } else {
            rgba(255, 255, 255, 0.08)
        };
        let bw = if merge_pill.is_some() { 1.8 } else { 1.0 };

        if elevated {
            ctx.fill_rounded(
                dr.0 - 3.0,
                dr.1 + 1.0,
                dr.2 + 3.0,
                dr.3 + 8.0,
                tile_radius + 2.0,
                rgba(0, 0, 0, 0.34),
            );
        }
        ctx.fill_rounded(dr.0, dr.1, dr.2, dr.3, tile_radius, bg);
        ctx.stroke_rounded(dr.0, dr.1, dr.2, dr.3, tile_radius, border, bw);

        if let Some(sc) = shortcut_lbl {
            ctx.draw_text(
                sc,
                &shared.formats.mono_10,
                dr.0 + 4.0,
                dr.1 + 3.0,
                dr.0 + 18.0,
                dr.1 + 17.0,
                if is_hovered || is_open { rgb_f(143, 152, 168) } else { rgb_f(78, 88, 107) },
            );
        }

        let cx = (dr.0 + dr.2) * 0.5;
        let icon_cy = dr.1 + (m.tile_h * 0.34).round();
        let title_top = dr.1 + (m.tile_h * 0.58).round();
        let title_bot = dr.1 + (m.tile_h * 0.77).round();
        let host_bot = dr.1 + (m.tile_h * 0.93).round();

        match entry {
            SdRootEntry::Tile(t) => {
                let host = display_host(&t.url);
                draw_icon_well(
                    ctx,
                    rt,
                    shared,
                    bitmaps,
                    cx,
                    icon_cy,
                    well_size,
                    well_radius,
                    &host,
                    &t.badge,
                    &t.favicon_data,
                    tile_badge_fmt,
                    false,
                );
                ctx.draw_text_center(
                    &t.title,
                    tile_title_fmt,
                    dr.0 + 8.0,
                    title_top,
                    dr.2 - 8.0,
                    title_bot,
                    rgb_f(238, 242, 248),
                );
                if let Some(pill) = merge_pill {
                    let pw = (ctx.measure_text_width(pill, &shared.formats.ui_10_lead) + 14.0).max(52.0);
                    let pr = (cx - pw * 0.5, title_bot + 1.0, cx + pw * 0.5, host_bot + 2.0);
                    ctx.fill_rounded(pr.0, pr.1, pr.2, pr.3, 6.0, rgba(96, 165, 250, 0.22));
                    ctx.stroke_rounded(pr.0, pr.1, pr.2, pr.3, 6.0, rgba(147, 197, 253, 0.55), 1.0);
                    ctx.draw_text_center(
                        pill,
                        &shared.formats.ui_10_lead,
                        pr.0,
                        pr.1,
                        pr.2,
                        pr.3,
                        rgb_f(191, 219, 254),
                    );
                } else {
                    ctx.draw_text_center(
                        &host,
                        meta_fmt,
                        dr.0 + 8.0,
                        title_bot,
                        dr.2 - 8.0,
                        host_bot,
                        rgb_f(98, 109, 130),
                    );
                }
            }
            SdRootEntry::Folder { name, items } => {
                let mini_l = cx - mini_size * 0.5;
                let mini_t = icon_cy - mini_size * 0.5;
                let mini_pad = (mini_size * 0.083).max(2.0);
                let mini_gap = mini_pad;
                let cell_s = (mini_size - mini_pad * 2.0 - mini_gap) * 0.5;
                ctx.fill_rounded(
                    mini_l,
                    mini_t,
                    mini_l + mini_size,
                    mini_t + mini_size,
                    (5.0 * m.scale).round().min(7.0),
                    rgba(255, 255, 255, 0.05),
                );
                for (mi, it) in items.iter().take(4).enumerate() {
                    let mc = (mi % 2) as f32;
                    let mr = (mi / 2) as f32;
                    let cell_l = mini_l + mini_pad + mc * (cell_s + mini_gap);
                    let cell_t = mini_t + mini_pad + mr * (cell_s + mini_gap);
                    let ih = display_host(&it.url);
                    let (ar, ag, ab) = tile_accent_color(&ih);
                    let mut drew = false;
                    if !it.favicon_data.is_empty() {
                        if let Some(bmp) = bitmaps.get_or_decode(rt, shared, &it.favicon_data) {
                            ctx.fill_rounded(cell_l, cell_t, cell_l + cell_s, cell_t + cell_s, 2.0, rgba(255, 255, 255, 0.06));
                            ctx.draw_bitmap(&bmp, cell_l + 1.0, cell_t + 1.0, cell_l + cell_s - 1.0, cell_t + cell_s - 1.0, 1.0);
                            drew = true;
                        }
                    }
                    if !drew {
                        ctx.fill_rounded(cell_l, cell_t, cell_l + cell_s, cell_t + cell_s, 2.0, rgba(ar, ag, ab, 0.16));
                        let ch: String = if it.badge.is_empty() {
                            "E".to_string()
                        } else {
                            it.badge.chars().take(1).collect()
                        };
                        ctx.draw_text(
                            &ch,
                            &shared.formats.mono_10,
                            cell_l,
                            cell_t,
                            cell_l + cell_s,
                            cell_t + cell_s,
                            rgb_f(ar, ag, ab),
                        );
                    }
                }
                ctx.draw_text_center(
                    name,
                    tile_title_fmt,
                    dr.0 + 8.0,
                    title_top,
                    dr.2 - 8.0,
                    title_bot,
                    rgb_f(238, 242, 248),
                );
                if let Some(pill) = merge_pill {
                    let pw = (ctx.measure_text_width(pill, &shared.formats.ui_10_lead) + 14.0).max(46.0);
                    let pr = (cx - pw * 0.5, title_bot + 1.0, cx + pw * 0.5, host_bot + 2.0);
                    ctx.fill_rounded(pr.0, pr.1, pr.2, pr.3, 6.0, rgba(96, 165, 250, 0.22));
                    ctx.stroke_rounded(pr.0, pr.1, pr.2, pr.3, 6.0, rgba(147, 197, 253, 0.55), 1.0);
                    ctx.draw_text_center(
                        pill,
                        &shared.formats.ui_10_lead,
                        pr.0,
                        pr.1,
                        pr.2,
                        pr.3,
                        rgb_f(191, 219, 254),
                    );
                } else {
                    let count_lbl = if items.len() == 1 {
                        "1 site".to_string()
                    } else {
                        format!("{} sites", items.len())
                    };
                    ctx.draw_text_center(
                        &count_lbl,
                        meta_fmt,
                        dr.0 + 8.0,
                        title_bot,
                        dr.2 - 8.0,
                        host_bot,
                        rgb_f(98, 109, 130),
                    );
                }
            }
        }
    };

    // Draw all non-dragged root entries at their animated positions
    let mut dragged_entry_ref: Option<&SdRootEntry<'_>> = None;
    for (base_idx, entry) in entries.iter().enumerate() {
        let key = &ui.root_keys[base_idx];
        if root_drag_key.as_ref() == Some(key) {
            dragged_entry_ref = Some(entry);
            continue;
        }
        let &(tx, ty) = ui.entry_target_pos.get(key).unwrap_or(&(left_x, y));
        let &(ax, ay) = ui.entry_anim_pos.get(key).unwrap_or(&(tx, ty));
        let target_rect = (tx, ty, tx + tile_w, ty + m.tile_h);
        let shortcut_lbl = (base_idx < 9).then(|| (base_idx + 1).to_string());

        let merge_pill = root_drag.as_ref().and_then(|rd| match (&rd.target, entry) {
            (SdDragTarget::MergeTile(tid), SdRootEntry::Tile(t)) if *tid == t.id => Some("New folder"),
            (SdDragTarget::AddToFolder(fnm), SdRootEntry::Folder { name, .. }) if fnm == name => Some("+ Add"),
            _ => None,
        });

        match entry {
            SdRootEntry::Tile(t) => {
                let is_hovered = !overlay_open
                    && root_drag.is_none()
                    && (ui.hover_tile_id == Some(t.id)
                        || matches!(hover_act.as_ref(), Some(SdHitAction::Tile(id, _)) if *id == t.id)
                        || matches!(hover_act.as_ref(), Some(SdHitAction::TileEdit(id)) if *id == t.id)
                        || matches!(hover_act.as_ref(), Some(SdHitAction::TileRemove(id)) if *id == t.id));
                let lift = if is_hovered { -1.5 } else { 0.0 };
                let dr = (ax, ay + lift, ax + tile_w, ay + m.tile_h + lift);
                if merge_pill.is_some() {
                    crate::d2d::with_popout_transform(
                        rt,
                        1.0,
                        1.045,
                        (dr.0 + dr.2) * 0.5,
                        (dr.1 + dr.3) * 0.5,
                        0.0,
                        dr,
                        || {
                            draw_entry_visual(
                                bitmaps,
                                entry,
                                dr,
                                shortcut_lbl.as_deref(),
                                is_hovered,
                                false,
                                merge_pill,
                                false,
                            );
                        },
                    );
                } else {
                    draw_entry_visual(
                        bitmaps,
                        entry,
                        dr,
                        shortcut_lbl.as_deref(),
                        is_hovered,
                        false,
                        None,
                        false,
                    );
                }
                ui.hit_boxes.push(SdHitBox {
                    rect: target_rect,
                    action: SdHitAction::Tile(t.id, t.url.clone()),
                });
                if t.id > 0 && is_hovered {
                    draw_tile_action_buttons(ui, ctx, t.id, dr, action_btn_size, hover_act.as_ref());
                }
            }
            SdRootEntry::Folder { name, .. } => {
                let is_hovered = !overlay_open
                    && root_drag.is_none()
                    && matches!(hover_act.as_ref(), Some(SdHitAction::Folder(n)) if n == name);
                let is_open = ui.open_folder.as_deref() == Some(name.as_str());
                let lift = if is_hovered { -1.5 } else { 0.0 };
                let dr = (ax, ay + lift, ax + tile_w, ay + m.tile_h + lift);
                if merge_pill.is_some() {
                    crate::d2d::with_popout_transform(
                        rt,
                        1.0,
                        1.045,
                        (dr.0 + dr.2) * 0.5,
                        (dr.1 + dr.3) * 0.5,
                        0.0,
                        dr,
                        || {
                            draw_entry_visual(
                                bitmaps,
                                entry,
                                dr,
                                shortcut_lbl.as_deref(),
                                is_hovered,
                                is_open,
                                merge_pill,
                                false,
                            );
                        },
                    );
                } else {
                    draw_entry_visual(
                        bitmaps,
                        entry,
                        dr,
                        shortcut_lbl.as_deref(),
                        is_hovered,
                        is_open,
                        None,
                        false,
                    );
                }
                ui.hit_boxes.push(SdHitBox {
                    rect: target_rect,
                    action: SdHitAction::Folder(name.clone()),
                });
            }
        }
    }

    y += grid_h;
    if grid_h > 0.0 {
        y += add_row_mt;
    }

    // Below-grid centered "+ Add Tile" quiet action row
    {
        let add_lbl = "+ Add Tile";
        let add_w = (ctx.measure_text_width(add_lbl, pill_fmt) + (24.0 * m.scale).round()).max(88.0);
        let add_l = left_x + (m.left_w - add_w) * 0.5;
        let add_r = (add_l, y, add_l + add_w, y + add_row_h);
        let is_hov = hover_act.as_ref() == Some(&SdHitAction::AddTile);
        if is_hov {
            ctx.fill_rounded(add_r.0, add_r.1, add_r.2, add_r.3, 6.0, rgba(255, 255, 255, 0.05));
            ctx.stroke_rounded(add_r.0, add_r.1, add_r.2, add_r.3, 6.0, rgba(255, 255, 255, 0.08), 1.0);
        }
        ctx.draw_text_center(
            add_lbl,
            pill_fmt,
            add_r.0,
            add_r.1,
            add_r.2,
            add_r.3,
            if is_hov { rgb_f(238, 242, 248) } else { rgb_f(124, 133, 150) },
        );
        ui.hit_boxes.push(SdHitBox {
            rect: add_r,
            action: SdHitAction::AddTile,
        });
    }

    // --- Divider & Right Continue Rail ---
    let (rail_x, mut ry) = if m.two_col {
        let div_x = left_x + m.left_w + m.col_gap;
        let div_h = left_h.max(rail_h).max((256.0 * m.scale).round());
        ctx.draw_line(
            div_x + 0.5,
            start_y,
            div_x + 0.5,
            start_y + div_h,
            rgba(255, 255, 255, 0.07),
            1.0,
        );
        (div_x + divider_w + m.col_gap, start_y)
    } else {
        let div_y = start_y + left_h + 24.0;
        ctx.draw_line(
            wrap_x,
            div_y + 0.5,
            wrap_x + m.wrap_w,
            div_y + 0.5,
            rgba(255, 255, 255, 0.07),
            1.0,
        );
        (wrap_x, div_y + 21.0)
    };

    if shown_closed.is_empty() && shown_recent.is_empty() {
        let empty_msg = if is_private {
            "Private session"
        } else {
            "Recent pages appear here"
        };
        ctx.draw_text(
            empty_msg,
            pill_fmt,
            rail_x + 4.0,
            ry + 4.0,
            rail_x + m.rail_w,
            ry + 28.0,
            rgb_f(92, 102, 122),
        );
    } else {
        let draw_rail_row = |ui: &mut SpeedDialUiState,
                             bitmaps: &mut BitmapCache,
                             item: &ContinueItem,
                             top: f32| {
            let rr = (rail_x, top, rail_x + m.rail_w, top + m.rail_row_h);
            let is_hov = matches!(
                hover_act.as_ref(),
                Some(SdHitAction::ContinueItem(u)) if u == &item.url
            );
            if is_hov {
                ctx.fill_rounded(rr.0, rr.1, rr.2, rr.3, 6.0, rgb_f(22, 26, 38));
                ctx.stroke_rounded(rr.0, rr.1, rr.2, rr.3, 6.0, rgba(255, 255, 255, 0.08), 1.0);
            }
            let host = if item.host.is_empty() {
                display_host(&item.url)
            } else {
                item.host.clone()
            };
            let badge = if item.badge.is_empty() { "E" } else { item.badge.as_str() };
            let icon_half = rail_icon_size * 0.5;
            let icon_cx = rr.0 + 8.0 + icon_half;
            let icon_cy = (rr.1 + rr.3) * 0.5;
            draw_icon_well(
                ctx,
                rt,
                shared,
                bitmaps,
                icon_cx,
                icon_cy,
                rail_icon_size,
                4.0,
                &host,
                badge,
                &item.favicon_data,
                &shared.formats.mono_10,
                true,
            );

            let txt_l = rr.0 + 8.0 + rail_icon_size + 10.0;
            let title = if item.title.trim().is_empty() {
                host.as_str()
            } else {
                item.title.trim()
            };
            ctx.draw_text(
                title,
                rail_title_fmt,
                txt_l,
                rr.1 + (m.rail_row_h * 0.12).round(),
                rr.2 - 8.0,
                rr.1 + (m.rail_row_h * 0.52).round(),
                rgb_f(226, 232, 240),
            );
            let rel = format_relative_time(item.timestamp, now_ts);
            let meta = if rel.is_empty() {
                host
            } else {
                format!("{host} · {rel}")
            };
            ctx.draw_text(
                &meta,
                meta_fmt,
                txt_l,
                rr.1 + (m.rail_row_h * 0.52).round(),
                rr.2 - 8.0,
                rr.1 + (m.rail_row_h * 0.88).round(),
                rgb_f(98, 109, 130),
            );
            ui.hit_boxes.push(SdHitBox {
                rect: rr,
                action: SdHitAction::ContinueItem(item.url.clone()),
            });
        };

        if !shown_closed.is_empty() {
            ctx.draw_text(
                "RECENTLY CLOSED",
                meta_fmt,
                rail_x + 4.0,
                ry,
                rail_x + m.rail_w - 86.0,
                ry + rail_header_h,
                rgb_f(92, 102, 122),
            );
            let hint = "Ctrl+Shift+T";
            let hw = ctx.measure_text_width(hint, &shared.formats.mono_10);
            ctx.draw_text(
                hint,
                &shared.formats.mono_10,
                rail_x + m.rail_w - hw - 4.0,
                ry,
                rail_x + m.rail_w,
                ry + rail_header_h,
                rgb_f(82, 91, 110),
            );
            ry += rail_header_h + 4.0;
            for (i, item) in shown_closed.iter().enumerate() {
                draw_rail_row(ui, bitmaps, item, ry);
                ry += m.rail_row_h + if i + 1 < shown_closed.len() { rail_row_gap } else { 0.0 };
            }
        }

        if !shown_closed.is_empty() && !shown_recent.is_empty() {
            ry += rail_group_gap;
            ctx.draw_line(
                rail_x,
                ry + 0.5,
                rail_x + m.rail_w,
                ry + 0.5,
                rgba(255, 255, 255, 0.06),
                1.0,
            );
            ry += 1.0 + rail_group_gap;
        }

        if !shown_recent.is_empty() {
            ctx.draw_text(
                "RECENT",
                meta_fmt,
                rail_x + 4.0,
                ry,
                rail_x + m.rail_w - 4.0,
                ry + rail_header_h,
                rgb_f(92, 102, 122),
            );
            ry += rail_header_h + 4.0;
            for (i, item) in shown_recent.iter().enumerate() {
                draw_rail_row(ui, bitmaps, item, ry);
                ry += m.rail_row_h + if i + 1 < shown_recent.len() { rail_row_gap } else { 0.0 };
            }
        }
    }

    // Draw floating dragged tile/folder above grid & rail (before pop-out modals)
    if let (Some(ref rd), Some(dragged_entry)) = (&root_drag, dragged_entry_ref) {
        let dl = rd.cur_x - rd.grab_offset_x;
        let dt = rd.cur_y - rd.grab_offset_y;
        let dr = (dl, dt, dl + tile_w, dt + m.tile_h);
        let is_merging = matches!(
            rd.target,
            SdDragTarget::MergeTile(_) | SdDragTarget::AddToFolder(_)
        );
        let scale = if is_merging { 0.88 } else { 1.04 };
        crate::d2d::with_popout_transform(
            rt,
            0.92,
            scale,
            (dr.0 + dr.2) * 0.5,
            (dr.1 + dr.3) * 0.5,
            0.0,
            dr,
            || {
                draw_entry_visual(
                    bitmaps,
                    dragged_entry,
                    dr,
                    None,
                    false,
                    false,
                    None,
                    true,
                );
            },
        );
    }

    // --- Centered Folder Pop-Out Modal ---
    if ui.folder_anim.is_visible() && !folder_items.is_empty() {
        if let Some(fname) = active_folder_name {
            let ease = ui.folder_anim.eased();
            let interactive = ui.open_folder.is_some();
            if interactive {
                ui.root_shortcuts.clear();
                for t in folder_items.iter().take(9) {
                    ui.root_shortcuts.push(SdHitAction::Tile(t.id, t.url.clone()));
                }
            }

            ctx.fill_rect(cl, ct, cr, cb, rgba(6, 8, 12, 0.68 * ease));
            if interactive {
                ui.hit_boxes.push(SdHitBox {
                    rect: content_rect,
                    action: SdHitAction::FolderBackdrop,
                });
            }

            let modal_w = (cw - 32.0)
                .clamp(280.0, (580.0 * m.scale).round().min(720.0));
            let pad = (18.0 * m.scale).round().min(22.0);
            let inner_w = modal_w - pad * 2.0;
            let f_cols = if modal_w < 360.0 {
                1
            } else if modal_w < 560.0 {
                2
            } else {
                3
            };
            let f_card_h = (68.0 * m.scale).round();
            let f_rows = folder_items.len().div_ceil(f_cols);
            let f_grid_h = f_rows as f32 * f_card_h + f_rows.saturating_sub(1) as f32 * m.gap;
            let header_row_h = 28.0;
            let modal_h = pad + header_row_h + 14.0 + f_grid_h + pad;
            let ml = cl + (cw - modal_w) * 0.5;
            let mt = (ct + (ch - modal_h) * 0.5).max(ct + 16.0);
            let mr = ml + modal_w;
            let mb = mt + modal_h;
            ui.folder_modal_rect = (ml, mt, mr, mb);
            let folder_drag = ui
                .drag_tile
                .as_ref()
                .filter(|d| d.active && d.in_folder_modal)
                .cloned();
            let drag_outside_folder = folder_drag
                .as_ref()
                .is_some_and(|d| !pt_in_rect(d.cur_x, d.cur_y, ui.folder_modal_rect));
            let dragged_folder_tile = folder_drag.as_ref().and_then(|d| match d.kind {
                SdDragKind::Tile(id) => folder_items.iter().copied().find(|t| t.id == id),
                _ => None,
            });

            crate::d2d::with_popout_transform(
                rt,
                ease,
                0.93 + 0.07 * ease,
                (ml + mr) * 0.5,
                (mt + mb) * 0.5,
                (1.0 - ease) * 10.0,
                (ml, mt, mr, mb),
                || {
                    ctx.fill_rounded(ml - 4.0, mt - 1.0, mr + 4.0, mb + 7.0, 12.0, rgba(0, 0, 0, 0.30));
                    ctx.fill_rounded(ml, mt, mr, mb, 10.0, rgb_f(20, 24, 35));
                    ctx.stroke_rounded(
                        ml,
                        mt,
                        mr,
                        mb,
                        10.0,
                        if drag_outside_folder {
                            rgba(96, 165, 250, 0.55)
                        } else {
                            rgba(255, 255, 255, 0.14)
                        },
                        if drag_outside_folder { 1.5 } else { 1.0 },
                    );
                    if interactive {
                        ui.hit_boxes.push(SdHitBox {
                            rect: (ml, mt, mr, mb),
                            action: SdHitAction::FolderModalBody,
                        });
                    }

                    // Header: folder name + site count on left, "+ Add" pill + close "×" on right
                    let close_r = (mr - pad - 24.0, mt + pad + 2.0, mr - pad, mt + pad + 26.0);
                    let close_hov = interactive && overlay_hover_act.as_ref() == Some(&SdHitAction::FolderClose);
                    if close_hov {
                        ctx.fill_rounded(close_r.0, close_r.1, close_r.2, close_r.3, 5.0, rgba(255, 255, 255, 0.10));
                    }
                    ctx.draw_icon_close(
                        (close_r.0 + close_r.2) * 0.5,
                        (close_r.1 + close_r.3) * 0.5,
                        4.2,
                        if close_hov { rgb_f(248, 250, 252) } else { rgb_f(148, 163, 184) },
                    );
                    if interactive {
                        ui.hit_boxes.push(SdHitBox {
                            rect: close_r,
                            action: SdHitAction::FolderClose,
                        });
                    }

                    let add_lbl = "+ Add";
                    let add_w = (ctx.measure_text_width(add_lbl, pill_fmt) + 18.0).max(52.0);
                    let add_r = (close_r.0 - 8.0 - add_w, mt + pad + 2.0, close_r.0 - 8.0, mt + pad + 26.0);
                    let add_hov = interactive && overlay_hover_act.as_ref() == Some(&SdHitAction::AddTile);
                    ctx.fill_rounded(
                        add_r.0,
                        add_r.1,
                        add_r.2,
                        add_r.3,
                        5.0,
                        if add_hov { rgba(255, 255, 255, 0.10) } else { rgba(255, 255, 255, 0.04) },
                    );
                    ctx.stroke_rounded(
                        add_r.0,
                        add_r.1,
                        add_r.2,
                        add_r.3,
                        5.0,
                        if add_hov { rgba(255, 255, 255, 0.22) } else { rgba(255, 255, 255, 0.10) },
                        1.0,
                    );
                    ctx.draw_text_center(
                        add_lbl,
                        pill_fmt,
                        add_r.0,
                        add_r.1,
                        add_r.2,
                        add_r.3,
                        if add_hov { rgb_f(248, 250, 252) } else { rgb_f(203, 213, 225) },
                    );
                    if interactive {
                        ui.hit_boxes.push(SdHitBox {
                            rect: add_r,
                            action: SdHitAction::AddTile,
                        });
                    }

                    if ui.folder_renaming && interactive {
                        let save_w = 52.0;
                        let inp_w = (add_r.0 - ml - pad - save_w - 16.0).max(80.0);
                        let inp_r = (ml + pad, mt + pad, ml + pad + inp_w, mt + pad + header_row_h);
                        let save_r = (inp_r.2 + 6.0, mt + pad + 1.0, inp_r.2 + 6.0 + save_w, mt + pad + header_row_h - 1.0);
                        let inp_foc = ui.focused_field == SdFormField::FolderRename;
                        ctx.fill_rounded(inp_r.0, inp_r.1, inp_r.2, inp_r.3, 5.0, rgb_f(12, 14, 19));
                        ctx.stroke_rounded(
                            inp_r.0,
                            inp_r.1,
                            inp_r.2,
                            inp_r.3,
                            5.0,
                            if inp_foc { rgba(203, 213, 225, 0.55) } else { rgba(255, 255, 255, 0.14) },
                            1.0,
                        );
                        ui.folder_rename_input.draw(
                            ctx,
                            &shared.formats.ui_13_semi,
                            (inp_r.0 + 8.0, inp_r.1, inp_r.2 - 8.0, inp_r.3),
                            TextInputColors {
                                placeholder: rgb_f(92, 102, 122),
                                caret: rgb_f(248, 250, 252),
                                ..TextInputColors::DEFAULT_DARK
                            },
                        );
                        ui.hit_boxes.push(SdHitBox {
                            rect: inp_r,
                            action: SdHitAction::FolderRenameInput,
                        });
                        let save_hov = overlay_hover_act.as_ref() == Some(&SdHitAction::FolderRenameSubmit);
                        ctx.fill_rounded(
                            save_r.0,
                            save_r.1,
                            save_r.2,
                            save_r.3,
                            5.0,
                            if save_hov { rgb_f(241, 245, 249) } else { rgb_f(226, 232, 240) },
                        );
                        ctx.draw_text_center(
                            "Save",
                            pill_fmt,
                            save_r.0,
                            save_r.1,
                            save_r.2,
                            save_r.3,
                            rgb_f(9, 10, 13),
                        );
                        ui.hit_boxes.push(SdHitBox {
                            rect: save_r,
                            action: SdHitAction::FolderRenameSubmit,
                        });
                    } else {
                        let name_w = ctx.measure_text_width(&fname, &shared.formats.ui_13_semi);
                        let max_title_r = (add_r.0 - 12.0).max(ml + pad + 40.0);
                        let pill_r = (
                            ml + pad - 4.0,
                            mt + pad,
                            (ml + pad + name_w + 22.0).min(max_title_r),
                            mt + pad + header_row_h,
                        );
                        let title_hov = interactive
                            && overlay_hover_act.as_ref() == Some(&SdHitAction::FolderRenameStart);
                        if title_hov {
                            ctx.fill_rounded(pill_r.0, pill_r.1, pill_r.2, pill_r.3, 5.0, rgba(255, 255, 255, 0.06));
                        }
                        ctx.draw_text(
                            &fname,
                            &shared.formats.ui_13_semi,
                            ml + pad,
                            mt + pad,
                            (pill_r.2 - 18.0).max(ml + pad + 16.0),
                            mt + pad + header_row_h,
                            rgb_f(241, 245, 249),
                        );
                        ctx.draw_icon_pencil(
                            pill_r.2 - 9.0,
                            (pill_r.1 + pill_r.3) * 0.5,
                            if title_hov { rgb_f(226, 232, 240) } else { rgb_f(102, 112, 133) },
                        );
                        if interactive {
                            ui.hit_boxes.push(SdHitBox {
                                rect: pill_r,
                                action: SdHitAction::FolderRenameStart,
                            });
                        }
                        let cnt_str = if folder_items.len() == 1 {
                            "1 site".to_string()
                        } else {
                            format!("{} sites", folder_items.len())
                        };
                        if pill_r.2 + 8.0 < add_r.0 - 12.0 {
                            ctx.draw_text(
                                &cnt_str,
                                pill_fmt,
                                pill_r.2 + 8.0,
                                mt + pad,
                                add_r.0 - 12.0,
                                mt + pad + header_row_h,
                                rgb_f(102, 112, 133),
                            );
                        }
                    }

                    // Horizontal tile cards grid inside pop-out
                    let f_cw = ((inner_w - m.gap * (f_cols as f32 - 1.0)) / f_cols as f32).max(110.0);
                    let fy0 = mt + pad + header_row_h + 14.0;
                    let f_well = (30.0 * m.scale).round();
                    let f_badge_fmt = if large {
                        &shared.formats.mono_12
                    } else {
                        &shared.formats.mono_10
                    };
                    for (idx, t) in folder_items.iter().enumerate() {
                        let col = idx % f_cols;
                        let row = idx / f_cols;
                        let tx = ml + pad + col as f32 * (f_cw + m.gap);
                        let ty = fy0 + row as f32 * (f_card_h + m.gap);
                        let rect = (tx, ty, tx + f_cw, ty + f_card_h);

                        let is_hovered = interactive
                            && (ui.hover_tile_id == Some(t.id)
                                || matches!(overlay_hover_act.as_ref(), Some(SdHitAction::Tile(id, _)) if *id == t.id)
                                || matches!(overlay_hover_act.as_ref(), Some(SdHitAction::TileEdit(id)) if *id == t.id)
                                || matches!(overlay_hover_act.as_ref(), Some(SdHitAction::TileRemove(id)) if *id == t.id));
                        let lift = if is_hovered { -1.0 } else { 0.0 };
                        let dr = (rect.0, rect.1 + lift, rect.2, rect.3 + lift);
                        let is_drag_src = folder_drag
                            .as_ref()
                            .is_some_and(|d| matches!(d.kind, SdDragKind::Tile(id) if id == t.id));

                        ctx.fill_rounded(
                            dr.0,
                            dr.1,
                            dr.2,
                            dr.3,
                            7.0,
                            if is_drag_src {
                                rgba(16, 19, 27, 0.35)
                            } else if is_hovered {
                                rgb_f(27, 32, 45)
                            } else {
                                rgb_f(16, 19, 27)
                            },
                        );
                        ctx.stroke_rounded(
                            dr.0,
                            dr.1,
                            dr.2,
                            dr.3,
                            7.0,
                            if is_drag_src {
                                rgba(255, 255, 255, 0.12)
                            } else if is_hovered {
                                rgba(203, 213, 225, 0.32)
                            } else {
                                rgba(255, 255, 255, 0.08)
                            },
                            1.0,
                        );

                        let host = display_host(&t.url);
                        let icon_cx = dr.0 + 12.0 + f_well * 0.5;
                        draw_icon_well(
                            ctx,
                            rt,
                            shared,
                            bitmaps,
                            icon_cx,
                            (dr.1 + dr.3) * 0.5,
                            f_well,
                            6.0,
                            &host,
                            &t.badge,
                            &t.favicon_data,
                            f_badge_fmt,
                            !large,
                        );
                        let txt_l = dr.0 + 12.0 + f_well + 10.0;
                        let txt_r = if t.id > 0 && is_hovered {
                            dr.2 - (action_btn_size * 2.0 + 16.0)
                        } else {
                            dr.2 - 10.0
                        };
                        ctx.draw_text(
                            &t.title,
                            rail_title_fmt,
                            txt_l,
                            dr.1 + (f_card_h * 0.22).round(),
                            txt_r,
                            dr.1 + (f_card_h * 0.50).round(),
                            rgb_f(226, 232, 240),
                        );
                        ctx.draw_text(
                            &host,
                            meta_fmt,
                            txt_l,
                            dr.1 + (f_card_h * 0.50).round(),
                            txt_r,
                            dr.1 + (f_card_h * 0.78).round(),
                            rgb_f(98, 109, 130),
                        );

                        if interactive {
                            ui.hit_boxes.push(SdHitBox {
                                rect,
                                action: SdHitAction::Tile(t.id, t.url.clone()),
                            });
                            if t.id > 0 && is_hovered {
                                draw_tile_action_buttons(ui, ctx, t.id, dr, action_btn_size, overlay_hover_act.as_ref());
                            }
                        }
                    }
                },
            );

            if let (Some(drag), Some(dt)) = (folder_drag.as_ref(), dragged_folder_tile) {
                let gw = 168.0f32;
                let gh = 56.0f32;
                let gx = drag.cur_x - gw * 0.5;
                let gy = drag.cur_y - gh * 0.5;
                ctx.fill_rounded(gx - 3.0, gy + 4.0, gx + gw + 3.0, gy + gh + 8.0, 9.0, rgba(0, 0, 0, 0.38));
                ctx.fill_rounded(gx, gy, gx + gw, gy + gh, 8.0, rgb_f(30, 36, 52));
                ctx.stroke_rounded(
                    gx,
                    gy,
                    gx + gw,
                    gy + gh,
                    8.0,
                    if drag_outside_folder {
                        rgba(96, 165, 250, 0.85)
                    } else {
                        rgba(226, 232, 240, 0.45)
                    },
                    1.2,
                );
                let host = display_host(&dt.url);
                let well = 28.0f32;
                draw_icon_well(
                    ctx,
                    rt,
                    shared,
                    bitmaps,
                    gx + 10.0 + well * 0.5,
                    gy + gh * 0.5,
                    well,
                    6.0,
                    &host,
                    &dt.badge,
                    &dt.favicon_data,
                    &shared.formats.mono_10,
                    true,
                );
                ctx.draw_text(
                    &dt.title,
                    rail_title_fmt,
                    gx + 46.0,
                    gy + 10.0,
                    gx + gw - 10.0,
                    gy + 28.0,
                    rgb_f(241, 245, 249),
                );
                ctx.draw_text(
                    if drag_outside_folder {
                        "Drop to remove from folder"
                    } else {
                        &host
                    },
                    meta_fmt,
                    gx + 46.0,
                    gy + 28.0,
                    gx + gw - 10.0,
                    gy + 46.0,
                    if drag_outside_folder {
                        rgb_f(147, 197, 253)
                    } else {
                        rgb_f(148, 163, 184)
                    },
                );
            }
        }
    }

    // --- Centered Add / Edit Tile Modal Popup ---
    if ui.form_anim.is_visible() {
        let ease = ui.form_anim.eased();
        let interactive = ui.form_open;

        // Dimmed backdrop covering full content_rect
        ctx.fill_rect(cl, ct, cr, cb, rgba(6, 8, 12, 0.68 * ease));
        if interactive {
            ui.hit_boxes.push(SdHitBox {
                rect: content_rect,
                action: SdHitAction::FormBackdrop,
            });
        }

        let filtered_sugs = ui.filtered_suggestions(suggestions);
        let modal_w = (cw - 32.0)
            .clamp(280.0, (460.0 * m.scale).round().min(540.0));
        let pad = (18.0 * m.scale).round().min(22.0);
        let input_h = (34.0 * m.scale).round().min(40.0);
        let field_gap = 10.0;
        let header_row_h = 26.0;
        let base_h = pad + header_row_h + 14.0 + input_h + field_gap + input_h + 14.0 + input_h + pad;
        let max_sugs = (((ch - 32.0) - base_h - 32.0) / 38.0)
            .floor()
            .max(0.0) as usize;
        let max_sugs = max_sugs.min(5);
        let shown_sugs = &filtered_sugs[..filtered_sugs.len().min(max_sugs)];
        let sug_h = if !shown_sugs.is_empty() {
            14.0 + 6.0 + 18.0 + shown_sugs.len() as f32 * 38.0
        } else {
            0.0
        };
        let modal_h = base_h + sug_h;
        let ml = cl + (cw - modal_w) * 0.5;
        let mt = ct + (ch - modal_h) * 0.5;
        let mr = ml + modal_w;
        let mb = mt + modal_h;

        crate::d2d::with_popout_transform(
            rt,
            ease,
            0.93 + 0.07 * ease,
            (ml + mr) * 0.5,
            (mt + mb) * 0.5,
            (1.0 - ease) * 10.0,
            (ml, mt, mr, mb),
            || {
                // Clean soft shadow + modal card surface
                ctx.fill_rounded(ml - 4.0, mt - 1.0, mr + 4.0, mb + 7.0, 12.0, rgba(0, 0, 0, 0.30));
                ctx.fill_rounded(ml, mt, mr, mb, 10.0, rgb_f(20, 24, 35));
                ctx.stroke_rounded(ml, mt, mr, mb, 10.0, rgba(255, 255, 255, 0.14), 1.0);
                if interactive {
                    ui.hit_boxes.push(SdHitBox {
                        rect: (ml, mt, mr, mb),
                        action: SdHitAction::FormModalBody,
                    });
                }

                // Header + top-right 24x24 close button
                let heading = if ui.editing_id.is_some() {
                    "Edit Speed Dial Tile"
                } else {
                    "Add Speed Dial Tile"
                };
                ctx.draw_text(
                    heading,
                    &shared.formats.ui_13_semi,
                    ml + pad,
                    mt + pad,
                    mr - pad - 30.0,
                    mt + pad + header_row_h,
                    rgb_f(241, 245, 249),
                );
                let close_r = (mr - pad - 24.0, mt + pad + 1.0, mr - pad, mt + pad + 25.0);
                let close_hov = interactive && overlay_hover_act.as_ref() == Some(&SdHitAction::FormCancel);
                if close_hov {
                    ctx.fill_rounded(close_r.0, close_r.1, close_r.2, close_r.3, 5.0, rgba(255, 255, 255, 0.10));
                }
                ctx.draw_icon_close(
                    (close_r.0 + close_r.2) * 0.5,
                    (close_r.1 + close_r.3) * 0.5,
                    4.2,
                    if close_hov { rgb_f(248, 250, 252) } else { rgb_f(148, 163, 184) },
                );
                if interactive {
                    ui.hit_boxes.push(SdHitBox {
                        rect: close_r,
                        action: SdHitAction::FormCancel,
                    });
                }

                let inner_w = modal_w - pad * 2.0;
                let row1_y = mt + pad + header_row_h + 14.0;
                let title_w = ((inner_w - field_gap) * 0.58).round();
                let title_r = (ml + pad, row1_y, ml + pad + title_w, row1_y + input_h);
                let folder_r = (title_r.2 + field_gap, row1_y, mr - pad, row1_y + input_h);

                let row2_y = row1_y + input_h + field_gap;
                let url_r = (ml + pad, row2_y, mr - pad, row2_y + input_h);

                let draw_input = |inp: &mut NativeTextInput, r: (f32, f32, f32, f32), focused: bool| {
                    ctx.fill_rounded(r.0, r.1, r.2, r.3, 6.0, rgb_f(12, 14, 19));
                    ctx.stroke_rounded(
                        r.0,
                        r.1,
                        r.2,
                        r.3,
                        6.0,
                        if focused { rgba(203, 213, 225, 0.55) } else { rgba(255, 255, 255, 0.10) },
                        1.0,
                    );
                    inp.draw(
                        ctx,
                        pill_fmt,
                        (r.0 + 10.0, r.1, r.2 - 10.0, r.3),
                        TextInputColors {
                            text: rgb_f(238, 242, 248),
                            placeholder: rgb_f(92, 102, 122),
                            caret: rgb_f(248, 250, 252),
                            ..TextInputColors::DEFAULT_DARK
                        },
                    );
                };

                draw_input(&mut ui.title_input, title_r, ui.focused_field == SdFormField::Title);
                draw_input(&mut ui.folder_input, folder_r, ui.focused_field == SdFormField::Folder);
                draw_input(&mut ui.url_input, url_r, ui.focused_field == SdFormField::Url);
                if interactive {
                    ui.hit_boxes.push(SdHitBox { rect: title_r, action: SdHitAction::FormTitle });
                    ui.hit_boxes.push(SdHitBox { rect: folder_r, action: SdHitAction::FormFolder });
                    ui.hit_boxes.push(SdHitBox { rect: url_r, action: SdHitAction::FormUrl });
                }

                // Right-aligned action buttons
                let row3_y = row2_y + input_h + 14.0;
                let submit_lbl = if ui.editing_id.is_some() { "Save" } else { "Add" };
                let sub_r = (mr - pad - 76.0, row3_y, mr - pad, row3_y + input_h);
                let can_r = (sub_r.0 - 8.0 - 74.0, row3_y, sub_r.0 - 8.0, row3_y + input_h);
                let can_hov = interactive && overlay_hover_act.as_ref() == Some(&SdHitAction::FormCancel);
                let sub_hov = interactive && overlay_hover_act.as_ref() == Some(&SdHitAction::FormSubmit);

                if can_hov {
                    ctx.fill_rounded(can_r.0, can_r.1, can_r.2, can_r.3, 6.0, rgba(255, 255, 255, 0.08));
                }
                ctx.stroke_rounded(can_r.0, can_r.1, can_r.2, can_r.3, 6.0, rgba(255, 255, 255, 0.14), 1.0);
                ctx.draw_text_center(
                    "Cancel",
                    pill_fmt,
                    can_r.0,
                    can_r.1,
                    can_r.2,
                    can_r.3,
                    if can_hov { rgb_f(241, 245, 249) } else { rgb_f(203, 213, 225) },
                );
                if interactive {
                    ui.hit_boxes.push(SdHitBox { rect: can_r, action: SdHitAction::FormCancel });
                }

                ctx.fill_rounded(
                    sub_r.0,
                    sub_r.1,
                    sub_r.2,
                    sub_r.3,
                    6.0,
                    if sub_hov { rgb_f(241, 245, 249) } else { rgb_f(226, 232, 240) },
                );
                ctx.draw_text_center(
                    submit_lbl,
                    rail_title_fmt,
                    sub_r.0,
                    sub_r.1,
                    sub_r.2,
                    sub_r.3,
                    rgb_f(9, 10, 13),
                );
                if interactive {
                    ui.hit_boxes.push(SdHitBox { rect: sub_r, action: SdHitAction::FormSubmit });
                }

                // Recent pages suggestions (clamped to viewport height)
                if !shown_sugs.is_empty() {
                    let mut sy = row3_y + input_h + 14.0;
                    ctx.draw_line(ml + pad, sy, mr - pad, sy, rgba(255, 255, 255, 0.08), 1.0);
                    sy += 6.0;
                    ctx.draw_text(
                        "RECENT PAGES",
                        &shared.formats.ui_10_lead,
                        ml + pad,
                        sy,
                        mr - pad,
                        sy + 14.0,
                        rgb_f(92, 102, 122),
                    );
                    sy += 18.0;
                    for s in shown_sugs {
                        let sr = (ml + pad - 6.0, sy, mr - pad + 6.0, sy + 36.0);
                        let fill_hov = interactive
                            && matches!(
                                overlay_hover_act.as_ref(),
                                Some(SdHitAction::SuggestionFill { url, .. }) if url == &s.url
                            );
                        let add_r = (mr - pad - 48.0, sy + 6.0, mr - pad, sy + 30.0);
                        let add_hov = interactive
                            && matches!(
                                overlay_hover_act.as_ref(),
                                Some(SdHitAction::SuggestionQuickAdd { url, .. }) if url == &s.url
                            );
                        if fill_hov || add_hov {
                            ctx.fill_rounded(sr.0, sr.1, sr.2, sr.3, 5.0, rgba(255, 255, 255, 0.06));
                        }
                        let sh = display_host(&s.url);
                        draw_icon_well(
                            ctx,
                            rt,
                            shared,
                            bitmaps,
                            ml + pad + 12.0,
                            (sr.1 + sr.3) * 0.5,
                            24.0,
                            5.0,
                            &sh,
                            &s.badge,
                            &s.favicon_data,
                            &shared.formats.mono_10,
                            true,
                        );
                        ctx.draw_text(
                            &s.title,
                            &shared.formats.ui_11_semi,
                            ml + pad + 34.0,
                            sr.1 + 3.0,
                            add_r.0 - 8.0,
                            sr.1 + 19.0,
                            rgb_f(230, 233, 239),
                        );
                        ctx.draw_text(
                            display_url(&s.url),
                            &shared.formats.ui_10_lead,
                            ml + pad + 34.0,
                            sr.1 + 19.0,
                            add_r.0 - 8.0,
                            sr.3 - 2.0,
                            rgb_f(98, 109, 130),
                        );
                        ctx.fill_rounded(
                            add_r.0,
                            add_r.1,
                            add_r.2,
                            add_r.3,
                            4.0,
                            if add_hov { rgb_f(226, 232, 240) } else { rgba(0, 0, 0, 0.0) },
                        );
                        ctx.stroke_rounded(
                            add_r.0,
                            add_r.1,
                            add_r.2,
                            add_r.3,
                            4.0,
                            if add_hov { rgb_f(226, 232, 240) } else { rgba(255, 255, 255, 0.14) },
                            1.0,
                        );
                        ctx.draw_text_center(
                            "+ Add",
                            &shared.formats.ui_11,
                            add_r.0,
                            add_r.1,
                            add_r.2,
                            add_r.3,
                            if add_hov { rgb_f(9, 10, 13) } else { rgb_f(203, 213, 225) },
                        );

                        if interactive {
                            ui.hit_boxes.push(SdHitBox {
                                rect: sr,
                                action: SdHitAction::SuggestionFill {
                                    title: s.title.clone(),
                                    url: s.url.clone(),
                                },
                            });
                            ui.hit_boxes.push(SdHitBox {
                                rect: add_r,
                                action: SdHitAction::SuggestionQuickAdd {
                                    title: s.title.clone(),
                                    url: s.url.clone(),
                                },
                            });
                        }
                        sy += 38.0;
                    }
                }
            },
        );
    }

    // --- Bespoke Workspace Switcher & Creator Popover ---
    if ui.ws_anim.is_visible() && !is_private {
        let ease = ui.ws_anim.eased();
        let interactive = ui.ws_menu_open;
        if interactive {
            // Transparent click-outside catcher
            ui.hit_boxes.push(SdHitBox {
                rect: content_rect,
                action: SdHitAction::WsMenuBackdrop,
            });
        }

        let pop_w = (252.0 * m.scale).round().min(300.0).min((cw - 24.0).max(200.0));
        let pop_pad = 10.0;
        let row_h = 36.0;
        let row_gap = 2.0;
        let max_rows_fit = (((ch - 110.0) / (row_h + row_gap)).floor().max(1.0) as usize).min(12);
        let shown_ws = &workspaces[..workspaces.len().min(max_rows_fit)];
        let list_h = if shown_ws.is_empty() {
            row_h
        } else {
            shown_ws.len() as f32 * row_h + (shown_ws.len() - 1) as f32 * row_gap
        };
        let header_h_p = 18.0;
        let create_h = 32.0;
        let pop_h = pop_pad + header_h_p + 6.0 + list_h + 8.0 + 1.0 + 8.0 + create_h + pop_pad;

        let pl = (ws_r.2 - pop_w).clamp(cl + 12.0, (cr - pop_w - 12.0).max(cl + 12.0));
        let pt = (ws_r.3 + 6.0)
            .min((cb - pop_h - 12.0).max(ct + 12.0))
            .max(ct + 12.0);
        let pr = pl + pop_w;
        let pb = pt + pop_h;

        crate::d2d::with_popout_transform(
            rt,
            ease,
            0.94 + 0.06 * ease,
            pr,
            pt,
            -(1.0 - ease) * 6.0,
            (pl, pt, pr, pb),
            || {
                // Soft shadow + card surface + border
                ctx.fill_rounded(pl - 3.0, pt - 1.0, pr + 3.0, pb + 6.0, 12.0, rgba(0, 0, 0, 0.34));
                ctx.fill_rounded(pl, pt, pr, pb, 10.0, rgb_f(20, 24, 35));
                ctx.stroke_rounded(pl, pt, pr, pb, 10.0, rgba(255, 255, 255, 0.14), 1.0);
                if interactive {
                    ui.hit_boxes.push(SdHitBox {
                        rect: (pl, pt, pr, pb),
                        action: SdHitAction::WsMenuBody,
                    });
                }

                let mut py = pt + pop_pad;
                ctx.draw_text(
                    "WORKSPACES",
                    &shared.formats.ui_10_lead,
                    pl + pop_pad + 2.0,
                    py,
                    pr - pop_pad,
                    py + header_h_p,
                    rgb_f(92, 102, 122),
                );
                py += header_h_p + 6.0;

                for (i, ws) in shown_ws.iter().enumerate() {
                    let rr = (pl + 6.0, py, pr - 6.0, py + row_h);
                    let is_hov = interactive
                        && matches!(
                            overlay_hover_act.as_ref(),
                            Some(SdHitAction::WsSelect(id)) if *id == ws.id
                        );
                    if ws.active {
                        ctx.fill_rounded(
                            rr.0,
                            rr.1,
                            rr.2,
                            rr.3,
                            6.0,
                            if ws.isolated {
                                rgba(16, 185, 129, 0.13)
                            } else {
                                rgba(226, 232, 240, 0.09)
                            },
                        );
                    } else if is_hov {
                        ctx.fill_rounded(rr.0, rr.1, rr.2, rr.3, 6.0, rgba(255, 255, 255, 0.06));
                    }
                    let dot_col = if ws.isolated {
                        rgb_f(16, 185, 129)
                    } else if ws.active {
                        rgb_f(203, 213, 225)
                    } else {
                        rgb_f(82, 91, 110)
                    };
                    ctx.fill_circle(rr.0 + 11.0, (rr.1 + rr.3) * 0.5, 3.0, dot_col);

                    let tab_lbl = if ws.tab_count == 1 {
                        "1 tab".to_string()
                    } else {
                        format!("{} tabs", ws.tab_count)
                    };
                    let tab_w = ctx.measure_text_width(&tab_lbl, &shared.formats.ui_11);
                    let right_meta_w = if ws.isolated { tab_w + 58.0 } else { tab_w + 14.0 };
                    ctx.draw_text(
                        &ws.name,
                        &shared.formats.ui_12_semi,
                        rr.0 + 22.0,
                        rr.1,
                        (rr.2 - right_meta_w).max(rr.0 + 60.0),
                        rr.3,
                        if ws.active { rgb_f(248, 250, 252) } else { rgb_f(226, 232, 240) },
                    );
                    if ws.isolated {
                        let chip_r = (rr.2 - tab_w - 52.0, rr.1 + 9.0, rr.2 - tab_w - 10.0, rr.3 - 9.0);
                        ctx.fill_rounded(chip_r.0, chip_r.1, chip_r.2, chip_r.3, 9.0, rgba(16, 185, 129, 0.14));
                        ctx.stroke_rounded(chip_r.0, chip_r.1, chip_r.2, chip_r.3, 9.0, rgba(16, 185, 129, 0.40), 1.0);
                        ctx.draw_text(
                            "Iso",
                            &shared.formats.ui_10_semi,
                            chip_r.0,
                            chip_r.1,
                            chip_r.2,
                            chip_r.3,
                            rgb_f(52, 211, 153),
                        );
                    }
                    ctx.draw_text(
                        &tab_lbl,
                        &shared.formats.ui_11,
                        rr.2 - tab_w - 6.0,
                        rr.1,
                        rr.2 - 4.0,
                        rr.3,
                        rgb_f(98, 109, 130),
                    );
                    if interactive {
                        ui.hit_boxes.push(SdHitBox {
                            rect: rr,
                            action: SdHitAction::WsSelect(ws.id),
                        });
                    }
                    py += row_h + if i + 1 < shown_ws.len() { row_gap } else { 0.0 };
                }

                py += 8.0;
                ctx.draw_line(pl + pop_pad, py + 0.5, pr - pop_pad, py + 0.5, rgba(255, 255, 255, 0.08), 1.0);
                py += 1.0 + 8.0;

                // Footer create-workspace input + button
                let btn_w = 56.0;
                let inp_r = (pl + pop_pad, py, pr - pop_pad - btn_w - 6.0, py + create_h);
                let btn_r = (inp_r.2 + 6.0, py, pr - pop_pad, py + create_h);
                let inp_foc = ui.focused_field == SdFormField::WorkspaceNew;
                ctx.fill_rounded(inp_r.0, inp_r.1, inp_r.2, inp_r.3, 6.0, rgb_f(12, 14, 19));
                ctx.stroke_rounded(
                    inp_r.0,
                    inp_r.1,
                    inp_r.2,
                    inp_r.3,
                    6.0,
                    if inp_foc { rgba(203, 213, 225, 0.55) } else { rgba(255, 255, 255, 0.10) },
                    1.0,
                );
                ui.ws_new_input.draw(
                    ctx,
                    &shared.formats.ui_11,
                    (inp_r.0 + 8.0, inp_r.1, inp_r.2 - 8.0, inp_r.3),
                    TextInputColors {
                        text: rgb_f(238, 242, 248),
                        placeholder: rgb_f(92, 102, 122),
                        caret: rgb_f(248, 250, 252),
                        ..TextInputColors::DEFAULT_DARK
                    },
                );
                if interactive {
                    ui.hit_boxes.push(SdHitBox {
                        rect: inp_r,
                        action: SdHitAction::WsNewInput,
                    });
                }

                let btn_hov = interactive && overlay_hover_act.as_ref() == Some(&SdHitAction::WsNewSubmit);
                let has_name = !ui.ws_new_input.text.trim().is_empty();
                ctx.fill_rounded(
                    btn_r.0,
                    btn_r.1,
                    btn_r.2,
                    btn_r.3,
                    6.0,
                    if has_name {
                        if btn_hov { rgb_f(241, 245, 249) } else { rgb_f(226, 232, 240) }
                    } else if btn_hov {
                        rgba(255, 255, 255, 0.11)
                    } else {
                        rgba(255, 255, 255, 0.06)
                    },
                );
                ctx.draw_text_center(
                    "Create",
                    &shared.formats.ui_11_semi,
                    btn_r.0,
                    btn_r.1,
                    btn_r.2,
                    btn_r.3,
                    if has_name { rgb_f(9, 10, 13) } else { rgb_f(203, 213, 225) },
                );
                if interactive {
                    ui.hit_boxes.push(SdHitBox {
                        rect: btn_r,
                        action: SdHitAction::WsNewSubmit,
                    });
                }
            },
        );
    }

    unsafe {
        rt.PopAxisAlignedClip();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_tile(id: i64, title: &str, url: &str, folder: &str) -> SpeedDialTile {
        SpeedDialTile {
            id,
            title: title.to_string(),
            url: url.to_string(),
            badge: "T".to_string(),
            position: id,
            favicon_data: String::new(),
            folder_name: folder.to_string(),
        }
    }

    #[test]
    fn grid_layout_and_folder_grouping() {
        assert_eq!(grid_columns_for_width(379.0), 2);
        assert_eq!(grid_columns_for_width(380.0), 3);
        assert_eq!(grid_columns_for_width(659.0), 3);
        assert_eq!(grid_columns_for_width(660.0), 4);
        assert_eq!(grid_columns_for_width(939.0), 4);
        assert_eq!(grid_columns_for_width(940.0), 5);

        let tiles = vec![
            mk_tile(1, "Google", "https://google.com", ""),
            mk_tile(2, "Docs", "https://docs.rs", "Dev"),
            mk_tile(3, "GitHub", "https://github.com", "Dev"),
            mk_tile(4, "Wiki", "https://wikipedia.org", ""),
        ];
        let entries = group_speed_dial_entries(&tiles);
        assert_eq!(entries.len(), 3);
        assert!(matches!(entries[0], SdRootEntry::Tile(t) if t.id == 1));
        assert!(matches!(&entries[1], SdRootEntry::Folder { name, items } if name == "Dev" && items.len() == 2));
        assert!(matches!(entries[2], SdRootEntry::Tile(t) if t.id == 4));

        // Hit testing prefers topmost (last-pushed) hitbox
        let mut ui = SpeedDialUiState::default();
        ui.hit_boxes.push(SdHitBox {
            rect: (10.0, 10.0, 150.0, 106.0),
            action: SdHitAction::Tile(2, "https://docs.rs".to_string()),
        });
        ui.hit_boxes.push(SdHitBox {
            rect: (122.0, 16.0, 144.0, 38.0),
            action: SdHitAction::TileRemove(2),
        });
        ui.hit_boxes.push(SdHitBox {
            rect: (200.0, 20.0, 400.0, 62.0),
            action: SdHitAction::ContinueItem("https://github.com".to_string()),
        });
        assert_eq!(ui.hit_test(50.0, 50.0), Some(SdHitAction::Tile(2, "https://docs.rs".to_string())));
        assert_eq!(ui.hit_test(130.0, 24.0), Some(SdHitAction::TileRemove(2)));
        assert_eq!(ui.hit_test(250.0, 40.0), Some(SdHitAction::ContinueItem("https://github.com".to_string())));
        assert_eq!(ui.hit_test(5.0, 5.0), None);
    }

    #[test]
    fn metrics_scale_with_viewport() {
        let split = compute_speed_dial_metrics(500.0, 700.0);
        assert!(!split.two_col);
        assert_eq!(split.cols, 3);
        assert_eq!(split.scale, 1.0);
        assert_eq!((split.max_closed, split.max_recent_with_closed, split.max_recent_only), (3, 4, 7));

        let compact = compute_speed_dial_metrics(1024.0, 660.0);
        assert!(compact.two_col);
        assert_eq!(compact.cols, 3);
        assert!((compact.scale - 1.0).abs() < 0.01);
        assert_eq!((compact.max_closed, compact.max_recent_with_closed, compact.max_recent_only), (3, 4, 7));

        let medium = compute_speed_dial_metrics(1440.0, 840.0);
        assert!(medium.two_col);
        assert_eq!(medium.cols, 4);
        assert!(medium.scale > 1.2 && medium.scale < 1.36);
        assert_eq!((medium.max_closed, medium.max_recent_with_closed, medium.max_recent_only), (3, 5, 8));

        let wide = compute_speed_dial_metrics(1920.0, 1010.0);
        assert!(wide.two_col);
        assert_eq!(wide.cols, 5);
        assert!((wide.scale - 1.36).abs() < 0.01);
        assert!(wide.wrap_w > medium.wrap_w && wide.wrap_w <= 1560.0);
        assert!(wide.tile_h > medium.tile_h);

        // Modal backdrop vs modal body hitbox ordering
        let mut ui = SpeedDialUiState::default();
        ui.hit_boxes.push(SdHitBox {
            rect: (0.0, 0.0, 1000.0, 700.0),
            action: SdHitAction::Tile(1, "https://example.com".to_string()),
        });
        ui.hit_boxes.push(SdHitBox {
            rect: (0.0, 0.0, 1000.0, 700.0),
            action: SdHitAction::FormBackdrop,
        });
        ui.hit_boxes.push(SdHitBox {
            rect: (270.0, 180.0, 730.0, 520.0),
            action: SdHitAction::FormModalBody,
        });
        assert_eq!(ui.hit_test(40.0, 40.0), Some(SdHitAction::FormBackdrop));
        assert_eq!(ui.hit_test(500.0, 300.0), Some(SdHitAction::FormModalBody));

        // Workspace popover backdrop vs body hitbox ordering and mutual exclusion
        ui.open_ws_menu();
        assert!(ui.ws_menu_open && !ui.form_open);
        ui.hit_boxes.clear();
        ui.hit_boxes.push(SdHitBox {
            rect: (0.0, 0.0, 1000.0, 700.0),
            action: SdHitAction::WsMenuBackdrop,
        });
        ui.hit_boxes.push(SdHitBox {
            rect: (400.0, 120.0, 660.0, 310.0),
            action: SdHitAction::WsMenuBody,
        });
        ui.hit_boxes.push(SdHitBox {
            rect: (406.0, 150.0, 654.0, 186.0),
            action: SdHitAction::WsSelect(2),
        });
        assert_eq!(ui.hit_test(50.0, 50.0), Some(SdHitAction::WsMenuBackdrop));
        assert_eq!(ui.hit_test(500.0, 260.0), Some(SdHitAction::WsMenuBody));
        assert_eq!(ui.hit_test(500.0, 165.0), Some(SdHitAction::WsSelect(2)));
        ui.open_add_form("");
        assert!(ui.form_open && !ui.ws_menu_open);

        // Folder pop-out backdrop vs body hitbox ordering and mutual exclusion
        ui.open_folder = Some("Dev".to_string());
        ui.open_ws_menu();
        assert!(ui.ws_menu_open && ui.open_folder.is_none());
        ui.open_folder = Some("Dev".to_string());
        ui.open_add_form("Dev");
        assert!(ui.form_open && ui.open_folder.is_none() && ui.folder_input.text == "Dev");
        ui.close_form();
        ui.hit_boxes.clear();
        ui.hit_boxes.push(SdHitBox {
            rect: (0.0, 0.0, 1000.0, 700.0),
            action: SdHitAction::FolderBackdrop,
        });
        ui.hit_boxes.push(SdHitBox {
            rect: (220.0, 200.0, 780.0, 480.0),
            action: SdHitAction::FolderModalBody,
        });
        ui.hit_boxes.push(SdHitBox {
            rect: (240.0, 260.0, 480.0, 328.0),
            action: SdHitAction::Tile(9, "https://docs.rs".to_string()),
        });
        assert_eq!(ui.hit_test(50.0, 50.0), Some(SdHitAction::FolderBackdrop));
        assert_eq!(ui.hit_test(600.0, 400.0), Some(SdHitAction::FolderModalBody));
        assert_eq!(ui.hit_test(300.0, 290.0), Some(SdHitAction::Tile(9, "https://docs.rs".to_string())));
    }

    #[test]
    fn popout_animations_advance_and_settle() {
        let mut anim = PopAnim::default();
        assert!(!anim.is_animating());
        assert!(!anim.is_visible());
        assert_eq!(anim.eased(), 0.0);

        let t0 = std::time::Instant::now();
        anim.animate_to(1.0);
        anim.last_tick = Some(t0);
        assert!(anim.is_animating());
        assert!(anim.is_visible());

        // Step ~90ms into a 180ms open
        let t1 = t0 + std::time::Duration::from_millis(90);
        // Clamp is 50ms per tick
        assert!(anim.step(t1, 180.0, 130.0));
        assert!(anim.progress > 0.2 && anim.progress < 0.4);
        assert!(anim.eased() > anim.progress);

        // Advance to settle
        let mut now = t1;
        for _ in 0..8 {
            now += std::time::Duration::from_millis(40);
            anim.step(now, 180.0, 130.0);
        }
        assert!(!anim.is_animating());
        assert_eq!(anim.progress, 1.0);
        assert_eq!(anim.eased(), 1.0);

        // Folder pop-out retains rendered_folder until close settles
        let mut ui = SpeedDialUiState::default();
        ui.open_folder_popout("Dev".to_string());
        assert_eq!(ui.open_folder.as_deref(), Some("Dev"));
        assert_eq!(ui.rendered_folder.as_deref(), Some("Dev"));
        assert!(ui.needs_animation());
        ui.folder_anim.snap_to(1.0);
        ui.close_folder_popout();
        assert!(ui.open_folder.is_none());
        assert_eq!(ui.rendered_folder.as_deref(), Some("Dev"));
        assert!(ui.folder_anim.is_visible());
        ui.folder_anim.snap_to(0.0);
        assert!(!ui.step_animations());
        assert!(ui.rendered_folder.is_none());

        // Inline folder rename lifecycle
        ui.open_folder_popout("Dev".to_string());
        ui.start_folder_rename();
        assert!(ui.folder_renaming);
        assert_eq!(ui.focused_field, SdFormField::FolderRename);
        assert_eq!(ui.folder_rename_input.text, "Dev");
        ui.cancel_folder_rename();
        assert!(!ui.folder_renaming);

        ui.start_folder_rename();
        ui.folder_rename_input.set_text("   ");
        assert_eq!(ui.commit_folder_rename(), None);
        assert_eq!(ui.open_folder.as_deref(), Some("Dev"));

        ui.start_folder_rename();
        ui.folder_rename_input.set_text("Tools");
        assert_eq!(
            ui.commit_folder_rename(),
            Some(("Dev".to_string(), "Tools".to_string()))
        );
        assert!(!ui.folder_renaming);
        assert_eq!(ui.open_folder.as_deref(), Some("Tools"));
        assert_eq!(ui.rendered_folder.as_deref(), Some("Tools"));

        // Transient overlay dismissal clears folder/form/ws overlays & animations
        ui.form_open = true;
        ui.form_anim.snap_to(1.0);
        ui.ws_menu_open = true;
        ui.ws_anim.snap_to(1.0);
        ui.dismiss_transient_overlays();
        assert!(ui.open_folder.is_none());
        assert!(ui.rendered_folder.is_none());
        assert!(!ui.folder_renaming);
        assert!(!ui.folder_anim.is_visible());
        assert!(!ui.form_open && !ui.form_anim.is_visible());
        assert!(!ui.ws_menu_open && !ui.ws_anim.is_visible());
        assert!(ui.drag_tile.is_none());
    }

    #[test]
    fn drag_target_reorder_and_folder_merge_zones() {
        let layout = SdGridLayout {
            x0: 100.0,
            y0: 100.0,
            tile_w: 160.0,
            tile_h: 90.0,
            gap: 10.0,
            cols: 3,
            count: 3,
        };
        let keys = vec![
            SdEntryKey::Tile(1),
            SdEntryKey::Tile(2),
            SdEntryKey::Folder("Dev".to_string()),
        ];

        // Drag tile 1 directly onto center of tile 2 -> MergeTile(2), preview_idx stays 0
        let (idx, tgt) = compute_drag_target(&layout, &keys, &SdDragKind::Tile(1), 0, 350.0, 145.0);
        assert_eq!(idx, 0);
        assert_eq!(tgt, SdDragTarget::MergeTile(2));

        // Drag tile 1 onto near-left edge of tile 2 (moving right) -> hysteresis holds preview_idx 0
        let (idx, tgt) = compute_drag_target(&layout, &keys, &SdDragKind::Tile(1), 0, 285.0, 145.0);
        assert_eq!(idx, 0);
        assert_eq!(tgt, SdDragTarget::Reorder(0));

        // Drag tile 1 onto right edge of tile 2 -> Reorder(1)
        let (idx, tgt) = compute_drag_target(&layout, &keys, &SdDragKind::Tile(1), 0, 415.0, 145.0);
        assert_eq!(idx, 1);
        assert_eq!(tgt, SdDragTarget::Reorder(1));

        // Drag tile 1 onto center of folder "Dev" -> AddToFolder("Dev")
        let (idx, tgt) = compute_drag_target(&layout, &keys, &SdDragKind::Tile(1), 0, 520.0, 145.0);
        assert_eq!(idx, 0);
        assert_eq!(tgt, SdDragTarget::AddToFolder("Dev".to_string()));

        // Drag tile 2 left onto left edge of tile 1 -> Reorder(0)
        let (idx, tgt) = compute_drag_target(&layout, &keys, &SdDragKind::Tile(2), 1, 115.0, 145.0);
        assert_eq!(idx, 0);
        assert_eq!(tgt, SdDragTarget::Reorder(0));

        // Drag folder "Dev" onto center of tile 1 -> always Reorder(0), never merge
        let (idx, tgt) = compute_drag_target(
            &layout,
            &keys,
            &SdDragKind::Folder("Dev".to_string()),
            2,
            180.0,
            145.0,
        );
        assert_eq!(idx, 0);
        assert_eq!(tgt, SdDragTarget::Reorder(0));

        // Verify grid entry glide animation converges to target
        let mut ui = SpeedDialUiState::default();
        ui.entry_target_pos.insert(SdEntryKey::Tile(1), (300.0, 100.0));
        ui.entry_anim_pos.insert(SdEntryKey::Tile(1), (100.0, 100.0));
        ui.last_grid_anim_at = Some(std::time::Instant::now() - std::time::Duration::from_millis(16));
        assert!(ui.needs_animation());
        assert!(ui.step_animations());
        let &(ax, _) = ui.entry_anim_pos.get(&SdEntryKey::Tile(1)).unwrap();
        assert!(ax > 100.0 && ax < 300.0);
        for _ in 0..40 {
            ui.last_grid_anim_at = Some(std::time::Instant::now() - std::time::Duration::from_millis(25));
            if !ui.step_animations() {
                break;
            }
        }
        assert!(!ui.needs_animation());
        assert_eq!(ui.entry_anim_pos.get(&SdEntryKey::Tile(1)), Some(&(300.0, 100.0)));
    }

    #[test]
    fn native_speed_dial_gesture_tracking() {
        let mut ui = SpeedDialUiState::default();
        ui.hit_boxes.push(SdHitBox {
            rect: (100.0, 100.0, 260.0, 190.0),
            action: SdHitAction::Tile(1, "https://github.com".to_string()),
        });
        ui.hit_boxes.push(SdHitBox {
            rect: (400.0, 100.0, 640.0, 142.0),
            action: SdHitAction::ContinueItem("https://docs.rs".to_string()),
        });

        // Page gesture: down then right -> "DR"
        ui.begin_gesture(50.0, 50.0, false);
        ui.update_gesture(50.0, 80.0);
        ui.update_gesture(85.0, 80.0);
        assert_eq!(
            ui.finish_gesture(false),
            Some(("DR".to_string(), false, "page".to_string(), String::new()))
        );

        // Tile gesture: down -> "D" with "link" context
        ui.begin_gesture(150.0, 140.0, true);
        ui.update_gesture(150.0, 170.0);
        assert_eq!(
            ui.finish_gesture(false),
            Some(("D".to_string(), true, "link".to_string(), "https://github.com".to_string()))
        );

        // Continue rail gesture: down -> "D" with "link" context
        ui.begin_gesture(450.0, 120.0, false);
        ui.update_gesture(450.0, 150.0);
        assert_eq!(
            ui.finish_gesture(false),
            Some(("D".to_string(), false, "link".to_string(), "https://docs.rs".to_string()))
        );

        // Below 18 DIP deadzone -> None
        ui.begin_gesture(50.0, 50.0, false);
        ui.update_gesture(58.0, 58.0);
        assert_eq!(ui.finish_gesture(false), None);
    }

    #[test]
    fn relative_time_and_accent_color() {
        assert_eq!(format_relative_time(1000, 1000), "Just now");
        assert_eq!(format_relative_time(1000, 1059), "Just now");
        assert_eq!(format_relative_time(1000, 1240), "4m ago");
        assert_eq!(format_relative_time(1000, 8200), "2h ago");
        assert_eq!(format_relative_time(1000, 90_000), "Yesterday");
        assert_eq!(format_relative_time(1000, 1000 + 3 * 86_400), "3d ago");
        assert_eq!(format_relative_time(0, 1000), "");

        assert_eq!(tile_accent_color("youtube.com"), (239, 68, 68));
        assert_eq!(tile_accent_color("www.github.com"), (203, 213, 225));
        assert_eq!(tile_accent_color("docs.rs"), (52, 211, 153));
        assert_eq!(tile_accent_color("unknown-site.example"), tile_accent_color("www.unknown-site.example"));
    }
}
