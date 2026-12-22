use crate::app::{enqueue_bg_event, BgEvent};
use adblock::engine::Engine;
use adblock::lists::{FilterSet, ParseOptions};
use adblock::request::Request;
use std::collections::HashSet;
use std::fs;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

type PendingEngineSlot = Arc<Mutex<Option<(Vec<u8>, bool)>>>;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const DEFAULT_FILTERS: &str = include_str!("../assets/default_filters.txt");
const CACHE_ENGINE_FILE: &str = "engine.dat";
const CACHE_STAMP_FILE: &str = "engine.stamp";
const FILTER_LAST_UPDATE_FILE: &str = "filters.updated";
pub const FILTER_UPDATE_INTERVAL_SECS: u64 = 24 * 60 * 60;
pub const DEFAULT_FILTER_LISTS: &[(&str, &str)] = &[
    ("easylist.txt", "https://easylist.to/easylist/easylist.txt"),
    (
        "easyprivacy.txt",
        "https://easylist.to/easylist/easyprivacy.txt",
    ),
    (
        "ublock-filters.txt",
        "https://ublockorigin.github.io/uAssetsCDN/filters/filters.min.txt",
    ),
    (
        "ublock-badware.txt",
        "https://ublockorigin.github.io/uAssetsCDN/filters/badware.min.txt",
    ),
    (
        "ublock-quick-fixes.txt",
        "https://ublockorigin.github.io/uAssetsCDN/filters/quick-fixes.min.txt",
    ),
];
pub const COOKIE_FILTER_LISTS: &[(&str, &str)] = &[(
    "easylist-cookie.txt",
    "https://secure.fanboy.co.nz/fanboy-cookiemonster.txt",
)];
static FILTER_DOWNLOAD_IN_FLIGHT: AtomicBool = AtomicBool::new(false);

struct InFlightGuard;
impl Drop for InFlightGuard {
    fn drop(&mut self) {
        FILTER_DOWNLOAD_IN_FLIGHT.store(false, Ordering::Release);
    }
}
const STRICT_POPUP_HOSTS: &[&str] = &[
    "1337x.to",
    "1337x.st",
    "x1337x.ws",
    "x1337x.eu",
    "x1337x.se",
    "x1337x.gd",
    "x1337x.so",
    "x1337x.tw",
];

fn host_matches_domain(host: &str, domain: &str) -> bool {
    let h = host.trim();
    let d = domain.trim();
    if h.len() < d.len() {
        return false;
    }
    if h.len() == d.len() {
        return h.eq_ignore_ascii_case(d);
    }
    let split = h.len() - d.len();
    h.as_bytes()[split - 1] == b'.' && h[split..].eq_ignore_ascii_case(d)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockedCategory {
    Scripts,
    Trackers,
    Images,
    Media,
    Frames,
    Popups,
    Other,
}

impl BlockedCategory {
    pub fn from_resource_type(res_type: &str) -> Self {
        match res_type {
            "script" => Self::Scripts,
            "xmlhttprequest" | "ping" | "websocket" => Self::Trackers,
            "image" => Self::Images,
            "media" => Self::Media,
            "document" => Self::Frames,
            "popup" => Self::Popups,
            _ => Self::Other,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Scripts => "Ad scripts",
            Self::Trackers => "Trackers & beacons",
            Self::Images => "Banner images & pixels",
            Self::Media => "Video & media ads",
            Self::Frames => "Ad frames",
            Self::Popups => "Popups & redirects",
            Self::Other => "Other requests",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BlockedBreakdown {
    pub scripts: u32,
    pub trackers: u32,
    pub images: u32,
    pub media: u32,
    pub frames: u32,
    pub popups: u32,
    pub other: u32,
}

impl BlockedBreakdown {
    pub fn record(&mut self, cat: BlockedCategory) {
        match cat {
            BlockedCategory::Scripts => self.scripts = self.scripts.saturating_add(1),
            BlockedCategory::Trackers => self.trackers = self.trackers.saturating_add(1),
            BlockedCategory::Images => self.images = self.images.saturating_add(1),
            BlockedCategory::Media => self.media = self.media.saturating_add(1),
            BlockedCategory::Frames => self.frames = self.frames.saturating_add(1),
            BlockedCategory::Popups => self.popups = self.popups.saturating_add(1),
            BlockedCategory::Other => self.other = self.other.saturating_add(1),
        }
    }

    pub fn total(&self) -> u32 {
        self.scripts
            .saturating_add(self.trackers)
            .saturating_add(self.images)
            .saturating_add(self.media)
            .saturating_add(self.frames)
            .saturating_add(self.popups)
            .saturating_add(self.other)
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn non_zero_rows(&self) -> Vec<(BlockedCategory, u32)> {
        let mut rows = Vec::new();
        let candidates = [
            (BlockedCategory::Scripts, self.scripts),
            (BlockedCategory::Trackers, self.trackers),
            (BlockedCategory::Images, self.images),
            (BlockedCategory::Media, self.media),
            (BlockedCategory::Frames, self.frames),
            (BlockedCategory::Popups, self.popups),
            (BlockedCategory::Other, self.other),
        ];
        for (cat, count) in candidates {
            if count > 0 {
                rows.push((cat, count));
            }
        }
        rows.sort_by(|a, b| b.1.cmp(&a.1));
        rows
    }
}

pub struct AdblockService {
    engine: RwLock<Engine>,
    filters_dir: Option<PathBuf>,
    cache_dir: Option<PathBuf>,
    paused_hosts: RwLock<HashSet<String>>,
    has_paused_hosts: AtomicBool,
    paused_tabs: RwLock<HashSet<u64>>,
    has_paused_tabs: AtomicBool,
    loaded_from_cache: RwLock<bool>,
    block_cookie_banners: Arc<AtomicBool>,
    pending_engine: PendingEngineSlot,
    has_pending_engine: Arc<AtomicBool>,
}

impl AdblockService {
    #[cfg(test)]
    pub fn new(filters_dir: Option<&Path>) -> Self {
        let cache_dir = filters_dir.and_then(|d| d.parent().map(|p| p.to_path_buf()));
        let (engine, from_cache) = load_or_build_engine(filters_dir, cache_dir.as_deref(), false);
        Self {
            engine: RwLock::new(engine),
            filters_dir: filters_dir.map(|p| p.to_path_buf()),
            cache_dir,
            paused_hosts: RwLock::new(HashSet::new()),
            has_paused_hosts: AtomicBool::new(false),
            paused_tabs: RwLock::new(HashSet::new()),
            has_paused_tabs: AtomicBool::new(false),
            loaded_from_cache: RwLock::new(from_cache),
            block_cookie_banners: Arc::new(AtomicBool::new(false)),
            pending_engine: Arc::new(Mutex::new(None)),
            has_pending_engine: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn new_async(
        filters_dir: Option<&Path>,
        initial_paused_hosts: &[String],
        block_cookie_banners: bool,
    ) -> Rc<Self> {
        let fdir = filters_dir.map(|p| p.to_path_buf());
        let cache_dir = fdir.as_ref().and_then(|d| d.parent().map(|p| p.to_path_buf()));
        let mut paused_set = HashSet::new();
        for h in initial_paused_hosts {
            let clean = h.trim().to_ascii_lowercase();
            if !clean.is_empty() {
                paused_set.insert(clean);
            }
        }
        let has_paused = !paused_set.is_empty();
        let pending_engine = Arc::new(Mutex::new(None));
        let has_pending_engine = Arc::new(AtomicBool::new(false));
        let cookies_flag = Arc::new(AtomicBool::new(block_cookie_banners));
        let pending_bg = pending_engine.clone();
        let flag_bg = has_pending_engine.clone();
        let fdir_bg = fdir.clone();
        let cdir_bg = cache_dir.clone();
        std::thread::Builder::new()
            .name("edgey-adblock-init".to_string())
            .spawn(move || {
                let payload = load_or_build_engine_bytes(
                    fdir_bg.as_deref(),
                    cdir_bg.as_deref(),
                    block_cookie_banners,
                );
                if let Ok(mut pending) = pending_bg.lock() {
                    *pending = Some(payload);
                    flag_bg.store(true, Ordering::Release);
                }
            })
            .ok();
        Rc::new(Self {
            engine: RwLock::new(Engine::default()),
            filters_dir: fdir,
            cache_dir,
            paused_hosts: RwLock::new(paused_set),
            has_paused_hosts: AtomicBool::new(has_paused),
            paused_tabs: RwLock::new(HashSet::new()),
            has_paused_tabs: AtomicBool::new(false),
            loaded_from_cache: RwLock::new(false),
            block_cookie_banners: cookies_flag,
            pending_engine,
            has_pending_engine,
        })
    }

    pub fn set_cookie_banners_enabled(&self, enabled: bool) {
        self.block_cookie_banners.store(enabled, Ordering::Release);
    }

    pub fn reload_async(&self) {
        let fdir = self.filters_dir.clone();
        let handle = self.reload_handle();
        std::thread::Builder::new()
            .name("edgey-adblock-reload".to_string())
            .spawn(move || {
                let include_cookies = handle.block_cookie_banners.load(Ordering::Acquire);
                let (engine, _) = build_engine_from_disk(fdir.as_deref(), include_cookies);
                let stamp = compute_filters_stamp(fdir.as_deref(), include_cookies);
                let bytes = engine.serialize();
                if let Some(ref cdir) = handle.cache_dir {
                    write_engine_cache(cdir, &bytes, &stamp);
                }
                if let Ok(mut pending) = handle.pending_engine.lock() {
                    *pending = Some((bytes, false));
                    handle.has_pending_engine.store(true, Ordering::Release);
                }
                enqueue_bg_event(BgEvent::AdblockListsDownloaded {
                    ok: true,
                    message: if include_cookies {
                        "Cookie banner blocking enabled".to_string()
                    } else {
                        "Cookie banner blocking disabled".to_string()
                    },
                    manual: false,
                });
            })
            .ok();
    }

    fn apply_pending_engine(&self) {
        if !self.has_pending_engine.load(Ordering::Acquire) {
            return;
        }
        let payload = self
            .pending_engine
            .lock()
            .ok()
            .and_then(|mut g| g.take());
        if let Some((bytes, from_cache)) = payload {
            self.has_pending_engine.store(false, Ordering::Release);
            let mut engine = Engine::default();
            if engine.deserialize(&bytes).is_ok() {
                if let Ok(mut guard) = self.engine.write() {
                    *guard = engine;
                }
                if let Ok(mut flag) = self.loaded_from_cache.write() {
                    *flag = from_cache;
                }
            }
        }
    }

    pub fn apply_pending_engine_now(&self) {
        self.apply_pending_engine();
    }

    fn reload_handle(&self) -> ReloadHandle {
        ReloadHandle {
            cache_dir: self.cache_dir.clone(),
            pending_engine: self.pending_engine.clone(),
            has_pending_engine: self.has_pending_engine.clone(),
            block_cookie_banners: self.block_cookie_banners.clone(),
        }
    }

    pub fn loaded_from_cache(&self) -> bool {
        self.apply_pending_engine();
        self.loaded_from_cache.read().map(|b| *b).unwrap_or(false)
    }

    /// Rebuilds the engine from disk filters and updates `engine.dat`. Returns count of `.txt` files loaded.
    pub fn reload(&self) -> usize {
        let include_cookies = self.block_cookie_banners.load(Ordering::Acquire);
        let (engine, count) = build_engine_from_disk(self.filters_dir.as_deref(), include_cookies);
        if let Some(ref cdir) = self.cache_dir {
            let stamp = compute_filters_stamp(self.filters_dir.as_deref(), include_cookies);
            save_engine_cache(&engine, cdir, &stamp);
        }
        if let Ok(mut guard) = self.engine.write() {
            *guard = engine;
        }
        if let Ok(mut flag) = self.loaded_from_cache.write() {
            *flag = false;
        }
        count
    }

    pub fn list_filter_files(&self) -> Vec<(String, u64)> {
        let Some(ref dir) = self.filters_dir else {
            return Vec::new();
        };
        let mut out = Vec::new();
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("txt"))
                {
                    let name = path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("")
                        .to_string();
                    let size = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                    if !name.is_empty() {
                        out.push((name, size));
                    }
                }
            }
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    pub fn paused_hosts(&self) -> Vec<String> {
        let mut list: Vec<String> = self
            .paused_hosts
            .read()
            .map(|set| set.iter().cloned().collect())
            .unwrap_or_default();
        list.sort();
        list
    }

    pub fn is_host_enabled(&self, host: &str) -> bool {
        if !self.has_paused_hosts.load(Ordering::Relaxed) || host.is_empty() {
            return true;
        }
        let h = host.to_ascii_lowercase();
        self.paused_hosts
            .read()
            .map(|set| !set.contains(&h))
            .unwrap_or(true)
    }

    pub fn is_tab_paused(&self, tab_id: u64) -> bool {
        if !self.has_paused_tabs.load(Ordering::Relaxed) || tab_id == 0 {
            return false;
        }
        self.paused_tabs
            .read()
            .map(|set| set.contains(&tab_id))
            .unwrap_or(false)
    }

    pub fn is_enabled_for(&self, tab_id: u64, host: &str) -> bool {
        !self.is_tab_paused(tab_id) && self.is_host_enabled(host)
    }

    /// Toggles ad-blocking for `tab_id` and returns the new enabled state (`true` = active).
    pub fn toggle_tab(&self, tab_id: u64) -> bool {
        if tab_id == 0 {
            return true;
        }
        if let Ok(mut set) = self.paused_tabs.write() {
            let enabled = if !set.insert(tab_id) {
                set.remove(&tab_id);
                true
            } else {
                false
            };
            self.has_paused_tabs.store(!set.is_empty(), Ordering::Relaxed);
            return enabled;
        }
        true
    }

    pub fn clear_tab_pause(&self, tab_id: u64) {
        if !self.has_paused_tabs.load(Ordering::Relaxed) || tab_id == 0 {
            return;
        }
        if let Ok(mut set) = self.paused_tabs.write() {
            if set.remove(&tab_id) {
                self.has_paused_tabs.store(!set.is_empty(), Ordering::Relaxed);
            }
        }
    }

    /// Toggles ad-blocking for `host` and returns the new enabled state (`true` = active).
    pub fn toggle_host(&self, host: &str) -> bool {
        let h = host.to_ascii_lowercase();
        if h.is_empty() {
            return true;
        }
        if let Ok(mut set) = self.paused_hosts.write() {
            let enabled = if !set.insert(h.clone()) {
                set.remove(&h);
                true
            } else {
                false
            };
            self.has_paused_hosts.store(!set.is_empty(), Ordering::Relaxed);
            return enabled;
        }
        true
    }

    pub fn should_block(
        &self,
        request_url: &str,
        source_url: &str,
        resource_type: &str,
        page_host: &str,
    ) -> bool {
        self.apply_pending_engine();
        if !self.is_host_enabled(page_host) {
            return false;
        }
        if request_url.starts_with("edgey://")
            || request_url.starts_with("data:")
            || request_url.starts_with("blob:")
            || request_url.starts_with("about:")
        {
            return false;
        }

        let src = if source_url.starts_with("http://") || source_url.starts_with("https://") {
            source_url
        } else {
            request_url
        };

        let Ok(req) = Request::new(request_url, src, resource_type, "GET") else {
            return false;
        };

        self.engine
            .read()
            .map(|e| e.check_network_request(&req).should_block())
            .unwrap_or(false)
    }

    pub fn should_block_popup(&self, popup_url: &str, source_url: &str, page_host: &str) -> bool {
        if !self.is_host_enabled(page_host) {
            return false;
        }
        let trimmed = popup_url.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("about:blank") {
            return true;
        }
        let target_host = crate::omnibox::extract_host(trimmed);
        if STRICT_POPUP_HOSTS
            .iter()
            .any(|d| host_matches_domain(page_host, d))
            && !target_host.is_empty()
            && !host_matches_domain(&target_host, page_host)
            && !host_matches_domain(page_host, &target_host)
        {
            return true;
        }
        self.should_block(trimmed, source_url, "popup", page_host)
            || self.should_block(trimmed, source_url, "document", page_host)
    }

    pub fn should_block_top_navigation(
        &self,
        target_url: &str,
        source_url: &str,
        page_host: &str,
    ) -> bool {
        if page_host.is_empty() || !self.is_host_enabled(page_host) {
            return false;
        }
        let lower = target_url.trim().to_ascii_lowercase();
        if !(lower.starts_with("http://") || lower.starts_with("https://")) {
            return false;
        }
        let target_host = crate::omnibox::extract_host(target_url);
        if target_host.is_empty() || target_host.eq_ignore_ascii_case(page_host) {
            return false;
        }
        self.should_block(target_url, source_url, "document", page_host)
            || self.should_block(target_url, source_url, "popup", page_host)
    }

    /// Returns a CSS rule string hiding cosmetic ad selectors for `page_url`, if any.
    pub fn cosmetic_hide_css(&self, page_url: &str, page_host: &str) -> Option<String> {
        self.apply_pending_engine();
        if !self.is_host_enabled(page_host) {
            return None;
        }
        if !(page_url.starts_with("http://") || page_url.starts_with("https://")) {
            return None;
        }

        let resources = self.engine.read().ok()?.url_cosmetic_resources(page_url);
        if resources.hide_selectors.is_empty() {
            return None;
        }

        let mut selectors: Vec<&str> = resources.hide_selectors.iter().map(|s| s.as_str()).collect();
        selectors.sort_unstable();
        Some(format!(
            "{} {{ display: none !important; }}",
            selectors.join(", ")
        ))
    }

    fn zapper_path(&self) -> Option<PathBuf> {
        self.filters_dir
            .as_ref()
            .map(|d| d.join("custom_zapper.txt"))
    }

    pub fn list_zapper_rules(&self) -> Vec<String> {
        let Some(path) = self.zapper_path() else {
            return Vec::new();
        };
        fs::read_to_string(path)
            .unwrap_or_default()
            .lines()
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty() && !l.starts_with('!'))
            .collect()
    }

    pub fn add_zapper_rule(&self, host: &str, selector: &str) -> Option<String> {
        let h = host.trim().to_ascii_lowercase();
        let sel = selector.trim();
        if h.is_empty() || sel.is_empty() {
            return None;
        }
        let rule = format!("{h}##{sel}");
        let path = self.zapper_path()?;
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let mut rules = self.list_zapper_rules();
        if !rules.iter().any(|r| r == &rule) {
            rules.push(rule.clone());
            let _ = crate::config::atomic_write(&path, (rules.join("\n") + "\n").as_bytes());
            let _ = self.reload();
        }
        Some(rule)
    }

    pub fn remove_zapper_rule(&self, rule: &str) -> bool {
        let Some(path) = self.zapper_path() else {
            return false;
        };
        let target = rule.trim();
        let rules: Vec<String> = self
            .list_zapper_rules()
            .into_iter()
            .filter(|r| r != target)
            .collect();
        let data = if rules.is_empty() {
            String::new()
        } else {
            rules.join("\n") + "\n"
        };
        let _ = crate::config::atomic_write(&path, data.as_bytes());
        let _ = self.reload();
        true
    }

    pub fn replace_zapper_rules(&self, rules: &[String]) {
        let Some(path) = self.zapper_path() else {
            return;
        };
        let mut clean: Vec<String> = Vec::new();
        for r in rules {
            let t = r.trim();
            if !t.is_empty() && !clean.iter().any(|x| x == t) {
                clean.push(t.to_string());
            }
        }
        let data = if clean.is_empty() {
            String::new()
        } else {
            clean.join("\n") + "\n"
        };
        let _ = crate::config::atomic_write(&path, data.as_bytes());
        let _ = self.reload();
    }

    fn allowlist_path(&self) -> Option<PathBuf> {
        self.filters_dir
            .as_ref()
            .map(|d| d.join("custom_allowlist.txt"))
    }

    pub fn list_allowed_domains(&self) -> Vec<String> {
        let Some(path) = self.allowlist_path() else {
            return Vec::new();
        };
        let mut out: Vec<String> = fs::read_to_string(path)
            .unwrap_or_default()
            .lines()
            .map(|l| l.trim())
            .filter(|l| !l.is_empty() && !l.starts_with('!'))
            .filter_map(|l| {
                let d = l.strip_prefix("@@||")?.strip_suffix('^')?;
                if d.is_empty() {
                    None
                } else {
                    Some(d.to_string())
                }
            })
            .collect();
        out.sort();
        out
    }

    pub fn allow_domain(&self, domain: &str) -> Option<String> {
        let d = domain.trim().trim_end_matches('.').to_ascii_lowercase();
        if d.is_empty() || d.contains('/') || d.contains(' ') {
            return None;
        }
        let path = self.allowlist_path()?;
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let mut domains = self.list_allowed_domains();
        if !domains.iter().any(|x| x.eq_ignore_ascii_case(&d)) {
            domains.push(d.clone());
            domains.sort();
            let content = domains
                .iter()
                .map(|x| format!("@@||{x}^"))
                .collect::<Vec<_>>()
                .join("\n")
                + "\n";
            let _ = crate::config::atomic_write(&path, content.as_bytes());
            let _ = self.reload();
        }
        Some(d)
    }

    pub fn remove_allowed_domain(&self, domain: &str) -> bool {
        let Some(path) = self.allowlist_path() else {
            return false;
        };
        let target = domain.trim().to_ascii_lowercase();
        let domains: Vec<String> = self
            .list_allowed_domains()
            .into_iter()
            .filter(|x| !x.eq_ignore_ascii_case(&target))
            .collect();
        let data = if domains.is_empty() {
            String::new()
        } else {
            domains
                .iter()
                .map(|x| format!("@@||{x}^"))
                .collect::<Vec<_>>()
                .join("\n")
                + "\n"
        };
        let _ = crate::config::atomic_write(&path, data.as_bytes());
        let _ = self.reload();
        true
    }
}

fn is_cookie_filter_filename(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|name| {
            COOKIE_FILTER_LISTS
                .iter()
                .any(|(cname, _)| name.eq_ignore_ascii_case(cname))
        })
}

fn load_or_build_engine_bytes(
    filters_dir: Option<&Path>,
    cache_dir: Option<&Path>,
    include_cookie_banners: bool,
) -> (Vec<u8>, bool) {
    let stamp = compute_filters_stamp(filters_dir, include_cookie_banners);

    if let Some(cdir) = cache_dir {
        let dat_path = cdir.join(CACHE_ENGINE_FILE);
        let stamp_path = cdir.join(CACHE_STAMP_FILE);
        if let (Ok(saved_stamp), Ok(bytes)) = (fs::read_to_string(&stamp_path), fs::read(&dat_path))
        {
            if saved_stamp == stamp {
                return (bytes, true);
            }
        }
    }

    let (engine, _) = build_engine_from_disk(filters_dir, include_cookie_banners);
    let bytes = engine.serialize();
    if let Some(cdir) = cache_dir {
        write_engine_cache(cdir, &bytes, &stamp);
    }
    (bytes, false)
}

#[cfg(test)]
fn load_or_build_engine(
    filters_dir: Option<&Path>,
    cache_dir: Option<&Path>,
    include_cookie_banners: bool,
) -> (Engine, bool) {
    let stamp = compute_filters_stamp(filters_dir, include_cookie_banners);

    if let Some(cdir) = cache_dir {
        let dat_path = cdir.join(CACHE_ENGINE_FILE);
        let stamp_path = cdir.join(CACHE_STAMP_FILE);
        if let (Ok(saved_stamp), Ok(bytes)) = (fs::read_to_string(&stamp_path), fs::read(&dat_path))
        {
            if saved_stamp == stamp {
                let mut engine = Engine::default();
                if engine.deserialize(&bytes).is_ok() {
                    return (engine, true);
                }
            }
        }
    }

    let (engine, _) = build_engine_from_disk(filters_dir, include_cookie_banners);
    if let Some(cdir) = cache_dir {
        save_engine_cache(&engine, cdir, &stamp);
    }
    (engine, false)
}

fn build_engine_from_disk(
    filters_dir: Option<&Path>,
    include_cookie_banners: bool,
) -> (Engine, usize) {
    let mut filter_set = FilterSet::new(false);
    let opts = ParseOptions::default();
    filter_set.add_filter_list(DEFAULT_FILTERS.to_string(), opts);

    let mut file_count = 0usize;
    if let Some(dir) = filters_dir {
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("txt"))
                {
                    if !include_cookie_banners && is_cookie_filter_filename(&path) {
                        continue;
                    }
                    if let Ok(content) = fs::read_to_string(&path) {
                        filter_set.add_filter_list(content, opts);
                        file_count += 1;
                    }
                }
            }
        }
    }

    (Engine::new_with_filter_set(filter_set), file_count)
}

fn write_engine_cache(cache_dir: &Path, bytes: &[u8], stamp: &str) {
    let _ = crate::config::atomic_write(&cache_dir.join(CACHE_ENGINE_FILE), bytes);
    let _ = crate::config::atomic_write(&cache_dir.join(CACHE_STAMP_FILE), stamp.as_bytes());
}

fn save_engine_cache(engine: &Engine, cache_dir: &Path, stamp: &str) {
    let bytes = engine.serialize();
    write_engine_cache(cache_dir, &bytes, stamp);
}

fn compute_filters_stamp(filters_dir: Option<&Path>, include_cookie_banners: bool) -> String {
    let mut parts = vec![format!(
        "v2:default={}:cookies={include_cookie_banners}",
        DEFAULT_FILTERS.len()
    )];
    if let Some(dir) = filters_dir {
        let mut files = Vec::new();
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("txt"))
                {
                    let name = path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("")
                        .to_string();
                    let meta = fs::metadata(&path).ok();
                    let len = meta.as_ref().map(|m| m.len()).unwrap_or(0);
                    let mtime = meta
                        .and_then(|m| m.modified().ok())
                        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                        .map(|d| d.as_secs())
                        .unwrap_or(0);
                    files.push(format!("{name}:{len}:{mtime}"));
                }
            }
        }
        files.sort();
        parts.extend(files);
    }
    parts.join("|")
}

/// Returns `true` when any default filter list is missing/empty or older than `max_age_secs`.
pub fn filters_need_update(filters_dir: &Path, now_unix: u64, max_age_secs: u64) -> bool {
    let mut oldest_mtime: Option<u64> = None;
    for (name, _) in DEFAULT_FILTER_LISTS {
        let path = filters_dir.join(name);
        let Ok(meta) = fs::metadata(&path) else {
            return true;
        };
        if meta.len() == 0 {
            return true;
        }
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        oldest_mtime = Some(match oldest_mtime {
            Some(prev) => prev.min(mtime),
            None => mtime,
        });
    }

    let last_updated = fs::read_to_string(filters_dir.join(FILTER_LAST_UPDATE_FILE))
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .or(oldest_mtime)
        .unwrap_or(0);
    now_unix.saturating_sub(last_updated) >= max_age_secs
}

fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[derive(Clone)]
struct ReloadHandle {
    cache_dir: Option<PathBuf>,
    pending_engine: PendingEngineSlot,
    has_pending_engine: Arc<AtomicBool>,
    block_cookie_banners: Arc<AtomicBool>,
}

/// Checks whether default filter lists are missing (first launch) or stale (> 24h)
/// and silently downloads + rebuilds them in the background if needed.
pub fn maybe_update_filters_async(filters_dir: PathBuf, adblock: Rc<AdblockService>, delay_secs: u64) {
    if !filters_need_update(&filters_dir, unix_now_secs(), FILTER_UPDATE_INTERVAL_SECS) {
        return;
    }
    let handle = adblock.reload_handle();
    if delay_secs == 0 {
        download_easylist_with_handle(filters_dir, handle, false);
        return;
    }
    std::thread::Builder::new()
        .name("edgey-filter-auto-update".to_string())
        .spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(delay_secs));
            download_easylist_with_handle(filters_dir, handle, false);
        })
        .ok();
}

/// Downloads EasyList, EasyPrivacy & uBlock lists into `filters_dir` silently in the background
/// (no console window), rebuilds the serialized engine off the UI thread, and signals completion.
pub fn download_easylist_async(filters_dir: PathBuf, adblock: Rc<AdblockService>, manual: bool) {
    download_easylist_with_handle(filters_dir, adblock.reload_handle(), manual);
}

fn download_easylist_with_handle(filters_dir: PathBuf, handle: ReloadHandle, manual: bool) {
    if FILTER_DOWNLOAD_IN_FLIGHT
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        if manual {
            enqueue_bg_event(BgEvent::AdblockListsDownloaded {
                ok: false,
                message: "Filter list update already in progress".to_string(),
                manual: true,
            });
        }
        return;
    }

    let spawned = std::thread::Builder::new()
        .name("edgey-filter-download".to_string())
        .spawn(move || {
            let _guard = InFlightGuard;
            let _ = fs::create_dir_all(&filters_dir);

            let include_cookies = handle.block_cookie_banners.load(Ordering::Acquire);
            let mut list_targets: Vec<(&str, &str)> = DEFAULT_FILTER_LISTS.to_vec();
            if include_cookies {
                list_targets.extend_from_slice(COOKIE_FILTER_LISTS);
            }
            let total_lists = list_targets.len();
            let mut downloaded = 0usize;
            let mut errors = Vec::new();
            for (name, url) in list_targets {
                let dest = filters_dir.join(name);
                let tmp = filters_dir.join(format!("{name}.tmp"));
                let status = Command::new("curl.exe")
                    .creation_flags(CREATE_NO_WINDOW)
                    .args(["-fsSL", "--max-time", "45", "-o"])
                    .arg(&tmp)
                    .arg(url)
                    .status();

                match status {
                    Ok(s) if s.success() => {
                        let _ = fs::rename(&tmp, &dest);
                        downloaded += 1;
                    }
                    Ok(s) => {
                        let _ = fs::remove_file(&tmp);
                        errors.push(format!("{name} (exit {s})"));
                    }
                    Err(e) => {
                        let _ = fs::remove_file(&tmp);
                        errors.push(format!("{name} ({e})"));
                    }
                }
            }

            if downloaded > 0 {
                let all_present = DEFAULT_FILTER_LISTS
                    .iter()
                    .all(|(name, _)| fs::metadata(filters_dir.join(name)).map(|m| m.len() > 0).unwrap_or(false));
                if downloaded == total_lists || all_present {
                    let _ = fs::write(
                        filters_dir.join(FILTER_LAST_UPDATE_FILE),
                        unix_now_secs().to_string(),
                    );
                }

                // Rebuild engine + disk cache right on this background thread so UI never stalls.
                let (engine, _) = build_engine_from_disk(Some(&filters_dir), include_cookies);
                let stamp = compute_filters_stamp(Some(&filters_dir), include_cookies);
                let bytes = engine.serialize();
                if let Some(ref cdir) = handle.cache_dir {
                    write_engine_cache(cdir, &bytes, &stamp);
                }
                if let Ok(mut pending) = handle.pending_engine.lock() {
                    *pending = Some((bytes, false));
                    handle.has_pending_engine.store(true, Ordering::Release);
                }
            }

            let (ok, message) = if downloaded == total_lists {
                (
                    true,
                    if include_cookies {
                        "Updated EasyList, EasyPrivacy, uBlock & Cookie lists".to_string()
                    } else {
                        "Updated EasyList, EasyPrivacy & uBlock lists".to_string()
                    },
                )
            } else if downloaded > 0 {
                (
                    true,
                    format!(
                        "Updated {downloaded}/{total_lists} lists (failed: {})",
                        errors.join(", ")
                    ),
                )
            } else {
                (false, format!("Download failed: {}", errors.join(", ")))
            };
            enqueue_bg_event(BgEvent::AdblockListsDownloaded {
                ok,
                message,
                manual,
            });
        });

    if spawned.is_err() {
        FILTER_DOWNLOAD_IN_FLIGHT.store(false, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_known_ads_and_trackers() {
        let svc = AdblockService::new(None);
        assert!(svc.should_block(
            "https://pagead2.googlesyndication.com/pagead/js/adsbygoogle.js",
            "https://example.com/",
            "script",
            "example.com"
        ));
        assert!(svc.should_block(
            "https://www.google-analytics.com/analytics.js",
            "https://example.com/",
            "script",
            "example.com"
        ));
        assert!(svc.should_block(
            "https://doubleclick.net/pixel.gif",
            "https://example.com/",
            "image",
            "example.com"
        ));
    }

    #[test]
    fn allows_normal_requests() {
        let svc = AdblockService::new(None);
        assert!(!svc.should_block(
            "https://github.com/brave/adblock-rust",
            "https://github.com/",
            "document",
            "github.com"
        ));
        assert!(!svc.should_block(
            "https://www.google.com/search?q=rust",
            "https://www.google.com/",
            "document",
            "www.google.com"
        ));
    }

    #[test]
    fn host_pause_toggle_works() {
        let svc = AdblockService::new(None);
        assert!(svc.is_host_enabled("example.com"));
        assert!(!svc.toggle_host("example.com"));
        assert!(!svc.is_host_enabled("example.com"));
        assert_eq!(svc.paused_hosts(), vec!["example.com".to_string()]);
        assert!(!svc.should_block(
            "https://doubleclick.net/ad.js",
            "https://example.com/",
            "script",
            "example.com"
        ));
        assert!(svc
            .cosmetic_hide_css("https://example.com/", "example.com")
            .is_none());
        assert!(svc.toggle_host("example.com"));
        assert!(svc.is_host_enabled("example.com"));
        assert!(svc.paused_hosts().is_empty());
    }

    #[test]
    fn cosmetic_css_generated() {
        let svc = AdblockService::new(None);
        let css = svc
            .cosmetic_hide_css("https://example.com/article", "example.com")
            .expect("should return generic hide CSS");
        assert!(css.contains(".adsbygoogle"));
        assert!(css.contains("display: none !important;"));
    }

    #[test]
    fn binary_cache_serialize_deserialize() {
        let (engine, _) = build_engine_from_disk(None, false);
        let bytes = engine.serialize();
        assert!(!bytes.is_empty());

        let mut restored = Engine::default();
        restored
            .deserialize(&bytes)
            .expect("serialized engine should deserialize cleanly");

        let ad_req = Request::new(
            "https://doubleclick.net/ad.js",
            "https://example.com/",
            "script",
            "GET",
        )
        .unwrap();
        let ok_req = Request::new(
            "https://github.com/rust-lang/rust",
            "https://github.com/",
            "document",
            "GET",
        )
        .unwrap();
        assert!(restored.check_network_request(&ad_req).should_block());
        assert!(!restored.check_network_request(&ok_req).should_block());
    }

    #[test]
    fn zapper_rule_add_list_remove() {
        let tmp = std::env::temp_dir().join(format!("edgey_zapper_test_{}", std::process::id()));
        let filters_dir = tmp.join("filters");
        let _ = fs::create_dir_all(&filters_dir);
        let svc = AdblockService::new(Some(&filters_dir));
        let rule = svc
            .add_zapper_rule("Example.com", ".cookie-banner")
            .expect("rule should be added");
        assert_eq!(rule, "example.com##.cookie-banner");
        assert_eq!(svc.list_zapper_rules(), vec![rule.clone()]);
        assert!(svc.remove_zapper_rule(&rule));
        assert!(svc.list_zapper_rules().is_empty());
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn allows_youtube_watchtime_and_playback_stats() {
        let svc = AdblockService::new(None);
        assert!(!svc.should_block(
            "https://www.youtube.com/api/stats/watchtime?docid=dQw4w9WgXcQ",
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
            "xhr",
            "www.youtube.com",
        ));
        assert!(!svc.should_block(
            "https://www.youtube.com/api/stats/playback?docid=dQw4w9WgXcQ",
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
            "xhr",
            "www.youtube.com",
        ));

        // Verify allowlist overrides an EasyPrivacy-style block rule.
        let mut fs = FilterSet::new(false);
        fs.add_filter_list("||youtube.com/api/stats/^".to_string(), ParseOptions::default());
        fs.add_filter_list(DEFAULT_FILTERS.to_string(), ParseOptions::default());
        let engine = Engine::new_with_filter_set(fs);
        let req_wt = Request::new(
            "https://www.youtube.com/api/stats/watchtime?docid=dQw4w9WgXcQ",
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
            "xhr",
            "GET",
        )
        .unwrap();
        let req_pb = Request::new(
            "https://www.youtube.com/api/stats/playback?docid=dQw4w9WgXcQ",
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
            "xhr",
            "GET",
        )
        .unwrap();
        assert!(!engine.check_network_request(&req_wt).should_block());
        assert!(!engine.check_network_request(&req_pb).should_block());
    }

    #[test]
    fn blocks_popunders_and_cross_origin_ad_redirects() {
        let svc = AdblockService::new(None);
        assert!(svc.should_block_popup("about:blank", "https://1337x.to/", "1337x.to"));
        assert!(svc.should_block_popup("", "https://1337x.to/", "1337x.to"));
        assert!(svc.should_block_popup(
            "https://random-ad-network.example/click",
            "https://1337x.to/torrent/123/",
            "1337x.to"
        ));
        assert!(!svc.should_block_popup(
            "https://1337x.to/torrent/456/",
            "https://1337x.to/",
            "1337x.to"
        ));
        assert!(svc.should_block_popup(
            "https://popads.net/pop.php",
            "https://example.com/",
            "example.com"
        ));
        assert!(svc.should_block_top_navigation(
            "https://adsterra.com/landing",
            "https://example.com/",
            "example.com"
        ));
        assert!(!svc.should_block_top_navigation(
            "https://github.com/robbss/edgey-browser",
            "https://example.com/",
            "example.com"
        ));

        // Respects paused host
        assert!(!svc.toggle_host("1337x.to"));
        assert!(!svc.should_block_popup(
            "https://random-ad-network.example/click",
            "https://1337x.to/",
            "1337x.to"
        ));
    }

    #[test]
    fn paused_hosts_fast_path_toggles_cleanly() {
        let svc = AdblockService::new(None);
        assert!(!svc.has_paused_hosts.load(Ordering::Relaxed));
        assert!(svc.is_host_enabled("Example.COM"));

        assert!(!svc.toggle_host("Example.COM"));
        assert!(svc.has_paused_hosts.load(Ordering::Relaxed));
        assert!(!svc.is_host_enabled("example.com"));
        assert!(svc.is_host_enabled("other.com"));

        assert!(svc.toggle_host("example.com"));
        assert!(!svc.has_paused_hosts.load(Ordering::Relaxed));
        assert!(svc.is_host_enabled("example.com"));
    }

    #[test]
    fn blocked_breakdown_categorizes_sorts_and_clears() {
        assert_eq!(BlockedCategory::from_resource_type("script"), BlockedCategory::Scripts);
        assert_eq!(BlockedCategory::from_resource_type("xmlhttprequest"), BlockedCategory::Trackers);
        assert_eq!(BlockedCategory::from_resource_type("ping"), BlockedCategory::Trackers);
        assert_eq!(BlockedCategory::from_resource_type("websocket"), BlockedCategory::Trackers);
        assert_eq!(BlockedCategory::from_resource_type("image"), BlockedCategory::Images);
        assert_eq!(BlockedCategory::from_resource_type("media"), BlockedCategory::Media);
        assert_eq!(BlockedCategory::from_resource_type("document"), BlockedCategory::Frames);
        assert_eq!(BlockedCategory::from_resource_type("popup"), BlockedCategory::Popups);
        assert_eq!(BlockedCategory::from_resource_type("font"), BlockedCategory::Other);

        let mut bd = BlockedBreakdown::default();
        assert_eq!(bd.total(), 0);
        assert!(bd.non_zero_rows().is_empty());

        bd.record(BlockedCategory::Images);
        bd.record(BlockedCategory::Trackers);
        bd.record(BlockedCategory::Trackers);
        bd.record(BlockedCategory::Trackers);
        bd.record(BlockedCategory::Scripts);
        bd.record(BlockedCategory::Scripts);
        assert_eq!(bd.total(), 6);
        assert_eq!(
            bd.non_zero_rows(),
            vec![
                (BlockedCategory::Trackers, 3),
                (BlockedCategory::Scripts, 2),
                (BlockedCategory::Images, 1),
            ]
        );

        bd.clear();
        assert_eq!(bd.total(), 0);
        assert!(bd.non_zero_rows().is_empty());
    }

    #[test]
    fn paused_tabs_fast_path_toggles_and_clears() {
        let svc = AdblockService::new(None);
        assert!(!svc.has_paused_tabs.load(Ordering::Relaxed));
        assert!(!svc.is_tab_paused(7));
        assert!(svc.is_enabled_for(7, "example.com"));

        assert!(!svc.toggle_tab(7));
        assert!(svc.has_paused_tabs.load(Ordering::Relaxed));
        assert!(svc.is_tab_paused(7));
        assert!(!svc.is_enabled_for(7, "example.com"));
        assert!(svc.is_enabled_for(8, "example.com"));

        svc.clear_tab_pause(7);
        assert!(!svc.has_paused_tabs.load(Ordering::Relaxed));
        assert!(!svc.is_tab_paused(7));
        assert!(svc.is_enabled_for(7, "example.com"));
    }

    #[test]
    fn filters_need_update_checks_missing_and_age() {
        let dir = std::env::temp_dir().join(format!(
            "edgey_adblock_update_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let now = 1_800_000_000u64;
        // Empty dir -> first launch must update
        assert!(filters_need_update(&dir, now, FILTER_UPDATE_INTERVAL_SECS));

        // Partial lists (4/5 present) -> must update
        for &(name, _) in &DEFAULT_FILTER_LISTS[..DEFAULT_FILTER_LISTS.len() - 1] {
            fs::write(dir.join(name), "! test\n").unwrap();
        }
        assert!(filters_need_update(&dir, now, FILTER_UPDATE_INTERVAL_SECS));

        // All 5 present + fresh stamp -> up to date
        let last_name = DEFAULT_FILTER_LISTS[DEFAULT_FILTER_LISTS.len() - 1].0;
        fs::write(dir.join(last_name), "! test\n").unwrap();
        fs::write(dir.join(FILTER_LAST_UPDATE_FILE), (now - 3600).to_string()).unwrap();
        assert!(!filters_need_update(&dir, now, FILTER_UPDATE_INTERVAL_SECS));

        // All 5 present + stale stamp (>= 24h) -> must update
        fs::write(
            dir.join(FILTER_LAST_UPDATE_FILE),
            (now - FILTER_UPDATE_INTERVAL_SECS).to_string(),
        )
        .unwrap();
        assert!(filters_need_update(&dir, now, FILTER_UPDATE_INTERVAL_SECS));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn allow_domain_writes_exception_and_unblocks_requests() {
        let dir = std::env::temp_dir().join(format!(
            "edgey_adblock_allow_test_{}",
            std::process::id()
        ));
        let fdir = dir.join("filters");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&fdir).unwrap();

        let svc = AdblockService::new(Some(&fdir));
        assert!(svc.should_block(
            "https://doubleclick.net/pixel.gif",
            "https://example.com/",
            "image",
            "example.com"
        ));

        assert_eq!(
            svc.allow_domain("DoubleClick.net"),
            Some("doubleclick.net".to_string())
        );
        assert_eq!(svc.list_allowed_domains(), vec!["doubleclick.net".to_string()]);
        assert!(!svc.should_block(
            "https://doubleclick.net/pixel.gif",
            "https://example.com/",
            "image",
            "example.com"
        ));

        assert!(svc.remove_allowed_domain("doubleclick.net"));
        assert!(svc.list_allowed_domains().is_empty());
        assert!(svc.should_block(
            "https://doubleclick.net/pixel.gif",
            "https://example.com/",
            "image",
            "example.com"
        ));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cookie_banner_stamp_changes_when_toggled() {
        assert_ne!(
            compute_filters_stamp(None, false),
            compute_filters_stamp(None, true)
        );
    }
}
