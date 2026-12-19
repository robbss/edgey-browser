use serde::Serialize;
use serde_json::Value;
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize)]
pub struct DetectedBrowser {
    pub id: &'static str,
    pub name: &'static str,
    pub bookmarks_path: String,
}

pub fn detect_browsers() -> Vec<DetectedBrowser> {
    let appdata = std::env::var("APPDATA").unwrap_or_default();
    let localappdata = std::env::var("LOCALAPPDATA").unwrap_or_default();

    let candidates = [
        (
            "opera",
            "Opera",
            PathBuf::from(&appdata).join("Opera Software/Opera Stable/Bookmarks"),
        ),
        (
            "opera_gx",
            "Opera GX",
            PathBuf::from(&appdata).join("Opera Software/Opera GX Stable/Bookmarks"),
        ),
        (
            "chrome",
            "Chrome",
            PathBuf::from(&localappdata).join("Google/Chrome/User Data/Default/Bookmarks"),
        ),
        (
            "edge",
            "Microsoft Edge",
            PathBuf::from(&localappdata).join("Microsoft/Edge/User Data/Default/Bookmarks"),
        ),
    ];

    candidates
        .into_iter()
        .filter(|(_, _, p)| p.exists())
        .map(|(id, name, p)| DetectedBrowser {
            id,
            name,
            bookmarks_path: p.to_string_lossy().into_owned(),
        })
        .collect()
}

pub fn find_bookmarks_path(browser_id: &str) -> Option<PathBuf> {
    detect_browsers()
        .into_iter()
        .find(|b| b.id == browser_id)
        .map(|b| PathBuf::from(b.bookmarks_path))
}

/// Recursively parses Chromium/Opera/Edge `Bookmarks` JSON into `(title, url)` pairs.
pub fn parse_chromium_bookmarks_json(json: &str) -> Vec<(String, String)> {
    let Ok(root) = serde_json::from_str::<Value>(json) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if let Some(roots) = root.get("roots").and_then(|v| v.as_object()) {
        for (_key, node) in roots {
            collect_bookmark_nodes(node, &mut out);
        }
    }
    out
}

fn collect_bookmark_nodes(node: &Value, out: &mut Vec<(String, String)>) {
    if let Some(kind) = node.get("type").and_then(|v| v.as_str()) {
        if kind == "url" {
            if let Some(url) = node.get("url").and_then(|v| v.as_str()) {
                let title = node
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or(url)
                    .trim();
                let u = url.trim();
                if u.starts_with("http://") || u.starts_with("https://") {
                    out.push((title.to_string(), u.to_string()));
                }
            }
            return;
        }
    }
    if let Some(children) = node.get("children").and_then(|v| v.as_array()) {
        for child in children {
            collect_bookmark_nodes(child, out);
        }
    }
    // Opera stores nested Speed Dial folders under object fields occasionally
    if let Some(obj) = node.as_object() {
        for (k, v) in obj {
            if k != "children" && v.is_object() {
                collect_bookmark_nodes(v, out);
            }
        }
    }
}

/// Parses RFC-4180 password export CSVs from Opera / Chrome / Edge into `(url, username, password)`.
pub fn parse_passwords_csv(csv: &str) -> Vec<(String, String, String)> {
    let rows = parse_csv_rows(csv);
    let Some(header) = rows.first() else {
        return Vec::new();
    };

    let find_col = |names: &[&str]| -> Option<usize> {
        header.iter().position(|h| {
            let clean = h.trim().trim_start_matches('\u{feff}').to_ascii_lowercase();
            names.iter().any(|n| clean == *n)
        })
    };

    let Some(url_idx) = find_col(&["url", "origin", "website"]) else {
        return Vec::new();
    };
    let Some(user_idx) = find_col(&["username", "user", "login", "email"]) else {
        return Vec::new();
    };
    let Some(pass_idx) = find_col(&["password", "pass"]) else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for row in rows.iter().skip(1) {
        let url = row.get(url_idx).map(|s| s.trim()).unwrap_or("");
        let user = row.get(user_idx).map(|s| s.trim()).unwrap_or("");
        let pass = row.get(pass_idx).map(|s| s.as_str()).unwrap_or("");
        if !url.is_empty() && !pass.is_empty() {
            out.push((url.to_string(), user.to_string(), pass.to_string()));
        }
    }
    out
}

fn parse_csv_rows(input: &str) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut chars = input.chars().peekable();

    while let Some(c) = chars.next() {
        if in_quotes {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    field.push('"');
                    chars.next();
                } else {
                    in_quotes = false;
                }
            } else {
                field.push(c);
            }
        } else {
            match c {
                '"' => in_quotes = true,
                ',' => {
                    row.push(std::mem::take(&mut field));
                }
                '\r' => {
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                    row.push(std::mem::take(&mut field));
                    if row.iter().any(|s| !s.is_empty()) {
                        rows.push(std::mem::take(&mut row));
                    } else {
                        row.clear();
                    }
                }
                '\n' => {
                    row.push(std::mem::take(&mut field));
                    if row.iter().any(|s| !s.is_empty()) {
                        rows.push(std::mem::take(&mut row));
                    } else {
                        row.clear();
                    }
                }
                _ => field.push(c),
            }
        }
    }

    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        if row.iter().any(|s| !s.is_empty()) {
            rows.push(row);
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_opera_and_chrome_bookmarks() {
        let sample = r#"{
            "roots": {
                "bookmark_bar": {
                    "type": "folder",
                    "children": [
                        { "type": "url", "name": "GitHub", "url": "https://github.com" },
                        {
                            "type": "folder",
                            "children": [
                                { "type": "url", "name": "Rust", "url": "https://www.rust-lang.org/" },
                                { "type": "url", "name": "Internal", "url": "opera://settings" }
                            ]
                        }
                    ]
                },
                "custom_root": {
                    "speedDial": {
                        "type": "folder",
                        "children": [
                            { "type": "url", "name": "Opera", "url": "https://opera.com" }
                        ]
                    }
                }
            }
        }"#;
        let parsed = parse_chromium_bookmarks_json(sample);
        assert_eq!(parsed.len(), 3);
        assert!(parsed.contains(&("GitHub".into(), "https://github.com".into())));
        assert!(parsed.contains(&("Rust".into(), "https://www.rust-lang.org/".into())));
        assert!(parsed.contains(&("Opera".into(), "https://opera.com".into())));
    }

    #[test]
    fn parse_passwords_csv_with_quotes() {
        let csv = "name,url,username,password,note\r\n\
                   GitHub,https://github.com/login,robbi,\"p@ss,with\"\"quotes\",dev\r\n\
                   Reddit,https://reddit.com,robbi_dev,simple123,\n";
        let parsed = parse_passwords_csv(csv);
        assert_eq!(parsed.len(), 2);
        assert_eq!(
            parsed[0],
            (
                "https://github.com/login".into(),
                "robbi".into(),
                "p@ss,with\"quotes".into()
            )
        );
        assert_eq!(
            parsed[1],
            ("https://reddit.com".into(), "robbi_dev".into(), "simple123".into())
        );
    }
}
