//! Sync between the user's PCs through a folder they already share, such as OneDrive.
//!
//! Every PC writes one encrypted file of its own and only reads the others, so the cloud app never
//! has two writers for one file. A file holds everything that PC knows as a flat list of items
//! ("bookmark/<url>", "setting/<name>"), each with the time it last changed. The newest change to
//! an item wins, and a deleted item stays in the list without a value so the deletion carries over.
//! What this PC changed is found by comparing with a copy of its own items from the last sync.

use crate::config::Config;
use crate::gestures::{GestureAction, GestureConfig};
use crate::macros::{BrowserMacro, MacroConfig};
use crate::storage::{Storage, DEFAULT_KEYWORDS, DEFAULT_SPEED_DIAL};
use crate::vault::{dpapi_protect, dpapi_unprotect, hex_decode, hex_encode};
use aes_gcm::aead::rand_core::RngCore;
use aes_gcm::aead::{Aead, KeyInit, OsRng, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const MIN_PASSPHRASE: usize = 12;

const SETUP_META: &str = "sync_setup";
const STATE_META: &str = "sync_state";
const EXTENSION: &str = "edgeysync";
/// The last two digits are the format version.
const MAGIC: &[u8; 11] = b"EDGEYSYNC01";
const SALT_LEN: usize = 16;
const NONCE_LEN: usize = 12;
const HEADER_LEN: usize = MAGIC.len() + SALT_LEN + NONCE_LEN;
const KDF_ROUNDS: u64 = 600_000;
const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_FILES: usize = 32;
/// Change time of items that were never changed from a new profile, so they never win over a choice.
const UNTOUCHED: i64 = 1;

/// Settings that are the same on every PC. The two lists of sites are synced one site at a time.
const SHARED_SETTINGS: &[&str] = &[
    "https_only",
    "doh_preset",
    "doh_custom_url",
    "hibernation_soft_minutes",
    "hibernation_deep_minutes",
    "motion_mode",
    "strip_tracking_params",
    "auto_format_json_md",
    "adblock_block_cookie_banners",
    "gestures_enabled",
    "blocked_permissions",
    "translate_language",
];

/// Settings that stay on each PC: folders, connection limits, and who may get at passwords and tabs.
#[cfg(test)]
const LOCAL_SETTINGS: &[&str] = &[
    "shorter_sleep_applied",
    "vault_require_windows_hello",
    "vault_auto_lock_minutes",
    "agent_enabled",
    "agent_read_only",
    "agent_allow_eval",
    "agent_allow_file_urls",
    "agent_blocked_sites",
    "download_dir",
    "download_ask",
    "torrent_dir",
    "torrent_down_kbps",
    "torrent_up_kbps",
    "torrent_seeding",
    "torrent_peers",
];

type Items = BTreeMap<String, Value>;
/// `None` removes the item.
type Changes = BTreeMap<String, Option<Value>>;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Entry {
    /// Missing once the item was deleted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    v: Option<Value>,
    /// When it changed, in milliseconds since 1970.
    t: i64,
    /// The PC that changed it, to settle two changes at the same time.
    d: String,
}

/// What a PC writes to the folder.
#[derive(Debug, Serialize, Deserialize)]
struct DeviceFile {
    device: String,
    name: String,
    items: BTreeMap<String, Entry>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct SeenFile {
    name: String,
    modified: u64,
    size: u64,
}

/// What this PC remembers between syncs.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct State {
    device: String,
    /// This PC's own items after the last sync.
    local: Items,
    shared: BTreeMap<String, Entry>,
    /// Other files that were already read, by file name.
    files: BTreeMap<String, SeenFile>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Setup {
    folder: PathBuf,
    device: String,
    salt: String,
    /// The passphrase, encrypted by Windows for this user.
    secret: String,
}

impl Setup {
    fn load(store: &Storage) -> Result<Option<Self>, String> {
        let raw = store.try_get_meta(SETUP_META).map_err(db_error)?;
        Ok(raw.and_then(|r| serde_json::from_str(&r).ok()))
    }

    fn passphrase(&self) -> Result<String, String> {
        hex_decode(&self.secret)
            .and_then(|b| dpapi_unprotect(&b))
            .and_then(|b| String::from_utf8(b).map_err(|e| e.to_string()))
            .map_err(|_| {
                "Windows can't unlock the saved passphrase. Turn sync off and set it up again."
                    .to_string()
            })
    }

    fn own_file(&self) -> PathBuf {
        self.folder
            .join(format!("edgey-{}.{EXTENSION}", self.device))
    }
}

/// Where this PC keeps what is synced.
#[derive(Debug, Clone)]
pub struct Paths {
    pub db: PathBuf,
    pub config: PathBuf,
    pub gestures: PathBuf,
    pub macros: PathBuf,
    pub filters: PathBuf,
}

impl Paths {
    pub fn in_dir(dir: &Path) -> Self {
        Self {
            db: dir.join("edgey.db"),
            config: dir.join("config.toml"),
            gestures: dir.join("gestures.toml"),
            macros: dir.join("macros.toml"),
            filters: dir.join("filters"),
        }
    }

    fn zapper(&self) -> PathBuf {
        self.filters.join("custom_zapper.txt")
    }

    fn allowlist(&self) -> PathBuf {
        self.filters.join("custom_allowlist.txt")
    }
}

/// Changes from other PCs that still have to be made here.
#[derive(Debug, Clone)]
pub struct Pending {
    state: State,
    changes: Changes,
}

#[derive(Debug, Clone, Default)]
pub struct Outcome {
    pub pending: Option<Pending>,
    /// Files that could not be read this time.
    pub warning: Option<String>,
}

/// What `apply` changed, for the parts of Edgey that keep their own copy.
#[derive(Debug, Default)]
pub struct Applied {
    pub kinds: BTreeSet<String>,
}

impl Applied {
    pub fn has(&self, kind: &str) -> bool {
        self.kinds.contains(kind)
    }
}

/// Shown in Settings.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub on: bool,
    pub folder: String,
    pub busy: bool,
    /// When the last sync finished, in milliseconds since 1970. 0 before the first one.
    pub last: i64,
    pub problem: String,
    pub others: Vec<String>,
}

fn db_error(e: rusqlite::Error) -> String {
    format!("Edgey's data couldn't be read: {e}")
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn computer_name() -> String {
    std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Another PC".to_string())
}

// --- Encryption ---

fn derive_key(passphrase: &str, salt: &[u8; SALT_LEN]) -> Result<[u8; 32], String> {
    use windows::Win32::Security::Cryptography::{
        BCryptDeriveKeyPBKDF2, BCRYPT_HMAC_SHA256_ALG_HANDLE,
    };
    // Slow on purpose, so keep the result for as long as Edgey runs.
    type Known = HashMap<(String, [u8; SALT_LEN]), [u8; 32]>;
    static KNOWN: Mutex<Option<Known>> = Mutex::new(None);
    let id = (passphrase.to_string(), *salt);
    let mut known = KNOWN.lock().map_err(|e| e.to_string())?;
    let known = known.get_or_insert_with(HashMap::new);
    if let Some(key) = known.get(&id) {
        return Ok(*key);
    }
    let mut key = [0u8; 32];
    unsafe {
        BCryptDeriveKeyPBKDF2(
            BCRYPT_HMAC_SHA256_ALG_HANDLE,
            Some(passphrase.as_bytes()),
            Some(salt),
            KDF_ROUNDS,
            &mut key,
            0,
        )
        .ok()
        .map_err(|e| format!("Windows couldn't prepare the encryption key: {e}"))?;
    }
    known.insert(id, key);
    Ok(key)
}

fn encrypt(file: &DeviceFile, passphrase: &str, salt: &[u8; SALT_LEN]) -> Result<Vec<u8>, String> {
    let plain = serde_json::to_vec(file).map_err(|e| e.to_string())?;
    let mut nonce = [0u8; NONCE_LEN];
    OsRng.fill_bytes(&mut nonce);
    let mut out = Vec::with_capacity(HEADER_LEN + plain.len() + 16);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(salt);
    out.extend_from_slice(&nonce);
    let cipher = Aes256Gcm::new_from_slice(&derive_key(passphrase, salt)?)
        .map_err(|e| e.to_string())?;
    let sealed = cipher
        .encrypt(
            Nonce::from_slice(&nonce),
            Payload {
                msg: &plain,
                aad: &out,
            },
        )
        .map_err(|e| format!("The sync file couldn't be encrypted: {e}"))?;
    out.extend_from_slice(&sealed);
    Ok(out)
}

#[derive(Debug, PartialEq)]
enum Unreadable {
    /// Written by an Edgey with a newer file format.
    Newer,
    /// Another passphrase, or not all of the file has arrived.
    Locked,
}

fn salt_of(raw: &[u8]) -> Option<[u8; SALT_LEN]> {
    raw.get(MAGIC.len()..MAGIC.len() + SALT_LEN)?.try_into().ok()
}

fn decrypt(raw: &[u8], passphrase: &str) -> Result<DeviceFile, Unreadable> {
    let name_len = MAGIC.len() - 2;
    if raw.len() >= MAGIC.len()
        && raw[..name_len] == MAGIC[..name_len]
        && raw[name_len..MAGIC.len()] > MAGIC[name_len..]
    {
        return Err(Unreadable::Newer);
    }
    if raw.len() <= HEADER_LEN || !raw.starts_with(MAGIC) {
        return Err(Unreadable::Locked);
    }
    let open = || {
        let key = derive_key(passphrase, &salt_of(raw)?).ok()?;
        let cipher = Aes256Gcm::new_from_slice(&key).ok()?;
        let plain = cipher
            .decrypt(
                Nonce::from_slice(&raw[HEADER_LEN - NONCE_LEN..HEADER_LEN]),
                Payload {
                    msg: &raw[HEADER_LEN..],
                    aad: &raw[..HEADER_LEN],
                },
            )
            .ok()?;
        serde_json::from_slice(&plain).ok()
    };
    open().ok_or(Unreadable::Locked)
}

/// Eight random words and two numbers.
pub fn suggest_passphrase() -> String {
    format!(
        "{}-{}",
        crate::vault::generate_password(0, true),
        crate::vault::generate_password(0, true)
    )
}

// --- This PC's items ---

/// Gives the second and later items with the same name keys of their own.
fn insert_numbered(items: &mut Items, key: String, value: Value) {
    let mut n = 1;
    let mut k = key.clone();
    while items.contains_key(&k) {
        n += 1;
        k = format!("{key}\n{n}");
    }
    items.insert(k, value);
}

/// Splits a key from `insert_numbered` into the name and the position among equals.
fn split_numbered(name: &str) -> (&str, usize) {
    match name.rsplit_once('\n') {
        Some((name, n)) => (name, n.parse().unwrap_or(1).max(1) - 1),
        None => (name, 0),
    }
}

fn read_toml<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, String> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let raw = std::fs::read_to_string(path).map_err(|e| format!("{name} couldn't be read: {e}"))?;
    toml::from_str(&raw).map_err(|_| format!("{name} has a mistake in it, so nothing was synced."))
}

/// Adds one item per line. A file that is gone counts as unchanged since the last sync.
fn read_rules(
    items: &mut Items,
    path: &Path,
    kind: &str,
    before: &Items,
    parse: impl Fn(&str) -> Option<&str>,
) -> Result<(), String> {
    match std::fs::read_to_string(path) {
        Ok(raw) => {
            for rule in raw.lines().map(str::trim).filter(|l| !l.starts_with('!')) {
                if let Some(rule) = parse(rule).filter(|r| !r.is_empty()) {
                    items.insert(format!("{kind}/{rule}"), Value::Bool(true));
                }
            }
            Ok(())
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {
            let prefix = format!("{kind}/");
            let old = before.iter().filter(|(k, _)| k.starts_with(&prefix));
            items.extend(old.map(|(k, v)| (k.clone(), v.clone())));
            Ok(())
        }
        Err(e) => Err(format!("Your ad blocker rules couldn't be read: {e}")),
    }
}

fn any_rule(line: &str) -> Option<&str> {
    Some(line)
}

fn parse_allowed(line: &str) -> Option<&str> {
    line.strip_prefix("@@||")?.strip_suffix('^')
}

fn config_items(items: &mut Items, config: &Config) {
    let all = serde_json::to_value(config).unwrap_or_default();
    for name in SHARED_SETTINGS {
        items.insert(format!("setting/{name}"), all[*name].clone());
    }
    for (kind, hosts) in [
        ("http", &config.https_exceptions),
        ("pause", &config.adblock_paused_hosts),
    ] {
        for h in hosts {
            items.insert(format!("{kind}/{h}"), Value::Bool(true));
        }
    }
}

fn gesture_maps(g: &mut GestureConfig) -> [(&'static str, &mut BTreeMap<String, GestureAction>); 4] {
    [
        ("page", &mut g.page),
        ("link", &mut g.link),
        ("text", &mut g.text),
        ("image", &mut g.image),
    ]
}

fn gesture_items(items: &mut Items, mut gestures: GestureConfig) {
    for (place, map) in gesture_maps(&mut gestures) {
        for (stroke, action) in map.iter() {
            let value = serde_json::to_value(action).unwrap_or_default();
            items.insert(format!("gesture/{place}/{stroke}"), value);
        }
    }
}

fn macro_items(items: &mut Items, macros: &MacroConfig) {
    for m in &macros.macros {
        let value = serde_json::to_value(m).unwrap_or_default();
        items.insert(format!("macro/{}", m.id), value);
    }
}

fn database_items(items: &mut Items, store: &Storage) -> rusqlite::Result<()> {
    let conn = store.conn();
    let mut stmt = conn.prepare("SELECT url, title, folder, created_at FROM bookmarks")?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        let value = json!({
            "title": r.get::<_, String>(1)?,
            "folder": r.get::<_, String>(2)?,
            "added": r.get::<_, i64>(3)?,
        });
        items.insert(format!("bookmark/{}", r.get::<_, String>(0)?), value);
    }
    let mut stmt =
        conn.prepare("SELECT url, title, badge, folder_name, position FROM speed_dial ORDER BY id")?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        let value = json!({
            "title": r.get::<_, String>(1)?,
            "badge": r.get::<_, String>(2)?,
            "folder": r.get::<_, String>(3)?,
            "position": r.get::<_, i64>(4)?,
        });
        insert_numbered(items, format!("dial/{}", r.get::<_, String>(0)?), value);
    }
    let mut stmt = conn.prepare("SELECT keyword, name, url_template FROM search_keywords")?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        let value = json!({ "name": r.get::<_, String>(1)?, "url": r.get::<_, String>(2)? });
        items.insert(format!("keyword/{}", r.get::<_, String>(0)?), value);
    }
    let mut stmt =
        conn.prepare("SELECT host, zoom_factor, custom_css, auto_dark, disable_js FROM site_prefs")?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        let value = json!({
            // Whole numbers survive being saved and read back unchanged.
            "zoom": (r.get::<_, f64>(1)? * 1000.0).round() as i64,
            "css": r.get::<_, String>(2)?,
            "dark": r.get::<_, i64>(3)? != 0,
            "noJs": r.get::<_, i64>(4)? != 0,
        });
        items.insert(format!("site/{}", r.get::<_, String>(0)?), value);
    }
    let mut stmt =
        conn.prepare("SELECT name, start_url, steps_json, created_at FROM recorded_flows ORDER BY id")?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        let value = json!({
            "url": r.get::<_, String>(1)?,
            "steps": r.get::<_, String>(2)?,
            "added": r.get::<_, i64>(3)?,
        });
        insert_numbered(items, format!("flow/{}", r.get::<_, String>(0)?), value);
    }
    Ok(())
}

/// Everything on this PC that is synced. Fails when any part can't be read, because a part that
/// looks empty would be taken for deleted.
fn collect(store: &Storage, paths: &Paths, before: &Items) -> Result<Items, String> {
    let mut items = Items::new();
    database_items(&mut items, store).map_err(db_error)?;
    config_items(&mut items, &read_toml(&paths.config)?);
    gesture_items(&mut items, read_toml(&paths.gestures)?);
    macro_items(&mut items, &read_toml(&paths.macros)?);
    read_rules(&mut items, &paths.zapper(), "hide", before, any_rule)?;
    read_rules(&mut items, &paths.allowlist(), "allow", before, parse_allowed)?;
    Ok(items)
}

/// The items of a new profile.
fn default_items() -> Items {
    let mut items = Items::new();
    for (i, (title, url, badge)) in DEFAULT_SPEED_DIAL.iter().enumerate() {
        let value = json!({ "title": title, "badge": badge, "folder": "", "position": i });
        items.insert(format!("dial/{url}"), value);
    }
    for (keyword, name, url) in DEFAULT_KEYWORDS {
        items.insert(format!("keyword/{keyword}"), json!({ "name": name, "url": url }));
    }
    config_items(&mut items, &Config::default());
    gesture_items(&mut items, GestureConfig::default());
    macro_items(&mut items, &MacroConfig::default());
    items
}

// --- Merging ---

/// Records what changed on this PC, takes over newer changes from `others`, and returns what has
/// to change here. Without an earlier state this PC is joining: what the others have wins, and
/// everything only this PC has is added, so joining removes nothing the user put here.
fn exchange(
    earlier: Option<State>,
    device: &str,
    local: &Items,
    others: &[DeviceFile],
    now: i64,
) -> (State, Changes) {
    let joining = earlier.is_none();
    let mut state = earlier.unwrap_or_default();
    state.device = device.to_string();
    let shared = &mut state.shared;
    let mut from_others: BTreeSet<String> = BTreeSet::new();
    // Later than everything seen so far, also when this PC's clock is behind.
    let next = |shared: &BTreeMap<String, Entry>| {
        now.max(shared.values().map(|e| e.t).max().unwrap_or(0).saturating_add(1))
    };
    let entry = |v: Option<&Value>, t: i64| Entry {
        v: v.cloned(),
        t,
        d: device.to_string(),
    };

    let defaults = default_items();

    if !joining {
        let t = next(shared);
        let keys: BTreeSet<&String> = state.local.keys().chain(local.keys()).collect();
        for key in keys {
            let (before, now) = (state.local.get(key), local.get(key));
            if before == now {
                continue;
            }
            // Something an update of Edgey just added, such as a new setting: another PC's choice
            // wins over the default here.
            if before.is_none() && shared.get(key).is_some_and(|e| e.v.is_some()) {
                from_others.insert(key.clone());
                continue;
            }
            let untouched = !shared.contains_key(key) && defaults.get(key) == now;
            shared.insert(key.clone(), entry(now, if untouched { UNTOUCHED } else { t }));
        }
    }

    for (key, theirs) in others.iter().flat_map(|f| &f.items) {
        if shared
            .get(key)
            .is_none_or(|ours| (theirs.t, &theirs.d) > (ours.t, &ours.d))
        {
            shared.insert(key.clone(), theirs.clone());
            from_others.insert(key.clone());
        }
    }

    if joining {
        let t = next(shared);
        for (key, value) in local {
            let untouched = defaults.get(key) == Some(value);
            match shared.get(key) {
                Some(e) if e.v.is_some() || untouched => {}
                _ => {
                    let t = if untouched { UNTOUCHED } else { t };
                    shared.insert(key.clone(), entry(Some(value), t));
                    from_others.remove(key);
                }
            }
        }
        for key in defaults.keys() {
            if !local.contains_key(key) && !shared.contains_key(key) {
                shared.insert(key.clone(), entry(None, t));
            }
        }
    }

    let changes = from_others
        .into_iter()
        .filter_map(|key| {
            let want = shared.get(&key)?.v.clone();
            (want.as_ref() != local.get(&key)).then_some((key, want))
        })
        .collect();
    state.local = local.clone();
    (state, changes)
}

// --- Making changes here ---

fn text<'a>(v: &'a Value, name: &str) -> &'a str {
    v[name].as_str().unwrap_or("")
}

fn change_database(store: &Storage, changes: &Changes) -> rusqlite::Result<()> {
    let conn = store.conn();
    let tx = conn.unchecked_transaction()?;
    // The row of the n-th item with this name, counted like `insert_numbered` does.
    let nth = |sql: &str, name: &str| -> rusqlite::Result<Option<i64>> {
        let (name, n) = split_numbered(name);
        let mut stmt = conn.prepare_cached(sql)?;
        let mut rows = stmt.query(params![name, n as i64])?;
        rows.next()?.map(|r| r.get(0)).transpose()
    };
    const DIAL: &str = "SELECT id FROM speed_dial WHERE url = ?1 ORDER BY id LIMIT 1 OFFSET ?2";
    const FLOW: &str = "SELECT id FROM recorded_flows WHERE name = ?1 ORDER BY id LIMIT 1 OFFSET ?2";

    for (key, value) in changes {
        let (Some((kind, name)), Some(v)) = (key.split_once('/'), value) else {
            continue;
        };
        match kind {
            "bookmark" => {
                conn.execute(
                    "INSERT INTO bookmarks (url, title, folder, created_at) VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT(url) DO UPDATE SET title = excluded.title,
                         folder = excluded.folder, created_at = excluded.created_at",
                    params![name, text(v, "title"), text(v, "folder"), v["added"].as_i64().unwrap_or(0)],
                )?;
            }
            "dial" => {
                let id = nth(DIAL, name)?;
                let sql = if id.is_some() {
                    "UPDATE speed_dial SET title = ?2, badge = ?3, folder_name = ?4, position = ?5
                     WHERE id = ?6 AND url = ?1"
                } else {
                    "INSERT INTO speed_dial (url, title, badge, folder_name, position)
                     SELECT ?1, ?2, ?3, ?4, ?5 WHERE ?6 IS NULL"
                };
                conn.execute(
                    sql,
                    params![
                        split_numbered(name).0,
                        text(v, "title"),
                        text(v, "badge"),
                        text(v, "folder"),
                        v["position"].as_i64().unwrap_or(0),
                        id
                    ],
                )?;
            }
            "keyword" => store.upsert_search_keyword(name, text(v, "name"), text(v, "url")),
            "site" => store.upsert_site_pref(&crate::storage::SitePref {
                host: name.to_string(),
                zoom_factor: v["zoom"].as_i64().unwrap_or(1000) as f64 / 1000.0,
                custom_css: text(v, "css").to_string(),
                auto_dark: v["dark"].as_bool().unwrap_or(false),
                disable_js: v["noJs"].as_bool().unwrap_or(false),
            }),
            "flow" => {
                let (url, steps) = (text(v, "url"), text(v, "steps"));
                if let Some(id) = nth(FLOW, name)? {
                    conn.execute(
                        "UPDATE recorded_flows SET start_url = ?2, steps_json = ?3 WHERE id = ?1",
                        params![id, url, steps],
                    )?;
                } else {
                    conn.execute(
                        "INSERT INTO recorded_flows (name, start_url, steps_json, created_at)
                         VALUES (?1, ?2, ?3, ?4)",
                        params![split_numbered(name).0, url, steps, v["added"].as_i64().unwrap_or(0)],
                    )?;
                }
            }
            _ => {}
        }
    }
    // Last first, so removing one of several equals doesn't renumber the ones still to go.
    for (key, _) in changes.iter().rev().filter(|(_, v)| v.is_none()) {
        let Some((kind, name)) = key.split_once('/') else {
            continue;
        };
        match kind {
            "bookmark" => {
                conn.execute("DELETE FROM bookmarks WHERE url = ?1", params![name])?;
            }
            "dial" => {
                let id = nth(DIAL, name)?;
                conn.execute("DELETE FROM speed_dial WHERE id = ?1", params![id])?;
            }
            "flow" => {
                let id = nth(FLOW, name)?;
                conn.execute("DELETE FROM recorded_flows WHERE id = ?1", params![id])?;
            }
            "keyword" => store.delete_search_keyword(name),
            "site" => store.delete_site_pref(name),
            _ => {}
        }
    }
    tx.commit()
}

fn change_list(list: &mut Vec<String>, name: &str, keep: bool) {
    list.retain(|x| x != name);
    if keep {
        list.push(name.to_string());
    }
}

/// Values this version of Edgey doesn't know are left out.
fn change_config(config: &mut Config, changes: &Changes) {
    for (key, value) in changes {
        match (key.split_once('/'), value) {
            (Some(("setting", name)), Some(v)) if SHARED_SETTINGS.contains(&name) => {
                let mut all = serde_json::to_value(&*config).unwrap_or_default();
                all[name] = v.clone();
                if let Ok(new) = serde_json::from_value(all) {
                    *config = new;
                }
            }
            (Some(("http", host)), v) => change_list(&mut config.https_exceptions, host, v.is_some()),
            (Some(("pause", host)), v) => {
                change_list(&mut config.adblock_paused_hosts, host, v.is_some())
            }
            _ => {}
        }
    }
}

fn change_gestures(gestures: &mut GestureConfig, changes: &Changes) {
    for (key, value) in changes {
        let Some((place, stroke)) = key.strip_prefix("gesture/").and_then(|k| k.split_once('/'))
        else {
            continue;
        };
        for (name, map) in gesture_maps(gestures) {
            if name != place {
                continue;
            }
            match value {
                None => {
                    map.remove(stroke);
                }
                Some(v) => {
                    if let Ok(action) = serde_json::from_value(v.clone()) {
                        map.insert(stroke.to_string(), action);
                    }
                }
            }
        }
    }
}

fn change_macros(macros: &mut MacroConfig, changes: &Changes) {
    for (key, value) in changes {
        let Some(id) = key.strip_prefix("macro/") else {
            continue;
        };
        match value {
            None => {
                macros.delete(id);
            }
            Some(v) => {
                if let Ok(m) = serde_json::from_value::<BrowserMacro>(v.clone()) {
                    if m.id == id {
                        macros.upsert(m);
                    }
                }
            }
        }
    }
}

fn change_rules(
    path: &Path,
    kind: &str,
    changes: &Changes,
    line: impl Fn(&str) -> String,
) -> Result<(), String> {
    let wanted: Vec<(String, bool)> = changes
        .iter()
        .filter_map(|(k, v)| Some((k.split_once('/').filter(|(x, _)| *x == kind)?.1, v.is_some())))
        .filter(|(rule, _)| !rule.contains(['\n', '\r']) && !rule.starts_with('!'))
        .map(|(rule, keep)| (line(rule), keep))
        .collect();
    if wanted.is_empty() {
        return Ok(());
    }
    let error = |e: std::io::Error| format!("Your ad blocker rules couldn't be saved: {e}");
    let raw = match std::fs::read_to_string(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => String::new(),
        r => r.map_err(error)?,
    };
    let mut lines: Vec<String> = raw.lines().map(|l| l.trim().to_string()).collect();
    for (rule, keep) in &wanted {
        change_list(&mut lines, rule, *keep);
    }
    let mut out = lines.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    crate::config::atomic_write(path, out.as_bytes()).map_err(error)
}

/// Makes the changes from other PCs here. Runs where the settings live, so it can't cross an edit
/// the user makes at the same time.
pub fn apply(
    pending: Pending,
    store: &Storage,
    paths: &Paths,
    config: &mut Config,
    gestures: &mut GestureConfig,
    macros: &mut MacroConfig,
) -> Result<Applied, String> {
    let Pending { mut state, mut changes } = pending;
    if Setup::load(store)?.is_none_or(|s| s.device != state.device) {
        return Ok(Applied::default()); // Turned off or set up again in the meantime.
    }
    // Something the user changed since the sync started is newer, and goes out with the next one.
    let current = collect(store, paths, &state.local)?;
    changes.retain(|key, _| current.get(key) == state.local.get(key));

    let kinds: BTreeSet<String> = changes
        .keys()
        .filter_map(|k| Some(k.split_once('/')?.0.to_string()))
        .collect();
    let has = |names: &[&str]| names.iter().any(|n| kinds.contains(*n));
    change_database(store, &changes).map_err(|e| format!("Changes couldn't be saved: {e}"))?;
    if has(&["setting", "http", "pause"]) {
        change_config(config, &changes);
        config.save(&paths.config);
    }
    if has(&["gesture"]) {
        change_gestures(gestures, &changes);
        gestures.save(&paths.gestures);
    }
    if has(&["macro"]) {
        change_macros(macros, &changes);
        macros.save(&paths.macros);
    }
    change_rules(&paths.zapper(), "hide", &changes, str::to_string)?;
    change_rules(&paths.allowlist(), "allow", &changes, |d| format!("@@||{d}^"))?;

    let after = collect(store, paths, &state.local)?;
    for key in changes.keys() {
        match after.get(key) {
            Some(v) => state.local.insert(key.clone(), v.clone()),
            None => state.local.remove(key),
        };
    }
    save_state(store, &state)?;
    Ok(Applied { kinds })
}

// --- The folder ---

fn load_state(store: &Storage, device: &str) -> Result<Option<State>, String> {
    let raw = store.try_get_meta(STATE_META).map_err(db_error)?;
    Ok(raw
        .and_then(|r| serde_json::from_str::<State>(&r).ok())
        .filter(|s| s.device == device))
}

fn save_state(store: &Storage, state: &State) -> Result<(), String> {
    let raw = serde_json::to_string(state).map_err(|e| e.to_string())?;
    store
        .set_meta(STATE_META, &raw)
        .map_err(|e| format!("The sync state couldn't be saved: {e}"))
}

fn sync_files(folder: &Path) -> Result<Vec<PathBuf>, String> {
    let list = std::fs::read_dir(folder).map_err(|_| {
        format!(
            "The folder {} isn't available right now. Edgey keeps trying.",
            folder.display()
        )
    })?;
    let mut files: Vec<PathBuf> = list
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case(EXTENSION)))
        .collect();
    files.sort();
    files.truncate(MAX_FILES);
    Ok(files)
}

pub fn has_sync_files(folder: &Path) -> bool {
    sync_files(folder).is_ok_and(|f| !f.is_empty())
}

fn read_sync_file(path: &Path) -> Result<Vec<u8>, String> {
    let size = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    if size > MAX_FILE_BYTES {
        return Err("it is too large".to_string());
    }
    std::fs::read(path).map_err(|e| e.to_string())
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Full,
    /// Only writes this PC's changes, for when Edgey closes.
    SendOnly,
}

fn sync_once(paths: &Paths, mode: Mode, now: i64) -> Result<Outcome, String> {
    let store = Storage::open_existing(&paths.db).map_err(db_error)?;
    let Some(setup) = Setup::load(&store)? else {
        return Ok(Outcome::default());
    };
    let passphrase = setup.passphrase()?;
    let before = load_state(&store, &setup.device)?;
    let joining = before.is_none();
    if joining && mode == Mode::SendOnly {
        return Ok(Outcome::default());
    }
    let own = setup.own_file();
    let found = sync_files(&setup.folder)?;

    let mut others = Vec::new();
    let mut files = before.as_ref().map(|s| s.files.clone()).unwrap_or_default();
    let mut unread: Vec<String> = Vec::new();
    if mode == Mode::Full {
        let names: BTreeSet<String> = found.iter().map(|p| file_name(p)).collect();
        files.retain(|name, _| names.contains(name));
        for path in found.iter().filter(|p| **p != own) {
            let name = file_name(path);
            let stamp = std::fs::metadata(path).ok().map(|m| {
                let modified = m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok());
                (modified.unwrap_or_default().as_millis() as u64, m.len())
            });
            let (modified, size) = stamp.unwrap_or_default();
            if files.get(&name).is_some_and(|f| (f.modified, f.size) == (modified, size)) {
                continue;
            }
            match read_sync_file(path).map(|raw| decrypt(&raw, &passphrase)) {
                Ok(Ok(file)) => {
                    // A conflict copy of this PC's own file isn't another PC.
                    let pc = if file.device == setup.device { "" } else { file.name.as_str() };
                    let seen = SeenFile {
                        name: pc.to_string(),
                        modified,
                        size,
                    };
                    files.insert(name, seen);
                    others.push(file);
                }
                Ok(Err(Unreadable::Newer)) => {
                    unread.push(format!("{name} comes from a newer Edgey. Update Edgey on this PC."))
                }
                Ok(Err(Unreadable::Locked)) => unread.push(format!(
                    "{name} can't be opened. It is still being copied, or uses another passphrase."
                )),
                Err(e) => unread.push(format!("{name} can't be read ({e}).")),
            }
        }
    }
    if let (Mode::Full, Ok(mut names)) = (mode, OTHERS.lock()) {
        let all: BTreeSet<&String> = files.values().map(|f| &f.name).collect();
        *names = all.into_iter().filter(|n| !n.is_empty()).cloned().collect();
    }
    let warning = unread.first().cloned();
    // Joining without knowing everything would make this PC's settings win over the others'.
    if let (true, Some(problem)) = (joining, &warning) {
        return Err(problem.clone());
    }

    let none = Items::new();
    let local = collect(&store, paths, before.as_ref().map_or(&none, |s| &s.local))?;
    let (mut state, changes) = exchange(before.clone(), &setup.device, &local, &others, now);
    state.files = files;

    if before.as_ref().is_none_or(|b| b.shared != state.shared) || !own.exists() {
        let salt = hex_decode(&setup.salt)?
            .try_into()
            .map_err(|_| "The sync setup is damaged. Turn sync off and set it up again.")?;
        let file = DeviceFile {
            device: setup.device.clone(),
            name: computer_name(),
            items: state.shared,
        };
        let sealed = encrypt(&file, &passphrase, &salt)?;
        state.shared = file.items;
        crate::config::atomic_write(&own, &sealed)
            .map_err(|e| format!("Edgey can't save to {}: {e}", setup.folder.display()))?;
    }
    if !changes.is_empty() && mode == Mode::Full {
        return Ok(Outcome {
            pending: Some(Pending { state, changes }),
            warning,
        });
    }
    if before.as_ref() != Some(&state) {
        save_state(&store, &state)?;
    }
    Ok(Outcome {
        pending: None,
        warning,
    })
}

fn set_up(paths: &Paths, folder: &Path, passphrase: &str) -> Result<(), String> {
    let passphrase = passphrase.trim();
    if passphrase.chars().count() < MIN_PASSPHRASE {
        return Err(format!("Use at least {MIN_PASSPHRASE} characters."));
    }
    if !folder.is_absolute() || !folder.is_dir() {
        return Err("Choose a folder first.".to_string());
    }
    let mut salt = [0u8; SALT_LEN];
    OsRng.fill_bytes(&mut salt);
    let mut first = true;
    for path in sync_files(folder)? {
        let name = file_name(&path);
        let raw = read_sync_file(&path).map_err(|e| format!("{name} can't be read ({e})."))?;
        match decrypt(&raw, passphrase) {
            Ok(_) => {}
            Err(Unreadable::Newer) => {
                return Err(format!("{name} comes from a newer Edgey. Update Edgey on this PC."))
            }
            Err(Unreadable::Locked) => {
                return Err(format!(
                    "That passphrase doesn't open {name}. Use the one from your other PC, or wait until the file has finished copying."
                ))
            }
        }
        // Same salt, same key: the slow part is then done once for all files.
        if let (true, Some(theirs)) = (first, salt_of(&raw)) {
            salt = theirs;
            first = false;
        }
    }
    let mut device = [0u8; 8];
    OsRng.fill_bytes(&mut device);
    let setup = Setup {
        folder: folder.to_path_buf(),
        device: hex_encode(&device),
        salt: hex_encode(&salt),
        secret: hex_encode(&dpapi_protect(passphrase.as_bytes())?),
    };
    let store = Storage::open_existing(&paths.db).map_err(db_error)?;
    let raw = serde_json::to_string(&setup).map_err(|e| e.to_string())?;
    store.delete_meta(STATE_META);
    store
        .set_meta(SETUP_META, &raw)
        .map_err(|e| format!("The sync setup couldn't be saved: {e}"))
}

/// Forgets the setup and removes this PC's file. Everything synced so far stays here.
fn remove_setup(store: &Storage) {
    if let Ok(Some(setup)) = Setup::load(store) {
        std::thread::spawn(move || {
            // A sync that is still running would write the file again.
            let claimed = claim(Duration::from_secs(20));
            let _ = std::fs::remove_file(setup.own_file());
            if claimed {
                RUNNING.store(false, Ordering::Release);
            }
        });
    }
    store.delete_meta(SETUP_META);
    store.delete_meta(STATE_META);
}

// --- Running in the background ---

static PATHS: OnceLock<Paths> = OnceLock::new();
/// Set from the start of a sync until its changes were made here.
static RUNNING: AtomicBool = AtomicBool::new(false);
static LAST: Mutex<(i64, String)> = Mutex::new((0, String::new()));
/// Names of the other PCs in the folder.
static OTHERS: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn note(last: Option<i64>, problem: String) {
    if let Ok(mut l) = LAST.lock() {
        *l = (last.unwrap_or(l.0), problem);
    }
}

fn claim(wait: Duration) -> bool {
    let start = std::time::Instant::now();
    while RUNNING.swap(true, Ordering::AcqRel) {
        if start.elapsed() >= wait {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    true
}

fn spawn(job: impl FnOnce() -> Result<Outcome, String> + Send + 'static) {
    std::thread::spawn(move || {
        let result = job();
        crate::app::enqueue_bg_event(crate::app::BgEvent::SyncFinished(result));
    });
}

/// Starts a sync if it is set up and none is running.
pub fn start(store: &Storage, paths: Paths) {
    if store.get_meta(SETUP_META).is_none() {
        return;
    }
    let paths = PATHS.get_or_init(|| paths).clone();
    if claim(Duration::ZERO) {
        spawn(move || sync_once(&paths, Mode::Full, now_ms()));
    }
}

/// Checks the passphrase against what is in the folder, saves the setup and syncs once.
pub fn turn_on(paths: Paths, folder: PathBuf, passphrase: String) {
    let paths = PATHS.get_or_init(|| paths).clone();
    note(Some(0), String::new());
    let claimed = claim(Duration::ZERO);
    spawn(move || {
        // A sync that was already running has to finish first.
        if !claimed && !claim(Duration::from_secs(20)) {
            return Err("Edgey is still busy with another sync. Try again in a moment.".to_string());
        }
        set_up(&paths, &folder, &passphrase)?;
        sync_once(&paths, Mode::Full, now_ms())
    });
}

pub fn turn_off(store: &Storage) {
    remove_setup(store);
    note(Some(0), String::new());
}

/// Has to be called for every `BgEvent::SyncFinished`, after its changes were made.
pub fn finished(result: Result<Option<String>, String>) {
    match result {
        Ok(warning) => note(Some(now_ms()), warning.unwrap_or_default()),
        Err(problem) => note(None, problem),
    }
    RUNNING.store(false, Ordering::Release);
}

pub fn status(store: &Storage) -> Status {
    let (last, problem) = LAST.lock().map(|l| l.clone()).unwrap_or_default();
    let busy = RUNNING.load(Ordering::Acquire);
    let Ok(Some(setup)) = Setup::load(store) else {
        return Status {
            busy,
            problem,
            ..Status::default()
        };
    };
    Status {
        on: true,
        folder: setup.folder.to_string_lossy().into_owned(),
        busy,
        last,
        problem,
        others: OTHERS.lock().map(|o| o.clone()).unwrap_or_default(),
    }
}

/// Sends what changed since the last sync when the last window has closed. Gives up after two
/// seconds, so a slow folder can't keep Edgey from closing.
pub fn send_before_exit() {
    let Some(paths) = PATHS.get().cloned() else {
        return;
    };
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        if claim(Duration::from_millis(500)) {
            let _ = sync_once(&paths, Mode::SendOnly, now_ms());
        }
        let _ = tx.send(());
    });
    let _ = rx.recv_timeout(Duration::from_secs(2));
}

#[cfg(test)]
mod tests {
    use super::*;

    const PASS: &str = "correct horse battery staple";

    /// A PC with its own profile folder.
    struct Pc {
        paths: Paths,
        store: Storage,
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("edgey_sync_{}_{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    impl Pc {
        fn new(base: &Path, name: &str) -> Self {
            let paths = Paths::in_dir(&base.join(name));
            let store = Storage::open(&paths.db).unwrap();
            Config::load_or_create(&paths.config);
            GestureConfig::load_or_create(&paths.gestures);
            MacroConfig::load_or_create(&paths.macros);
            Self { paths, store }
        }

        fn join(&self, folder: &Path, now: i64) {
            set_up(&self.paths, folder, PASS).unwrap();
            assert_eq!(self.sync(now), None);
        }

        fn sync(&self, now: i64) -> Option<String> {
            let outcome = sync_once(&self.paths, Mode::Full, now).unwrap();
            if let Some(pending) = outcome.pending {
                self.apply(pending);
            }
            outcome.warning
        }

        fn apply(&self, pending: Pending) {
            apply(
                pending,
                &self.store,
                &self.paths,
                &mut self.config(),
                &mut GestureConfig::load_or_create(&self.paths.gestures),
                &mut MacroConfig::load_or_create(&self.paths.macros),
            )
            .unwrap();
        }

        fn config(&self) -> Config {
            Config::load_or_create(&self.paths.config)
        }

        fn change(&self, f: impl FnOnce(&mut Config)) {
            let mut c = self.config();
            f(&mut c);
            c.save(&self.paths.config);
        }

        fn items(&self) -> Items {
            collect(&self.store, &self.paths, &Items::new()).unwrap()
        }

        fn own_file(&self) -> PathBuf {
            Setup::load(&self.store).unwrap().unwrap().own_file()
        }

        fn dial(&self) -> Vec<String> {
            self.store.list_speed_dial().into_iter().map(|t| t.url).collect()
        }
    }

    fn pair(name: &str) -> (PathBuf, Pc, Pc) {
        let base = scratch(name);
        let folder = base.join("shared");
        std::fs::create_dir_all(&folder).unwrap();
        let (a, b) = (Pc::new(&base, "a"), Pc::new(&base, "b"));
        (folder, a, b)
    }

    #[test]
    fn every_setting_is_either_shared_or_local() {
        let all = serde_json::to_value(Config::default()).unwrap();
        for name in all.as_object().unwrap().keys() {
            let one_by_one = ["https_exceptions", "adblock_paused_hosts"].contains(&name.as_str());
            let places = [
                SHARED_SETTINGS.contains(&name.as_str()),
                LOCAL_SETTINGS.contains(&name.as_str()),
                one_by_one,
            ];
            assert_eq!(places.iter().filter(|p| **p).count(), 1, "{name}");
        }
        for name in SHARED_SETTINGS.iter().chain(LOCAL_SETTINGS) {
            assert!(!all[*name].is_null(), "{name}");
        }
    }

    #[test]
    fn default_items_match_a_new_profile() {
        let base = scratch("defaults");
        assert_eq!(Pc::new(&base, "a").items(), default_items());
    }

    #[test]
    fn files_open_only_with_the_passphrase_and_unchanged() {
        let file = DeviceFile {
            device: "a".into(),
            name: "PC".into(),
            items: BTreeMap::new(),
        };
        let raw = encrypt(&file, PASS, &[7; SALT_LEN]).unwrap();
        assert!(!raw.windows(6).any(|w| w == b"device"));
        assert_eq!(decrypt(&raw, PASS).unwrap().name, "PC");
        assert_eq!(decrypt(&raw, "something else").unwrap_err(), Unreadable::Locked);
        assert_eq!(decrypt(&raw[..raw.len() - 1], PASS).unwrap_err(), Unreadable::Locked);
        assert_eq!(decrypt(b"", PASS).unwrap_err(), Unreadable::Locked);
        for i in [MAGIC.len(), HEADER_LEN - 1, HEADER_LEN] {
            let mut bad = raw.clone();
            bad[i] ^= 1;
            assert_eq!(decrypt(&bad, PASS).unwrap_err(), Unreadable::Locked, "{i}");
        }
        let mut newer = raw.clone();
        newer[MAGIC.len() - 1] = b'2';
        assert_eq!(decrypt(&newer, PASS).unwrap_err(), Unreadable::Newer);
        assert_ne!(raw, encrypt(&file, PASS, &[7; SALT_LEN]).unwrap());
    }

    #[test]
    fn key_matches_the_published_way_to_derive_it() {
        // Same as Python's hashlib.pbkdf2_hmac("sha256", b"passphrase", b"0123456789abcdef", 600000).
        assert_eq!(
            hex_encode(&derive_key("passphrase", b"0123456789abcdef").unwrap()),
            "74aa45ddb1effafe9e51ae198645fb2a60581ea764d02df6751e7a055453604a"
        );
    }

    #[test]
    fn everything_reaches_the_other_pc_and_back() {
        let (folder, a, b) = pair("all");
        a.store.upsert_bookmark("https://a.example/", "A", "Work");
        a.store.set_site_zoom("zoom.example", 1.1);
        a.store.set_site_css("zoom.example", "body { color: red }");
        a.store.upsert_search_keyword("x", "X", "https://x.example/?q={query}");
        a.store.save_recorded_flow("Flow", "https://f.example/", "[]");
        a.store.save_recorded_flow("Flow", "https://g.example/", "[]");
        a.store.add_speed_dial_with_folder("New", "https://new.example/", "Fun");
        a.store.add_speed_dial_with_folder("Again", "https://new.example/", "");
        a.change(|c| {
            c.https_only = false;
            c.hibernation_soft_minutes = 9;
            c.https_exceptions.push("old.example".into());
            c.adblock_paused_hosts.push("ads.example".into());
            c.download_dir = "D:\\Mine".into();
            c.agent_read_only = true;
        });
        std::fs::create_dir_all(&a.paths.filters).unwrap();
        std::fs::write(a.paths.zapper(), "a.example##.banner\n").unwrap();
        std::fs::write(a.paths.allowlist(), "@@||ok.example^\n").unwrap();
        let mut g = GestureConfig::load_or_create(&a.paths.gestures);
        g.page.remove("U");
        g.save(&a.paths.gestures);
        let mut m = MacroConfig::load_or_create(&a.paths.macros);
        m.delete("deep-focus");
        m.save(&a.paths.macros);

        a.join(&folder, 1_000);
        b.join(&folder, 2_000);
        assert_eq!(a.items(), b.items());
        assert_eq!(b.store.list_bookmarks_all(), a.store.list_bookmarks_all());
        assert!(!b.config().https_only);
        assert!(!b.config().agent_read_only, "stays on each PC");
        assert_eq!(b.config().download_dir, "");
        assert!(!b.items().contains_key("gesture/page/U"));

        // B changes and removes things, A changes something else at the same time.
        b.store.delete_bookmark_url("https://a.example/");
        b.store.upsert_bookmark("https://b.example/", "B", "");
        b.change(|c| c.adblock_paused_hosts.clear());
        std::fs::write(b.paths.zapper(), "").unwrap();
        let dup = b.store.list_speed_dial().into_iter().find(|t| t.title == "New").unwrap();
        b.store.remove_speed_dial(dup.id);
        a.change(|c| c.motion_mode = crate::config::MotionMode::Off);
        a.store.set_site_zoom("zoom.example", 1.3);
        b.sync(3_000);
        a.sync(4_000);
        b.sync(5_000);
        assert_eq!(a.items(), b.items());
        assert_eq!(a.store.list_bookmarks_all().len(), 1);
        assert!(a.config().adblock_paused_hosts.is_empty());
        assert_eq!(b.config().motion_mode, crate::config::MotionMode::Off);
        assert_eq!(a.dial(), b.dial());
        assert_eq!(a.dial().iter().filter(|u| u.contains("new.example")).count(), 1);
        assert_eq!(std::fs::read_to_string(a.paths.zapper()).unwrap(), "");

        // Nothing changed: no file is written again, so the cloud app stays quiet.
        a.sync(6_000);
        b.sync(6_000);
        let bytes = || (std::fs::read(a.own_file()).unwrap(), std::fs::read(b.own_file()).unwrap());
        let before = bytes();
        a.sync(7_000);
        b.sync(7_000);
        assert!(before == bytes());
    }

    #[test]
    fn joining_removes_nothing_and_keeps_the_choices_already_shared() {
        let (folder, a, b) = pair("join");
        a.store.upsert_bookmark("https://gone.example/", "Gone", "");
        a.store.upsert_bookmark("https://both.example/", "From A", "");
        let reddit = a.store.list_speed_dial().into_iter().find(|t| t.title == "Reddit").unwrap();
        a.store.remove_speed_dial(reddit.id);
        a.change(|c| c.hibernation_soft_minutes = 7);
        a.join(&folder, 1_000);
        a.store.delete_bookmark_url("https://gone.example/");
        a.sync(2_000);

        b.store.upsert_bookmark("https://gone.example/", "Mine", "");
        b.store.upsert_bookmark("https://both.example/", "From B", "");
        b.store.upsert_bookmark("https://only-b.example/", "B", "");
        b.change(|c| c.hibernation_soft_minutes = 20);
        b.join(&folder, 3_000);
        a.sync(4_000);
        assert_eq!(a.items(), b.items());
        let titles: BTreeSet<String> =
            a.store.list_bookmarks_all().into_iter().map(|x| x.title).collect();
        assert_eq!(titles, ["B", "From A", "Mine"].map(String::from).into());
        assert_eq!(b.config().hibernation_soft_minutes, 7);
        assert!(!b.dial().iter().any(|u| u.contains("reddit")), "an untouched default goes too");
    }

    #[test]
    fn a_new_pc_set_up_before_the_folder_arrived_does_not_reset_the_others() {
        let (folder, a, b) = pair("early");
        let empty = folder.with_file_name("not-synced-yet");
        std::fs::create_dir_all(&empty).unwrap();
        a.change(|c| c.https_only = false);
        a.join(&folder, 1_000);
        b.store.upsert_bookmark("https://b.example/", "B", "");
        b.join(&empty, 9_000);
        // Both files now show up on both sides, each with a salt of its own.
        std::fs::copy(a.own_file(), empty.join(file_name(&a.own_file()))).unwrap();
        std::fs::copy(b.own_file(), folder.join(file_name(&b.own_file()))).unwrap();
        assert_eq!(a.sync(10_000), None);
        assert_eq!(b.sync(10_000), None);
        assert!(!a.config().https_only);
        assert_eq!(a.items(), b.items());
        assert_eq!(a.store.list_bookmarks_all().len(), 1);
    }

    #[test]
    fn the_last_change_wins_even_with_a_slow_clock() {
        let (folder, a, b) = pair("clock");
        a.join(&folder, 1_000_000);
        b.join(&folder, 1_000_000);
        a.change(|c| c.hibernation_soft_minutes = 11);
        a.sync(2_000_000);
        b.sync(500);
        assert_eq!(b.config().hibernation_soft_minutes, 11);
        b.change(|c| c.hibernation_soft_minutes = 12);
        b.sync(600);
        a.sync(3_000_000);
        assert_eq!(a.config().hibernation_soft_minutes, 12);
    }

    #[test]
    fn an_edit_during_a_sync_is_kept_and_sent_next_time() {
        let (folder, a, b) = pair("race");
        a.store.upsert_bookmark("https://x.example/", "Old", "");
        a.join(&folder, 1_000);
        b.join(&folder, 2_000);
        a.store.upsert_bookmark("https://x.example/", "From A", "");
        a.store.upsert_bookmark("https://y.example/", "Y", "");
        a.sync(3_000);
        let pending = sync_once(&b.paths, Mode::Full, 4_000).unwrap().pending.unwrap();
        b.store.upsert_bookmark("https://x.example/", "From B", "");
        b.apply(pending);
        let title = |pc: &Pc| {
            pc.store.search_bookmarks("", 10).into_iter().find(|x| x.url.contains("x.example")).unwrap().title
        };
        assert_eq!(title(&b), "From B");
        assert!(b.store.is_bookmarked("https://y.example/"));
        b.sync(5_000);
        a.sync(6_000);
        assert_eq!(title(&a), "From B");
    }

    #[test]
    fn closing_sends_changes_without_taking_any() {
        let (folder, a, b) = pair("exit");
        a.join(&folder, 1_000);
        b.join(&folder, 2_000);
        a.sync(3_000);
        a.store.upsert_bookmark("https://last.example/", "Last", "");
        b.store.upsert_bookmark("https://b.example/", "B", "");
        b.sync(4_000);
        let out = sync_once(&a.paths, Mode::SendOnly, 5_000).unwrap();
        assert!(out.pending.is_none());
        assert_eq!(a.store.list_bookmarks_all().len(), 1);
        b.sync(6_000);
        assert_eq!(b.store.list_bookmarks_all().len(), 2);
        a.sync(7_000);
        assert_eq!(a.items(), b.items());
    }

    #[test]
    fn problems_change_nothing() {
        let (folder, a, b) = pair("problems");
        a.store.upsert_bookmark("https://a.example/", "A", "");
        a.join(&folder, 1_000);

        assert!(set_up(&b.paths, &folder, "short").is_err());
        assert!(set_up(&b.paths, &folder, "another long passphrase").unwrap_err().contains("doesn't open"));
        assert!(set_up(&b.paths, &folder.join("missing"), PASS).is_err());
        assert!(Setup::load(&b.store).unwrap().is_none());
        b.join(&folder, 2_000);

        // A half copied file is reported and read again once it is whole.
        a.store.upsert_bookmark("https://a2.example/", "A2", "");
        a.sync(3_000);
        let whole = std::fs::read(a.own_file()).unwrap();
        std::fs::write(a.own_file(), &whole[..whole.len() / 2]).unwrap();
        let before = b.items();
        assert!(b.sync(4_000).unwrap().contains("can't be opened"));
        assert_eq!(b.items(), before);
        std::fs::write(a.own_file(), &whole).unwrap();
        assert_eq!(b.sync(5_000), None);
        assert_eq!(b.items(), a.items());

        // A settings file with a mistake must not look like deleted settings.
        let before = b.items();
        std::fs::write(&a.paths.gestures, "[page\nL = ").unwrap();
        assert!(sync_once(&Paths::in_dir(a.paths.db.parent().unwrap()), Mode::Full, 6_000).is_err());
        b.sync(7_000);
        assert_eq!(b.items(), before);

        // The folder is gone for a while.
        let away = folder.with_file_name("away");
        std::fs::rename(&folder, &away).unwrap();
        assert!(sync_once(&b.paths, Mode::Full, 8_000).unwrap_err().contains("isn't available"));
        assert!(!folder.exists(), "it must not be made again");
        std::fs::rename(&away, &folder).unwrap();
        assert_eq!(b.sync(9_000), None);
        assert_eq!(b.items(), before);
    }

    #[test]
    fn values_from_a_newer_edgey_are_passed_on_but_not_used() {
        let mut state = State::default();
        let local = Items::from([("setting/https_only".to_string(), Value::Bool(true))]);
        let theirs = |items: Vec<(&str, Value)>| DeviceFile {
            device: "b".into(),
            name: "B".into(),
            items: items
                .into_iter()
                .map(|(k, v)| (k.to_string(), Entry { v: Some(v), t: 50, d: "b".into() }))
                .collect(),
        };
        state.local = local.clone();
        let new = [
            ("gesture/page/L", json!("something_new")),
            ("setting/motion_mode", json!("wild")),
            ("setting/agent_allow_file_urls", json!(true)),
            ("future/thing", json!(1)),
        ];
        let (state, changes) = exchange(Some(state), "a", &local, &[theirs(new.to_vec())], 100);
        assert_eq!(changes.len(), 4);
        let (mut config, mut gestures) = (Config::default(), GestureConfig::default());
        change_config(&mut config, &changes);
        change_gestures(&mut gestures, &changes);
        assert_eq!(config, Config::default());
        assert_eq!(gestures, GestureConfig::default());
        let (state, changes) = exchange(Some(state), "a", &local, &[], 200);
        assert!(changes.is_empty());
        assert!(state.shared["future/thing"].v.is_some());
    }

    #[test]
    fn a_setting_added_by_an_update_takes_the_choice_already_made() {
        let key = "setting/translate_language".to_string();
        let mut state = State::default();
        let shared = Entry { v: Some(json!("da")), t: 50, d: "b".into() };
        state.shared.insert(key.clone(), shared);
        let local = Items::from([(key.clone(), json!("")), ("setting/https_only".into(), json!(true))]);
        let (state, changes) = exchange(Some(state), "a", &local, &[], 100);
        assert_eq!(changes, Changes::from([(key, Some(json!("da")))]));
        assert_eq!(state.shared["setting/https_only"].t, UNTOUCHED);
    }

    #[test]
    fn rules_keep_comments_and_ignore_line_breaks() {
        let path = scratch("rules").join("r.txt");
        std::fs::write(&path, "! mine\na##b\nc##d\n").unwrap();
        let changes = Changes::from([
            ("hide/a##b".to_string(), None),
            ("hide/e##f".to_string(), Some(Value::Bool(true))),
            ("hide/x\n||evil^".to_string(), Some(Value::Bool(true))),
        ]);
        change_rules(&path, "hide", &changes, str::to_string).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "! mine\nc##d\ne##f\n");
    }

    #[test]
    fn suggested_passphrases_are_long_enough() {
        let p = suggest_passphrase();
        assert!(p.len() >= 30, "{p}");
        assert_ne!(p, suggest_passphrase());
    }
}
