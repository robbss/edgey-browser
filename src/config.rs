use crate::gestures::default_config_dir;
use serde::{Deserialize, Serialize};
use std::fs;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use url::Url;

static ATOMIC_WRITE_SEQ: AtomicU64 = AtomicU64::new(0);

/// Writes `content` to `path` via a unique sibling temp file and atomic rename.
pub(crate) fn atomic_write(path: &Path, content: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let seq = ATOMIC_WRITE_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut tmp_name = path
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_default();
    tmp_name.push(format!(".tmp.{}.{seq}", std::process::id()));
    let tmp_path = path.with_file_name(tmp_name);

    if let Err(err) = fs::write(&tmp_path, content) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    if fs::rename(&tmp_path, path).is_err() {
        let _ = fs::remove_file(path);
        if let Err(err) = fs::rename(&tmp_path, path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(err);
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DohPreset {
    #[default]
    System,
    Cloudflare,
    Quad9,
    Mullvad,
    Custom,
}

impl DohPreset {
    pub fn display_name(self) -> &'static str {
        match self {
            DohPreset::System => "System",
            DohPreset::Cloudflare => "Cloudflare",
            DohPreset::Quad9 => "Quad9",
            DohPreset::Mullvad => "Mullvad",
            DohPreset::Custom => "Custom",
        }
    }

    pub fn next(self) -> Self {
        match self {
            DohPreset::System => DohPreset::Cloudflare,
            DohPreset::Cloudflare => DohPreset::Quad9,
            DohPreset::Quad9 => DohPreset::Mullvad,
            DohPreset::Mullvad => DohPreset::System,
            DohPreset::Custom => DohPreset::System,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum MotionMode {
    #[default]
    Full,
    Reduced,
    Off,
}

impl MotionMode {
    pub fn as_str(self) -> &'static str {
        match self {
            MotionMode::Full => "full",
            MotionMode::Reduced => "reduced",
            MotionMode::Off => "off",
        }
    }
}

/// What a torrent does once everything is downloaded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TorrentSeeding {
    #[default]
    Stop,
    /// Share until as much has been uploaded as was downloaded.
    Ratio,
    Always,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub https_only: bool,
    pub https_exceptions: Vec<String>,
    pub doh_preset: DohPreset,
    pub doh_custom_url: String,
    pub hibernation_soft_minutes: u64,
    pub hibernation_deep_minutes: u64,
    /// Set once the shorter sleep times have replaced the old defaults in a saved file. Missing
    /// means false, so files written before the change are updated once.
    #[serde(default)]
    pub shorter_sleep_applied: bool,
    pub vault_require_windows_hello: bool,
    pub vault_auto_lock_minutes: u64,
    pub motion_mode: MotionMode,
    pub strip_tracking_params: bool,
    pub agent_enabled: bool,
    pub agent_read_only: bool,
    pub agent_allow_eval: bool,
    pub agent_allow_file_urls: bool,
    /// Sites, with their subdomains, that AI apps may not open, see or use.
    pub agent_blocked_sites: Vec<String>,
    #[serde(default = "default_true")]
    pub auto_format_json_md: bool,
    #[serde(default)]
    pub adblock_paused_hosts: Vec<String>,
    #[serde(default)]
    pub adblock_block_cookie_banners: bool,
    #[serde(default = "default_true")]
    pub gestures_enabled: bool,
    /// Empty means the Windows Downloads folder.
    pub download_dir: String,
    pub download_ask: bool,
    /// Empty means the same folder as other downloads.
    pub torrent_dir: String,
    /// Torrent speed limits in KB/s. 0 means no limit.
    pub torrent_down_kbps: u32,
    pub torrent_up_kbps: u32,
    pub torrent_seeding: TorrentSeeding,
    pub torrent_peers: u32,
    /// Permissions that no site may ask for (keys from `permissions::KINDS`). A site the user
    /// allowed keeps its own answer.
    pub blocked_permissions: Vec<String>,
    /// Google Translate code to translate into. Empty means the Windows display language.
    pub translate_language: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            https_only: true,
            https_exceptions: Vec::new(),
            doh_preset: DohPreset::System,
            doh_custom_url: String::new(),
            hibernation_soft_minutes: 5,
            hibernation_deep_minutes: 30,
            shorter_sleep_applied: true,
            vault_require_windows_hello: true,
            vault_auto_lock_minutes: 15,
            motion_mode: MotionMode::Full,
            strip_tracking_params: true,
            agent_enabled: true,
            agent_read_only: false,
            agent_allow_eval: true,
            agent_allow_file_urls: false,
            agent_blocked_sites: Vec::new(),
            auto_format_json_md: true,
            adblock_paused_hosts: Vec::new(),
            adblock_block_cookie_banners: false,
            gestures_enabled: true,
            download_dir: String::new(),
            download_ask: false,
            torrent_dir: String::new(),
            torrent_down_kbps: 0,
            torrent_up_kbps: 0,
            torrent_seeding: TorrentSeeding::Stop,
            torrent_peers: 128,
            blocked_permissions: Vec::new(),
            translate_language: String::new(),
        }
    }
}

impl Config {
    pub fn load_or_create(path: &Path) -> Self {
        if !path.exists() {
            let cfg = Self::default();
            cfg.save(path);
            return cfg;
        }
        match fs::read_to_string(path) {
            Ok(content) => match toml::from_str::<Self>(&content) {
                Ok(mut cfg) => {
                    if cfg.apply_shorter_sleep() {
                        cfg.save(path);
                    }
                    cfg
                }
                Err(err) => {
                    eprintln!("[edgey] Failed to parse {}: {err}; using defaults", path.display());
                    Self::default()
                }
            },
            Err(err) => {
                eprintln!("[edgey] Failed to read {}: {err}; using defaults", path.display());
                Self::default()
            }
        }
    }

    /// Moves a file that still has the old default sleep times (15 and 60 minutes) to the new
    /// ones, once. Times the user picked are kept. Returns whether the file needs saving.
    fn apply_shorter_sleep(&mut self) -> bool {
        if self.shorter_sleep_applied {
            return false;
        }
        self.shorter_sleep_applied = true;
        if (self.hibernation_soft_minutes, self.hibernation_deep_minutes) == (15, 60) {
            let new = Self::default();
            self.hibernation_soft_minutes = new.hibernation_soft_minutes;
            self.hibernation_deep_minutes = new.hibernation_deep_minutes;
        }
        true
    }

    pub fn save(&self, path: &Path) {
        if let Ok(serialized) = toml::to_string_pretty(self) {
            let header = "# Edgey Browser Configuration\n# Edit here or via Ctrl+K Command Palette.\n\n";
            let _ = atomic_write(path, format!("{header}{serialized}").as_bytes());
        }
    }

    pub fn doh_template_url(&self) -> Option<String> {
        match self.doh_preset {
            DohPreset::System => None,
            DohPreset::Cloudflare => Some("https://cloudflare-dns.com/dns-query".to_string()),
            DohPreset::Quad9 => Some("https://dns.quad9.net/dns-query".to_string()),
            DohPreset::Mullvad => Some("https://dns.mullvad.net/dns-query".to_string()),
            DohPreset::Custom => {
                let u = self.doh_custom_url.trim();
                if u.is_empty() {
                    None
                } else {
                    Some(u.to_string())
                }
            }
        }
    }

    pub fn should_upgrade_to_https(&self, raw_url: &str) -> Option<String> {
        if !self.https_only {
            return None;
        }
        let parsed = Url::parse(raw_url.trim()).ok()?;
        if parsed.scheme() != "http" {
            return None;
        }
        let host = parsed.host_str()?.to_ascii_lowercase();
        if is_local_or_lan_host(&host) {
            return None;
        }
        if self
            .https_exceptions
            .iter()
            .any(|h| h.eq_ignore_ascii_case(&host))
        {
            return None;
        }

        let mut upgraded = parsed;
        if upgraded.set_scheme("https").is_err() {
            return None;
        }
        Some(upgraded.into())
    }

    pub fn add_https_exception(&mut self, host: &str) {
        let h = host.trim().to_ascii_lowercase();
        if h.is_empty() {
            return;
        }
        if !self
            .https_exceptions
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(&h))
        {
            self.https_exceptions.push(h);
        }
    }

    /// Toggles `host` in `https_exceptions` and returns `true` if now exempted (HTTP allowed).
    pub fn toggle_https_exception(&mut self, host: &str) -> bool {
        let h = host.trim().to_ascii_lowercase();
        if h.is_empty() {
            return false;
        }
        if let Some(pos) = self
            .https_exceptions
            .iter()
            .position(|existing| existing.eq_ignore_ascii_case(&h))
        {
            self.https_exceptions.remove(pos);
            false
        } else {
            self.https_exceptions.push(h);
            true
        }
    }
}

pub fn default_config_path() -> PathBuf {
    default_config_dir().join("config.toml")
}

fn is_local_or_lan_host(host: &str) -> bool {
    if host == "localhost" || host == "[::1]" || host == "::1" || host.ends_with(".local") {
        return true;
    }
    if let Ok(ip) = host.parse::<Ipv4Addr>() {
        let oct = ip.octets();
        return oct[0] == 127
            || oct[0] == 10
            || (oct[0] == 169 && oct[1] == 254)
            || (oct[0] == 192 && oct[1] == 168)
            || (oct[0] == 172 && (16..=31).contains(&oct[1]));
    }
    let bare_v6 = host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host);
    if let Ok(ip) = bare_v6.parse::<Ipv6Addr>() {
        let seg0 = ip.segments()[0];
        return ip.is_loopback()
            || (seg0 & 0xfe00) == 0xfc00
            || (seg0 & 0xffc0) == 0xfe80;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn https_only_upgrade_rules() {
        let mut cfg = Config::default();
        assert_eq!(
            cfg.should_upgrade_to_https("http://example.com/path?a=1"),
            Some("https://example.com/path?a=1".to_string())
        );
        assert_eq!(cfg.should_upgrade_to_https("https://example.com"), None);
        assert_eq!(cfg.should_upgrade_to_https("http://localhost:3000/api"), None);
        assert_eq!(cfg.should_upgrade_to_https("http://127.0.0.1:8080"), None);
        assert_eq!(cfg.should_upgrade_to_https("http://192.168.1.10"), None);
        assert_eq!(cfg.should_upgrade_to_https("http://10.0.0.5"), None);
        assert_eq!(cfg.should_upgrade_to_https("http://172.16.0.2"), None);
        assert_eq!(cfg.should_upgrade_to_https("http://printer.local"), None);

        cfg.add_https_exception("legacy.example");
        assert_eq!(cfg.should_upgrade_to_https("http://legacy.example/page"), None);

        cfg.https_only = false;
        assert_eq!(cfg.should_upgrade_to_https("http://example.com"), None);
    }

    #[test]
    fn doh_template_mapping() {
        let mut cfg = Config::default();
        assert_eq!(cfg.doh_template_url(), None);
        cfg.doh_preset = DohPreset::Cloudflare;
        assert_eq!(
            cfg.doh_template_url().as_deref(),
            Some("https://cloudflare-dns.com/dns-query")
        );
        cfg.doh_preset = DohPreset::Quad9;
        assert_eq!(
            cfg.doh_template_url().as_deref(),
            Some("https://dns.quad9.net/dns-query")
        );
        cfg.doh_preset = DohPreset::Mullvad;
        assert_eq!(
            cfg.doh_template_url().as_deref(),
            Some("https://dns.mullvad.net/dns-query")
        );
        cfg.doh_preset = DohPreset::Custom;
        assert_eq!(cfg.doh_template_url(), None);
        cfg.doh_custom_url = "https://dns.example/dns-query".into();
        assert_eq!(
            cfg.doh_template_url().as_deref(),
            Some("https://dns.example/dns-query")
        );
    }

    #[test]
    fn old_default_sleep_times_are_shortened_once() {
        let load = |text: &str| {
            let mut cfg: Config = toml::from_str(text).unwrap();
            let changed = cfg.apply_shorter_sleep();
            (cfg.hibernation_soft_minutes, cfg.hibernation_deep_minutes, changed)
        };
        let old = "hibernation_soft_minutes = 15\nhibernation_deep_minutes = 60\n";
        assert_eq!(load(old), (5, 30, true));
        // The user's own times stay, including the old numbers when picked after the change.
        assert_eq!(load("hibernation_soft_minutes = 0\nhibernation_deep_minutes = 60\n"), (0, 60, true));
        assert_eq!(load(&format!("{old}shorter_sleep_applied = true\n")), (15, 60, false));
        assert!(!Config::default().apply_shorter_sleep());
    }

    #[test]
    fn config_toml_round_trip() {
        let mut cfg = Config {
            doh_preset: DohPreset::Quad9,
            motion_mode: MotionMode::Reduced,
            ..Default::default()
        };
        cfg.add_https_exception("http.badssl.com");
        cfg.adblock_paused_hosts.push("example.com".into());
        cfg.adblock_block_cookie_banners = true;
        assert!(cfg.gestures_enabled);
        cfg.gestures_enabled = false;
        let text = toml::to_string_pretty(&cfg).unwrap();
        let parsed: Config = toml::from_str(&text).unwrap();
        assert_eq!(parsed, cfg);
        assert!(!parsed.gestures_enabled);
        assert!(!cfg.toggle_https_exception("http.badssl.com"));
        assert!(cfg.toggle_https_exception("legacy.local"));
    }
}
