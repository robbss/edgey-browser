use crate::app::{enqueue_bg_event, BgEvent};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::io::{Cursor, Read};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use url::Url;
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FileOpenDialog, IFileOpenDialog, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST,
    FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
};
use windows_core::{HSTRING, PCWSTR};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
pub const EXT_UPDATE_INTERVAL_SECS: u64 = 24 * 60 * 60;
const CWS_PROD_VERSION: &str = "144.0.0.0";
const MAX_ARCHIVE_ENTRIES: usize = 10_000;
const MAX_SINGLE_FILE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_TOTAL_EXTRACTED_BYTES: u64 = 256 * 1024 * 1024;

pub(crate) const EXT_COMPAT_SHIM_JS: &str = include_str!("../assets/ext_compat_shim.js");
const EXT_ACTION_TRIGGER_JS: &str = include_str!("../assets/ext_action_trigger.js");
const EXT_ACTION_TRIGGER_HTML: &str = "<!doctype html><meta charset=\"utf-8\"><script src=\"/edgey_ext_shim.js\"></script><script src=\"/edgey_action_trigger.js\"></script>";

static EXT_UPDATE_IN_FLIGHT: AtomicBool = AtomicBool::new(false);
static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

struct UpdateInFlightGuard;
impl Drop for UpdateInFlightGuard {
    fn drop(&mut self) {
        EXT_UPDATE_IN_FLIGHT.store(false, Ordering::Release);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ExtensionSource {
    ChromeWebStore { store_id: String },
    Archive { filename: String },
    Unpacked,
}

impl ExtensionSource {
    pub fn store_id(&self) -> Option<&str> {
        match self {
            ExtensionSource::ChromeWebStore { store_id } => Some(store_id.as_str()),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtensionRecord {
    pub id: String,
    pub path: String,
    pub source: ExtensionSource,
    pub name: String,
    pub version: String,
    pub description: String,
    pub enabled: bool,
    pub pinned: bool,
    pub popup_path: Option<String>,
    pub options_path: Option<String>,
    #[serde(default)]
    pub has_background: bool,
    pub icon_data_uri: String,
    pub manifest_version: u32,
    pub installed_at: i64,
    pub updated_at: i64,
    pub last_error: Option<String>,
}

impl ExtensionRecord {
    pub fn lookup_key(&self) -> String {
        if let Some(sid) = self.source.store_id() {
            format!("cws:{sid}")
        } else {
            format!("path:{}", self.path.to_ascii_lowercase())
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ExtensionsRegistry {
    #[serde(default)]
    pub extensions: Vec<ExtensionRecord>,
    #[serde(default)]
    pub last_update_check_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParsedManifest {
    pub name: String,
    pub version: String,
    pub description: String,
    pub manifest_version: u32,
    pub popup_path: Option<String>,
    pub options_path: Option<String>,
    #[serde(default)]
    pub has_background: bool,
    pub icon_data_uri: String,
}

pub fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn load_registry(path: &Path) -> ExtensionsRegistry {
    let Ok(raw) = fs::read_to_string(path) else {
        return ExtensionsRegistry::default();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

pub fn save_registry(path: &Path, registry: &ExtensionsRegistry) {
    let Ok(json) = serde_json::to_string_pretty(registry) else {
        return;
    };
    let _ = crate::config::atomic_write(path, json.as_bytes());
}

fn is_valid_cws_id(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| matches!(b, b'a'..=b'p'))
}

/// Extracts a 32-char Chrome Web Store extension ID from a raw ID or Web Store URL.
pub fn extract_cws_extension_id(input: &str) -> Option<String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    let raw_lower = trimmed.to_ascii_lowercase();
    if is_valid_cws_id(&raw_lower) {
        return Some(raw_lower);
    }

    let candidate = if raw_lower.starts_with("http://") || raw_lower.starts_with("https://") {
        trimmed.to_string()
    } else if raw_lower.starts_with("chromewebstore.google.com/")
        || raw_lower.starts_with("chrome.google.com/")
    {
        format!("https://{trimmed}")
    } else {
        return None;
    };

    let url = Url::parse(&candidate).ok()?;
    let host = url.host_str()?.to_ascii_lowercase();
    let segments: Vec<&str> = url
        .path_segments()
        .map(|s| s.filter(|p| !p.is_empty()).collect())
        .unwrap_or_default();

    let is_cws_detail = (host == "chromewebstore.google.com"
        && segments.first().is_some_and(|s| s.eq_ignore_ascii_case("detail")))
        || (host == "chrome.google.com"
            && segments.len() >= 3
            && segments[0].eq_ignore_ascii_case("webstore")
            && segments[1].eq_ignore_ascii_case("detail"));
    if !is_cws_detail {
        return None;
    }

    for seg in segments.iter().rev() {
        let low = seg.to_ascii_lowercase();
        if is_valid_cws_id(&low) {
            return Some(low);
        }
    }
    None
}

fn cws_download_url(store_id: &str) -> String {
    format!(
        "https://clients2.google.com/service/update2/crx?response=redirect&prodversion={CWS_PROD_VERSION}&acceptformat=crx2,crx3&x=id%3D{store_id}%26uc"
    )
}

fn strip_utf8_bom(s: &str) -> &str {
    s.strip_prefix('\u{feff}').unwrap_or(s)
}

fn load_locale_messages(dir: &Path, default_locale: Option<&str>) -> HashMap<String, String> {
    let locales_dir = dir.join("_locales");
    if !locales_dir.is_dir() {
        return HashMap::new();
    }

    let mut candidates = Vec::new();
    if let Some(loc) = default_locale {
        let trimmed = loc.trim();
        if !trimmed.is_empty()
            && trimmed
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            candidates.push(trimmed.to_string());
        }
    }
    for fallback in ["en", "en_US", "en_GB"] {
        if !candidates.iter().any(|c| c.eq_ignore_ascii_case(fallback)) {
            candidates.push(fallback.to_string());
        }
    }

    let mut chosen = None;
    for cand in &candidates {
        let msg_path = locales_dir.join(cand).join("messages.json");
        if msg_path.is_file() {
            chosen = Some(msg_path);
            break;
        }
    }
    if chosen.is_none() {
        if let Ok(entries) = fs::read_dir(&locales_dir) {
            for entry in entries.flatten() {
                let p = entry.path().join("messages.json");
                if p.is_file() {
                    chosen = Some(p);
                    break;
                }
            }
        }
    }

    let Some(path) = chosen else {
        return HashMap::new();
    };
    let Ok(raw) = fs::read_to_string(&path) else {
        return HashMap::new();
    };
    let Ok(val) = serde_json::from_str::<Value>(strip_utf8_bom(&raw)) else {
        return HashMap::new();
    };
    let Some(obj) = val.as_object() else {
        return HashMap::new();
    };
    let mut map = HashMap::with_capacity(obj.len());
    for (k, v) in obj {
        if let Some(msg) = v.get("message").and_then(|m| m.as_str()) {
            map.insert(k.to_ascii_lowercase(), msg.to_string());
        }
    }
    map
}

fn resolve_i18n(raw: &str, messages: &HashMap<String, String>) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(start) = rest.find("__MSG_") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 6..];
        if let Some(end) = after.find("__") {
            let key = &after[..end];
            if let Some(val) = messages.get(&key.to_ascii_lowercase()) {
                out.push_str(val);
            } else {
                out.push_str(&rest[start..start + 6 + end + 2]);
            }
            rest = &after[end + 2..];
        } else {
            out.push_str(&rest[start..]);
            rest = "";
        }
    }
    out.push_str(rest);
    out
}

fn clean_rel_path(raw: &str) -> Option<String> {
    let cleaned = raw
        .trim()
        .replace('\\', "/")
        .trim_start_matches("./")
        .trim_start_matches('/')
        .to_string();
    if cleaned.is_empty() || cleaned.contains('\0') || cleaned.contains("..") {
        return None;
    }
    let valid = Path::new(&cleaned)
        .components()
        .all(|c| matches!(c, std::path::Component::Normal(_)));
    if valid { Some(cleaned) } else { None }
}

fn pick_icon_path(val: Option<&Value>) -> Option<String> {
    let v = val?;
    if let Some(s) = v.as_str() {
        return clean_rel_path(s);
    }
    let obj = v.as_object()?;
    for pref in ["48", "32", "64", "128", "96", "16"] {
        if let Some(s) = obj.get(pref).and_then(|p| p.as_str()) {
            if let Some(c) = clean_rel_path(s) {
                return Some(c);
            }
        }
    }
    for s in obj.values().filter_map(|p| p.as_str()) {
        if let Some(c) = clean_rel_path(s) {
            return Some(c);
        }
    }
    None
}

fn mime_for_icon_path(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        "ico" => Some("image/x-icon"),
        _ => None,
    }
}

fn encode_icon_data_uri(dir: &Path, rel: &str) -> String {
    let full = dir.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
    let Some(mime) = mime_for_icon_path(&full) else {
        return String::new();
    };
    let Ok(meta) = fs::metadata(&full) else {
        return String::new();
    };
    if meta.len() == 0 || meta.len() > 2 * 1024 * 1024 {
        return String::new();
    }
    let Ok(bytes) = fs::read(&full) else {
        return String::new();
    };
    format!("data:{mime};base64,{}", crate::webview::encode_base64(&bytes))
}

/// Parses an unpacked extension's `manifest.json`, resolving `__MSG_*__` strings, popup/options paths, and best icon.
pub fn parse_extension_manifest(dir: &Path) -> Result<ParsedManifest, String> {
    let manifest_path = dir.join("manifest.json");
    let raw = fs::read_to_string(&manifest_path)
        .map_err(|e| format!("Could not read manifest.json: {e}"))?;
    let val: Value = serde_json::from_str(strip_utf8_bom(&raw))
        .map_err(|e| format!("Invalid manifest.json: {e}"))?;
    if !val.is_object() {
        return Err("manifest.json root must be a JSON object".to_string());
    }

    let default_locale = val.get("default_locale").and_then(|v| v.as_str());
    let messages = load_locale_messages(dir, default_locale);

    let name_raw = val
        .get("name")
        .and_then(|v| v.as_str())
        .or_else(|| val.get("short_name").and_then(|v| v.as_str()))
        .unwrap_or("Unnamed Extension");
    let name = resolve_i18n(name_raw, &messages).trim().to_string();
    let version = val
        .get("version")
        .and_then(|v| v.as_str())
        .unwrap_or("0.0.0")
        .trim()
        .to_string();
    let desc_raw = val
        .get("description")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let description = resolve_i18n(desc_raw, &messages).trim().to_string();
    let manifest_version = val
        .get("manifest_version")
        .and_then(|v| v.as_u64())
        .unwrap_or(3) as u32;

    let popup_path = val
        .pointer("/action/default_popup")
        .or_else(|| val.pointer("/browser_action/default_popup"))
        .or_else(|| val.pointer("/page_action/default_popup"))
        .or_else(|| val.pointer("/side_panel/default_path"))
        .and_then(|v| v.as_str())
        .and_then(clean_rel_path);

    let has_background = val.get("background").is_some_and(|v| v.is_object());

    let options_path = val
        .pointer("/options_ui/page")
        .or_else(|| val.get("options_page"))
        .and_then(|v| v.as_str())
        .and_then(clean_rel_path);

    let icon_rel = pick_icon_path(val.pointer("/action/default_icon"))
        .or_else(|| pick_icon_path(val.pointer("/browser_action/default_icon")))
        .or_else(|| pick_icon_path(val.get("icons")));
    let icon_data_uri = icon_rel
        .as_deref()
        .map(|rel| encode_icon_data_uri(dir, rel))
        .unwrap_or_default();

    Ok(ParsedManifest {
        name: if name.is_empty() {
            "Unnamed Extension".to_string()
        } else {
            name
        },
        version,
        description,
        manifest_version,
        popup_path,
        options_path,
        has_background,
        icon_data_uri,
    })
}

fn read_varint(buf: &[u8], pos: &mut usize) -> Option<u64> {
    let mut result = 0u64;
    let mut shift = 0u32;
    loop {
        let b = *buf.get(*pos)?;
        *pos += 1;
        result |= ((b & 0x7f) as u64) << shift;
        if b & 0x80 == 0 {
            return Some(result);
        }
        shift += 7;
        if shift >= 64 {
            return None;
        }
    }
}

fn skip_protobuf_field(buf: &[u8], pos: &mut usize, wire_type: u64) -> Option<()> {
    match wire_type {
        0 => {
            read_varint(buf, pos)?;
            Some(())
        }
        1 => {
            *pos = pos.checked_add(8)?;
            if *pos > buf.len() { None } else { Some(()) }
        }
        2 => {
            let len = read_varint(buf, pos)? as usize;
            *pos = pos.checked_add(len)?;
            if *pos > buf.len() { None } else { Some(()) }
        }
        5 => {
            *pos = pos.checked_add(4)?;
            if *pos > buf.len() { None } else { Some(()) }
        }
        _ => None,
    }
}

/// Extracts the first `sha256_with_rsa.public_key` from a CRX3 `CrxFileHeader` protobuf.
fn parse_crx3_public_key(header: &[u8]) -> Option<Vec<u8>> {
    let mut pos = 0usize;
    while pos < header.len() {
        let tag = read_varint(header, &mut pos)?;
        let field_num = tag >> 3;
        let wire_type = tag & 0x07;
        if field_num == 2 && wire_type == 2 {
            let len = read_varint(header, &mut pos)? as usize;
            let end = pos.checked_add(len)?;
            let proof = header.get(pos..end)?;
            pos = end;

            // AsymmetricKeyProof: field 1 = public_key (bytes)
            let mut ppos = 0usize;
            while ppos < proof.len() {
                let ptag = read_varint(proof, &mut ppos)?;
                let pf = ptag >> 3;
                let pw = ptag & 0x07;
                if pf == 1 && pw == 2 {
                    let plen = read_varint(proof, &mut ppos)? as usize;
                    let pend = ppos.checked_add(plen)?;
                    let pk = proof.get(ppos..pend)?;
                    if !pk.is_empty() {
                        return Some(pk.to_vec());
                    }
                    break;
                } else {
                    skip_protobuf_field(proof, &mut ppos, pw)?;
                }
            }
        } else {
            skip_protobuf_field(header, &mut pos, wire_type)?;
        }
    }
    None
}

/// Parses a CRX3, CRX2, or plain ZIP buffer into `(zip_slice, optional_public_key_der)`.
fn split_crx_or_zip(bytes: &[u8]) -> Result<(&[u8], Option<Vec<u8>>), String> {
    if bytes.len() >= 12 && &bytes[0..4] == b"Cr24" {
        let version = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
        match version {
            3 => {
                let header_len =
                    u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize;
                let zip_start = 12usize
                    .checked_add(header_len)
                    .ok_or_else(|| "CRX3 header overflow".to_string())?;
                if zip_start >= bytes.len() {
                    return Err("CRX3 package is truncated".to_string());
                }
                let header = &bytes[12..zip_start];
                let pubkey = parse_crx3_public_key(header);
                Ok((&bytes[zip_start..], pubkey))
            }
            2 => {
                if bytes.len() < 16 {
                    return Err("CRX2 package is truncated".to_string());
                }
                let pk_len =
                    u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize;
                let sig_len =
                    u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]) as usize;
                let pk_end = 16usize
                    .checked_add(pk_len)
                    .ok_or_else(|| "CRX2 header overflow".to_string())?;
                let zip_start = pk_end
                    .checked_add(sig_len)
                    .ok_or_else(|| "CRX2 header overflow".to_string())?;
                if zip_start >= bytes.len() {
                    return Err("CRX2 package is truncated".to_string());
                }
                let pubkey = if pk_len > 0 {
                    Some(bytes[16..pk_end].to_vec())
                } else {
                    None
                };
                Ok((&bytes[zip_start..], pubkey))
            }
            other => Err(format!("Unsupported CRX format version: {other}")),
        }
    } else if bytes.len() >= 4 && &bytes[0..4] == b"PK\x03\x04" {
        Ok((bytes, None))
    } else {
        Err("File is not a valid CRX2, CRX3, or ZIP extension package".to_string())
    }
}

fn inject_manifest_key_if_missing(dir: &Path, pubkey: &[u8]) -> Result<(), String> {
    if pubkey.is_empty() {
        return Ok(());
    }
    let manifest_path = dir.join("manifest.json");
    let raw = fs::read_to_string(&manifest_path)
        .map_err(|e| format!("Failed reading manifest.json: {e}"))?;
    let mut val: Value = serde_json::from_str(strip_utf8_bom(&raw))
        .map_err(|e| format!("Invalid manifest.json: {e}"))?;
    if let Some(obj) = val.as_object_mut() {
        if !obj.contains_key("key") {
            let b64 = crate::webview::encode_base64(pubkey);
            obj.insert("key".to_string(), Value::String(b64));
            let serialized = serde_json::to_string_pretty(&val)
                .map_err(|e| format!("Failed serializing manifest.json: {e}"))?;
            fs::write(&manifest_path, serialized)
                .map_err(|e| format!("Failed writing manifest.json: {e}"))?;
        }
    }
    Ok(())
}

fn write_if_changed(path: &Path, content: &[u8]) -> Result<bool, String> {
    if let Ok(existing) = fs::read(path) {
        if existing == content {
            return Ok(false);
        }
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Failed creating parent dir for {}: {e}", path.display()))?;
    }
    fs::write(path, content)
        .map_err(|e| format!("Failed writing {}: {e}", path.display()))?;
    Ok(true)
}

/// Applies WebView2 extension compatibility patches to an Edgey-managed unpacked extension directory.
/// NEVER call this on user-owned `ExtensionSource::Unpacked` folders.
pub fn apply_webview2_compat_patches(dir: &Path) -> Result<bool, String> {
    let mut changed = false;
    // Remove legacy underscore-prefixed helper files (Chromium reserves leading '_' in extensions).
    for legacy in [
        "__edgey_ext_shim.js",
        "__edgey_action_trigger.html",
        "__edgey_action_trigger.js",
        "__edgey_sw_loader.js",
    ] {
        let lp = dir.join(legacy);
        if lp.exists() {
            let _ = fs::remove_file(&lp);
            changed = true;
        }
    }
    changed |= write_if_changed(&dir.join("edgey_ext_shim.js"), EXT_COMPAT_SHIM_JS.as_bytes())?;
    changed |= write_if_changed(
        &dir.join("edgey_action_trigger.html"),
        EXT_ACTION_TRIGGER_HTML.as_bytes(),
    )?;
    changed |= write_if_changed(
        &dir.join("edgey_action_trigger.js"),
        EXT_ACTION_TRIGGER_JS.as_bytes(),
    )?;

    let manifest_path = dir.join("manifest.json");
    let raw = fs::read_to_string(&manifest_path)
        .map_err(|e| format!("Failed reading manifest.json: {e}"))?;
    let mut val: Value = serde_json::from_str(strip_utf8_bom(&raw))
        .map_err(|e| format!("Invalid manifest.json: {e}"))?;
    let Some(obj) = val.as_object_mut() else {
        return Err("manifest.json root must be a JSON object".to_string());
    };

    let mut manifest_changed = false;
    let mv = obj
        .get("manifest_version")
        .and_then(|v| v.as_u64())
        .unwrap_or(3);

    // Patch A: WebView2 has no native activeTab grant, so upgrade activeTab to <all_urls>.
    let has_active_tab = obj
        .get("permissions")
        .and_then(|v| v.as_array())
        .is_some_and(|arr| arr.iter().any(|x| x.as_str() == Some("activeTab")));
    if has_active_tab {
        if mv >= 3 {
            let hp_val = obj
                .entry("host_permissions".to_string())
                .or_insert_with(|| Value::Array(Vec::new()));
            if let Some(hp) = hp_val.as_array_mut() {
                if !hp.iter().any(|x| x.as_str() == Some("<all_urls>")) {
                    hp.push(Value::String("<all_urls>".to_string()));
                    manifest_changed = true;
                }
            }
        } else if let Some(perms) = obj.get_mut("permissions").and_then(|v| v.as_array_mut()) {
            if !perms.iter().any(|x| x.as_str() == Some("<all_urls>")) {
                perms.push(Value::String("<all_urls>".to_string()));
                manifest_changed = true;
            }
        }
    }

    // Patch B: Preload edgey_ext_shim.js in background service workers / MV2 background scripts.
    if let Some(bg) = obj.get_mut("background").and_then(|v| v.as_object_mut()) {
        if let Some(sw_rel_raw) = bg
            .get("service_worker")
            .and_then(|v| v.as_str())
            .map(str::to_string)
        {
            if !sw_rel_raw.ends_with("edgey_sw_loader.js") {
                if let Some(sw_clean) = clean_rel_path(&sw_rel_raw) {
                    let sw_path = Path::new(&sw_clean);
                    let file_name = sw_path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("background.js");
                    let parent_rel = sw_path
                        .parent()
                        .and_then(|p| p.to_str())
                        .unwrap_or("")
                        .replace('\\', "/");
                    let loader_rel = if parent_rel.is_empty() {
                        "edgey_sw_loader.js".to_string()
                    } else {
                        format!("{parent_rel}/edgey_sw_loader.js")
                    };
                    let is_module = bg.get("type").and_then(|v| v.as_str()) == Some("module");
                    let loader_js = if is_module {
                        format!("import '/edgey_ext_shim.js';\nimport './{file_name}';\n")
                    } else {
                        format!("importScripts('/edgey_ext_shim.js', './{file_name}');\n")
                    };
                    let loader_fs_path =
                        dir.join(loader_rel.replace('/', std::path::MAIN_SEPARATOR_STR));
                    changed |= write_if_changed(&loader_fs_path, loader_js.as_bytes())?;
                    bg.insert("service_worker".to_string(), Value::String(loader_rel));
                    manifest_changed = true;
                }
            }
        } else if let Some(scripts) = bg.get_mut("scripts").and_then(|v| v.as_array_mut()) {
            let already = scripts.iter().any(|s| {
                s.as_str()
                    .is_some_and(|p| p.trim_start_matches('/') == "edgey_ext_shim.js")
            });
            if !already {
                scripts.insert(0, Value::String("edgey_ext_shim.js".to_string()));
                manifest_changed = true;
            }
        }
    }

    if manifest_changed {
        let serialized = serde_json::to_string_pretty(&val)
            .map_err(|e| format!("Failed serializing manifest.json: {e}"))?;
        fs::write(&manifest_path, serialized)
            .map_err(|e| format!("Failed writing manifest.json: {e}"))?;
        changed = true;
    }

    Ok(changed)
}

fn replace_dir_atomically(src_tmp: &Path, dest_dir: &Path) -> Result<(), String> {
    if dest_dir.exists() {
        let mut backup_os = dest_dir.as_os_str().to_os_string();
        backup_os.push(".old_bak");
        let backup = PathBuf::from(backup_os);
        let _ = fs::remove_dir_all(&backup);
        let renamed_old = fs::rename(dest_dir, &backup).is_ok();
        if fs::rename(src_tmp, dest_dir).is_ok() {
            if renamed_old {
                let _ = fs::remove_dir_all(&backup);
            }
            return Ok(());
        }
        // Rollback backup if moving new dir failed
        if renamed_old {
            let _ = fs::rename(&backup, dest_dir);
        }
        // Fallback: remove destination and try again
        let _ = fs::remove_dir_all(dest_dir);
    }
    fs::rename(src_tmp, dest_dir).map_err(|e| format!("Failed moving unpacked extension: {e}"))
}

/// Safely unpacks a CRX3/CRX2/ZIP extension archive into `dest_dir`, rejecting path traversal
/// and injecting the CRX public key into `manifest.json` when absent so the extension ID matches Chrome.
pub fn unpack_crx_or_zip(bytes: &[u8], dest_dir: &Path) -> Result<(), String> {
    let (zip_slice, pubkey) = split_crx_or_zip(bytes)?;
    let parent = dest_dir
        .parent()
        .ok_or_else(|| "Invalid destination directory".to_string())?;
    fs::create_dir_all(parent).map_err(|e| format!("Could not create extensions dir: {e}"))?;

    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!(
        ".tmp_unpack_{}_{}_{}_{seq}",
        dest_dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("ext"),
        std::process::id(),
        unix_now_secs()
    );
    let tmp_dir = parent.join(tmp_name);
    let _ = fs::remove_dir_all(&tmp_dir);
    fs::create_dir_all(&tmp_dir).map_err(|e| format!("Could not create temp dir: {e}"))?;

    let extract_res = (|| -> Result<PathBuf, String> {
        let mut archive = zip::ZipArchive::new(Cursor::new(zip_slice))
            .map_err(|e| format!("Invalid ZIP archive inside package: {e}"))?;
        if archive.len() > MAX_ARCHIVE_ENTRIES {
            return Err(format!(
                "Extension archive has too many entries ({} > {MAX_ARCHIVE_ENTRIES})",
                archive.len()
            ));
        }
        let mut total_extracted = 0u64;
        for i in 0..archive.len() {
            let mut file = archive
                .by_index(i)
                .map_err(|e| format!("Failed reading archive entry: {e}"))?;
            let Some(enclosed) = file.enclosed_name() else {
                return Err("Extension archive contains unsafe path traversal entry".to_string());
            };
            // Skip Chromium's internal _metadata folder which can confuse unpacked loading
            let mut comps = enclosed.components();
            if let Some(first) = comps.next() {
                if first.as_os_str() == "_metadata" {
                    continue;
                }
            }
            let out_path = tmp_dir.join(&enclosed);
            if file.is_dir() {
                fs::create_dir_all(&out_path)
                    .map_err(|e| format!("Failed creating dir in extension: {e}"))?;
            } else {
                if let Some(p) = out_path.parent() {
                    fs::create_dir_all(p)
                        .map_err(|e| format!("Failed creating parent dir: {e}"))?;
                }
                let mut buf = Vec::new();
                (&mut file)
                    .take(MAX_SINGLE_FILE_BYTES + 1)
                    .read_to_end(&mut buf)
                    .map_err(|e| format!("Failed extracting file: {e}"))?;
                if buf.len() as u64 > MAX_SINGLE_FILE_BYTES {
                    return Err("Extension archive entry exceeds maximum allowed size".to_string());
                }
                total_extracted = total_extracted
                    .checked_add(buf.len() as u64)
                    .ok_or_else(|| "Extension archive size overflow".to_string())?;
                if total_extracted > MAX_TOTAL_EXTRACTED_BYTES {
                    return Err("Extension archive exceeds maximum total unpacked size".to_string());
                }
                fs::write(&out_path, buf)
                    .map_err(|e| format!("Failed writing extracted file: {e}"))?;
            }
        }

        let mut root = tmp_dir.clone();
        if !root.join("manifest.json").is_file() {
            let mut subdirs = Vec::new();
            if let Ok(entries) = fs::read_dir(&tmp_dir) {
                for entry in entries.flatten() {
                    let p = entry.path();
                    if p.is_dir() {
                        subdirs.push(p);
                    }
                }
            }
            if subdirs.len() == 1 && subdirs[0].join("manifest.json").is_file() {
                root = subdirs.remove(0);
            } else {
                return Err("Extension package does not contain manifest.json".to_string());
            }
        }

        if let Some(ref pk) = pubkey {
            let _ = inject_manifest_key_if_missing(&root, pk);
        }
        let _ = apply_webview2_compat_patches(&root);
        Ok(root)
    })();

    let root = match extract_res {
        Ok(r) => r,
        Err(e) => {
            let _ = fs::remove_dir_all(&tmp_dir);
            return Err(e);
        }
    };

    let move_res = replace_dir_atomically(&root, dest_dir);
    let _ = fs::remove_dir_all(&tmp_dir);
    move_res
}

fn download_crx_bytes(store_id: &str, tmp_file: &Path) -> Result<Vec<u8>, String> {
    let url = cws_download_url(store_id);
    let status = Command::new("curl.exe")
        .creation_flags(CREATE_NO_WINDOW)
        .args([
            "-fsSL",
            "--max-time",
            "90",
            "-A",
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/134.0.0.0 Safari/537.36",
            "-o",
        ])
        .arg(tmp_file)
        .arg(&url)
        .status()
        .map_err(|e| format!("Failed launching curl.exe: {e}"))?;

    if !status.success() {
        let _ = fs::remove_file(tmp_file);
        return Err(format!("Download failed (curl exit {status})"));
    }
    let bytes = fs::read(tmp_file).map_err(|e| format!("Failed reading downloaded CRX: {e}"))?;
    let _ = fs::remove_file(tmp_file);
    if bytes.is_empty() {
        return Err("Chrome Web Store returned an empty response".to_string());
    }
    Ok(bytes)
}

pub fn download_cws_extension_async(
    extensions_dir: PathBuf,
    store_id: String,
    is_update: bool,
    manual: bool,
) {
    std::thread::Builder::new()
        .name("edgey-ext-download".to_string())
        .spawn(move || {
            let _ = fs::create_dir_all(&extensions_dir);
            let tmp_crx = extensions_dir.join(format!("{store_id}.download.crx"));
            let dest_dir = extensions_dir.join(&store_id);
            let res = (|| -> Result<ParsedManifest, String> {
                let bytes = download_crx_bytes(&store_id, &tmp_crx)?;
                unpack_crx_or_zip(&bytes, &dest_dir)?;
                parse_extension_manifest(&dest_dir)
            })();
            match res {
                Ok(manifest) => {
                    enqueue_bg_event(BgEvent::ExtensionPackageReady {
                        store_id: Some(store_id.clone()),
                        dir: dest_dir,
                        manifest,
                        source: ExtensionSource::ChromeWebStore { store_id },
                        is_update,
                        manual,
                    });
                }
                Err(error) => {
                    let _ = fs::remove_file(&tmp_crx);
                    enqueue_bg_event(BgEvent::ExtensionInstallFailed {
                        store_id: Some(store_id.clone()),
                        label: store_id,
                        error,
                        manual,
                    });
                }
            }
        })
        .ok();
}

pub fn unpack_local_archive_async(extensions_dir: PathBuf, archive_path: PathBuf) {
    std::thread::Builder::new()
        .name("edgey-ext-unpack".to_string())
        .spawn(move || {
            let filename = archive_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("extension.zip")
                .to_string();
            let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let slug = format!(
                "local_{}_{}_{}_{seq}",
                archive_path
                    .file_stem()
                    .and_then(|n| n.to_str())
                    .unwrap_or("ext")
                    .chars()
                    .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
                    .take(24)
                    .collect::<String>(),
                std::process::id(),
                unix_now_secs()
            );
            let dest_dir = extensions_dir.join(slug);
            let res = (|| -> Result<ParsedManifest, String> {
                let bytes = fs::read(&archive_path)
                    .map_err(|e| format!("Could not read {filename}: {e}"))?;
                unpack_crx_or_zip(&bytes, &dest_dir)?;
                parse_extension_manifest(&dest_dir)
            })();
            match res {
                Ok(manifest) => {
                    enqueue_bg_event(BgEvent::ExtensionPackageReady {
                        store_id: None,
                        dir: dest_dir,
                        manifest,
                        source: ExtensionSource::Archive { filename },
                        is_update: false,
                        manual: true,
                    });
                }
                Err(error) => {
                    let _ = fs::remove_dir_all(&dest_dir);
                    enqueue_bg_event(BgEvent::ExtensionInstallFailed {
                        store_id: None,
                        label: filename,
                        error,
                        manual: true,
                    });
                }
            }
        })
        .ok();
}

/// Periodically checks Chrome Web Store extensions for newer versions silently in the background.
/// `records` contains `(store_id, current_version)`.
pub fn maybe_update_extensions_async(
    extensions_dir: PathBuf,
    records: Vec<(String, String)>,
    last_check_unix: u64,
    delay_secs: u64,
    force: bool,
) {
    if records.is_empty() {
        if force {
            enqueue_bg_event(BgEvent::ExtensionsUpdateCheckFinished {
                checked: 0,
                updated: 0,
                manual: true,
            });
        }
        return;
    }
    let now = unix_now_secs();
    if !force && now.saturating_sub(last_check_unix) < EXT_UPDATE_INTERVAL_SECS {
        return;
    }
    if EXT_UPDATE_IN_FLIGHT
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }

    let spawned = std::thread::Builder::new()
        .name("edgey-ext-auto-update".to_string())
        .spawn(move || {
            let _guard = UpdateInFlightGuard;
            if delay_secs > 0 {
                std::thread::sleep(std::time::Duration::from_secs(delay_secs));
            }
            let _ = fs::create_dir_all(&extensions_dir);
            let mut updated = 0usize;
            let checked = records.len();
            for (store_id, current_version) in records {
                let tmp_crx = extensions_dir.join(format!("{store_id}.upd.crx"));
                let stage_dir = extensions_dir.join(format!(".stage_{store_id}"));
                let _ = fs::remove_dir_all(&stage_dir);
                let ok = (|| -> Result<Option<ParsedManifest>, String> {
                    let bytes = download_crx_bytes(&store_id, &tmp_crx)?;
                    unpack_crx_or_zip(&bytes, &stage_dir)?;
                    let parsed = parse_extension_manifest(&stage_dir)?;
                    if parsed.version != current_version {
                        let dest_dir = extensions_dir.join(&store_id);
                        replace_dir_atomically(&stage_dir, &dest_dir)?;
                        Ok(Some(parsed))
                    } else {
                        let _ = fs::remove_dir_all(&stage_dir);
                        Ok(None)
                    }
                })();
                let _ = fs::remove_file(&tmp_crx);
                let _ = fs::remove_dir_all(&stage_dir);
                if let Ok(Some(manifest)) = ok {
                    updated += 1;
                    enqueue_bg_event(BgEvent::ExtensionPackageReady {
                        store_id: Some(store_id.clone()),
                        dir: extensions_dir.join(&store_id),
                        manifest,
                        source: ExtensionSource::ChromeWebStore { store_id },
                        is_update: true,
                        manual: force,
                    });
                }
            }
            enqueue_bg_event(BgEvent::ExtensionsUpdateCheckFinished {
                checked,
                updated,
                manual: force,
            });
        });

    if spawned.is_err() {
        EXT_UPDATE_IN_FLIGHT.store(false, Ordering::Release);
    }
}

pub fn pick_unpacked_extension_folder(owner: HWND) -> Option<PathBuf> {
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let opts = dialog.GetOptions().ok()?;
        dialog
            .SetOptions(opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST)
            .ok()?;
        dialog.SetTitle(&HSTRING::from("Select Unpacked Extension Folder")).ok()?;
        dialog.Show(Some(owner)).ok()?;
        let item = dialog.GetResult().ok()?;
        let pwstr = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path_str = pwstr.to_string().ok();
        CoTaskMemFree(Some(pwstr.as_ptr() as *const _));
        path_str.map(PathBuf::from)
    }
}

pub fn pick_extension_archive_file(owner: HWND) -> Option<PathBuf> {
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let opts = dialog.GetOptions().ok()?;
        dialog
            .SetOptions(opts | FOS_FILEMUSTEXIST | FOS_FORCEFILESYSTEM)
            .ok()?;
        let name_h = HSTRING::from("Extension Packages (*.crx;*.zip)");
        let spec_h = HSTRING::from("*.crx;*.zip");
        let filters = [COMDLG_FILTERSPEC {
            pszName: PCWSTR(name_h.as_ptr()),
            pszSpec: PCWSTR(spec_h.as_ptr()),
        }];
        let _ = dialog.SetFileTypes(&filters);
        dialog.SetTitle(&HSTRING::from("Install Extension Archive (.crx / .zip)")).ok()?;
        dialog.Show(Some(owner)).ok()?;
        let item = dialog.GetResult().ok()?;
        let pwstr = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path_str = pwstr.to_string().ok();
        CoTaskMemFree(Some(pwstr.as_ptr() as *const _));
        path_str.map(PathBuf::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn encode_varint(mut v: u64, out: &mut Vec<u8>) {
        while v >= 0x80 {
            out.push(((v as u8) & 0x7f) | 0x80);
            v >>= 7;
        }
        out.push(v as u8);
    }

    fn build_synthetic_crx3(pubkey: &[u8], zip_bytes: &[u8]) -> Vec<u8> {
        let mut proof = Vec::new();
        proof.push((1 << 3) | 2); // field 1 = public_key (bytes)
        encode_varint(pubkey.len() as u64, &mut proof);
        proof.extend_from_slice(pubkey);

        let mut header = Vec::new();
        header.push((2 << 3) | 2); // field 2 = sha256_with_rsa (message)
        encode_varint(proof.len() as u64, &mut header);
        header.extend_from_slice(&proof);

        let mut out = Vec::new();
        out.extend_from_slice(b"Cr24");
        out.extend_from_slice(&3u32.to_le_bytes());
        out.extend_from_slice(&(header.len() as u32).to_le_bytes());
        out.extend_from_slice(&header);
        out.extend_from_slice(zip_bytes);
        out
    }

    fn build_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut buf = Cursor::new(Vec::new());
        {
            let mut zw = zip::ZipWriter::new(&mut buf);
            let opts = zip::write::SimpleFileOptions::default();
            for &(name, data) in entries {
                zw.start_file(name, opts).unwrap();
                zw.write_all(data).unwrap();
            }
            zw.finish().unwrap();
        }
        buf.into_inner()
    }

    #[test]
    fn extract_cws_extension_id_handles_urls_and_raw_ids() {
        let id = "cjpalhdlnbpafiamejdnhcphjbkeiagm";
        assert_eq!(extract_cws_extension_id(id).as_deref(), Some(id));
        assert_eq!(
            extract_cws_extension_id(&format!(
                "https://chromewebstore.google.com/detail/ublock-origin/{id}?hl=en"
            ))
            .as_deref(),
            Some(id)
        );
        assert_eq!(
            extract_cws_extension_id(&format!(
                "https://chrome.google.com/webstore/detail/test-ext/{id}/"
            ))
            .as_deref(),
            Some(id)
        );
        assert_eq!(extract_cws_extension_id("https://example.com/detail/foo"), None);
        assert_eq!(extract_cws_extension_id("zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz"), None);
    }

    #[test]
    fn parse_manifest_resolves_locales_popup_options_and_icon() {
        let base = std::env::temp_dir().join(format!("edgey_ext_manifest_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("_locales/en")).unwrap();
        fs::write(
            base.join("_locales/en/messages.json"),
            r#"{"extName":{"message":"Demo Ext"},"extDesc":{"message":"Hello world"}}"#,
        )
        .unwrap();
        fs::write(
            base.join("manifest.json"),
            "\u{feff}{\"manifest_version\":3,\"name\":\"__MSG_extName__\",\"description\":\"__MSG_extDesc__\",\"version\":\"2.3.4\",\"default_locale\":\"en\",\"action\":{\"default_popup\":\"popup/index.html\",\"default_icon\":{\"16\":\"i16.png\",\"48\":\"i48.png\"}},\"options_ui\":{\"page\":\"opts.html\"}}",
        )
        .unwrap();
        fs::write(base.join("i48.png"), b"\x89PNG\r\n\x1a\n1234").unwrap();

        let parsed = parse_extension_manifest(&base).unwrap();
        assert_eq!(parsed.name, "Demo Ext");
        assert_eq!(parsed.description, "Hello world");
        assert_eq!(parsed.version, "2.3.4");
        assert_eq!(parsed.manifest_version, 3);
        assert_eq!(parsed.popup_path.as_deref(), Some("popup/index.html"));
        assert_eq!(parsed.options_path.as_deref(), Some("opts.html"));
        assert!(parsed.icon_data_uri.starts_with("data:image/png;base64,"));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn unpack_crx3_extracts_files_and_injects_public_key() {
        let base = std::env::temp_dir().join(format!("edgey_ext_crx3_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let dest = base.join("unpacked");
        let zip_bytes = build_zip(&[
            (
                "manifest.json",
                br#"{"manifest_version":3,"name":"Crx Test","version":"1.0.0"}"#,
            ),
            ("content.js", b"console.log('ok');"),
        ]);
        let pubkey = b"dummy-rsa-public-key-bytes";
        let crx = build_synthetic_crx3(pubkey, &zip_bytes);

        unpack_crx_or_zip(&crx, &dest).unwrap();
        let manifest_raw = fs::read_to_string(dest.join("manifest.json")).unwrap();
        let val: Value = serde_json::from_str(&manifest_raw).unwrap();
        assert_eq!(
            val.get("key").and_then(|v| v.as_str()),
            Some(crate::webview::encode_base64(pubkey).as_str())
        );
        assert!(dest.join("content.js").is_file());

        // Reject Zip Slip path traversal
        let bad_zip = build_zip(&[("../evil.txt", b"nope")]);
        assert!(unpack_crx_or_zip(&bad_zip, &base.join("bad")).is_err());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn extensions_registry_round_trip() {
        let path = std::env::temp_dir().join(format!("edgey_ext_reg_{}.json", std::process::id()));
        let _ = fs::remove_file(&path);
        let reg = ExtensionsRegistry {
            extensions: vec![ExtensionRecord {
                id: "cjpalhdlnbpafiamejdnhcphjbkeiagm".to_string(),
                path: "C:\\ext\\ublock".to_string(),
                source: ExtensionSource::ChromeWebStore {
                    store_id: "cjpalhdlnbpafiamejdnhcphjbkeiagm".to_string(),
                },
                name: "uBlock".to_string(),
                version: "1.0.0".to_string(),
                description: "Blocker".to_string(),
                enabled: true,
                pinned: true,
                popup_path: Some("popup.html".to_string()),
                options_path: Some("options.html".to_string()),
                has_background: false,
                icon_data_uri: String::new(),
                manifest_version: 3,
                installed_at: 100,
                updated_at: 100,
                last_error: None,
            }],
            last_update_check_unix: 200,
        };
        save_registry(&path, &reg);
        let loaded = load_registry(&path);
        assert_eq!(loaded.extensions.len(), 1);
        assert_eq!(loaded.extensions[0].name, "uBlock");
        assert_eq!(loaded.last_update_check_unix, 200);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn clean_rel_path_and_locale_reject_traversal() {
        assert_eq!(clean_rel_path("popup/index.html").as_deref(), Some("popup/index.html"));
        assert_eq!(clean_rel_path("../secret.html"), None);
        assert_eq!(clean_rel_path("C:\\Windows\\system32\\cmd.exe"), None);
        assert_eq!(clean_rel_path("C:/evil.html"), None);
        assert_eq!(clean_rel_path("popup\0.html"), None);

        let base = std::env::temp_dir().join(format!("edgey_ext_loc_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("_locales/en")).unwrap();
        fs::write(
            base.join("_locales/en/messages.json"),
            r#"{"ok":{"message":"Safe"}}"#,
        )
        .unwrap();
        let outside = base.join("evil");
        fs::create_dir_all(&outside).unwrap();
        fs::write(
            outside.join("messages.json"),
            r#"{"ok":{"message":"Escaped"}}"#,
        )
        .unwrap();
        let msgs = load_locale_messages(&base, Some("../../evil"));
        assert_eq!(msgs.get("ok").map(String::as_str), Some("Safe"));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn apply_compat_patches_mv3_active_tab_and_sw_loader_idempotent() {
        let base = std::env::temp_dir().join(format!("edgey_ext_patch_mv3_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("scripts")).unwrap();
        fs::write(base.join("scripts/bg.js"), "console.log('bg');").unwrap();
        fs::write(
            base.join("manifest.json"),
            r#"{"manifest_version":3,"name":"Test","version":"1.0","permissions":["activeTab","scripting"],"background":{"service_worker":"scripts/bg.js"}}"#,
        )
        .unwrap();

        assert!(apply_webview2_compat_patches(&base).unwrap());
        assert!(base.join("edgey_ext_shim.js").is_file());
        assert!(base.join("edgey_action_trigger.html").is_file());
        assert!(base.join("edgey_action_trigger.js").is_file());
        assert!(base.join("scripts/edgey_sw_loader.js").is_file());
        let loader = fs::read_to_string(base.join("scripts/edgey_sw_loader.js")).unwrap();
        assert_eq!(loader, "importScripts('/edgey_ext_shim.js', './bg.js');\n");

        let v: Value = serde_json::from_str(&fs::read_to_string(base.join("manifest.json")).unwrap()).unwrap();
        assert_eq!(
            v.pointer("/background/service_worker").and_then(|x| x.as_str()),
            Some("scripts/edgey_sw_loader.js")
        );
        assert!(v.get("host_permissions").and_then(|x| x.as_array()).unwrap().iter().any(|x| x.as_str() == Some("<all_urls>")));

        // Second run must be a no-op
        assert!(!apply_webview2_compat_patches(&base).unwrap());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn apply_compat_patches_module_sw_and_mv2_and_side_panel() {
        let base_mod = std::env::temp_dir().join(format!("edgey_ext_patch_mod_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base_mod);
        fs::create_dir_all(&base_mod).unwrap();
        fs::write(base_mod.join("sw.js"), "export {};").unwrap();
        fs::write(
            base_mod.join("manifest.json"),
            r#"{"manifest_version":3,"name":"Mod","version":"1.0","background":{"service_worker":"sw.js","type":"module"},"side_panel":{"default_path":"panel.html"}}"#,
        )
        .unwrap();
        assert!(apply_webview2_compat_patches(&base_mod).unwrap());
        let loader = fs::read_to_string(base_mod.join("edgey_sw_loader.js")).unwrap();
        assert_eq!(loader, "import '/edgey_ext_shim.js';\nimport './sw.js';\n");
        let parsed = parse_extension_manifest(&base_mod).unwrap();
        assert_eq!(parsed.popup_path.as_deref(), Some("panel.html"));
        assert!(parsed.has_background);
        let _ = fs::remove_dir_all(&base_mod);

        let base_mv2 = std::env::temp_dir().join(format!("edgey_ext_patch_mv2_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base_mv2);
        fs::create_dir_all(&base_mv2).unwrap();
        fs::write(
            base_mv2.join("manifest.json"),
            r#"{"manifest_version":2,"name":"MV2","version":"1.0","permissions":["activeTab"],"background":{"scripts":["bg.js"]}}"#,
        )
        .unwrap();
        assert!(apply_webview2_compat_patches(&base_mv2).unwrap());
        let v: Value = serde_json::from_str(&fs::read_to_string(base_mv2.join("manifest.json")).unwrap()).unwrap();
        assert_eq!(
            v.pointer("/background/scripts/0").and_then(|x| x.as_str()),
            Some("edgey_ext_shim.js")
        );
        assert!(v.get("permissions").and_then(|x| x.as_array()).unwrap().iter().any(|x| x.as_str() == Some("<all_urls>")));
        assert!(!apply_webview2_compat_patches(&base_mv2).unwrap());
        let _ = fs::remove_dir_all(&base_mv2);
    }
}
