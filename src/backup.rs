use crate::config::Config;
use crate::gestures::GestureConfig;
use crate::macros::MacroConfig;
use crate::storage::{
    BookmarkEntry, RecordedFlow, SearchKeyword, SitePref, SpeedDialTile, WorkspaceEntry,
};
use serde::{Deserialize, Serialize};

pub const BACKUP_FORMAT_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupBundle {
    pub version: u32,
    pub exported_at: i64,
    pub edgey_version: String,
    pub config: Config,
    pub gestures: GestureConfig,
    pub macros: MacroConfig,
    #[serde(default)]
    pub bookmarks: Vec<BookmarkEntry>,
    #[serde(default)]
    pub speed_dial: Vec<SpeedDialTile>,
    #[serde(default)]
    pub search_keywords: Vec<SearchKeyword>,
    #[serde(default)]
    pub workspaces: Vec<WorkspaceEntry>,
    #[serde(default)]
    pub site_prefs: Vec<SitePref>,
    #[serde(default)]
    pub zapper_rules: Vec<String>,
    #[serde(default)]
    pub recorded_flows: Vec<RecordedFlow>,
}

pub fn serialize_backup(bundle: &BackupBundle) -> Result<String, String> {
    serde_json::to_string_pretty(bundle).map_err(|e| format!("Failed to serialize backup: {e}"))
}

pub fn parse_backup(raw: &str) -> Result<BackupBundle, String> {
    let bundle: BackupBundle =
        serde_json::from_str(raw).map_err(|e| format!("Invalid backup file: {e}"))?;
    if bundle.version != BACKUP_FORMAT_VERSION {
        return Err(format!(
            "Unsupported backup version {} (expected {BACKUP_FORMAT_VERSION})",
            bundle.version
        ));
    }
    Ok(bundle)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backup_bundle_round_trip_and_version_check() {
        let bundle = BackupBundle {
            version: BACKUP_FORMAT_VERSION,
            exported_at: 1_700_000_000,
            edgey_version: "1.1.4".to_string(),
            config: Config::default(),
            gestures: GestureConfig::default(),
            macros: MacroConfig::default(),
            bookmarks: vec![BookmarkEntry {
                url: "https://example.com".to_string(),
                title: "Example".to_string(),
                folder: "Dev".to_string(),
                created_at: 1_700_000_000,
            }],
            speed_dial: vec![SpeedDialTile {
                id: 1,
                title: "GitHub".to_string(),
                url: "https://github.com".to_string(),
                badge: "GH".to_string(),
                position: 0,
                favicon_data: String::new(),
                folder_name: String::new(),
            }],
            search_keywords: vec![SearchKeyword {
                keyword: "rs".to_string(),
                name: "Rust Docs".to_string(),
                url_template: "https://doc.rust-lang.org/std/?search={query}".to_string(),
            }],
            workspaces: vec![WorkspaceEntry {
                id: 1,
                name: "Main".to_string(),
                position: 0,
                isolated: false,
            }],
            site_prefs: vec![SitePref {
                host: "example.com".to_string(),
                zoom_factor: 1.25,
                custom_css: "body { color: white; }".to_string(),
                auto_dark: false,
                disable_js: false,
            }],
            zapper_rules: vec!["example.com##.banner".to_string()],
            recorded_flows: vec![],
        };

        let json = serialize_backup(&bundle).unwrap();
        let parsed = parse_backup(&json).unwrap();
        assert_eq!(parsed.version, BACKUP_FORMAT_VERSION);
        assert_eq!(parsed.bookmarks.len(), 1);
        assert_eq!(parsed.speed_dial[0].url, "https://github.com");
        assert_eq!(parsed.search_keywords[0].keyword, "rs");
        assert_eq!(parsed.zapper_rules, vec!["example.com##.banner"]);

        let bad_version = json.replace("\"version\": 1", "\"version\": 99");
        assert!(parse_backup(&bad_version).is_err());
    }
}
