//! Where downloads and torrents are saved, and the dialogs that pick those places.

use crate::config::{Config, TorrentSeeding};
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::RwLock;
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::Shell::{
    FOLDERID_Downloads, FileOpenDialog, FileSaveDialog, IFileDialog, IShellItem,
    SHCreateItemFromParsingName, SHGetKnownFolderPath, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST,
    FOS_PICKFOLDERS, KF_FLAG_DEFAULT, SIGDN_FILESYSPATH,
};
use windows_core::HSTRING;

/// The torrent engine asks for 16 KB at a time and drops the peer when a limit is lower than that.
pub const MIN_LIMIT_KBPS: u32 = 32;

/// The download settings in use, with folders that existed when they were applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadOptions {
    pub dir: PathBuf,
    pub torrent_dir: PathBuf,
    pub ask: bool,
    pub torrent_down: Option<NonZeroU32>,
    pub torrent_up: Option<NonZeroU32>,
    pub seeding: TorrentSeeding,
    pub torrent_peers: usize,
}

static OPTIONS: RwLock<Option<DownloadOptions>> = RwLock::new(None);

impl DownloadOptions {
    fn from_config(cfg: &Config) -> Self {
        let dir = chosen_dir(&cfg.download_dir).unwrap_or_else(system_downloads_dir);
        Self {
            torrent_dir: chosen_dir(&cfg.torrent_dir).unwrap_or_else(|| dir.clone()),
            dir,
            ask: cfg.download_ask,
            torrent_down: limit_bps(cfg.torrent_down_kbps),
            torrent_up: limit_bps(cfg.torrent_up_kbps),
            seeding: cfg.torrent_seeding,
            torrent_peers: cfg.torrent_peers.clamp(1, 1000) as usize,
        }
    }
}

/// The folder the user picked, unless it is gone (a removed drive, or a setup from another PC).
fn chosen_dir(raw: &str) -> Option<PathBuf> {
    let dir = PathBuf::from(raw.trim());
    (dir.is_absolute() && dir.is_dir()).then_some(dir)
}

/// Bytes per second for a limit in KB/s. 0 means no limit.
fn limit_bps(kbps: u32) -> Option<NonZeroU32> {
    if kbps == 0 {
        return None;
    }
    NonZeroU32::new(kbps.max(MIN_LIMIT_KBPS).saturating_mul(1024))
}

/// Takes over the settings in `cfg`. Returns whether the folder for downloads changed.
pub fn apply(cfg: &Config) -> bool {
    let new = DownloadOptions::from_config(cfg);
    let old = OPTIONS
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .replace(new.clone());
    if old.as_ref() != Some(&new) {
        crate::torrent::apply_limits();
    }
    old.is_none_or(|o| o.dir != new.dir)
}

pub fn options() -> DownloadOptions {
    OPTIONS
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .unwrap_or_else(|| DownloadOptions::from_config(&Config::default()))
}

/// The user's Downloads folder, also when they moved it to another drive.
pub fn system_downloads_dir() -> PathBuf {
    let known = unsafe {
        SHGetKnownFolderPath(&FOLDERID_Downloads, KF_FLAG_DEFAULT, None)
            .ok()
            .and_then(|p| {
                let path = p.to_string().ok();
                CoTaskMemFree(Some(p.as_ptr() as *const _));
                path.map(PathBuf::from)
            })
    };
    let dir = known.unwrap_or_else(|| {
        std::env::var("USERPROFILE")
            .map(PathBuf::from)
            .unwrap_or_default()
            .join("Downloads")
    });
    let _ = std::fs::create_dir_all(&dir);
    dir
}

unsafe fn show_dialog(dialog: &IFileDialog, owner: HWND, start: Option<&Path>) -> Option<PathBuf> {
    if let Some(start) = start {
        let start = HSTRING::from(start);
        if let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(&start, None) {
            let _ = dialog.SetFolder(&item);
        }
    }
    dialog.Show(Some(owner)).ok()?;
    let name = dialog.GetResult().ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
    let path = name.to_string().ok();
    CoTaskMemFree(Some(name.as_ptr() as *const _));
    path.map(PathBuf::from)
}

pub fn pick_folder(owner: HWND, title: &str, start: Option<&Path>) -> Option<PathBuf> {
    unsafe {
        let dialog: IFileDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let opts = dialog.GetOptions().ok()?;
        dialog
            .SetOptions(opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST)
            .ok()?;
        dialog.SetTitle(&HSTRING::from(title)).ok()?;
        show_dialog(&dialog, owner, start)
    }
}

pub fn pick_file(owner: HWND, title: &str) -> Option<PathBuf> {
    unsafe {
        let dialog: IFileDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let opts = dialog.GetOptions().ok()?;
        dialog.SetOptions(opts | FOS_FORCEFILESYSTEM | FOS_FILEMUSTEXIST).ok()?;
        dialog.SetTitle(&HSTRING::from(title)).ok()?;
        show_dialog(&dialog, owner, None)
    }
}

/// Asks where to save a file, starting from `suggested`. Windows asks before replacing a file.
pub fn pick_save_path(owner: HWND, suggested: &Path) -> Option<PathBuf> {
    unsafe {
        let dialog: IFileDialog =
            CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let opts = dialog.GetOptions().ok()?;
        dialog.SetOptions(opts | FOS_FORCEFILESYSTEM).ok()?;
        dialog.SetFileName(&HSTRING::from(suggested.file_name()?)).ok()?;
        if let Some(ext) = suggested.extension() {
            let _ = dialog.SetDefaultExtension(&HSTRING::from(ext));
        }
        show_dialog(&dialog, owner, suggested.parent())
    }
}

/// Whether `path` is directly inside `dir`, ignoring case like Windows does.
pub fn is_in_dir(path: &str, dir: &str) -> bool {
    let norm = |p: &Path| p.to_string_lossy().trim_end_matches('\\').to_lowercase();
    Path::new(path)
        .parent()
        .is_some_and(|parent| norm(parent) == norm(Path::new(dir)))
}

/// Whether the file at `path` is complete, with `size` bytes. WebView2 marks it as coming from the
/// internet at the very end, and calls the download finished moments later. A file from this PC or
/// the local network gets no mark. There, WebView2 letting go of the file tells that it is done.
pub fn has_arrived(path: &Path, size: u64) -> bool {
    let mark_age = std::fs::metadata(path)
        .ok()
        .filter(|m| m.len() == size)
        .and_then(|m| m.modified().ok()?.elapsed().ok());
    mark_age.is_some_and(|age| age.as_secs() >= 2) && (zone_mark(path).exists() || !is_being_written(path))
}

fn is_being_written(path: &Path) -> bool {
    use std::os::windows::fs::OpenOptionsExt;
    const SHARE_READ_DELETE: u32 = 5;
    std::fs::OpenOptions::new().read(true).share_mode(SHARE_READ_DELETE).open(path).is_err()
}

/// Whether SmartScreen looked at the file. It leaves a mark of its own.
pub fn checked_by_smartscreen(path: &Path) -> bool {
    let mut mark = path.as_os_str().to_os_string();
    mark.push(":SmartScreen");
    Path::new(&mark).exists()
}

/// The mark that makes Windows check a program from the internet before it runs.
fn zone_mark(path: &Path) -> PathBuf {
    let mut mark = path.as_os_str().to_os_string();
    mark.push(":Zone.Identifier");
    mark.into()
}

/// Makes sure that cancelling the download at `path` leaves the file in place, for a while.
/// WebView2 deletes what it cancels, which fails as long as someone else has the file open.
pub fn protect_from_cancel(path: &Path) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::windows::fs::OpenOptionsExt;
    const SHARE_READ_WRITE: u32 = 3;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(SHARE_READ_WRITE)
        .open(path)?;
    // Only now, as marking a missing file would create it.
    if let Ok(mut f) = std::fs::OpenOptions::new().write(true).create_new(true).open(zone_mark(path)) {
        let _ = f.write_all(b"[ZoneTransfer]\r\nZoneId=3\r\n");
    }
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(10));
        drop(file);
    });
    Ok(())
}

/// What to drag for a download. The path of a torrent is the folder it was saved in, which can
/// hold other things too, so there it is the entry called `name`.
pub fn file_to_drag(path: &str, name: &str) -> Option<PathBuf> {
    let path = PathBuf::from(path);
    if path.is_file() || (path.is_dir() && path.file_name().is_some_and(|n| n == name)) {
        return Some(path);
    }
    let mut parts = Path::new(name).components();
    let plain = matches!(parts.next(), Some(std::path::Component::Normal(_))) && parts.next().is_none();
    let inside = path.join(name);
    (plain && inside.exists()).then_some(inside)
}

/// Whether the file of a finished download is gone from its folder. On a drive that isn't there
/// right now, that is not known.
pub fn is_gone(path: &str, name: &str, is_torrent: bool) -> bool {
    let mut file = PathBuf::from(path);
    if is_torrent && file.file_name().is_none_or(|n| n != name) {
        let mut parts = Path::new(name).components();
        if !matches!(parts.next(), Some(std::path::Component::Normal(_))) || parts.next().is_some() {
            return false;
        }
        file.push(name);
    }
    matches!(file.try_exists(), Ok(false)) && file.ancestors().last().is_some_and(Path::exists)
}

/// Whether the button that drags is still down. The drag would otherwise wait for a release that
/// has already been.
pub fn drag_button_held() -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON};
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_SWAPBUTTON};
    unsafe {
        let swapped = GetSystemMetrics(SM_SWAPBUTTON) != 0;
        let button = if swapped { VK_RBUTTON } else { VK_LBUTTON };
        GetAsyncKeyState(button.0 as i32) < 0
    }
}

/// Lets the user drop a copy of `path` in another app. Returns once the mouse button is released.
pub fn drag_file(hwnd: HWND, path: &Path) -> windows_core::Result<()> {
    use windows::Win32::System::Com::IDataObject;
    use windows::Win32::System::Ole::{OleInitialize, DROPEFFECT_COPY};
    use windows::Win32::UI::Shell::{BHID_DataObject, SHDoDragDrop};
    unsafe {
        // Dragging needs this on top of what the thread has. Doing it again is harmless.
        OleInitialize(None)?;
        let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(path), None)?;
        let data: IDataObject = item.BindToHandler(None, &BHID_DataObject)?;
        SHDoDragDrop(Some(hwnd), &data, None, DROPEFFECT_COPY)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_kept_file_survives_deleting_and_is_marked() {
        let dir = std::env::temp_dir().join(format!("edgey-keep-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("setup.exe");
        std::fs::write(&file, b"x").unwrap();
        protect_from_cancel(&file).unwrap();
        assert!(std::fs::remove_file(&file).is_err());
        assert!(file.exists());
        let mark = std::fs::read_to_string(format!("{}:Zone.Identifier", file.display())).unwrap();
        assert!(mark.contains("ZoneId=3"));
        // Marked just now, so WebView2 could still be about to call it finished.
        assert!(!has_arrived(&file, 1));
        assert!(protect_from_cancel(&dir.join("missing.exe")).is_err());
    }

    #[test]
    fn dragging_a_torrent_takes_only_its_own_files() {
        let dir = std::env::temp_dir().join(format!("edgey-drag-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("photos")).unwrap();
        std::fs::write(dir.join("a.pdf"), b"x").unwrap();
        let d = dir.to_str().unwrap();
        assert_eq!(file_to_drag(d, "photos"), Some(dir.join("photos")));
        assert_eq!(file_to_drag(dir.join("a.pdf").to_str().unwrap(), "a.pdf"), Some(dir.join("a.pdf")));
        assert_eq!(file_to_drag(d, "gone"), None);
        assert_eq!(file_to_drag(d, ".."), None);
        assert_eq!(file_to_drag(d, ""), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_deleted_file_is_gone_but_one_on_a_missing_drive_is_not() {
        let dir = std::env::temp_dir().join(format!("edgey-gone-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("photos")).unwrap();
        std::fs::write(dir.join("a.pdf"), b"x").unwrap();
        let at = |name: &str| dir.join(name).to_str().unwrap().to_string();
        let d = dir.to_str().unwrap();
        assert!(!is_gone(&at("a.pdf"), "a.pdf", false));
        assert!(is_gone(&at("b.pdf"), "b.pdf", false));
        assert!(is_gone(&at("no-folder\\b.pdf"), "b.pdf", false));
        assert!(!is_gone(d, "photos", true));
        assert!(!is_gone(&at("photos"), "photos", true));
        assert!(is_gone(d, "films", true));
        assert!(!is_gone(d, "\\\\server\\share\\films", true));
        if let Some(drive) = ('A'..='Z').rev().find(|l| !Path::new(&format!("{l}:\\")).exists()) {
            assert!(!is_gone(&format!("{drive}:\\x\\b.pdf"), "b.pdf", false));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_folders_fall_back() {
        let base = std::env::temp_dir().join(format!("edgey_dl_opts_{}", std::process::id()));
        std::fs::create_dir_all(&base).unwrap();
        let picked = base.to_string_lossy().to_string();
        let gone = base.join("gone").to_string_lossy().to_string();
        let opts = |download: &str, torrent: &str| {
            DownloadOptions::from_config(&Config {
                download_dir: download.to_string(),
                torrent_dir: torrent.to_string(),
                ..Config::default()
            })
        };

        let default = system_downloads_dir();
        assert!(default.is_absolute());
        assert_eq!(opts("", "").dir, default);
        assert_eq!(opts(&gone, "").dir, default);
        assert_eq!(opts("relative", "").dir, default);
        // Torrents follow the download folder until they get their own.
        assert_eq!(opts(&picked, "").torrent_dir, base);
        assert_eq!(opts(&picked, &gone).torrent_dir, base);
        let split = opts("", &picked);
        assert_eq!((split.dir, split.torrent_dir), (default, base.clone()));
        let _ = std::fs::remove_dir(&base);
    }

    #[test]
    fn limits_never_go_below_one_request() {
        let bps = |k| limit_bps(k).map(NonZeroU32::get);
        assert_eq!(bps(0), None);
        assert_eq!(bps(1), Some(32 * 1024));
        assert_eq!(bps(500), Some(500 * 1024));
        assert_eq!(bps(u32::MAX), Some(u32::MAX));
    }

    #[test]
    fn finds_files_directly_in_a_folder() {
        assert!(is_in_dir(r"C:\Users\Me\Downloads\a.zip", r"c:\users\me\downloads\"));
        assert!(is_in_dir(r"D:\a.zip", r"D:\"));
        assert!(!is_in_dir(r"C:\Users\Me\Desktop\a.zip", r"C:\Users\Me\Downloads"));
        assert!(!is_in_dir("", r"C:\Users\Me\Downloads"));
    }
}
