use crate::gestures::default_config_dir;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordedStep {
    pub action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selector: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// Appends a recorded step while deduplicating redundant click-before-fill, consecutive fills, and duplicate navigates.
pub fn push_recorded_step(steps: &mut Vec<RecordedStep>, step: RecordedStep) {
    if let Some(last) = steps.last_mut() {
        // Clicking an input immediately before filling/selecting it is redundant.
        if (step.action == "fill" || step.action == "select")
            && last.action == "click"
            && last.selector.is_some()
            && last.selector == step.selector
        {
            *last = step;
            return;
        }
        // Consecutive fills on the same selector collapse to the latest text.
        if step.action == "fill"
            && last.action == "fill"
            && last.selector.is_some()
            && last.selector == step.selector
        {
            last.text = step.text;
            if step.label.is_some() {
                last.label = step.label;
            }
            return;
        }
        // Skip duplicate consecutive navigate steps to the same URL.
        if step.action == "navigate" && last.action == "navigate" && last.url == step.url {
            return;
        }
    }
    steps.push(step);
}

/// Formats a recorded flow as a concise, ready-to-paste Claude Code prompt using Edgey MCP `edgey_batch`.
pub fn format_flow_as_claude_prompt(
    name: &str,
    start_url: &str,
    steps: &[RecordedStep],
) -> String {
    let clean_name = name.trim();
    let title = if clean_name.is_empty() {
        "Recorded Flow"
    } else {
        clean_name
    };
    let batch_steps: Vec<serde_json::Value> = steps
        .iter()
        .filter_map(|s| {
            let mut obj = serde_json::Map::new();
            obj.insert("action".into(), serde_json::Value::String(s.action.clone()));
            if let Some(sel) = &s.selector {
                obj.insert("selector".into(), serde_json::Value::String(sel.clone()));
            }
            if let Some(txt) = &s.text {
                obj.insert("text".into(), serde_json::Value::String(txt.clone()));
            }
            if let Some(val) = &s.value {
                obj.insert("value".into(), serde_json::Value::String(val.clone()));
            }
            if let Some(k) = &s.key {
                obj.insert("key".into(), serde_json::Value::String(k.clone()));
            }
            if let Some(u) = &s.url {
                obj.insert("url".into(), serde_json::Value::String(u.clone()));
            }
            Some(serde_json::Value::Object(obj))
        })
        .collect();
    let payload = serde_json::to_string_pretty(&batch_steps).unwrap_or_else(|_| "[]".to_string());
    let start_line = if start_url.trim().is_empty() {
        String::new()
    } else {
        format!("Start by navigating to: {}\n\n", start_url.trim())
    };
    format!(
        "Run the Edgey browser flow \"{title}\" using the Edgey MCP tools.\n{start_line}Execute these steps via `edgey_batch` (with `return_snapshot: true`):\n```json\n{payload}\n```"
    )
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MacroStep {
    SwitchWorkspace {
        workspace: String,
    },
    OpenUrl {
        url: String,
        #[serde(default)]
        background: bool,
    },
    MuteBackgroundTabs,
    MuteAllTabs,
    UnmuteAllTabs,
    ToggleReaderMode,
    PauseAgent,
    ResumeAgent,
    HibernateIdleTabs,
    SetViewport {
        preset: String,
    },
    SetNetwork {
        preset: String,
    },
    RunRecordedFlow {
        flow_name: String,
    },
}

impl MacroStep {
    pub fn short_label(&self) -> String {
        match self {
            MacroStep::SwitchWorkspace { workspace } => format!("Workspace: {workspace}"),
            MacroStep::OpenUrl { url, .. } => format!("Open {url}"),
            MacroStep::MuteBackgroundTabs => "Mute bg tabs".to_string(),
            MacroStep::MuteAllTabs => "Mute all tabs".to_string(),
            MacroStep::UnmuteAllTabs => "Unmute all tabs".to_string(),
            MacroStep::ToggleReaderMode => "Reader mode".to_string(),
            MacroStep::PauseAgent => "Pause agent".to_string(),
            MacroStep::ResumeAgent => "Resume agent".to_string(),
            MacroStep::HibernateIdleTabs => "Hibernate idle".to_string(),
            MacroStep::SetViewport { preset } => format!("Viewport: {preset}"),
            MacroStep::SetNetwork { preset } => format!("Network: {preset}"),
            MacroStep::RunRecordedFlow { flow_name } => format!("Flow: {flow_name}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserMacro {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub gesture: String,
    #[serde(default)]
    pub steps: Vec<MacroStep>,
}

impl BrowserMacro {
    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        if !self.description.trim().is_empty() {
            parts.push(self.description.trim().to_string());
        } else if !self.steps.is_empty() {
            let joined = self
                .steps
                .iter()
                .take(4)
                .map(|s| s.short_label())
                .collect::<Vec<_>>()
                .join(" → ");
            parts.push(joined);
        }
        if !self.gesture.trim().is_empty() {
            parts.push(format!("Gesture: {}", self.gesture.trim()));
        }
        if parts.is_empty() {
            "0 steps".to_string()
        } else {
            parts.join(" · ")
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MacroConfig {
    #[serde(default)]
    pub macros: Vec<BrowserMacro>,
}

impl Default for MacroConfig {
    fn default() -> Self {
        Self {
            macros: vec![
                BrowserMacro {
                    id: "deep-focus".to_string(),
                    name: "Deep Focus".to_string(),
                    description: "Mute all tabs, pause AI Agent, toggle Reader Mode".to_string(),
                    gesture: String::new(),
                    steps: vec![
                        MacroStep::MuteAllTabs,
                        MacroStep::PauseAgent,
                        MacroStep::ToggleReaderMode,
                    ],
                },
                BrowserMacro {
                    id: "cleanup-ram".to_string(),
                    name: "Clean Up & Free RAM".to_string(),
                    description: "Mute background tabs and hibernate idle tabs".to_string(),
                    gesture: String::new(),
                    steps: vec![
                        MacroStep::MuteBackgroundTabs,
                        MacroStep::HibernateIdleTabs,
                    ],
                },
                BrowserMacro {
                    id: "mobile-3g-debug".to_string(),
                    name: "Mobile 3G Debug".to_string(),
                    description: "Switch active tab to iPhone viewport + Fast 3G".to_string(),
                    gesture: String::new(),
                    steps: vec![
                        MacroStep::SetViewport {
                            preset: "iphone".to_string(),
                        },
                        MacroStep::SetNetwork {
                            preset: "fast_3g".to_string(),
                        },
                    ],
                },
            ],
        }
    }
}

impl MacroConfig {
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
            let header = "# Edgey Browser Macros\n# Trigger from Ctrl+K Command Palette, Settings, or optional page gestures.\n\n";
            let _ = fs::write(path, format!("{header}{serialized}"));
        }
    }

    pub fn upsert(&mut self, mut entry: BrowserMacro) {
        let name_clean = entry.name.trim().to_string();
        if name_clean.is_empty() {
            return;
        }
        entry.name = name_clean;
        entry.description = entry.description.trim().to_string();
        entry.gesture = entry.gesture.trim().to_string();
        if entry.id.trim().is_empty() {
            entry.id = slugify_id(&entry.name);
        }
        if let Some(existing) = self.macros.iter_mut().find(|m| m.id == entry.id) {
            *existing = entry;
        } else {
            self.macros.push(entry);
        }
    }

    pub fn delete(&mut self, id: &str) -> bool {
        let before = self.macros.len();
        self.macros.retain(|m| m.id != id);
        self.macros.len() != before
    }

    pub fn find_by_gesture(&self, stroke: &str, shift: bool) -> Option<&BrowserMacro> {
        let norm = stroke.trim().to_ascii_uppercase();
        if norm.is_empty() {
            return None;
        }
        let target = if shift {
            format!("SHIFT+{norm}")
        } else {
            norm
        };
        self.macros
            .iter()
            .find(|m| !m.gesture.trim().is_empty() && m.gesture.trim().to_ascii_uppercase() == target)
    }
}

pub fn default_macros_path() -> PathBuf {
    default_config_dir().join("macros.toml")
}

fn slugify_id(name: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash && !out.is_empty() {
            out.push('-');
            last_dash = true;
        }
    }
    let trimmed = out.trim_end_matches('-').to_string();
    if trimmed.is_empty() {
        "macro".to_string()
    } else {
        trimmed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macro_config_toml_round_trip_and_crud() {
        let mut cfg = MacroConfig::default();
        assert_eq!(cfg.macros.len(), 3);

        let serialized = toml::to_string_pretty(&cfg).unwrap();
        let parsed: MacroConfig = toml::from_str(&serialized).unwrap();
        assert_eq!(parsed, cfg);

        cfg.upsert(BrowserMacro {
            id: String::new(),
            name: "Morning Dev!".to_string(),
            description: "Switch to Work and open local app".to_string(),
            gesture: "Shift+RD".to_string(),
            steps: vec![
                MacroStep::SwitchWorkspace {
                    workspace: "Work".to_string(),
                },
                MacroStep::OpenUrl {
                    url: "http://localhost:3000".to_string(),
                    background: false,
                },
            ],
        });
        assert_eq!(cfg.macros.len(), 4);
        assert_eq!(cfg.macros[3].id, "morning-dev");
        assert!(cfg.find_by_gesture("rd", true).is_some());
        assert!(cfg.find_by_gesture("rd", false).is_none());

        assert!(cfg.delete("morning-dev"));
        assert!(!cfg.delete("does-not-exist"));
        assert_eq!(cfg.macros.len(), 3);
    }

    #[test]
    fn recorded_step_dedup_and_claude_prompt() {
        let mut steps = Vec::new();
        push_recorded_step(
            &mut steps,
            RecordedStep {
                action: "click".into(),
                selector: Some("#search".into()),
                text: None,
                value: None,
                key: None,
                url: None,
                label: Some("Search".into()),
            },
        );
        push_recorded_step(
            &mut steps,
            RecordedStep {
                action: "fill".into(),
                selector: Some("#search".into()),
                text: Some("r".into()),
                value: None,
                key: None,
                url: None,
                label: Some("Search".into()),
            },
        );
        push_recorded_step(
            &mut steps,
            RecordedStep {
                action: "fill".into(),
                selector: Some("#search".into()),
                text: Some("rust".into()),
                value: None,
                key: None,
                url: None,
                label: Some("Search".into()),
            },
        );
        push_recorded_step(
            &mut steps,
            RecordedStep {
                action: "navigate".into(),
                selector: None,
                text: None,
                value: None,
                key: None,
                url: Some("https://example.com/results".into()),
                label: None,
            },
        );
        push_recorded_step(
            &mut steps,
            RecordedStep {
                action: "navigate".into(),
                selector: None,
                text: None,
                value: None,
                key: None,
                url: Some("https://example.com/results".into()),
                label: None,
            },
        );

        assert_eq!(steps.len(), 2);
        assert_eq!(steps[0].action, "fill");
        assert_eq!(steps[0].text.as_deref(), Some("rust"));
        assert_eq!(steps[1].action, "navigate");

        let prompt = format_flow_as_claude_prompt("Search Rust", "https://example.com", &steps);
        assert!(prompt.contains("Search Rust"));
        assert!(prompt.contains("https://example.com"));
        assert!(prompt.contains("edgey_batch"));
        assert!(prompt.contains("#search"));
    }
}
