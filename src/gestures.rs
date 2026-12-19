use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Supported gesture actions. Default bindings match the latest official Opera browser.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GestureAction {
    // Page navigation & lifecycle
    GoBack,
    GoForward,
    Reload,
    Stop,
    NewTab,
    CloseTab,
    MinimizeWindow,
    // Link gestures
    OpenLinkTab,
    OpenLinkBgTab,
    OpenLinkNewWindow,
    // Text selection gestures
    SearchTextTab,
    SearchTextBgTab,
    // Image gestures
    OpenImageTab,
    OpenImageBgTab,
    // Optional actions users can bind in gestures.toml
    ReopenClosedTab,
    PrevTab,
    NextTab,
    DuplicateTab,
    CopyLink,
    CopyText,
    ClipToScratchpad,
}

/// Complete configurable gesture map persisted in %LOCALAPPDATA%\Edgey\gestures.toml.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GestureConfig {
    #[serde(default)]
    pub page: BTreeMap<String, GestureAction>,
    #[serde(default)]
    pub link: BTreeMap<String, GestureAction>,
    #[serde(default)]
    pub text: BTreeMap<String, GestureAction>,
    #[serde(default)]
    pub image: BTreeMap<String, GestureAction>,
}

impl Default for GestureConfig {
    fn default() -> Self {
        let mut page = BTreeMap::new();
        page.insert("L".into(), GestureAction::GoBack);
        page.insert("R".into(), GestureAction::GoForward);
        page.insert("D".into(), GestureAction::NewTab);
        page.insert("UD".into(), GestureAction::Reload); // Up, then Down = Reload (latest Opera)
        page.insert("DR".into(), GestureAction::CloseTab);
        page.insert("U".into(), GestureAction::Stop);
        page.insert("DL".into(), GestureAction::MinimizeWindow);

        let mut link = BTreeMap::new();
        link.insert("D".into(), GestureAction::OpenLinkTab); // New foreground tab (latest Opera)
        link.insert("DU".into(), GestureAction::OpenLinkBgTab); // New background tab (latest Opera)
        link.insert("Shift+D".into(), GestureAction::OpenLinkNewWindow); // Shift+Down = new window

        let mut text = BTreeMap::new();
        text.insert("D".into(), GestureAction::SearchTextTab); // Google search in foreground tab
        text.insert("DU".into(), GestureAction::SearchTextBgTab); // Google search in background tab

        let mut image = BTreeMap::new();
        image.insert("D".into(), GestureAction::OpenImageTab);
        image.insert("DU".into(), GestureAction::OpenImageBgTab);

        Self {
            page,
            link,
            text,
            image,
        }
    }
}

pub const DEFAULT_GESTURES_TOML: &str = r#"# Edgey Mouse Gesture Configuration
# Default mappings strictly match the latest official Opera browser.
# Right-click and drag in the given direction(s): U=Up, D=Down, L=Left, R=Right.
# Prefix with "Shift+" for Shift+right-drag gestures.
# Gestures are completely invisible (no trails or popups drawn over pages).
#
# Optional actions you can bind anywhere below:
#   reopen_closed_tab, prev_tab, next_tab, duplicate_tab, copy_link, copy_text

[page]
L = "go_back"
R = "go_forward"
D = "new_tab"
UD = "reload"
DR = "close_tab"
U = "stop"
DL = "minimize_window"

[link]
D = "open_link_tab"
DU = "open_link_bg_tab"
"Shift+D" = "open_link_new_window"

[text]
D = "search_text_tab"
DU = "search_text_bg_tab"

[image]
D = "open_image_tab"
DU = "open_image_bg_tab"
"#;

impl GestureConfig {
    /// Resolves a stroke + context + shift state, falling back from context table to `[page]`.
    pub fn resolve(&self, context: &str, stroke: &str, shift: bool) -> Option<GestureAction> {
        let normalized_stroke = stroke.to_ascii_uppercase();
        let shift_key = if shift {
            Some(format!("Shift+{normalized_stroke}"))
        } else {
            None
        };

        let ctx_map = match context {
            "link" => Some(&self.link),
            "text" => Some(&self.text),
            "image" => Some(&self.image),
            _ => None,
        };

        if let Some(map) = ctx_map {
            if let Some(ref sk) = shift_key {
                if let Some(&action) = map.get(sk) {
                    return Some(action);
                }
            }
            if let Some(&action) = map.get(&normalized_stroke) {
                return Some(action);
            }
        }

        if let Some(ref sk) = shift_key {
            if let Some(&action) = self.page.get(sk) {
                return Some(action);
            }
        }
        self.page.get(&normalized_stroke).copied()
    }

    /// Loads `gestures.toml` from `path`, writing the default Opera config if missing.
    pub fn load_or_create(path: &Path) -> Self {
        if !path.exists() {
            if let Some(parent) = path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let _ = fs::write(path, DEFAULT_GESTURES_TOML);
            return Self::default();
        }

        match fs::read_to_string(path) {
            Ok(contents) => toml::from_str::<Self>(&contents).unwrap_or_else(|err| {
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
            let header = "# Edgey Mouse Gesture Configuration\n\
# Right-click and drag in the given direction(s): U=Up, D=Down, L=Left, R=Right.\n\
# Prefix with \"Shift+\" for Shift+right-drag gestures.\n\n";
            let _ = fs::write(path, format!("{header}{serialized}"));
        }
    }
}

pub fn default_config_dir() -> PathBuf {
    if let Ok(local_app_data) = std::env::var("LOCALAPPDATA") {
        PathBuf::from(local_app_data).join("Edgey")
    } else {
        PathBuf::from("EdgeyData")
    }
}

pub fn default_gestures_path() -> PathBuf {
    default_config_dir().join("gestures.toml")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_opera_page_gestures() {
        let cfg = GestureConfig::default();
        assert_eq!(cfg.resolve("page", "L", false), Some(GestureAction::GoBack));
        assert_eq!(cfg.resolve("page", "R", false), Some(GestureAction::GoForward));
        assert_eq!(cfg.resolve("page", "D", false), Some(GestureAction::NewTab));
        assert_eq!(cfg.resolve("page", "UD", false), Some(GestureAction::Reload));
        assert_eq!(cfg.resolve("page", "DR", false), Some(GestureAction::CloseTab));
        assert_eq!(cfg.resolve("page", "U", false), Some(GestureAction::Stop));
        assert_eq!(
            cfg.resolve("page", "DL", false),
            Some(GestureAction::MinimizeWindow)
        );
        // DU on empty page is not a default Opera reload
        assert_eq!(cfg.resolve("page", "DU", false), None);
    }

    #[test]
    fn default_opera_link_text_image_gestures() {
        let cfg = GestureConfig::default();
        assert_eq!(
            cfg.resolve("link", "D", false),
            Some(GestureAction::OpenLinkTab)
        );
        assert_eq!(
            cfg.resolve("link", "DU", false),
            Some(GestureAction::OpenLinkBgTab)
        );
        assert_eq!(
            cfg.resolve("link", "D", true),
            Some(GestureAction::OpenLinkNewWindow)
        );
        assert_eq!(
            cfg.resolve("text", "D", false),
            Some(GestureAction::SearchTextTab)
        );
        assert_eq!(
            cfg.resolve("text", "DU", false),
            Some(GestureAction::SearchTextBgTab)
        );
        assert_eq!(
            cfg.resolve("image", "D", false),
            Some(GestureAction::OpenImageTab)
        );
        assert_eq!(
            cfg.resolve("image", "DU", false),
            Some(GestureAction::OpenImageBgTab)
        );
    }

    #[test]
    fn fallback_to_page_context() {
        let cfg = GestureConfig::default();
        assert_eq!(cfg.resolve("link", "L", false), Some(GestureAction::GoBack));
        assert_eq!(cfg.resolve("link", "UD", false), Some(GestureAction::Reload));
        assert_eq!(
            cfg.resolve("text", "DR", false),
            Some(GestureAction::CloseTab)
        );
        assert_eq!(
            cfg.resolve("image", "R", false),
            Some(GestureAction::GoForward)
        );
    }

    #[test]
    fn default_toml_round_trip_matches_defaults() {
        let parsed: GestureConfig =
            toml::from_str(DEFAULT_GESTURES_TOML).expect("DEFAULT_GESTURES_TOML must parse");
        assert_eq!(parsed, GestureConfig::default());
    }
}
