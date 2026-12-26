//! The downloads button in the toolbar and the list that drops down from it.

use crate::app::DownloadItem;
use crate::d2d::{rect_f, rgb_f, rgba, DrawCtx, TextFormats};
use crate::overlay_ui::{OverlayHitAction, OverlayHitBox};
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;
use windows::Win32::Graphics::Direct2D::{ID2D1HwndRenderTarget, D2D1_ANTIALIAS_MODE_ALIASED};

pub const WIDTH: f32 = 380.0;
const HEADER_H: f32 = 42.0;
const FOOTER_H: f32 = 40.0;
const ACTIVE_ROW_H: f32 = 68.0;
const DONE_ROW_H: f32 = 54.0;
const EMPTY_H: f32 = 64.0;
const MAX_LIST_H: f32 = 340.0;
const MAX_ROWS: usize = 30;
const AMBER: D2D1_COLOR_F = D2D1_COLOR_F { r: 0.988, g: 0.827, b: 0.302, a: 1.0 };

/// What a click in the list is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadRef {
    Live(u64),
    Torrent(usize),
    History(i64),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DownloadAction {
    OpenFolder,
    ShowAll,
    /// Take everything that has ended off the list.
    Clear,
    Open { path: String, name: String },
    /// Keep a file whose safety could not be confirmed.
    Keep(u64),
    Reveal(String),
    /// Stop sharing the file with this id. The file itself stays.
    StopSharing(String),
    Pause(DownloadRef),
    Resume(DownloadRef),
    Remove(DownloadRef),
    Retry { target: DownloadRef, url: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FileKind {
    Document,
    Image,
    Media,
    Archive,
    App,
    Torrent,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RowState {
    Active,
    /// All of it is there, but the user has to say whether to keep it.
    Unconfirmed,
    Done,
    Failed,
}

#[derive(Debug, Clone)]
pub struct DownloadRow {
    name: String,
    detail: String,
    kind: FileKind,
    state: RowState,
    paused: bool,
    /// 0 to 1, or `None` when the size is not known.
    progress: Option<f32>,
    open: Option<DownloadAction>,
    clearable: bool,
    /// Buttons at the right, left to right.
    buttons: Vec<DownloadAction>,
}

impl DownloadRow {
    fn height(&self) -> f32 {
        if self.state == RowState::Active {
            ACTIVE_ROW_H
        } else {
            DONE_ROW_H
        }
    }
}

/// What the toolbar button shows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ButtonState {
    Idle,
    Running { count: usize, progress: Option<f32> },
    /// A file is waiting for the user to keep or delete it.
    Unconfirmed,
    Done,
    Failed,
}

/// The file has arrived, but SmartScreen couldn't confirm that it is safe. Only happens when a
/// company policy turns SmartScreen on.
pub const UNCONFIRMED: &str = "Unconfirmed";

/// A torrent that nobody has answered for yet, so its files are not known.
pub const SEARCHING: &str = "Searching";

pub fn is_running(status: &str) -> bool {
    matches!(status, "Downloading" | "Initializing" | SEARCHING)
}

pub fn is_failed(status: &str) -> bool {
    matches!(status, "Interrupted" | "Error")
}

/// A file that is shared, but not one of the downloads.
pub const SHARING: &str = "Sharing";

pub fn is_finished(status: &str) -> bool {
    matches!(status, "Complete" | "Seeding" | SHARING)
}

/// Whether "Clear" takes it off the list: it has ended, one way or another.
pub fn can_clear(item: &DownloadItem) -> bool {
    item.status != SHARING
        && (item.status == "Complete" || is_failed(&item.status) || !item.is_live)
}

/// `running` holds the received and total bytes of each running download. `unconfirmed` is whether
/// a file waits for the user. `outcome` is how the last download ended, while that is still worth
/// showing.
pub fn button_state(running: &[(u64, u64)], unconfirmed: bool, outcome: Option<bool>) -> ButtonState {
    if !running.is_empty() {
        let known = running.iter().all(|(_, total)| *total > 0);
        let received: u64 = running.iter().map(|r| r.0).sum();
        let total: u64 = running.iter().map(|r| r.1).sum();
        return ButtonState::Running {
            count: running.len(),
            progress: known.then(|| fraction(received, total)),
        };
    }
    if unconfirmed {
        return ButtonState::Unconfirmed;
    }
    match outcome {
        Some(true) => ButtonState::Done,
        Some(false) => ButtonState::Failed,
        None => ButtonState::Idle,
    }
}

fn fraction(received: u64, total: u64) -> f32 {
    (received as f64 / total.max(1) as f64).clamp(0.0, 1.0) as f32
}

fn size_parts(bytes: u64) -> (String, &'static str) {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    let text = if value >= 100.0 || unit == 0 {
        format!("{value:.0}")
    } else {
        format!("{value:.1}")
    };
    let text = text.strip_suffix(".0").map(str::to_string).unwrap_or(text);
    (text, UNITS[unit])
}

fn size_text(bytes: u64) -> String {
    let (value, unit) = size_parts(bytes);
    format!("{value} {unit}")
}

/// "2.4 of 5.7 GB", or just what has arrived when the full size is not known.
fn amount_text(received: u64, total: u64) -> String {
    if total == 0 {
        return size_text(received);
    }
    let (r, r_unit) = size_parts(received);
    let (t, t_unit) = size_parts(total);
    if r_unit == t_unit || received == 0 {
        format!("{r} of {t} {t_unit}")
    } else {
        format!("{r} {r_unit} of {t} {t_unit}")
    }
}

fn time_left_text(received: u64, total: u64, speed_bps: u64) -> Option<String> {
    if speed_bps == 0 || total <= received {
        return None;
    }
    let secs = (total - received).div_ceil(speed_bps);
    Some(match secs {
        0..=59 => format!("{secs} sec left"),
        60..=3599 => format!("{} min left", (secs + 30) / 60),
        3600..=172_799 => format!("{} h {} min left", secs / 3600, secs % 3600 / 60),
        _ => format!("{} days left", secs / 86_400),
    })
}

fn ago_text(then: i64, now: i64) -> String {
    let secs = (now - then).max(0);
    match secs {
        0..=59 => "Just now".to_string(),
        60..=3599 => format!("{} min ago", secs / 60),
        3600..=86_399 => format!("{} h ago", secs / 3600),
        86_400..=172_799 => "1 day ago".to_string(),
        _ => format!("{} days ago", secs / 86_400),
    }
}

fn kind_of(name: &str, is_torrent: bool) -> FileKind {
    if is_torrent {
        return FileKind::Torrent;
    }
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
    match ext.as_deref().unwrap_or("") {
        "pdf" | "doc" | "docx" | "txt" | "md" | "rtf" | "odt" | "xls" | "xlsx" | "csv" | "ppt"
        | "pptx" | "epub" | "html" | "htm" => FileKind::Document,
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "bmp" | "ico" | "avif" | "heic"
        | "tif" | "tiff" => FileKind::Image,
        "mp3" | "wav" | "flac" | "ogg" | "m4a" | "aac" | "mp4" | "mkv" | "webm" | "mov" | "avi" => {
            FileKind::Media
        }
        "zip" | "7z" | "rar" | "gz" | "tar" | "xz" | "bz2" | "zst" | "iso" | "img" => {
            FileKind::Archive
        }
        "exe" | "msi" | "msix" | "appx" | "bat" | "ps1" => FileKind::App,
        _ => FileKind::Other,
    }
}

impl DownloadItem {
    /// When it finished, or else when it started.
    fn when(&self) -> i64 {
        if self.finished_at > 0 {
            self.finished_at
        } else {
            self.started_at
        }
    }
}

fn row(item: &DownloadItem, now: i64) -> DownloadRow {
    let target = match (item.torrent_id, item.history_id) {
        (Some(id), _) => DownloadRef::Torrent(id),
        (None, _) if item.id > 0 => DownloadRef::Live(item.id),
        (None, hid) => DownloadRef::History(hid.unwrap_or(0)),
    };
    let paused = item.status == "Paused";
    // A download that was running when Edgey closed is not running any more.
    let state = if is_finished(&item.status) {
        RowState::Done
    } else if is_failed(&item.status) || !item.is_live {
        RowState::Failed
    } else if item.status == UNCONFIRMED {
        RowState::Unconfirmed
    } else {
        RowState::Active
    };
    let mut buttons = Vec::new();
    let detail = match state {
        RowState::Active => {
            if item.can_pause {
                buttons.push(DownloadAction::Pause(target));
            } else if item.can_resume {
                buttons.push(DownloadAction::Resume(target));
            }
            buttons.push(DownloadAction::Remove(target));
            if item.status == SEARCHING {
                "Looking for someone who has it…".to_string()
            } else if item.status == "Initializing" {
                "Getting ready…".to_string()
            } else {
                let amount = amount_text(item.received_bytes, item.total_bytes);
                if paused {
                    format!("Paused · {amount}")
                } else {
                    let mut parts = vec![amount];
                    if item.speed_bps > 0 {
                        parts.push(format!("{}/s", size_text(item.speed_bps)));
                    }
                    parts.extend(time_left_text(
                        item.received_bytes,
                        item.total_bytes,
                        item.speed_bps,
                    ));
                    parts.join(" · ")
                }
            }
        }
        RowState::Unconfirmed => {
            buttons.push(DownloadAction::Keep(item.id));
            buttons.push(DownloadAction::Remove(target));
            "Couldn't confirm it's safe".to_string()
        }
        RowState::Done => {
            if !item.path.is_empty() {
                buttons.push(DownloadAction::Reveal(item.path.clone()));
            }
            buttons.push(match &item.share {
                Some(share) => DownloadAction::StopSharing(share.id.clone()),
                None => DownloadAction::Remove(target),
            });
            let size = size_text(item.total_bytes.max(item.received_bytes));
            if let Some(share) = &item.share {
                match share.peers {
                    0 => format!("{size} · Sharing"),
                    n => format!("{size} · Sending to {n}"),
                }
            } else if item.status == "Seeding" {
                format!("{size} · Seeding")
            } else {
                format!("{size} · {}", ago_text(item.when(), now))
            }
        }
        RowState::Failed => {
            if item.torrent_id.is_some() {
                if item.can_resume {
                    buttons.push(DownloadAction::Resume(target));
                }
            } else if matches!(target, DownloadRef::Live(_)) || !item.source_url.is_empty() {
                buttons.push(DownloadAction::Retry {
                    target,
                    url: item.source_url.clone(),
                });
            }
            buttons.push(DownloadAction::Remove(target));
            if item.error.is_empty() {
                "Didn't finish".to_string()
            } else {
                item.error.to_string()
            }
        }
    };
    DownloadRow {
        name: item.filename.clone(),
        detail,
        kind: kind_of(&item.filename, item.is_torrent),
        state,
        paused,
        progress: (item.total_bytes > 0).then(|| fraction(item.received_bytes, item.total_bytes)),
        open: (state == RowState::Done && !item.path.is_empty())
            .then(|| DownloadAction::Open {
                path: item.path.clone(),
                name: item.filename.clone(),
            }),
        clearable: can_clear(item),
        buttons,
    }
}

/// The rows of the list: unfinished downloads first, then the newest.
pub fn rows(items: &[DownloadItem], now: i64) -> Vec<DownloadRow> {
    let mut rows: Vec<(i64, DownloadRow)> =
        items.iter().map(|i| (i.when(), row(i, now))).collect();
    let finished = |r: &DownloadRow| !matches!(r.state, RowState::Active | RowState::Unconfirmed);
    rows.sort_by_key(|(when, r)| (finished(r), -when));
    rows.truncate(MAX_ROWS);
    rows.into_iter().map(|(_, r)| r).collect()
}

fn rows_height(rows: &[DownloadRow]) -> f32 {
    if rows.is_empty() {
        EMPTY_H
    } else {
        rows.iter().map(DownloadRow::height).sum()
    }
}

pub fn height(rows: &[DownloadRow]) -> f32 {
    HEADER_H + rows_height(rows).min(MAX_LIST_H) + FOOTER_H
}

pub fn max_scroll(rows: &[DownloadRow], view_h: f32) -> f32 {
    (rows_height(rows) - (view_h - HEADER_H - FOOTER_H)).max(0.0)
}

type Rect = (f32, f32, f32, f32);

fn icon_button(
    ctx: &DrawCtx,
    rect: Rect,
    action: DownloadAction,
    hover: Option<&OverlayHitAction>,
    clip: (f32, f32),
    hit_boxes: &mut Vec<OverlayHitBox>,
) {
    let (cx, cy) = ((rect.0 + rect.2) * 0.5, (rect.1 + rect.3) * 0.5);
    let color = rgb_f(182, 191, 205);
    match &action {
        _ if hover == Some(&OverlayHitAction::Download(action.clone())) => {
            ctx.fill_rounded(rect.0, rect.1, rect.2, rect.3, 5.0, rgba(255, 255, 255, 0.1));
        }
        _ => {}
    }
    match &action {
        DownloadAction::OpenFolder | DownloadAction::Reveal(_) => ctx.draw_icon_folder(cx, cy, color),
        DownloadAction::ShowAll => ctx.draw_icon_open_page(cx, cy, color),
        DownloadAction::Pause(_) => ctx.draw_icon_pause(cx, cy, color),
        DownloadAction::Resume(_) => ctx.draw_icon_play(cx, cy, color),
        DownloadAction::Retry { .. } => ctx.draw_icon_reload(cx, cy, color),
        DownloadAction::Remove(_) | DownloadAction::StopSharing(_) => ctx.draw_icon_close(cx, cy, 4.0, color),
        DownloadAction::Open { .. } | DownloadAction::Keep(_) | DownloadAction::Clear => {}
    }
    push_hit(rect, OverlayHitAction::Download(action), clip, hit_boxes);
}

/// Rows can be scrolled partly out of sight. Only the part in sight can be clicked.
fn push_hit(rect: Rect, action: OverlayHitAction, clip: (f32, f32), out: &mut Vec<OverlayHitBox>) {
    let rect = (rect.0, rect.1.max(clip.0), rect.2, rect.3.min(clip.1));
    if rect.3 > rect.1 {
        out.push(OverlayHitBox { rect, action });
    }
}

fn draw_kind(ctx: &DrawCtx, kind: FileKind, cx: f32, cy: f32) {
    let color = rgb_f(203, 213, 225);
    match kind {
        FileKind::Document => ctx.draw_icon_article(cx, cy, color),
        FileKind::Image => ctx.draw_icon_image(cx, cy, color),
        FileKind::Media => ctx.draw_icon_play(cx, cy, color),
        FileKind::Archive => ctx.draw_icon_archive(cx, cy, color),
        FileKind::App => ctx.draw_icon_window(cx, cy, color),
        FileKind::Torrent => ctx.draw_icon_magnet(cx, cy, color),
        FileKind::Other => ctx.draw_icon_file(cx, cy, color),
    }
}

#[allow(clippy::too_many_arguments)]
pub fn paint(
    ctx: &DrawCtx,
    rt: &ID2D1HwndRenderTarget,
    formats: &TextFormats,
    rows: &[DownloadRow],
    scroll_y: f32,
    (w, h): (f32, f32),
    hover: Option<&OverlayHitAction>,
    hit_boxes: &mut Vec<OverlayHitBox>,
) {
    let line = rgba(255, 255, 255, 0.08);
    let everywhere = (0.0, h);
    ctx.draw_text("Downloads", &formats.ui_13_semi, 14.0, 4.0, w - 130.0, HEADER_H - 2.0, rgb_f(241, 245, 249));
    if rows.iter().any(|r| r.clearable) {
        let clear = OverlayHitAction::Download(DownloadAction::Clear);
        let rect = (w - 118.0, 9.0, w - 72.0, 33.0);
        if hover == Some(&clear) {
            ctx.fill_rounded(rect.0, rect.1, rect.2, rect.3, 5.0, rgba(255, 255, 255, 0.1));
        }
        ctx.draw_text_center("Clear", &formats.ui_12, rect.0, rect.1, rect.2, rect.3, rgb_f(182, 191, 205));
        push_hit(rect, clear, everywhere, hit_boxes);
    }
    icon_button(ctx, (w - 66.0, 8.0, w - 40.0, 34.0), DownloadAction::OpenFolder, hover, everywhere, hit_boxes);
    icon_button(ctx, (w - 36.0, 8.0, w - 10.0, 34.0), DownloadAction::ShowAll, hover, everywhere, hit_boxes);

    let (top, bottom) = (HEADER_H, h - FOOTER_H);
    if rows.is_empty() {
        ctx.draw_line(0.0, top, w, top, line, 1.0);
        ctx.draw_text_center("No downloads yet", &formats.ui_12, 12.0, top, w - 12.0, bottom, rgb_f(148, 163, 184));
    } else {
        unsafe {
            rt.PushAxisAlignedClip(&rect_f(1.0, top, w - 1.0, bottom), D2D1_ANTIALIAS_MODE_ALIASED);
        }
        let mut y = top - scroll_y;
        for row in rows {
            let next = y + row.height();
            if next > top && y < bottom {
                paint_row(ctx, formats, row, (w, y, next), hover, (top, bottom), hit_boxes);
            }
            y = next;
        }
        unsafe {
            rt.PopAxisAlignedClip();
        }
    }

    let show_all = OverlayHitAction::Download(DownloadAction::ShowAll);
    let foot = (1.0, bottom, w - 1.0, h - 1.0);
    ctx.draw_line(0.0, bottom, w, bottom, line, 1.0);
    if hover == Some(&show_all) {
        ctx.fill_rounded(6.0, bottom + 5.0, w - 6.0, h - 5.0, 5.0, rgba(255, 255, 255, 0.06));
    }
    ctx.draw_text_center("Show all downloads", &formats.ui_12_med, foot.0, foot.1, foot.2, foot.3, rgb_f(203, 213, 225));
    push_hit(foot, show_all, everywhere, hit_boxes);
}

fn paint_row(
    ctx: &DrawCtx,
    formats: &TextFormats,
    row: &DownloadRow,
    (w, y, next): (f32, f32, f32),
    hover: Option<&OverlayHitAction>,
    clip: (f32, f32),
    hit_boxes: &mut Vec<OverlayHitBox>,
) {
    let mid = (y + next) * 0.5;
    ctx.draw_line(0.0, y, w, y, rgba(255, 255, 255, 0.08), 1.0);
    if let Some(open) = &row.open {
        let act = OverlayHitAction::Download(open.clone());
        let rect = (6.0, y + 4.0, w - 6.0, next - 4.0);
        if hover == Some(&act) {
            ctx.fill_rounded(rect.0, rect.1, rect.2, rect.3, 6.0, rgba(255, 255, 255, 0.06));
        }
        push_hit(rect, act, clip, hit_boxes);
    }

    ctx.fill_rounded(12.0, mid - 15.0, 42.0, mid + 15.0, 6.0, rgb_f(38, 44, 58));
    draw_kind(ctx, row.kind, 27.0, mid);

    let asks = row.state == RowState::Unconfirmed;
    let step = if asks { 58.0 } else { 28.0 };
    let buttons_l = w - 10.0 - row.buttons.len() as f32 * step;
    for (i, action) in row.buttons.iter().enumerate() {
        let l = buttons_l + i as f32 * step;
        if asks {
            let label = if matches!(action, DownloadAction::Keep(_)) { "Keep" } else { "Delete" };
            let act = OverlayHitAction::Download(action.clone());
            let rect = (l, mid - 12.0, l + 54.0, mid + 12.0);
            let alpha = if hover == Some(&act) { 0.16 } else { 0.08 };
            ctx.fill_rounded(rect.0, rect.1, rect.2, rect.3, 5.0, rgba(255, 255, 255, alpha));
            ctx.draw_text_center(label, &formats.ui_11, rect.0, rect.1, rect.2, rect.3, rgb_f(226, 232, 240));
            push_hit(rect, act, clip, hit_boxes);
        } else {
            icon_button(ctx, (l, mid - 13.0, l + 26.0, mid + 13.0), action.clone(), hover, clip, hit_boxes);
        }
    }

    let (tl, tr) = (52.0, buttons_l - 10.0);
    let detail_color = match row.state {
        RowState::Failed => rgb_f(253, 164, 175),
        RowState::Unconfirmed => AMBER,
        _ => rgb_f(154, 163, 178),
    };
    let name_color = rgb_f(226, 232, 240);
    if row.state == RowState::Active {
        ctx.draw_text(&row.name, &formats.ui_12_med, tl, mid - 27.0, tr, mid - 7.0, name_color);
        ctx.fill_rounded(tl, mid - 2.0, tr, mid + 2.0, 2.0, rgb_f(47, 54, 68));
        let done = row.progress.unwrap_or(0.0) * (tr - tl);
        if done >= 1.0 {
            let bar = if row.paused { rgb_f(148, 163, 184) } else { rgb_f(52, 211, 153) };
            ctx.fill_rounded(tl, mid - 2.0, tl + done, mid + 2.0, 2.0, bar);
        }
        ctx.draw_text(&row.detail, &formats.ui_11, tl, mid + 7.0, tr, mid + 25.0, detail_color);
    } else {
        ctx.draw_text(&row.name, &formats.ui_12_med, tl, mid - 19.0, tr, mid + 1.0, name_color);
        ctx.draw_text(&row.detail, &formats.ui_11, tl, mid, tr, mid + 18.0, detail_color);
    }
}

pub fn paint_button(ctx: &DrawCtx, formats: &TextFormats, state: ButtonState, cx: f32, cy: f32) {
    match state {
        ButtonState::Idle => ctx.draw_icon_download(cx, cy, rgb_f(203, 213, 225)),
        ButtonState::Done => {
            let green = rgb_f(110, 231, 183);
            ctx.stroke_circle(cx, cy, 7.0, green, 1.4);
            ctx.draw_polyline_round(&[(cx - 3.0, cy + 0.2), (cx - 0.8, cy + 2.4), (cx + 3.2, cy - 2.2)], green, 1.5);
        }
        ButtonState::Failed | ButtonState::Unconfirmed => {
            let failed = state == ButtonState::Failed;
            let color = if failed { rgb_f(253, 164, 175) } else { AMBER };
            ctx.stroke_circle(cx, cy, 7.0, color, 1.4);
            ctx.draw_line_round(cx, cy - 3.4, cx, cy + 0.6, color, 1.5);
            ctx.fill_circle(cx, cy + 3.3, 0.9, color);
        }
        ButtonState::Running { count, progress } => {
            const R: f32 = 10.5;
            ctx.stroke_circle(cx, cy, R, rgb_f(58, 66, 82), 2.0);
            let green = rgb_f(52, 211, 153);
            match progress {
                Some(p) => ctx.draw_arc(cx, cy, R, -90.0, p * 360.0, green, 2.0),
                // The size is not known: a short piece that moves along as data arrives.
                None => {
                    let ms = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map_or(0, |d| d.as_millis() % 1800);
                    ctx.draw_arc(cx, cy, R, ms as f32 / 5.0, 90.0, green, 2.0);
                }
            }
            if count > 1 {
                ctx.draw_text_center(&count.to_string(), &formats.ui_11_semi, cx - 10.0, cy - 10.0, cx + 10.0, cy + 10.0, rgb_f(226, 232, 240));
            } else {
                let white = rgb_f(226, 232, 240);
                ctx.draw_line_round(cx, cy - 4.0, cx, cy + 3.6, white, 1.4);
                ctx.draw_polyline_round(&[(cx - 3.0, cy + 0.8), (cx, cy + 3.8), (cx + 3.0, cy + 0.8)], white, 1.4);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: u64 = 1024 * 1024;

    fn item(id: u64, name: &str, status: &str, started_at: i64) -> DownloadItem {
        DownloadItem {
            id,
            history_id: Some(id as i64 + 100),
            filename: name.to_string(),
            path: format!("C:\\d\\{name}"),
            source_url: format!("https://x.example/{name}"),
            received_bytes: 40 * MB,
            total_bytes: 100 * MB,
            speed_bps: 2 * MB,
            status: status.to_string(),
            error: "",
            is_torrent: false,
            torrent_id: None,
            peers: 0,
            can_pause: status == "Downloading",
            can_resume: status == "Paused",
            is_live: is_running(status) || matches!(status, "Paused" | UNCONFIRMED),
            started_at,
            finished_at: 0,
            last_speed_bytes: 0,
            last_speed_at: None,
            agent_tab: None,
            agent_told: false,
            share: None,
        }
    }

    #[test]
    fn a_file_that_is_not_confirmed_asks_first() {
        let asks = row(&item(7, "setup.exe", UNCONFIRMED, 0), 0);
        assert_eq!(
            asks.buttons,
            vec![DownloadAction::Keep(7), DownloadAction::Remove(DownloadRef::Live(7))]
        );
        assert_eq!(asks.open, None);
        assert_eq!(button_state(&[], true, Some(true)), ButtonState::Unconfirmed);
        // One of an earlier session is gone: WebView2 deletes it when it closes.
        let mut old = item(0, "setup.exe", UNCONFIRMED, 0);
        old.is_live = false;
        assert_eq!(row(&old, 0).state, RowState::Failed);
    }

    #[test]
    fn a_shared_file_can_be_stopped_but_not_cleared() {
        let share = |peers| {
            Some(crate::app::ShareInfo { id: "abc".into(), link: "x".into(), peers, uploaded_bytes: 0, downloads: 0 })
        };
        let mut only = item(0, "a.zip", SHARING, 0);
        only.share = share(2);
        let r = row(&only, 0);
        assert_eq!((r.state, r.clearable), (RowState::Done, false));
        assert_eq!(r.detail, "100 MB · Sending to 2");
        assert_eq!(r.buttons.last(), Some(&DownloadAction::StopSharing("abc".into())));
        // A shared download can go off the list; the file then stays on it as shared.
        let mut download = item(0, "a.zip", "Complete", 0);
        download.share = share(0);
        assert!(can_clear(&download));
        assert_eq!(row(&download, 0).detail, "100 MB · Sharing");
    }

    #[test]
    fn amounts_share_a_unit_when_they_can() {
        let gb = 1024 * MB;
        assert_eq!(amount_text(gb * 24 / 10, gb * 57 / 10), "2.4 of 5.7 GB");
        assert_eq!(amount_text(640 * MB, 5 * gb), "640 MB of 5 GB");
        assert_eq!(amount_text(0, 5 * gb), "0 of 5 GB");
        assert_eq!(amount_text(500, 0), "500 B");
        assert_eq!(size_text(184 * 1024), "184 KB");
    }

    #[test]
    fn time_left_needs_a_speed_and_a_size() {
        assert_eq!(time_left_text(0, 100, 0), None);
        assert_eq!(time_left_text(50, 0, 10), None);
        assert_eq!(time_left_text(0, 100, 10).unwrap(), "10 sec left");
        assert_eq!(time_left_text(0, 1, 10).unwrap(), "1 sec left");
        assert_eq!(time_left_text(0, 80, 1).unwrap(), "1 min left");
        assert_eq!(time_left_text(0, 3900, 1).unwrap(), "1 h 5 min left");
        assert_eq!(time_left_text(0, 259_200, 1).unwrap(), "3 days left");
    }

    #[test]
    fn finished_times_read_naturally() {
        assert_eq!(ago_text(100, 90), "Just now");
        assert_eq!(ago_text(0, 125), "2 min ago");
        assert_eq!(ago_text(0, 7300), "2 h ago");
        assert_eq!(ago_text(0, 90_000), "1 day ago");
        assert_eq!(ago_text(0, 200_000), "2 days ago");
    }

    #[test]
    fn button_follows_running_then_last_outcome() {
        assert_eq!(button_state(&[], false, None), ButtonState::Idle);
        assert_eq!(button_state(&[], false, Some(true)), ButtonState::Done);
        assert_eq!(button_state(&[], false, Some(false)), ButtonState::Failed);
        assert_eq!(
            button_state(&[(25, 100), (25, 100)], false, Some(false)),
            ButtonState::Running { count: 2, progress: Some(0.25) }
        );
        assert_eq!(
            button_state(&[(25, 100), (25, 0)], false, None),
            ButtonState::Running { count: 2, progress: None }
        );
    }

    #[test]
    fn unfinished_downloads_come_first_then_the_newest() {
        let items = [
            item(1, "old.pdf", "Complete", 10),
            item(2, "new.pdf", "Complete", 30),
            item(3, "run.iso", "Downloading", 5),
            item(4, "bad.png", "Interrupted", 20),
        ];
        let rows = rows(&items, 90);
        let names: Vec<&str> = rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["run.iso", "new.pdf", "bad.png", "old.pdf"]);
        assert_eq!(rows[0].detail, "40 of 100 MB · 2 MB/s · 30 sec left");
        assert_eq!(rows[1].detail, "100 MB · 1 min ago");
    }

    #[test]
    fn each_state_offers_its_own_buttons() {
        let live = DownloadRef::Live(1);
        assert_eq!(
            row(&item(1, "a.zip", "Downloading", 0), 0).buttons,
            [DownloadAction::Pause(live), DownloadAction::Remove(live)]
        );
        let paused = row(&item(1, "a.zip", "Paused", 0), 0);
        assert_eq!(paused.detail, "Paused · 40 of 100 MB");
        assert_eq!(paused.buttons, [DownloadAction::Resume(live), DownloadAction::Remove(live)]);
        let done = row(&item(1, "a.zip", "Complete", 0), 0);
        assert_eq!(done.open, Some(DownloadAction::Open { path: "C:\\d\\a.zip".into(), name: done.name.clone() }));
        assert_eq!(done.buttons, [DownloadAction::Reveal("C:\\d\\a.zip".into()), DownloadAction::Remove(live)]);
        let mut lost = item(1, "a.zip", "Interrupted", 0);
        lost.error = "Connection lost";
        let lost = row(&lost, 0);
        assert_eq!(lost.detail, "Connection lost");
        assert_eq!(lost.open, None);
        assert!(matches!(lost.buttons[0], DownloadAction::Retry { target, .. } if target == live));
    }

    #[test]
    fn a_download_left_over_from_an_earlier_run_is_not_shown_as_running() {
        let mut old = item(0, "a.zip", "Downloading", 0);
        old.is_live = false;
        old.history_id = Some(7);
        let r = row(&old, 0);
        assert_eq!(r.state, RowState::Failed);
        assert_eq!(r.buttons.last(), Some(&DownloadAction::Remove(DownloadRef::History(7))));
    }

    #[test]
    fn clearing_leaves_what_is_still_going_on() {
        for (status, clears) in [
            ("Downloading", false),
            ("Paused", false),
            ("Seeding", false),
            (UNCONFIRMED, false),
            ("Complete", true),
            ("Interrupted", true),
        ] {
            let mut it = item(1, "a.zip", status, 0);
            it.is_live = true;
            assert_eq!(can_clear(&it), clears, "{status}");
        }
        // Left over from an earlier session.
        let mut old = item(0, "a.zip", "Downloading", 0);
        old.is_live = false;
        assert!(can_clear(&old));
    }

    #[test]
    fn long_lists_scroll() {
        let items: Vec<_> = (0..40).map(|i| item(i + 1, "a.pdf", "Complete", i as i64)).collect();
        let rows = rows(&items, 90);
        assert_eq!(rows.len(), MAX_ROWS);
        let h = height(&rows);
        assert_eq!(h, HEADER_H + MAX_LIST_H + FOOTER_H);
        assert_eq!(max_scroll(&rows, h), MAX_ROWS as f32 * DONE_ROW_H - MAX_LIST_H);
        assert_eq!(max_scroll(&[], height(&[])), 0.0);
    }
}
