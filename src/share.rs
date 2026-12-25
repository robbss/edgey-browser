//! Shares files through a link that opens in any browser. The file goes straight from this computer
//! to the other one (WebRTC), so a hidden page (`assets/share_host.js`) sends it while something is
//! shared. The link opens `docs/get.html`, which GitHub Pages serves.

use crate::app::{enqueue_bg_event, BgEvent};
use crate::webview::{guard_com_callback, log_webview_error};
use serde::{Deserialize, Serialize};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;
use webview2_com::Microsoft::Web::WebView2::Win32::{
    ICoreWebView2, ICoreWebView2Controller, ICoreWebView2Environment, ICoreWebView2Environment10,
    ICoreWebView2Environment14, ICoreWebView2_23,
    COREWEBVIEW2_FILE_SYSTEM_HANDLE_PERMISSION_READ_ONLY, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
};
use webview2_com::{
    take_pwstr, CreateCoreWebView2ControllerCompletedHandler, ProcessFailedEventHandler,
    WebMessageReceivedEventHandler, WebResourceRequestedEventHandler,
};
use windows::Win32::UI::Shell::SHCreateMemStream;
use windows::Win32::UI::WindowsAndMessaging::HWND_MESSAGE;
use windows_core::{IUnknown, Interface, HSTRING, PWSTR};

/// The part after `#` never leaves the browser that opens the link, so GitHub can't see it.
const LINK_PAGE: &str = "https://robbss.github.io/edgey-browser/get#";

/// Where the hidden page lives. Nothing is ever fetched from it: Edgey answers for it.
const HOST_PAGE: &str = "https://share.edgey.invalid/";
const HOST_JS: &str =
    concat!(include_str!("../docs/share.js"), "\n", include_str!("../assets/share_host.js"));

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShareSnapshot {
    pub id: String,
    pub name: String,
    pub path: String,
    pub total_bytes: u64,
    pub link: String,
    /// How many are downloading it now.
    pub peers: usize,
    pub uploaded_bytes: u64,
    /// How many times it was downloaded completely.
    pub downloads: u64,
    pub started_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Share {
    /// The secret in the link. Whoever has it can download the file.
    key: String,
    path: PathBuf,
    size: u64,
    modified: u64,
    started_at: i64,
    #[serde(default)]
    downloads: u64,
    #[serde(skip)]
    peers: usize,
    #[serde(skip)]
    sent: u64,
    /// `downloads` when the hidden page started, which counts from zero.
    #[serde(skip)]
    downloads_before: u64,
}

#[derive(Default)]
enum Host {
    #[default]
    None,
    Starting,
    Ready(ICoreWebView2Controller, ICoreWebView2),
}

thread_local! {
    static SHARES: RefCell<Vec<Share>> = const { RefCell::new(Vec::new()) };
    static HOST: RefCell<Host> = const { RefCell::new(Host::None) };
    static CRASHES: Cell<u32> = const { Cell::new(0) };
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum HostMessage {
    Ready,
    Progress { key: String, peers: usize, sent: u64, done: u64 },
    /// The file is no longer the one that was shared.
    Changed { key: String },
}

/// Size and last change, to tell whether a file is still the same.
fn mark_of(path: &Path) -> std::io::Result<(u64, u64)> {
    let meta = std::fs::metadata(path)?;
    if !meta.is_file() {
        return Err(std::io::Error::other("not a file"));
    }
    let modified = meta.modified()?.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
    Ok((meta.len(), modified))
}

fn name_of(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

fn new_key() -> String {
    use aes_gcm::aead::rand_core::RngCore;
    const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut bytes = [0u8; 16];
    aes_gcm::aead::OsRng.fill_bytes(&mut bytes);
    let n = u128::from_be_bytes(bytes);
    // Base64url: 21 digits of six bits, and the last two bits in the top of a 22nd.
    (0..22)
        .map(|i| {
            let six = if i < 21 { n >> (122 - 6 * i) } else { n << 4 };
            DIGITS[(six & 63) as usize] as char
        })
        .collect()
}

fn saved_path() -> PathBuf {
    crate::gestures::default_config_dir().join("shares.json")
}

fn load(file: &Path) -> Vec<Share> {
    std::fs::read(file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// Splits the saved list in what can go on, and the names of files that are no longer the same.
/// A file on a drive that isn't there now may come back, so that one stays.
fn still_same(saved: Vec<Share>) -> (Vec<Share>, Vec<String>) {
    let mut ended = Vec::new();
    let mut keep = saved;
    keep.retain(|s| {
        let same = match mark_of(&s.path) {
            Ok(mark) => mark == (s.size, s.modified),
            Err(_) => s.path.ancestors().last().is_some_and(|drive| !drive.exists()),
        };
        if !same {
            ended.push(name_of(&s.path));
        }
        same
    });
    (keep, ended)
}

fn save() {
    let list = SHARES.with(|s| serde_json::to_vec_pretty(&*s.borrow()));
    if let Ok(json) = list {
        if let Err(e) = crate::config::atomic_write(&saved_path(), &json) {
            log_webview_error(&format!("Shared files not saved: {e}"));
        }
    }
}

fn publish() {
    let list = SHARES.with(|s| {
        let snapshot = |s: &Share| ShareSnapshot {
            id: s.key.clone(),
            name: name_of(&s.path),
            path: s.path.to_string_lossy().into_owned(),
            total_bytes: s.size,
            link: format!("{LINK_PAGE}{}", s.key),
            peers: s.peers,
            uploaded_bytes: s.sent,
            downloads: s.downloads,
            started_at: s.started_at,
        };
        s.borrow().iter().map(snapshot).collect()
    });
    enqueue_bg_event(BgEvent::SharesSnapshot(list));
}

/// Shares the files that were shared when Edgey closed.
pub fn resume_saved() {
    let saved = load(&saved_path());
    if saved.is_empty() {
        return;
    }
    let (keep, ended) = still_same(saved);
    SHARES.with(|s| *s.borrow_mut() = keep);
    if !ended.is_empty() {
        save();
    }
    for name in ended {
        notify_ended(&name);
    }
    publish();
    update_host();
}

fn notify_ended(name: &str) {
    enqueue_bg_event(BgEvent::TorrentNotice(format!(
        "{name} is no longer shared: it was changed, moved or deleted"
    )));
}

/// Shares a file and returns its link. A file that is shared already keeps the link it has.
pub fn start(path: PathBuf) -> Result<String, String> {
    let name = name_of(&path);
    let (size, modified) = mark_of(&path).map_err(|_| format!("{name} can't be shared"))?;
    let same = |s: &&Share| s.path == path && (s.size, s.modified) == (size, modified);
    if let Some(key) = SHARES.with(|s| s.borrow().iter().find(same).map(|s| s.key.clone())) {
        return Ok(format!("{LINK_PAGE}{key}"));
    }
    let share = Share {
        key: new_key(),
        path,
        size,
        modified,
        started_at: crate::app::unix_timestamp_now(),
        downloads: 0,
        peers: 0,
        sent: 0,
        downloads_before: 0,
    };
    let link = format!("{LINK_PAGE}{}", share.key);
    SHARES.with(|s| s.borrow_mut().push(share.clone()));
    save();
    publish();
    match host_webview() {
        Some(webview) => send_share(&webview, &share),
        None => update_host(),
    }
    Ok(link)
}

pub fn stop(id: &str) {
    if let Some(webview) = host_webview() {
        let json = serde_json::json!({ "type": "remove", "key": id }).to_string();
        crate::webview::post_json_to_webview(&webview, &json);
    }
    forget(id);
}

fn forget(key: &str) -> Option<Share> {
    let gone = SHARES.with(|s| {
        let mut list = s.borrow_mut();
        let at = list.iter().position(|s| s.key == key)?;
        Some(list.remove(at))
    })?;
    save();
    publish();
    Some(gone)
}

fn host_webview() -> Option<ICoreWebView2> {
    HOST.with(|h| match &*h.borrow() {
        Host::Ready(_, webview) => Some(webview.clone()),
        _ => None,
    })
}

/// Starts the hidden page when something is shared and WebView2 is there.
pub fn update_host() {
    let wanted = SHARES.with(|s| !s.borrow().is_empty());
    let idle = HOST.with(|h| matches!(*h.borrow(), Host::None));
    if !wanted || !idle {
        return;
    }
    let Some(env) = crate::app::get_shared_env() else {
        return;
    };
    HOST.with(|h| *h.borrow_mut() = Host::Starting);
    if let Err(e) = create_host(&env) {
        log_webview_error(&format!("Share page not started: {e:?}"));
        HOST.with(|h| *h.borrow_mut() = Host::None);
    }
}

/// Ends the hidden page. What was shared stays on the list, for `update_host`.
pub fn close_host() {
    if let Host::Ready(controller, _) = HOST.with(|h| h.take()) {
        unsafe {
            let _ = controller.Close();
        }
    }
}

fn create_host(env: &ICoreWebView2Environment) -> windows_core::Result<()> {
    let page_env = env.clone();
    let created = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(move |result, controller| {
        guard_com_callback("CreateCoreWebView2ControllerCompletedHandler(Share)", || {
            let current = crate::app::get_shared_env().is_some_and(|e| e == page_env)
                && HOST.with(|h| matches!(*h.borrow(), Host::Starting));
            let ready = result.and_then(|_| {
                let controller = controller.ok_or_else(windows_core::Error::empty)?;
                if !current {
                    unsafe { controller.Close()? };
                    return Err(windows_core::Error::empty());
                }
                let webview = open_host_page(&page_env, &controller)?;
                Ok((controller, webview))
            });
            match ready {
                Ok((controller, webview)) => HOST.with(|h| *h.borrow_mut() = Host::Ready(controller, webview)),
                Err(e) if current => {
                    log_webview_error(&format!("Share page not opened: {e:?}"));
                    HOST.with(|h| *h.borrow_mut() = Host::None);
                }
                Err(_) => {}
            }
            Ok(())
        })
    }));
    unsafe {
        // A profile of its own, so that no extension or cookie comes near it.
        let env10 = env.cast::<ICoreWebView2Environment10>()?;
        let options = env10.CreateCoreWebView2ControllerOptions()?;
        options.SetProfileName(&HSTRING::from("EdgeyShare"))?;
        options.SetIsInPrivateModeEnabled(true)?;
        env10.CreateCoreWebView2ControllerWithOptions(HWND_MESSAGE, &options, &created)
    }
}

fn open_host_page(
    env: &ICoreWebView2Environment,
    controller: &ICoreWebView2Controller,
) -> windows_core::Result<ICoreWebView2> {
    let env = env.clone();
    let mut token = 0i64;
    unsafe {
        let webview = controller.CoreWebView2()?;

        #[allow(deprecated)]
        webview.AddWebResourceRequestedFilter(
            &HSTRING::from(format!("{HOST_PAGE}*")),
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
        )?;
        let respond = WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
            guard_com_callback("WebResourceRequestedEventHandler(Share)", || {
                let Some(args) = args else { return Ok(()) };
                let mut uri = PWSTR::null();
                args.Request()?.Uri(&mut uri)?;
                let (kind, body) = if take_pwstr(uri).ends_with(".js") {
                    ("text/javascript", HOST_JS)
                } else {
                    ("text/html", "<!DOCTYPE html><meta charset=utf-8><script src=host.js></script>")
                };
                let stream = SHCreateMemStream(Some(body.as_bytes()));
                let headers = HSTRING::from(format!("Content-Type: {kind}; charset=utf-8"));
                let response =
                    env.CreateWebResourceResponse(stream.as_ref(), 200, &HSTRING::from("OK"), &headers)?;
                args.SetResponse(&response)
            })
        }));
        webview.add_WebResourceRequested(&respond, &mut token)?;

        let received = WebMessageReceivedEventHandler::create(Box::new(|sender, args| {
            guard_com_callback("WebMessageReceivedEventHandler(Share)", || {
                let (Some(webview), Some(args)) = (sender, args) else { return Ok(()) };
                let mut json = PWSTR::null();
                args.WebMessageAsJson(&mut json)?;
                if let Ok(message) = serde_json::from_str(&take_pwstr(json)) {
                    on_host_message(&webview, message);
                }
                Ok(())
            })
        }));
        webview.add_WebMessageReceived(&received, &mut token)?;

        let failed = ProcessFailedEventHandler::create(Box::new(|sender, _| {
            guard_com_callback("ProcessFailedEventHandler(Share)", || {
                // When the whole browser went down, the app makes a new one, and calls `close_host`
                // and `update_host`.
                log_webview_error("Share page process failed");
                CRASHES.with(|c| c.set(c.get() + 1));
                match sender {
                    Some(webview) if CRASHES.with(|c| c.get()) < 5 => webview.Reload(),
                    _ => Ok(()),
                }
            })
        }));
        webview.add_ProcessFailed(&failed, &mut token)?;

        webview.Navigate(&HSTRING::from(HOST_PAGE))?;
        Ok(webview)
    }
}

fn on_host_message(webview: &ICoreWebView2, message: HostMessage) {
    match message {
        HostMessage::Ready => {
            let list = SHARES.with(|s| {
                let mut list = s.borrow_mut();
                for share in list.iter_mut() {
                    (share.peers, share.sent, share.downloads_before) = (0, 0, share.downloads);
                }
                list.clone()
            });
            for share in &list {
                send_share(webview, share);
            }
        }
        HostMessage::Progress { key, peers, sent, done } => {
            let more_downloads = SHARES.with(|s| {
                let mut list = s.borrow_mut();
                let share = list.iter_mut().find(|s| s.key == key)?;
                let before = share.downloads;
                (share.peers, share.sent) = (peers, sent);
                share.downloads = share.downloads_before + done;
                Some(share.downloads != before)
            });
            if more_downloads == Some(true) {
                save();
            }
            if more_downloads.is_some() {
                publish();
            }
        }
        HostMessage::Changed { key } => {
            if let Some(share) = forget(&key) {
                notify_ended(&name_of(&share.path));
            }
        }
    }
}

/// Hands the hidden page a file, which it can read but not change.
fn send_share(webview: &ICoreWebView2, share: &Share) {
    let send = || unsafe {
        let env = crate::app::get_shared_env().ok_or_else(windows_core::Error::empty)?;
        let env = env.cast::<ICoreWebView2Environment14>()?;
        let handle = env.CreateWebFileSystemFileHandle(
            &HSTRING::from(share.path.as_os_str()),
            COREWEBVIEW2_FILE_SYSTEM_HANDLE_PERMISSION_READ_ONLY,
        )?;
        let mut items = [Some(handle.cast::<IUnknown>()?)];
        let mut objects = None;
        env.CreateObjectCollection(1, items.as_mut_ptr(), &mut objects)?;
        let json = serde_json::json!({ "type": "add", "key": share.key, "name": name_of(&share.path) });
        webview.cast::<ICoreWebView2_23>()?.PostWebMessageAsJsonWithAdditionalObjects(
            &HSTRING::from(json.to_string()),
            objects.as_ref().map(|o| o.cast()).transpose()?.as_ref(),
        )
    };
    let result: windows_core::Result<()> = send();
    if let Err(e) = result {
        log_webview_error(&format!("File not handed to the share page: {e:?}"));
        enqueue_bg_event(BgEvent::TorrentNotice(format!(
            "{} can't be shared. WebView2 may need an update",
            name_of(&share.path)
        )));
        forget(&share.key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_whole_and_random() {
        let (a, b) = (new_key(), new_key());
        assert_ne!(a, b);
        assert_eq!(a.len(), 22);
        assert!(a.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_'));
        // Only two bits are left for the last digit. Browsers refuse a link where the others are set.
        assert!(a.ends_with(['A', 'Q', 'g', 'w']));
    }

    #[test]
    fn a_changed_or_deleted_file_is_not_shared_after_a_restart() {
        let dir = std::env::temp_dir().join(format!("edgey_share_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let share = |name: &str| {
            let path = dir.join(name);
            std::fs::write(&path, name).unwrap();
            let (size, modified) = mark_of(&path).unwrap();
            Share {
                key: new_key(),
                path,
                size,
                modified,
                started_at: 5,
                downloads: 2,
                peers: 0,
                sent: 0,
                downloads_before: 0,
            }
        };
        let (same, changed, deleted) = (share("same.txt"), share("changed.txt"), share("deleted.txt"));
        let away = Share { path: "\\\\?\\Volume{00000000-0000-0000-0000-000000000000}\\x.txt".into(), ..same.clone() };
        std::fs::write(&changed.path, "something else").unwrap();
        std::fs::remove_file(&deleted.path).unwrap();
        assert!(mark_of(&dir).is_err(), "folders can't be shared");

        let file = dir.join("shares.json");
        let all = vec![same.clone(), changed, deleted, away.clone()];
        std::fs::write(&file, serde_json::to_vec(&all).unwrap()).unwrap();
        let (keep, ended) = still_same(load(&file));
        assert_eq!(keep, [same, away]);
        assert_eq!(ended, ["changed.txt", "deleted.txt"]);
        assert!(load(&dir.join("none.json")).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
