//! What sites may use, such as the camera. WebView2 asks the user and stores the answers per site
//! in the profile; this reads and changes those answers.

use serde::{Deserialize, Serialize};
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{
    GetNonDefaultPermissionSettingsCompletedHandler, SetPermissionStateCompletedHandler,
};
use windows_core::{Interface, HSTRING, PWSTR};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionState {
    Ask,
    Allow,
    Block,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SitePermission {
    pub origin: String,
    /// A key from `KINDS`.
    pub kind: &'static str,
    pub label: &'static str,
    pub state: PermissionState,
}

/// Key, name and WebView2's number for each permission. The site panel offers the first
/// `PANEL_KINDS`; the others only show up in Settings once a site has an answer for them.
pub const KINDS: &[(&str, &str, COREWEBVIEW2_PERMISSION_KIND)] = &[
    ("camera", "Camera", COREWEBVIEW2_PERMISSION_KIND_CAMERA),
    ("microphone", "Microphone", COREWEBVIEW2_PERMISSION_KIND_MICROPHONE),
    ("location", "Location", COREWEBVIEW2_PERMISSION_KIND_GEOLOCATION),
    ("notifications", "Notifications", COREWEBVIEW2_PERMISSION_KIND_NOTIFICATIONS),
    ("clipboard", "Read clipboard", COREWEBVIEW2_PERMISSION_KIND_CLIPBOARD_READ),
    (
        "downloads",
        "Several downloads",
        COREWEBVIEW2_PERMISSION_KIND_MULTIPLE_AUTOMATIC_DOWNLOADS,
    ),
    ("files", "Edit files", COREWEBVIEW2_PERMISSION_KIND_FILE_READ_WRITE),
    ("autoplay", "Autoplay", COREWEBVIEW2_PERMISSION_KIND_AUTOPLAY),
    ("fonts", "Installed fonts", COREWEBVIEW2_PERMISSION_KIND_LOCAL_FONTS),
    ("sensors", "Motion sensors", COREWEBVIEW2_PERMISSION_KIND_OTHER_SENSORS),
    ("midi", "MIDI devices", COREWEBVIEW2_PERMISSION_KIND_MIDI_SYSTEM_EXCLUSIVE_MESSAGES),
    ("windows", "Window placement", COREWEBVIEW2_PERMISSION_KIND_WINDOW_MANAGEMENT),
];
pub const PANEL_KINDS: usize = 6;

pub fn key_of(kind: COREWEBVIEW2_PERMISSION_KIND) -> Option<&'static str> {
    KINDS.iter().find(|k| k.2 == kind).map(|k| k.0)
}

/// Scheme, host and port of a web page, the way WebView2 names a site.
pub fn origin_of(url: &str) -> Option<String> {
    let parsed = url::Url::parse(url).ok()?;
    matches!(parsed.scheme(), "http" | "https").then(|| parsed.origin().ascii_serialization())
}

fn profile(webview: &ICoreWebView2) -> Option<ICoreWebView2Profile4> {
    unsafe { webview.cast::<ICoreWebView2_13>().ok()?.Profile().ok()?.cast().ok() }
}

/// Every site with an answer in the webview's profile, sorted by site.
pub fn list(webview: &ICoreWebView2, done: impl FnOnce(Vec<SitePermission>) + 'static) {
    let Some(profile) = profile(webview) else {
        return;
    };
    let handler =
        GetNonDefaultPermissionSettingsCompletedHandler::create(Box::new(move |_, items| {
            let mut found = Vec::new();
            if let Some(items) = items {
                let mut count = 0u32;
                unsafe {
                    let _ = items.Count(&mut count);
                }
                for i in 0..count {
                    found.extend(unsafe { items.GetValueAtIndex(i) }.ok().and_then(|s| read(&s)));
                }
            }
            found.sort_by(|a, b| (&a.origin, a.label).cmp(&(&b.origin, b.label)));
            done(found);
            Ok(())
        }));
    unsafe {
        let _ = profile.GetNonDefaultPermissionSettings(&handler);
    }
}

fn read(setting: &ICoreWebView2PermissionSetting) -> Option<SitePermission> {
    let mut kind = COREWEBVIEW2_PERMISSION_KIND::default();
    let mut state = COREWEBVIEW2_PERMISSION_STATE::default();
    let mut origin = PWSTR::null();
    unsafe {
        setting.PermissionKind(&mut kind).ok()?;
        setting.PermissionState(&mut state).ok()?;
        setting.PermissionOrigin(&mut origin).ok()?;
    }
    let origin = origin_of(&webview2_com::take_pwstr(origin))?;
    let (key, label, _) = KINDS.iter().find(|k| k.2 == kind)?;
    let state = match state {
        COREWEBVIEW2_PERMISSION_STATE_ALLOW => PermissionState::Allow,
        COREWEBVIEW2_PERMISSION_STATE_DENY => PermissionState::Block,
        _ => return None,
    };
    Some(SitePermission { origin, kind: key, label, state })
}

pub fn set(
    webview: &ICoreWebView2,
    origin: &str,
    kind: &str,
    state: PermissionState,
    done: impl FnOnce(bool) + 'static,
) {
    let (Some(profile), Some((_, _, kind))) =
        (profile(webview), KINDS.iter().find(|k| k.0 == kind))
    else {
        return done(false);
    };
    let state = match state {
        PermissionState::Ask => COREWEBVIEW2_PERMISSION_STATE_DEFAULT,
        PermissionState::Allow => COREWEBVIEW2_PERMISSION_STATE_ALLOW,
        PermissionState::Block => COREWEBVIEW2_PERMISSION_STATE_DENY,
    };
    let handler = SetPermissionStateCompletedHandler::create(Box::new(move |result| {
        done(result.is_ok());
        Ok(())
    }));
    unsafe {
        let _ = profile.SetPermissionState(*kind, &HSTRING::from(origin), state, &handler);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origins_leave_out_paths_and_default_ports() {
        assert_eq!(origin_of("https://meet.example.com:443/a?b").as_deref(), Some("https://meet.example.com"));
        assert_eq!(origin_of("http://localhost:8080/").as_deref(), Some("http://localhost:8080"));
        assert_eq!(origin_of("edgey://settings"), None);
        assert_eq!(origin_of("chrome-extension://abc/x.html"), None);
    }

    #[test]
    fn every_permission_has_its_own_key() {
        let keys: std::collections::HashSet<_> = KINDS.iter().map(|k| k.0).collect();
        assert_eq!(keys.len(), KINDS.len());
        assert_eq!(key_of(COREWEBVIEW2_PERMISSION_KIND_GEOLOCATION), Some("location"));
        assert_eq!(key_of(COREWEBVIEW2_PERMISSION_KIND_UNKNOWN_PERMISSION), None);
    }
}
