use crate::app::{enqueue_bg_event, BgEvent};
use adblock::engine::Engine;
use adblock::lists::{FilterSet, ParseOptions};
use adblock::request::Request;
use std::collections::HashSet;
use std::fs;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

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
    let h = host.trim().to_ascii_lowercase();
    let d = domain.trim().to_ascii_lowercase();
    h == d || h.ends_with(&format!(".{d}"))
}

pub struct AdblockService {
    engine: RwLock<Engine>,
    filters_dir: Option<PathBuf>,
    cache_dir: Option<PathBuf>,
    paused_hosts: RwLock<HashSet<String>>,
    has_paused_hosts: AtomicBool,
    loaded_from_cache: RwLock<bool>,
    pending_engine: Arc<Mutex<Option<(Vec<u8>, bool)>>>,
    has_pending_engine: Arc<AtomicBool>,
}

impl AdblockService {
    #[cfg(test)]
    pub fn new(filters_dir: Option<&Path>) -> Self {
        let cache_dir = filters_dir.and_then(|d| d.parent().map(|p| p.to_path_buf()));
        let (engine, from_cache) = load_or_build_engine(filters_dir, cache_dir.as_deref());
        Self {
            engine: RwLock::new(engine),
            filters_dir: filters_dir.map(|p| p.to_path_buf()),
            cache_dir,
            paused_hosts: RwLock::new(HashSet::new()),
            has_paused_hosts: AtomicBool::new(false),
            loaded_from_cache: RwLock::new(from_cache),
            pending_engine: Arc::new(Mutex::new(None)),
            has_pending_engine: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn new_async(filters_dir: Option<&Path>) -> Arc<Self> {
        let fdir = filters_dir.map(|p| p.to_path_buf());
        let cache_dir = fdir.as_ref().and_then(|d| d.parent().map(|p| p.to_path_buf()));
        let pending_engine = Arc::new(Mutex::new(None));
        let has_pending_engine = Arc::new(AtomicBool::new(false));
        let pending_bg = pending_engine.clone();
        let flag_bg = has_pending_engine.clone();
        let fdir_bg = fdir.clone();
        let cdir_bg = cache_dir.clone();
        std::thread::Builder::new()
            .name("edgey-adblock-init".to_string())
            .spawn(move || {
                let payload = load_or_build_engine_bytes(fdir_bg.as_deref(), cdir_bg.as_deref());
                if let Ok(mut pending) = pending_bg.lock() {
                    *pending = Some(payload);
                    flag_bg.store(true, Ordering::Release);
                }
            })
            .ok();
        Arc::new(Self {
            engine: RwLock::new(Engine::default()),
            filters_dir: fdir,
            cache_dir,
            paused_hosts: RwLock::new(HashSet::new()),
            has_paused_hosts: AtomicBool::new(false),
            loaded_from_cache: RwLock::new(false),
            pending_engine,
            has_pending_engine,
        })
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
        }
    }

    pub fn loaded_from_cache(&self) -> bool {
        self.apply_pending_engine();
        self.loaded_from_cache.read().map(|b| *b).unwrap_or(false)
    }

    /// Rebuilds the engine from disk filters and updates `engine.dat`. Returns count of `.txt` files loaded.
    pub fn reload(&self) -> usize {
        let (engine, count) = build_engine_from_disk(self.filters_dir.as_deref());
        if let Some(ref cdir) = self.cache_dir {
            let stamp = compute_filters_stamp(self.filters_dir.as_deref());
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
            let _ = fs::write(&path, rules.join("\n") + "\n");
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
        let _ = fs::write(
            &path,
            if rules.is_empty() {
                String::new()
            } else {
                rules.join("\n") + "\n"
            },
        );
        let _ = self.reload();
        true
    }

    pub fn replace_zapper_rules(&self, rules: &[String]) {
        let Some(path) = self.zapper_path() else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let mut clean: Vec<String> = Vec::new();
        for r in rules {
            let t = r.trim();
            if !t.is_empty() && !clean.iter().any(|x| x == t) {
                clean.push(t.to_string());
            }
        }
        let _ = fs::write(
            &path,
            if clean.is_empty() {
                String::new()
            } else {
                clean.join("\n") + "\n"
            },
        );
        let _ = self.reload();
    }
}

fn load_or_build_engine_bytes(filters_dir: Option<&Path>, cache_dir: Option<&Path>) -> (Vec<u8>, bool) {
    let stamp = compute_filters_stamp(filters_dir);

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

    let (engine, _) = build_engine_from_disk(filters_dir);
    let bytes = engine.serialize();
    if let Some(cdir) = cache_dir {
        let _ = fs::create_dir_all(cdir);
        let _ = fs::write(cdir.join(CACHE_ENGINE_FILE), &bytes);
        let _ = fs::write(cdir.join(CACHE_STAMP_FILE), &stamp);
    }
    (bytes, false)
}

#[cfg(test)]
fn load_or_build_engine(filters_dir: Option<&Path>, cache_dir: Option<&Path>) -> (Engine, bool) {
    let stamp = compute_filters_stamp(filters_dir);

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

    let (engine, _) = build_engine_from_disk(filters_dir);
    if let Some(cdir) = cache_dir {
        save_engine_cache(&engine, cdir, &stamp);
    }
    (engine, false)
}

fn build_engine_from_disk(filters_dir: Option<&Path>) -> (Engine, usize) {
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

fn save_engine_cache(engine: &Engine, cache_dir: &Path, stamp: &str) {
    let _ = fs::create_dir_all(cache_dir);
    let bytes = engine.serialize();
    let _ = fs::write(cache_dir.join(CACHE_ENGINE_FILE), bytes);
    let _ = fs::write(cache_dir.join(CACHE_STAMP_FILE), stamp);
}

fn compute_filters_stamp(filters_dir: Option<&Path>) -> String {
    let mut parts = vec![format!("v1:default={}", DEFAULT_FILTERS.len())];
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
    pending_engine: Arc<Mutex<Option<(Vec<u8>, bool)>>>,
    has_pending_engine: Arc<AtomicBool>,
}

/// Checks whether default filter lists are missing (first launch) or stale (> 24h)
/// and silently downloads + rebuilds them in the background if needed.
pub fn maybe_update_filters_async(filters_dir: PathBuf, adblock: Arc<AdblockService>, delay_secs: u64) {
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
pub fn download_easylist_async(filters_dir: PathBuf, adblock: Arc<AdblockService>, manual: bool) {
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

            let mut downloaded = 0usize;
            let mut errors = Vec::new();
            for &(name, url) in DEFAULT_FILTER_LISTS {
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
                if downloaded == DEFAULT_FILTER_LISTS.len() || all_present {
                    let _ = fs::write(
                        filters_dir.join(FILTER_LAST_UPDATE_FILE),
                        unix_now_secs().to_string(),
                    );
                }

                // Rebuild engine + disk cache right on this background thread so UI never stalls.
                let (engine, _) = build_engine_from_disk(Some(&filters_dir));
                let stamp = compute_filters_stamp(Some(&filters_dir));
                let bytes = engine.serialize();
                if let Some(ref cdir) = handle.cache_dir {
                    let _ = fs::create_dir_all(cdir);
                    let _ = fs::write(cdir.join(CACHE_ENGINE_FILE), &bytes);
                    let _ = fs::write(cdir.join(CACHE_STAMP_FILE), &stamp);
                }
                if let Ok(mut pending) = handle.pending_engine.lock() {
                    *pending = Some((bytes, false));
                    handle.has_pending_engine.store(true, Ordering::Release);
                }
            }

            let (ok, message) = if downloaded == DEFAULT_FILTER_LISTS.len() {
                (true, "Updated EasyList, EasyPrivacy & uBlock lists".to_string())
            } else if downloaded > 0 {
                (
                    true,
                    format!(
                        "Updated {downloaded}/{} lists (failed: {})",
                        DEFAULT_FILTER_LISTS.len(),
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
        let (engine, _) = build_engine_from_disk(None);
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
}
