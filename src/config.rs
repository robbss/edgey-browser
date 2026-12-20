use crate::gestures::default_config_dir;
use serde::{Deserialize, Serialize};
use std::fs;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use url::Url;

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
    pub vault_require_windows_hello: bool,
    pub vault_auto_lock_minutes: u64,
    pub motion_mode: MotionMode,
    pub strip_tracking_params: bool,
    pub agent_enabled: bool,
    pub agent_read_only: bool,
    pub agent_allow_eval: bool,
    pub agent_allow_file_urls: bool,
    #[serde(default = "default_true")]
    pub auto_format_json_md: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            https_only: true,
            https_exceptions: Vec::new(),
            doh_preset: DohPreset::System,
            doh_custom_url: String::new(),
            hibernation_soft_minutes: 15,
            hibernation_deep_minutes: 60,
            vault_require_windows_hello: true,
            vault_auto_lock_minutes: 15,
            motion_mode: MotionMode::Full,
            strip_tracking_params: true,
            agent_enabled: true,
            agent_read_only: false,
            agent_allow_eval: true,
            agent_allow_file_urls: false,
            auto_format_json_md: true,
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
            Ok(content) => toml::from_str::<Self>(&content).unwrap_or_else(|err| {
                eprintln!("[edgey] Failed to parse {}: {err}; using defaults", path.display());
                Self::default()
            }),
            Err(err) => {
                eprintln!("[edgey] Failed to read {}: {err}; using defaults", path.display());
                Self::default()
            }
        }
    }

    pub fn save(&self, path: &Path) {
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(serialized) = toml::to_string_pretty(self) {
            let header = "# Edgey Browser Configuration\n# Edit here or via Ctrl+K Command Palette.\n\n";
            let _ = fs::write(path, format!("{header}{serialized}"));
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
            || (oct[0] == 192 && oct[1] == 168)
            || (oct[0] == 172 && (16..=31).contains(&oct[1]));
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
    fn config_toml_round_trip() {
        let mut cfg = Config::default();
        cfg.doh_preset = DohPreset::Quad9;
        cfg.motion_mode = MotionMode::Reduced;
        cfg.add_https_exception("http.badssl.com");
        let text = toml::to_string_pretty(&cfg).unwrap();
        let parsed: Config = toml::from_str(&text).unwrap();
        assert_eq!(parsed, cfg);
    }
}
