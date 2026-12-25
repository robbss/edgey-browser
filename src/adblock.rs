use crate::app::{enqueue_bg_event, BgEvent};
use adblock::cosmetic_filter_cache::ProceduralOrActionFilter;
use adblock::engine::Engine;
use adblock::lists::{FilterSet, ParseOptions};
use adblock::request::Request;
use adblock::resources::{MimeType, PermissionMask, Resource, ResourceType};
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
const DEFAULT_COOKIE_FILTERS: &str = include_str!("../assets/default_cookie_filters.txt");
const TRUSTED_SCRIPTLET_PERMISSION: PermissionMask = PermissionMask::from_bits(0b0000_0001);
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
pub const COOKIE_FILTER_LISTS: &[(&str, &str)] = &[
    (
        "easylist-cookie.txt",
        "https://secure.fanboy.co.nz/fanboy-cookiemonster.txt",
    ),
    (
        "ublock-annoyances-cookies.txt",
        "https://ublockorigin.github.io/uAssetsCDN/filters/annoyances-cookies.txt",
    ),
];

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CosmeticResources {
    pub css: Option<String>,
    pub script: Option<String>,
    /// The page should also report its class and id names, see `generic_hide_selectors`.
    pub generic: bool,
}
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
        Self::new_with_cookies(filters_dir, false)
    }

    #[cfg(test)]
    pub fn new_with_cookies(filters_dir: Option<&Path>, include_cookie_banners: bool) -> Self {
        let cache_dir = filters_dir.and_then(|d| d.parent().map(|p| p.to_path_buf()));
        let (engine, from_cache) =
            load_or_build_engine(filters_dir, cache_dir.as_deref(), include_cookie_banners);
        Self {
            engine: RwLock::new(engine),
            filters_dir: filters_dir.map(|p| p.to_path_buf()),
            cache_dir,
            paused_hosts: RwLock::new(HashSet::new()),
            has_paused_hosts: AtomicBool::new(false),
            paused_tabs: RwLock::new(HashSet::new()),
            has_paused_tabs: AtomicBool::new(false),
            loaded_from_cache: RwLock::new(from_cache),
            block_cookie_banners: Arc::new(AtomicBool::new(include_cookie_banners)),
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

    pub fn cookie_banners_enabled(&self) -> bool {
        self.block_cookie_banners.load(Ordering::Acquire)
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
                attach_scriptlet_resources(&mut engine);
                if let Ok(mut guard) = self.engine.write() {
                    *guard = engine;
                }
                if let Ok(mut flag) = self.loaded_from_cache.write() {
                    *flag = from_cache;
                }
            } else {
                // Unreadable cache: rebuild from the filter lists and rewrite it.
                self.reload();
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

    /// Replaces the sites where ad blocking is off.
    pub fn set_paused_hosts(&self, hosts: &[String]) {
        if let Ok(mut set) = self.paused_hosts.write() {
            *set = hosts.iter().map(|h| h.to_ascii_lowercase()).collect();
            self.has_paused_hosts.store(!set.is_empty(), Ordering::Relaxed);
        }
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
            // Sites open a blank window on a click and fill it afterwards; the caller has already
            // checked for the click. Only known popunder sites lose this.
            return STRICT_POPUP_HOSTS
                .iter()
                .any(|d| host_matches_domain(page_host, d));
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

    fn has_cosmetic_rules(&self, page_url: &str, page_host: &str) -> bool {
        self.is_host_enabled(page_host)
            && (page_url.starts_with("http://") || page_url.starts_with("https://"))
    }

    /// Returns the any-site hiding rules that could match a page using these class and id names.
    pub fn generic_hide_selectors(
        &self,
        page_url: &str,
        page_host: &str,
        classes: &[String],
        ids: &[String],
    ) -> Vec<String> {
        self.apply_pending_engine();
        if !self.has_cosmetic_rules(page_url, page_host) {
            return Vec::new();
        }
        let Ok(engine) = self.engine.read() else {
            return Vec::new();
        };
        let page = engine.url_cosmetic_resources(page_url);
        if page.generichide {
            return Vec::new();
        }
        engine.hidden_class_id_selectors(classes, ids, &page.exceptions)
    }

    /// Returns cosmetic CSS rules and scriptlet JS to apply for `page_url`, if any.
    pub fn cosmetic_resources(&self, page_url: &str, page_host: &str) -> CosmeticResources {
        self.apply_pending_engine();
        if !self.has_cosmetic_rules(page_url, page_host) {
            return CosmeticResources::default();
        }

        let Some(resources) = self
            .engine
            .read()
            .ok()
            .map(|e| e.url_cosmetic_resources(page_url))
        else {
            return CosmeticResources::default();
        };

        // The built-in filters always give some selectors, so none means no filters are loaded yet.
        let generic = !resources.generichide && !resources.hide_selectors.is_empty();

        // One rule per selector: a selector the browser doesn't support drops its whole rule.
        let mut selectors: Vec<&str> =
            resources.hide_selectors.iter().map(|s| s.as_str()).collect();
        selectors.sort_unstable();
        let mut css_chunks: Vec<String> = selectors
            .iter()
            .map(|s| format!("{s} {{ display: none !important; }}"))
            .collect();

        let mut procedural_css: Vec<(String, String)> = resources
            .procedural_actions
            .iter()
            .filter_map(|raw| serde_json::from_str::<ProceduralOrActionFilter>(raw).ok())
            .filter_map(|filter| filter.as_css())
            .collect();
        if !procedural_css.is_empty() {
            procedural_css.sort_unstable();
            for (selector, style) in procedural_css {
                css_chunks.push(format!("{selector} {{ {style} }}"));
            }
        }

        let css = if css_chunks.is_empty() {
            None
        } else {
            Some(css_chunks.join("\n"))
        };

        let script = if resources.injected_script.trim().is_empty() {
            None
        } else {
            Some(format!(
                "(() => {{\nif (window.__edgeyShieldPaused) return;\n{}\n}})();",
                resources.injected_script
            ))
        };

        CosmeticResources {
            css,
            script,
            generic,
        }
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

fn is_trusted_filter_filename(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|name| {
            DEFAULT_FILTER_LISTS
                .iter()
                .chain(COOKIE_FILTER_LISTS.iter())
                .any(|(known, _)| name.eq_ignore_ascii_case(known))
        })
}

fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0];
        let b1 = if chunk.len() > 1 { chunk[1] } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] } else { 0 };
        let triple = ((b0 as u32) << 16) | ((b1 as u32) << 8) | (b2 as u32);
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn scriptlet_resource(
    name: &str,
    aliases: &[&str],
    js: &str,
    permission: PermissionMask,
) -> Resource {
    Resource {
        name: name.to_string(),
        aliases: aliases.iter().map(|s| (*s).to_string()).collect(),
        kind: ResourceType::Mime(MimeType::ApplicationJavascript),
        content: encode_base64(js.as_bytes()),
        dependencies: vec![],
        permission,
    }
}

const TRUSTED_CLICK_ELEMENT_JS: &str = r##"function trustedClickElement(selectors, extraMatch, delay) {
  if (window.__edgeyShieldPaused || typeof selectors !== "string" || !selectors.trim()) return;
  const runKey = selectors + "\0" + (extraMatch || "");
  const runSet = (window.__edgeyTceRun = window.__edgeyTceRun || new Set());
  if (runSet.has(runKey)) return;
  runSet.add(runKey);
  const clickedSet = (window.__edgeyTceClicked = window.__edgeyTceClicked || new WeakSet());

  const parseDelay = (raw) => {
    if (raw === undefined || raw === null || raw === "") return 1;
    const s = String(raw).trim();
    const range = s.match(/^(\d+)\s*-\s*(\d+)$/);
    let ms = 1;
    if (range) {
      const lo = parseInt(range[1], 10);
      const hi = parseInt(range[2], 10);
      const a = Math.min(lo, hi);
      const b = Math.max(lo, hi);
      ms = a + Math.floor(Math.random() * (b - a + 1));
    } else if (/^\d+$/.test(s)) {
      ms = parseInt(s, 10);
    }
    return Math.max(0, Math.min(10000, ms));
  };

  const splitSteps = (input) => {
    const out = [];
    let buf = "";
    let paren = 0;
    let bracket = 0;
    let quote = "";
    for (let i = 0; i < input.length; i++) {
      const ch = input[i];
      if (quote) {
        buf += ch;
        if (ch === "\\" && i + 1 < input.length) {
          buf += input[++i];
        } else if (ch === quote) {
          quote = "";
        }
        continue;
      }
      if (ch === "'" || ch === '"') {
        quote = ch;
        buf += ch;
      } else if (ch === "(") {
        paren++;
        buf += ch;
      } else if (ch === ")") {
        if (paren > 0) paren--;
        buf += ch;
      } else if (ch === "[") {
        bracket++;
        buf += ch;
      } else if (ch === "]") {
        if (bracket > 0) bracket--;
        buf += ch;
      } else if (
        ch === "," &&
        paren === 0 &&
        bracket === 0 &&
        i + 1 < input.length &&
        /\s/.test(input[i + 1])
      ) {
        const part = buf.trim();
        if (part) out.push(part);
        buf = "";
        while (i + 1 < input.length && /\s/.test(input[i + 1])) i++;
      } else {
        buf += ch;
      }
    }
    const tail = buf.trim();
    if (tail) out.push(tail);
    return out;
  };

  const parseRegex = (pattern) => {
    if (!pattern.startsWith("/")) return null;
    const last = pattern.lastIndexOf("/");
    if (last <= 0) return null;
    return new RegExp(pattern.slice(1, last), pattern.slice(last + 1));
  };

  const checkExtraMatch = () => {
    if (!extraMatch || typeof extraMatch !== "string") return true;
    const trimmed = extraMatch.trim();
    if (!trimmed) return true;
    const clauses = trimmed.split(/\s+(?=!?[a-zA-Z]+:)/);
    for (const rawClause of clauses) {
      let clause = rawClause.trim();
      if (!clause) continue;
      const negate = clause.startsWith("!");
      if (negate) clause = clause.slice(1);
      const colon = clause.indexOf(":");
      if (colon <= 0) continue;
      const source = clause.slice(0, colon).toLowerCase();
      const pattern = clause.slice(colon + 1);
      let matched = false;
      try {
        if (source === "cookie") {
          const re = parseRegex(pattern);
          const raw = document.cookie || "";
          const entries = raw ? raw.split(/;\s*/) : [];
          if (re) {
            matched = entries.some((c) => re.test(c)) || re.test(raw);
          } else {
            const eq = pattern.indexOf("=");
            if (eq >= 0) {
              const k = pattern.slice(0, eq);
              const v = pattern.slice(eq + 1);
              matched = entries.some(
                (c) => c === k + "=" + v || (c.startsWith(k + "=") && c.slice(k.length + 1).includes(v))
              );
            } else {
              matched = entries.some((c) => c.split("=")[0] === pattern);
            }
          }
        } else if (source === "localstorage") {
          const ls = window.localStorage;
          const re = parseRegex(pattern);
          if (re) {
            for (let i = 0; i < ls.length; i++) {
              const k = ls.key(i);
              const v = k !== null ? ls.getItem(k) : "";
              if (re.test((k || "") + "=" + (v || "")) || re.test(k || "")) {
                matched = true;
                break;
              }
            }
          } else {
            const eq = pattern.indexOf("=");
            if (eq >= 0) {
              const k = pattern.slice(0, eq);
              const v = pattern.slice(eq + 1);
              const actual = ls.getItem(k);
              matched = actual !== null && actual.includes(v);
            } else {
              matched = ls.getItem(pattern) !== null;
            }
          }
        } else {
          continue;
        }
      } catch (_) {
        return false;
      }
      if (negate ? matched : !matched) return false;
    }
    return true;
  };

  const isClickable = (el) => {
    if (!el || !el.isConnected) return false;
    if (el.disabled || el.getAttribute("aria-disabled") === "true") return false;
    try {
      const rect = el.getBoundingClientRect();
      if (rect.width <= 0 || rect.height <= 0) return false;
      const cs = window.getComputedStyle(el);
      if (cs.display === "none" || cs.visibility === "hidden") return false;
    } catch (_) {
      return false;
    }
    return true;
  };

  const queryShadow = (step) => {
    const parts = step.split(/\s*>>>\s*/).map((p) => p.trim()).filter(Boolean);
    if (!parts.length) return [];
    let roots = [document];
    for (let i = 0; i < parts.length; i++) {
      const next = [];
      for (const root of roots) {
        if (!root || typeof root.querySelectorAll !== "function") continue;
        let matches;
        try {
          matches = root.querySelectorAll(parts[i]);
        } catch (_) {
          return [];
        }
        if (i === parts.length - 1) {
          for (const el of matches) next.push(el);
        } else {
          for (const el of matches) {
            if (el.shadowRoot) next.push(el.shadowRoot);
          }
        }
      }
      roots = next;
      if (!roots.length) break;
    }
    return roots;
  };

  const findTarget = (rawStep) => {
    let step = rawStep.trim();
    if (!step) return null;
    if (step.startsWith("when-visible:")) {
      step = step.slice("when-visible:".length).trim();
    }
    if (!step || step.startsWith("xpath:")) return null;
    const candidates = step.includes(">>>")
      ? queryShadow(step)
      : (() => {
          try {
            return Array.from(document.querySelectorAll(step));
          } catch (_) {
            return [];
          }
        })();
    for (const el of candidates) {
      if (isClickable(el)) return el;
    }
    return null;
  };

  const steps = splitSteps(selectors);
  if (!steps.length) return;
  const waitMs = parseDelay(delay);

  let idx = 0;
  let observer = null;
  let pollTimer = null;
  let stopTimer = null;
  let stepTimer = null;
  let observeTimer = null;
  let done = false;

  const cleanup = () => {
    done = true;
    if (observer) {
      try { observer.disconnect(); } catch (_) {}
      observer = null;
    }
    if (pollTimer) {
      clearInterval(pollTimer);
      pollTimer = null;
    }
    if (stopTimer) {
      clearTimeout(stopTimer);
      stopTimer = null;
    }
    if (stepTimer) {
      clearTimeout(stepTimer);
      stepTimer = null;
    }
    if (observeTimer) {
      clearTimeout(observeTimer);
      observeTimer = null;
    }
  };

  const tryStep = () => {
    if (done) return;
    if (window.__edgeyShieldPaused) {
      cleanup();
      return;
    }
    if (idx >= steps.length) {
      cleanup();
      return;
    }
    if (!checkExtraMatch()) return;
    const target = findTarget(steps[idx]);
    if (!target) return;
    if (!clickedSet.has(target)) {
      clickedSet.add(target);
      try {
        target.click();
      } catch (_) {}
    }
    idx++;
    if (idx >= steps.length) {
      cleanup();
      return;
    }
    if (stepTimer) clearTimeout(stepTimer);
    stepTimer = setTimeout(tryStep, 150);
  };

  const scheduleTry = () => {
    if (done || observeTimer) return;
    observeTimer = setTimeout(() => {
      observeTimer = null;
      tryStep();
    }, 50);
  };

  setTimeout(() => {
    if (done) return;
    tryStep();
    if (done) return;
    const root = document.documentElement || document;
    if (typeof MutationObserver === "function" && root) {
      try {
        observer = new MutationObserver(scheduleTry);
        observer.observe(root, { childList: true, subtree: true, attributes: true });
      } catch (_) {}
    }
    pollTimer = setInterval(tryStep, 250);
    stopTimer = setTimeout(cleanup, 10000);
  }, waitMs);
}"##;

const TRUSTED_SET_COOKIE_JS: &str = r##"function trustedSetCookie(name, value, offsetExpires, path, domain, ...rest) {
  if (window.__edgeyShieldPaused || typeof name !== "string" || !name.trim()) return;
  const resolveValue = (raw) => {
    const s = raw === undefined || raw === null ? "" : String(raw);
    if (s === "$now$") return String(Date.now());
    if (s === "$currentDate$") return new Date().toUTCString();
    if (s === "$currentISODate$") return new Date().toISOString();
    return s;
  };
  const parseOffsetSecs = (raw) => {
    if (raw === undefined || raw === null) return null;
    const s = String(raw).trim().toLowerCase();
    if (!s) return null;
    if (/^\d+$/.test(s)) return parseInt(s, 10);
    const m = s.match(/^(\d+)\s*(s|sec|secs|second|seconds|m|min|mins|minute|minutes|h|hr|hrs|hour|hours|d|day|days|w|week|weeks|mo|month|months|y|yr|yrs|year|years)$/);
    if (!m) return null;
    const n = parseInt(m[1], 10);
    const unit = m[2];
    if (unit.startsWith("s")) return n;
    if (unit === "mo" || unit.startsWith("month")) return n * 2592000;
    if (unit.startsWith("m")) return n * 60;
    if (unit.startsWith("h")) return n * 3600;
    if (unit.startsWith("d")) return n * 86400;
    if (unit.startsWith("w")) return n * 604800;
    if (unit.startsWith("y")) return n * 31536000;
    return null;
  };
  const cookieName = name.trim();
  const rawVal = value === undefined || value === null ? "" : String(value);
  let cookiePath = path && String(path).trim() ? String(path).trim() : "/";
  let cookieDomain = "";
  const domArg = domain && String(domain).trim() ? String(domain).trim() : "";
  if (domArg.toLowerCase() === "domain" && rest.length > 0 && rest[0]) {
    cookieDomain = String(rest[0]).trim();
  } else if (cookiePath.toLowerCase() === "domain" && domArg) {
    cookieDomain = domArg;
    cookiePath = "/";
  } else if (domArg && domArg.toLowerCase() !== "reload") {
    cookieDomain = domArg;
  }
  const parts = [];
  if (rawVal === "$remove$") {
    parts.push(cookieName + "=");
    parts.push("expires=Thu, 01 Jan 1970 00:00:00 GMT");
  } else {
    parts.push(cookieName + "=" + resolveValue(rawVal));
    const offsetSecs = parseOffsetSecs(offsetExpires);
    if (offsetSecs !== null) {
      parts.push("expires=" + new Date(Date.now() + offsetSecs * 1000).toUTCString());
    }
  }
  parts.push("path=" + cookiePath);
  if (cookieDomain) parts.push("domain=" + cookieDomain);
  try {
    document.cookie = parts.join("; ");
  } catch (_) {}
}"##;

const TRUSTED_SET_COOKIE_RELOAD_JS: &str = r##"function trustedSetCookieReload(name, value, offsetExpires, path, domain, ...rest) {
  if (window.__edgeyShieldPaused || typeof name !== "string" || !name.trim()) return;
  const cookieName = name.trim();
  const hasCookie = () => {
    const raw = document.cookie || "";
    return raw.split(/;\s*/).some((c) => c.startsWith(cookieName + "="));
  };
  const existed = hasCookie();
  const resolveValue = (raw) => {
    const s = raw === undefined || raw === null ? "" : String(raw);
    if (s === "$now$") return String(Date.now());
    if (s === "$currentDate$") return new Date().toUTCString();
    if (s === "$currentISODate$") return new Date().toISOString();
    return s;
  };
  const parseOffsetSecs = (raw) => {
    if (raw === undefined || raw === null) return null;
    const s = String(raw).trim().toLowerCase();
    if (!s) return null;
    if (/^\d+$/.test(s)) return parseInt(s, 10);
    const m = s.match(/^(\d+)\s*(s|sec|secs|second|seconds|m|min|mins|minute|minutes|h|hr|hrs|hour|hours|d|day|days|w|week|weeks|mo|month|months|y|yr|yrs|year|years)$/);
    if (!m) return null;
    const n = parseInt(m[1], 10);
    const unit = m[2];
    if (unit.startsWith("s")) return n;
    if (unit === "mo" || unit.startsWith("month")) return n * 2592000;
    if (unit.startsWith("m")) return n * 60;
    if (unit.startsWith("h")) return n * 3600;
    if (unit.startsWith("d")) return n * 86400;
    if (unit.startsWith("w")) return n * 604800;
    if (unit.startsWith("y")) return n * 31536000;
    return null;
  };
  const rawVal = value === undefined || value === null ? "" : String(value);
  let cookiePath = path && String(path).trim() ? String(path).trim() : "/";
  let cookieDomain = "";
  const domArg = domain && String(domain).trim() ? String(domain).trim() : "";
  if (domArg.toLowerCase() === "domain" && rest.length > 0 && rest[0]) {
    cookieDomain = String(rest[0]).trim();
  } else if (cookiePath.toLowerCase() === "domain" && domArg) {
    cookieDomain = domArg;
    cookiePath = "/";
  } else if (domArg && domArg.toLowerCase() !== "reload") {
    cookieDomain = domArg;
  }
  const parts = [];
  if (rawVal === "$remove$") {
    parts.push(cookieName + "=");
    parts.push("expires=Thu, 01 Jan 1970 00:00:00 GMT");
  } else {
    parts.push(cookieName + "=" + resolveValue(rawVal));
    const offsetSecs = parseOffsetSecs(offsetExpires);
    if (offsetSecs !== null) {
      parts.push("expires=" + new Date(Date.now() + offsetSecs * 1000).toUTCString());
    }
  }
  parts.push("path=" + cookiePath);
  if (cookieDomain) parts.push("domain=" + cookieDomain);
  try {
    document.cookie = parts.join("; ");
    if (!existed && hasCookie()) {
      const guardKey = "__edgey_tscr_" + cookieName;
      if (!window.sessionStorage.getItem(guardKey)) {
        window.sessionStorage.setItem(guardKey, "1");
        window.location.reload();
      }
    }
  } catch (_) {}
}"##;

const SET_COOKIE_JS: &str = r##"function setCookie(name, value, path) {
  if (window.__edgeyShieldPaused || typeof name !== "string" || !name.trim()) return;
  const rawVal = value === undefined || value === null ? "" : String(value).trim();
  const safeValues = new Set([
    "true", "false", "yes", "no", "ok", "on", "off",
    "accept", "accepted", "reject", "rejected", "decline", "declined",
    "dismiss", "dismissed", "closed", "essential", "necessary",
    "none", "all", "required", "$now$", "$currentdate$", "$currentisodate$", "$remove$"
  ]);
  const lower = rawVal.toLowerCase();
  const isSafeNum = /^\d{1,5}$/.test(rawVal) && parseInt(rawVal, 10) <= 32767;
  if (!safeValues.has(lower) && !isSafeNum) return;
  let resolved = rawVal;
  if (rawVal === "$now$") resolved = String(Date.now());
  else if (rawVal === "$currentDate$") resolved = new Date().toUTCString();
  else if (rawVal === "$currentISODate$") resolved = new Date().toISOString();
  const cookiePath = path && String(path).trim() ? String(path).trim() : "/";
  try {
    if (rawVal === "$remove$") {
      document.cookie = name.trim() + "=; expires=Thu, 01 Jan 1970 00:00:00 GMT; path=" + cookiePath;
    } else {
      document.cookie = name.trim() + "=" + resolved + "; path=" + cookiePath;
    }
  } catch (_) {}
}"##;

const TRUSTED_SET_LOCAL_STORAGE_ITEM_JS: &str = r##"function trustedSetLocalStorageItem(key, value) {
  if (window.__edgeyShieldPaused || typeof key !== "string" || !key) return;
  const rawVal = value === undefined || value === null ? "" : String(value);
  try {
    if (rawVal === "$remove$") {
      window.localStorage.removeItem(key);
      return;
    }
    let resolved = rawVal;
    if (rawVal === "$now$") resolved = String(Date.now());
    else if (rawVal === "$currentDate$") resolved = new Date().toUTCString();
    else if (rawVal === "$currentISODate$") resolved = new Date().toISOString();
    window.localStorage.setItem(key, resolved);
  } catch (_) {}
}"##;

const SET_LOCAL_STORAGE_ITEM_JS: &str = r##"function setLocalStorageItem(key, value) {
  if (window.__edgeyShieldPaused || typeof key !== "string" || !key) return;
  const rawVal = value === undefined || value === null ? "" : String(value).trim();
  const safeValues = new Set([
    "true", "false", "yes", "no", "ok", "on", "off",
    "accept", "accepted", "reject", "rejected", "decline", "declined",
    "dismiss", "dismissed", "closed", "essential", "necessary",
    "none", "all", "required", "$now$", "$currentdate$", "$currentisodate$", "$remove$"
  ]);
  const lower = rawVal.toLowerCase();
  const isSafeNum = /^\d{1,5}$/.test(rawVal) && parseInt(rawVal, 10) <= 32767;
  if (!safeValues.has(lower) && !isSafeNum) return;
  try {
    if (rawVal === "$remove$") {
      window.localStorage.removeItem(key);
      return;
    }
    let resolved = rawVal;
    if (rawVal === "$now$") resolved = String(Date.now());
    else if (rawVal === "$currentDate$") resolved = new Date().toUTCString();
    else if (rawVal === "$currentISODate$") resolved = new Date().toISOString();
    window.localStorage.setItem(key, resolved);
  } catch (_) {}
}"##;

const TRUSTED_SET_SESSION_STORAGE_ITEM_JS: &str = r##"function trustedSetSessionStorageItem(key, value) {
  if (window.__edgeyShieldPaused || typeof key !== "string" || !key) return;
  const rawVal = value === undefined || value === null ? "" : String(value);
  try {
    if (rawVal === "$remove$") {
      window.sessionStorage.removeItem(key);
      return;
    }
    let resolved = rawVal;
    if (rawVal === "$now$") resolved = String(Date.now());
    else if (rawVal === "$currentDate$") resolved = new Date().toUTCString();
    else if (rawVal === "$currentISODate$") resolved = new Date().toISOString();
    window.sessionStorage.setItem(key, resolved);
  } catch (_) {}
}"##;

const REMOVE_CLASS_JS: &str = r##"function removeClass(rawClasses, selector) {
  if (window.__edgeyShieldPaused || typeof rawClasses !== "string" || !rawClasses.trim()) return;
  const classes = rawClasses.split(/[|\s]+/).map((c) => c.trim()).filter(Boolean);
  if (!classes.length) return;
  const escapeCls = (c) => (typeof CSS !== "undefined" && typeof CSS.escape === "function" ? CSS.escape(c) : c);
  const strip = () => {
    if (window.__edgeyShieldPaused) return;
    for (const cls of classes) {
      const targetSel = selector && String(selector).trim() ? String(selector).trim() : "." + escapeCls(cls);
      try {
        const nodes = document.querySelectorAll(targetSel);
        for (const el of nodes) {
          el.classList.remove(cls);
        }
      } catch (_) {}
    }
  };
  strip();
  const root = document.documentElement || document;
  if (typeof MutationObserver === "function" && root) {
    let pending = null;
    try {
      const observer = new MutationObserver(() => {
        if (pending) return;
        pending = setTimeout(() => {
          pending = null;
          strip();
        }, 50);
      });
      observer.observe(root, { childList: true, subtree: true, attributes: true, attributeFilter: ["class"] });
      setTimeout(() => {
        try { observer.disconnect(); } catch (_) {}
        if (pending) {
          clearTimeout(pending);
          pending = null;
        }
      }, 5000);
    } catch (_) {}
  }
}"##;

const SET_ATTR_JS: &str = r##"function setAttr(selector, attr, value) {
  if (window.__edgeyShieldPaused || typeof selector !== "string" || !selector.trim()) return;
  if (typeof attr !== "string" || !attr.trim()) return;
  const attrName = attr.trim();
  const attrVal = value === undefined || value === null ? "" : String(value);
  try {
    const nodes = document.querySelectorAll(selector);
    for (const el of nodes) {
      el.setAttribute(attrName, attrVal);
    }
  } catch (_) {}
}"##;

fn build_scriptlet_resources() -> Vec<Resource> {
    vec![
        scriptlet_resource(
            "trusted-click-element.js",
            &[],
            TRUSTED_CLICK_ELEMENT_JS,
            TRUSTED_SCRIPTLET_PERMISSION,
        ),
        scriptlet_resource(
            "trusted-set-cookie.js",
            &[],
            TRUSTED_SET_COOKIE_JS,
            TRUSTED_SCRIPTLET_PERMISSION,
        ),
        scriptlet_resource(
            "trusted-set-cookie-reload.js",
            &[],
            TRUSTED_SET_COOKIE_RELOAD_JS,
            TRUSTED_SCRIPTLET_PERMISSION,
        ),
        scriptlet_resource(
            "set-cookie.js",
            &[],
            SET_COOKIE_JS,
            PermissionMask::default(),
        ),
        scriptlet_resource(
            "trusted-set-local-storage-item.js",
            &[],
            TRUSTED_SET_LOCAL_STORAGE_ITEM_JS,
            TRUSTED_SCRIPTLET_PERMISSION,
        ),
        scriptlet_resource(
            "set-local-storage-item.js",
            &[],
            SET_LOCAL_STORAGE_ITEM_JS,
            PermissionMask::default(),
        ),
        scriptlet_resource(
            "trusted-set-session-storage-item.js",
            &[],
            TRUSTED_SET_SESSION_STORAGE_ITEM_JS,
            TRUSTED_SCRIPTLET_PERMISSION,
        ),
        scriptlet_resource(
            "remove-class.js",
            &["rc.js"],
            REMOVE_CLASS_JS,
            PermissionMask::default(),
        ),
        scriptlet_resource(
            "set-attr.js",
            &[],
            SET_ATTR_JS,
            PermissionMask::default(),
        ),
    ]
}

fn attach_scriptlet_resources(engine: &mut Engine) {
    engine.use_resources(build_scriptlet_resources());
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
                    attach_scriptlet_resources(&mut engine);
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
    let default_opts = ParseOptions::default();
    let trusted_opts = ParseOptions {
        permissions: TRUSTED_SCRIPTLET_PERMISSION,
        ..ParseOptions::default()
    };
    filter_set.add_filter_list(DEFAULT_FILTERS.to_string(), trusted_opts);
    if include_cookie_banners {
        filter_set.add_filter_list(DEFAULT_COOKIE_FILTERS.to_string(), trusted_opts);
    }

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
                        let opts = if is_trusted_filter_filename(&path) {
                            trusted_opts
                        } else {
                            default_opts
                        };
                        filter_set.add_filter_list(content, opts);
                        file_count += 1;
                    }
                }
            }
        }
    }

    let mut engine = Engine::new_with_filter_set(filter_set);
    attach_scriptlet_resources(&mut engine);
    (engine, file_count)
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
        "v3:adblock={}:default={}:cookies_builtin={}:cookies={include_cookie_banners}",
        env!("EDGEY_ADBLOCK_VERSION"),
        DEFAULT_FILTERS.len(),
        DEFAULT_COOKIE_FILTERS.len()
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

/// Returns `true` when any required filter list is missing/empty or older than `max_age_secs`.
pub fn filters_need_update_for(
    filters_dir: &Path,
    now_unix: u64,
    max_age_secs: u64,
    include_cookie_banners: bool,
) -> bool {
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

    if include_cookie_banners {
        for (name, _) in COOKIE_FILTER_LISTS {
            let path = filters_dir.join(name);
            let Ok(meta) = fs::metadata(&path) else {
                return true;
            };
            if meta.len() == 0 {
                return true;
            }
        }
    }

    let last_updated = fs::read_to_string(filters_dir.join(FILTER_LAST_UPDATE_FILE))
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .or(oldest_mtime)
        .unwrap_or(0);
    now_unix.saturating_sub(last_updated) >= max_age_secs
}

/// Returns `true` when any default filter list is missing/empty or older than `max_age_secs`.
pub fn filters_need_update(filters_dir: &Path, now_unix: u64, max_age_secs: u64) -> bool {
    filters_need_update_for(filters_dir, now_unix, max_age_secs, false)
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
    let include_cookies = adblock.block_cookie_banners.load(Ordering::Acquire);
    if !filters_need_update_for(
        &filters_dir,
        unix_now_secs(),
        FILTER_UPDATE_INTERVAL_SECS,
        include_cookies,
    ) {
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
            for &(name, url) in &list_targets {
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
                let all_present = list_targets.iter().all(|(name, _)| {
                    fs::metadata(filters_dir.join(name))
                        .map(|m| m.len() > 0)
                        .unwrap_or(false)
                });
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
            .cosmetic_resources("https://example.com/", "example.com")
            .css
            .is_none());
        assert!(svc.toggle_host("example.com"));
        assert!(svc.is_host_enabled("example.com"));
        assert!(svc.paused_hosts().is_empty());
    }

    #[test]
    fn cosmetic_css_generated() {
        let svc = AdblockService::new(None);
        let css = svc
            .cosmetic_resources("https://example.com/article", "example.com")
            .css
            .expect("should return generic hide CSS");
        assert!(css.contains("ins.adsbygoogle { display: none !important; }"));
        assert!(css.contains("display: none !important;"));
    }

    #[test]
    fn any_site_rules_match_page_names_and_respect_exceptions() {
        let dir = std::env::temp_dir().join(format!("edgey_generic_test_{}", std::process::id()));
        let fdir = dir.join("filters");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&fdir).unwrap();
        fs::write(
            fdir.join("easylist.txt"),
            "##.TopAd\n###ad_box\n##.promo > .inner\nexcept.example#@#.TopAd\n\
             @@||off.example^$generichide\n",
        )
        .unwrap();
        let svc = AdblockService::new(Some(&fdir));
        let names = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let classes = names(&["article", "TopAd", "promo"]);
        let ids = names(&["ad_box", "main"]);
        let hidden = |host: &str| {
            let mut sel =
                svc.generic_hide_selectors(&format!("https://{host}/"), host, &classes, &ids);
            sel.sort();
            sel
        };

        assert_eq!(hidden("news.example"), ["#ad_box", ".TopAd", ".promo > .inner"]);
        assert_eq!(hidden("except.example"), ["#ad_box", ".promo > .inner"]);
        assert!(hidden("off.example").is_empty());
        assert!(svc.cosmetic_resources("https://news.example/", "news.example").generic);
        assert!(!svc.cosmetic_resources("https://off.example/", "off.example").generic);
        assert!(svc
            .generic_hide_selectors("file:///C:/a.html", "", &classes, &ids)
            .is_empty());

        svc.toggle_host("news.example");
        assert!(hidden("news.example").is_empty());
        let _ = fs::remove_dir_all(&dir);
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

    #[test]
    fn encode_base64_matches_rfc4648() {
        assert_eq!(encode_base64(b""), "");
        assert_eq!(encode_base64(b"f"), "Zg==");
        assert_eq!(encode_base64(b"fo"), "Zm8=");
        assert_eq!(encode_base64(b"foo"), "Zm9v");
        assert_eq!(encode_base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn facebook_cookie_banner_scriptlet_injected_when_cookie_blocking_enabled() {
        let disabled = AdblockService::new_with_cookies(None, false);
        let res_off = disabled.cosmetic_resources("https://www.facebook.com/", "www.facebook.com");
        assert!(res_off.script.is_none());

        let enabled = AdblockService::new_with_cookies(None, true);
        let res_on = enabled.cosmetic_resources("https://www.facebook.com/", "www.facebook.com");
        let script = res_on.script.expect("expected facebook cookie scriptlet");
        assert!(script.contains("trustedClickElement"));
        assert!(script.contains("/policies/cookies"));
    }

    #[test]
    fn untrusted_user_list_cannot_inject_trusted_scriptlets() {
        let dir = std::env::temp_dir().join(format!(
            "edgey_adblock_trust_test_{}",
            std::process::id()
        ));
        let fdir = dir.join("filters");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&fdir).unwrap();

        fs::write(
            fdir.join("custom_user.txt"),
            "untrusted.example##+js(trusted-click-element, button.accept)\n",
        )
        .unwrap();
        fs::write(
            fdir.join("ublock-annoyances-cookies.txt"),
            "trusted.example##+js(trusted-click-element, button.decline)\n",
        )
        .unwrap();

        let svc = AdblockService::new_with_cookies(Some(&fdir), true);
        let untrusted = svc.cosmetic_resources("https://untrusted.example/", "untrusted.example");
        assert!(untrusted.script.is_none());

        let trusted = svc.cosmetic_resources("https://trusted.example/", "trusted.example");
        let script = trusted.script.expect("trusted list should inject scriptlet");
        assert!(script.contains("trustedClickElement"));
        assert!(script.contains("button.decline"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn procedural_style_action_emits_cosmetic_css() {
        let dir = std::env::temp_dir().join(format!(
            "edgey_adblock_style_test_{}",
            std::process::id()
        ));
        let fdir = dir.join("filters");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&fdir).unwrap();

        fs::write(
            fdir.join("ublock-annoyances-cookies.txt"),
            "style-test.example##body:style(overflow: auto !important;)\n",
        )
        .unwrap();

        let svc = AdblockService::new_with_cookies(Some(&fdir), true);
        let css = svc
            .cosmetic_resources("https://style-test.example/", "style-test.example")
            .css
            .expect("expected procedural style CSS");
        assert!(css.contains("body"));
        assert!(css.contains("overflow: auto !important;"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn deserialized_engine_retains_scriptlet_resources() {
        let dir = std::env::temp_dir().join(format!(
            "edgey_adblock_cache_scriptlet_test_{}",
            std::process::id()
        ));
        let fdir = dir.join("filters");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&fdir).unwrap();

        let (_engine1, from_cache1) = load_or_build_engine(Some(&fdir), Some(&dir), true);
        assert!(!from_cache1);

        let (engine2, from_cache2) = load_or_build_engine(Some(&fdir), Some(&dir), true);
        assert!(from_cache2);
        let res = engine2.url_cosmetic_resources("https://www.facebook.com/");
        assert!(res.injected_script.contains("trustedClickElement"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn filters_need_update_for_detects_missing_cookie_lists() {
        let dir = std::env::temp_dir().join(format!(
            "edgey_adblock_cookie_update_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let now = 1_800_000_000u64;
        for &(name, _) in DEFAULT_FILTER_LISTS {
            fs::write(dir.join(name), "! test\n").unwrap();
        }
        fs::write(dir.join(FILTER_LAST_UPDATE_FILE), (now - 3600).to_string()).unwrap();

        assert!(!filters_need_update_for(&dir, now, FILTER_UPDATE_INTERVAL_SECS, false));
        assert!(filters_need_update_for(&dir, now, FILTER_UPDATE_INTERVAL_SECS, true));

        fs::write(dir.join("easylist-cookie.txt"), "! test\n").unwrap();
        assert!(filters_need_update_for(&dir, now, FILTER_UPDATE_INTERVAL_SECS, true));

        fs::write(dir.join("ublock-annoyances-cookies.txt"), "! test\n").unwrap();
        assert!(!filters_need_update_for(&dir, now, FILTER_UPDATE_INTERVAL_SECS, true));

        let _ = fs::remove_dir_all(&dir);
    }
}
