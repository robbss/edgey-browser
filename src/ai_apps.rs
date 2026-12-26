//! Connects AI apps on this PC to Edgey by adding its MCP server to their settings.
//!
//! The files belong to other programs and may hold comments, so an edit only touches the text of
//! the `edgey` entry, and is dropped if the result would differ from the file in any other way.

use serde::Serialize;
use serde_json::{json, Value};
use std::fs;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::Duration;

const ENTRY: &str = "edgey";

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    ClaudeCode,
    Cursor,
    VsCode,
}

struct App {
    kind: Kind,
    id: &'static str,
    name: &'static str,
    /// What the app calls itself when it connects.
    client: &'static str,
    /// The setting that holds the servers.
    servers: &'static str,
    connected: &'static str,
}

const APPS: &[App] = &[
    App {
        kind: Kind::ClaudeCode,
        id: "claude-code",
        name: "Claude Code",
        client: "claude-code",
        servers: "mcpServers",
        connected: "Claude Code is connected. Start a new session to use Edgey.",
    },
    App {
        kind: Kind::Cursor,
        id: "cursor",
        name: "Cursor",
        client: "cursor-vscode",
        servers: "mcpServers",
        connected: "Cursor is connected. It may ask you to allow Edgey first.",
    },
    App {
        kind: Kind::VsCode,
        id: "vscode",
        name: "VS Code",
        client: "Visual Studio Code",
        servers: "servers",
        connected: "VS Code is connected. It may ask you to allow Edgey first.",
    },
];

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Link {
    Off,
    On,
    /// The app starts another copy of Edgey, such as one that has moved.
    OtherCopy,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AiApp {
    pub id: &'static str,
    pub name: &'static str,
    pub link: Link,
    pub in_use: bool,
}

/// The folders to look in.
struct Places {
    home: PathBuf,
    roaming: PathBuf,
    local: PathBuf,
    programs: PathBuf,
    claude: Option<PathBuf>,
}

impl Places {
    fn on_this_pc() -> Self {
        let dir = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
        Places {
            home: dir("USERPROFILE").unwrap_or_default(),
            roaming: dir("APPDATA").unwrap_or_default(),
            local: dir("LOCALAPPDATA").unwrap_or_default(),
            programs: dir("ProgramFiles").unwrap_or_default(),
            claude: dir("CLAUDE_CONFIG_DIR"),
        }
    }

    fn settings(&self, kind: Kind) -> PathBuf {
        match kind {
            Kind::ClaudeCode => self.claude.as_ref().unwrap_or(&self.home).join(".claude.json"),
            Kind::Cursor => self.home.join(".cursor").join("mcp.json"),
            Kind::VsCode => self.roaming.join("Code").join("User").join("mcp.json"),
        }
    }

    fn has(&self, kind: Kind) -> bool {
        match kind {
            Kind::ClaudeCode => {
                self.settings(kind).is_file() || self.home.join(r".local\bin\claude.exe").is_file()
            }
            Kind::Cursor => {
                self.local.join(r"Programs\cursor\Cursor.exe").is_file()
                    || self.programs.join(r"cursor\Cursor.exe").is_file()
            }
            Kind::VsCode => {
                self.local.join(r"Programs\Microsoft VS Code\Code.exe").is_file()
                    || self.programs.join(r"Microsoft VS Code\Code.exe").is_file()
            }
        }
    }
}

fn this_exe() -> String {
    std::env::current_exe()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|_| "edgey.exe".to_string())
}

/// The setup for an app that Edgey can't connect itself.
pub fn setup_for_other_apps() -> String {
    let setup = json!({ "mcpServers": { ENTRY: { "command": this_exe(), "args": ["--mcp"] } } });
    serde_json::to_string_pretty(&setup).unwrap_or_default()
}

/// The apps on this PC. `clients` are the names of those that use Edgey right now.
pub fn list(clients: &[String]) -> Vec<AiApp> {
    let places = Places::on_this_pc();
    let exe = this_exe();
    APPS.iter()
        .filter(|app| places.has(app.kind))
        .map(|app| AiApp {
            id: app.id,
            name: app.name,
            link: link_state(app, &places, &exe),
            in_use: clients.iter().any(|c| c == app.client),
        })
        .collect()
}

/// The name of an app that uses Edgey, for telling the user who asks.
pub fn name_of(client: Option<&str>) -> String {
    let client = client.map(str::trim).filter(|c| !c.is_empty());
    let known = APPS.iter().find(|a| Some(a.client) == client).map(|a| a.name);
    known.or(client).unwrap_or("An AI app").to_string()
}

/// The names of connected apps that are not in the list.
pub fn other_clients(clients: &[String]) -> Vec<String> {
    let mut names: Vec<String> =
        clients.iter().filter(|c| !APPS.iter().any(|a| a.client == c.as_str())).cloned().collect();
    names.sort();
    names.dedup();
    names
}

fn link_state(app: &App, places: &Places, exe: &str) -> Link {
    let entry = fs::read_to_string(places.settings(app.kind))
        .ok()
        .and_then(|text| parse(&text))
        .and_then(|root| root.get(app.servers)?.get(ENTRY).cloned());
    match entry {
        None => Link::Off,
        Some(e) if e["command"].as_str().is_some_and(|c| c.eq_ignore_ascii_case(exe)) => Link::On,
        Some(_) => Link::OtherCopy,
    }
}

/// Connects or disconnects the app and returns what to tell the user.
pub fn set_connected(id: &str, on: bool) -> Result<String, String> {
    let app = APPS.iter().find(|a| a.id == id).ok_or("Unknown app.")?;
    change(app, &Places::on_this_pc(), on.then(this_exe).as_deref())?;
    Ok(if on { app.connected.to_string() } else { format!("{} is disconnected.", app.name) })
}

fn change(app: &App, places: &Places, exe: Option<&str>) -> Result<(), String> {
    let path = places.settings(app.kind);
    let _lock = match app.kind {
        Kind::ClaudeCode => Some(FolderLock::take(&path)?),
        _ => None,
    };
    let old = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("Couldn't read {}: {e}", path.display())),
    };
    let new = edited(app, &old, exe)
        .ok_or_else(|| format!("{}'s settings file has a mistake in it, so nothing was changed: {}", app.name, path.display()))?;
    if new == old {
        return Ok(());
    }
    replace_file(&path, &new).map_err(|e| format!("Couldn't save {}: {e}", path.display()))
}

/// The settings with Edgey added, or removed if `exe` is `None`.
fn edited(app: &App, old: &str, exe: Option<&str>) -> Option<String> {
    let mut want = parse(old)?;
    let mut text = old.to_string();

    // Edgey used to give a command that connected Claude Code in one folder only.
    let projects: Vec<String> = match (app.kind, want["projects"].as_object()) {
        (Kind::ClaudeCode, Some(p)) => p
            .iter()
            .filter(|(_, v)| v["mcpServers"].get(ENTRY).is_some())
            .map(|(k, _)| k.clone())
            .collect(),
        _ => Vec::new(),
    };
    for project in &projects {
        text = remove(&text, &["projects", project, "mcpServers", ENTRY])?;
        want["projects"][project]["mcpServers"].as_object_mut()?.remove(ENTRY);
    }

    if let Some(exe) = exe {
        let mut entry = json!({ "command": exe, "args": ["--mcp"] });
        if app.kind != Kind::Cursor {
            entry["type"] = "stdio".into();
        }
        text = set(&text, app.servers, &entry)?;
        want[app.servers][ENTRY] = entry;
    } else if want.get(app.servers).and_then(|s| s.get(ENTRY)).is_some() {
        text = remove(&text, &[app.servers, ENTRY])?;
        want[app.servers].as_object_mut()?.remove(ENTRY);
    }
    (parse(&text)? == want).then_some(text)
}

/// Swaps the file in one step. If that fails, the old one is still there.
fn replace_file(path: &Path, text: &str) -> std::io::Result<()> {
    // Follow a link, so that the file it points to changes and not the link.
    let path = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".edgey-{}.tmp", std::process::id()));
    let tmp = path.with_file_name(name);
    let mut result = fs::write(&tmp, text);
    if result.is_ok() {
        for _ in 0..10 {
            result = fs::rename(&tmp, &path);
            if result.is_ok() {
                return Ok(());
            }
            // The app may be reading it.
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    let _ = fs::remove_file(&tmp);
    result
}

/// The lock Claude Code takes to save its settings: a folder next to the file.
struct FolderLock(PathBuf);

impl FolderLock {
    fn take(file: &Path) -> Result<Self, String> {
        let mut name = file.as_os_str().to_os_string();
        name.push(".lock");
        let lock = PathBuf::from(name);
        for _ in 0..60 {
            match fs::create_dir(&lock) {
                Ok(()) => return Ok(FolderLock(lock)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    // Claude Code also counts a lock this old as left behind.
                    let old = fs::metadata(&lock)
                        .and_then(|m| m.modified())
                        .is_ok_and(|t| t.elapsed().is_ok_and(|age| age > Duration::from_secs(10)));
                    if old {
                        let _ = fs::remove_dir(&lock);
                    }
                }
                // Windows reports this for a folder that is just being removed.
                Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {}
                Err(e) => return Err(format!("Couldn't open Claude Code's settings: {e}")),
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Err("Claude Code is busy saving its settings. Try again.".to_string())
    }
}

impl Drop for FolderLock {
    fn drop(&mut self) {
        let _ = fs::remove_dir(&self.0);
    }
}

// --- Editing JSON as text ---

/// Reads JSON that may have comments and trailing commas. An empty file is an empty object.
fn parse(text: &str) -> Option<Value> {
    let b = text.strip_prefix('\u{feff}').unwrap_or(text).as_bytes();
    let mut plain: Vec<u8> = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let next = skip_space(b, i);
        if next > i {
            plain.push(b' ');
            i = next;
        } else if b[i] == b'"' {
            let end = skip_string(b, i)?;
            plain.extend_from_slice(&b[i..end]);
            i = end;
        } else {
            if matches!(b[i], b'}' | b']') {
                let last = plain.iter().rposition(|c| *c != b' ');
                if let Some(at) = last.filter(|at| plain[*at] == b',') {
                    plain.truncate(at);
                }
            }
            plain.push(b[i]);
            i += 1;
        }
    }
    if plain.iter().all(|c| *c == b' ') {
        return Some(json!({}));
    }
    serde_json::from_slice::<Value>(&plain).ok().filter(Value::is_object)
}

/// Skips white space and comments.
fn skip_space(b: &[u8], mut i: usize) -> usize {
    while i < b.len() {
        if b[i].is_ascii_whitespace() {
            i += 1;
        } else if b[i..].starts_with(b"//") {
            i += b[i..].iter().position(|c| *c == b'\n').unwrap_or(b.len() - i);
        } else if b[i..].starts_with(b"/*") {
            i = b[i + 2..].windows(2).position(|w| w == b"*/").map_or(b.len(), |n| i + n + 4);
        } else {
            break;
        }
    }
    i
}

fn skip_string(b: &[u8], start: usize) -> Option<usize> {
    let mut i = start + 1;
    while i < b.len() {
        match b[i] {
            b'\\' => i += 2,
            b'"' => return Some(i + 1),
            _ => i += 1,
        }
    }
    None
}

fn skip_value(b: &[u8], start: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut i = start;
    loop {
        match *b.get(i)? {
            b'"' => i = skip_string(b, i)?,
            b'{' | b'[' => {
                depth += 1;
                i += 1;
            }
            b'}' | b']' => {
                depth = depth.checked_sub(1)?;
                i += 1;
            }
            _ if depth > 0 => i = skip_space(b, i).max(i + 1),
            _ => {
                let end = |c: &u8| c.is_ascii_whitespace() || b",}]/".contains(c);
                return Some(i + b[i..].iter().position(end).unwrap_or(b.len() - i)).filter(|e| *e > start);
            }
        }
        if depth == 0 {
            return Some(i);
        }
    }
}

struct Member {
    key: String,
    start: usize,
    value: Range<usize>,
}

/// The members of the object that opens at `open`, and where it closes.
fn members(b: &[u8], open: usize) -> Option<(Vec<Member>, usize)> {
    if b.get(open) != Some(&b'{') {
        return None;
    }
    let mut found = Vec::new();
    let mut i = open + 1;
    loop {
        i = skip_space(b, i);
        match *b.get(i)? {
            b'}' => return Some((found, i)),
            b',' => i += 1,
            b'"' => {
                let start = i;
                let key_end = skip_string(b, i)?;
                let key = serde_json::from_slice(&b[start..key_end]).ok()?;
                let colon = skip_space(b, key_end);
                if b.get(colon) != Some(&b':') {
                    return None;
                }
                let value = skip_space(b, colon + 1);
                i = skip_value(b, value)?;
                found.push(Member { key, start, value: value..i });
            }
            _ => return None,
        }
    }
}

fn root(text: &str) -> usize {
    let start = if text.starts_with('\u{feff}') { 3 } else { 0 };
    skip_space(text.as_bytes(), start)
}

/// The white space in front of `at` on its line, if there is nothing else.
fn indent(text: &str, at: usize) -> Option<&str> {
    let line = text[..at].rfind('\n').map(|n| n + 1)?;
    let lead = &text[line..at];
    lead.bytes().all(|c| c == b' ' || c == b'\t').then_some(lead)
}

/// Adds or replaces `servers.edgey`.
fn set(text: &str, servers: &str, entry: &Value) -> Option<String> {
    let mut text = text.to_string();
    if text.as_bytes().get(root(&text)).is_none() {
        text.push_str("{\n}\n");
    }
    let top = root(&text);
    let (list, _) = members(text.as_bytes(), top)?;
    let unit = list.first().and_then(|m| indent(&text, m.start)).filter(|s| !s.is_empty()).unwrap_or("  ").to_string();
    if let Some(m) = list.iter().find(|m| m.key == servers) {
        put(&text, m.value.start, &unit, &unit, ENTRY, entry)
    } else {
        put(&text, top, "", &unit, servers, &json!({ ENTRY: entry }))
    }
}

/// Adds or replaces a member of the object that opens at `open`, whose line is indented by `outer`.
fn put(text: &str, open: usize, outer: &str, unit: &str, key: &str, value: &Value) -> Option<String> {
    let (list, close) = members(text.as_bytes(), open)?;
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let inner = format!("{outer}{unit}");
    let pretty = serde_json::to_string_pretty(value).ok()?;
    let mut lines = pretty.lines();
    let mut block = lines.next()?.to_string();
    for line in lines {
        let body = line.trim_start();
        block.push_str(newline);
        block.push_str(&inner);
        block.push_str(&unit.repeat((line.len() - body.len()) / 2));
        block.push_str(body);
    }
    if let Some(m) = list.iter().find(|m| m.key == key) {
        return Some(format!("{}{block}{}", &text[..m.value.start], &text[m.value.end..]));
    }
    let key = serde_json::to_string(key).ok()?;
    Some(match list.last() {
        Some(last) => {
            let at = last.value.end;
            format!("{},{newline}{inner}{key}: {block}{}", &text[..at], &text[at..])
        }
        // Keeps a comment that is the only thing in the object.
        None => {
            let body = text[..close].trim_end();
            format!("{body}{newline}{inner}{key}: {block}{newline}{outer}{}", &text[close..])
        }
    })
}

/// Removes the member that the path leads to.
fn remove(text: &str, path: &[&str]) -> Option<String> {
    let b = text.as_bytes();
    let (last, parents) = path.split_last()?;
    let mut open = root(text);
    for key in parents {
        open = members(b, open)?.0.into_iter().find(|m| m.key == *key)?.value.start;
    }
    let (list, close) = members(b, open)?;
    let at = list.iter().position(|m| m.key == *last)?;
    let cut = if let Some(next) = list.get(at + 1) {
        list[at].start..next.start
    } else if at > 0 {
        list[at - 1].value.end..list[at].value.end
    } else {
        open + 1..close
    };
    Some(format!("{}{}", &text[..cut.start], &text[cut.end..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXE: &str = r"C:\Edgey\edgey.exe";

    fn app(kind: Kind) -> &'static App {
        APPS.iter().find(|a| a.kind == kind).unwrap()
    }

    #[test]
    fn adds_edgey_and_takes_it_out_again() {
        for kind in [Kind::ClaudeCode, Kind::Cursor, Kind::VsCode] {
            let a = app(kind);
            for old in [
                "",
                "{}",
                "{ }\n",
                "{\n  \"theme\": \"dark\",\n  \"n\": 1.50\n}\n",
                "{\"a\":{\"mcpServers\":{\"edgey\":1}},\"b\":[1,{\"c\":\"}\\\"\"}]}",
                "\u{feff}{\r\n\t\"z\": null\r\n}",
            ] {
                let on = edited(a, old, Some(EXE)).unwrap_or_else(|| panic!("{old:?}"));
                assert_eq!(parse(&on).unwrap()[a.servers][ENTRY]["command"], EXE);
                assert_eq!(edited(a, &on, Some(EXE)).unwrap(), on, "a second time changes nothing");
                let off = edited(a, &on, None).unwrap();
                assert!(parse(&off).unwrap()[a.servers].get(ENTRY).is_none());
            }
        }
    }

    #[test]
    fn leaves_the_rest_of_the_file_alone() {
        let old = "{\n\t// my servers\n\t\"servers\": {\n\t\t\"one\": { \"url\": \"https://x/\" }, // keep, {this}\n\t},\n\t/* \"servers\": */ \"inputs\": [],\n}\n";
        let on = edited(app(Kind::VsCode), old, Some(EXE)).unwrap();
        assert_eq!(
            on,
            old.replace(
                "\"https://x/\" }",
                "\"https://x/\" },\n\t\t\"edgey\": {\n\t\t\t\"args\": [\n\t\t\t\t\"--mcp\"\n\t\t\t],\n\t\t\t\"command\": \"C:\\\\Edgey\\\\edgey.exe\",\n\t\t\t\"type\": \"stdio\"\n\t\t}"
            )
        );
        assert_eq!(edited(app(Kind::VsCode), &on, None).unwrap(), old);
    }

    #[test]
    fn replaces_connections_that_only_worked_in_one_folder() {
        let old = r#"{"projects":{"C:/a":{"mcpServers":{"edgey":{"command":"old"},"ado":{}}},"C:/b":{"mcpServers":{"edgey":{}}},"C:/c":{}}}"#;
        let on = parse(&edited(app(Kind::ClaudeCode), old, Some(EXE)).unwrap()).unwrap();
        assert_eq!(on["projects"], json!({"C:/a":{"mcpServers":{"ado":{}}},"C:/b":{"mcpServers":{}},"C:/c":{}}));
        assert_eq!(on["mcpServers"][ENTRY]["command"], EXE);
    }

    #[test]
    fn refuses_a_file_it_cannot_read() {
        for bad in ["{", "[]", "{\"a\":}", "{\"mcpServers\":[]}", "{\"mcpServers\":null}", "{\"a\":\"x}", "/* {", "{} {}"] {
            assert_eq!(edited(app(Kind::Cursor), bad, Some(EXE)), None, "{bad}");
        }
    }

    #[test]
    fn connects_through_the_files_the_apps_use() {
        let base = std::env::temp_dir().join(format!("edgey-ai-apps-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let places = Places {
            home: base.join("home"),
            roaming: base.join("roaming"),
            local: base.join("local"),
            programs: base.join("programs"),
            claude: None,
        };
        fs::create_dir_all(&places.home).unwrap();
        assert!(!places.has(Kind::ClaudeCode));
        fs::write(places.settings(Kind::ClaudeCode), "{\"numStartups\": 3}").unwrap();
        assert!(places.has(Kind::ClaudeCode));
        for a in APPS {
            assert_eq!(link_state(a, &places, EXE), Link::Off);
            change(a, &places, Some(r"D:\old\edgey.exe")).unwrap();
            assert_eq!(link_state(a, &places, EXE), Link::OtherCopy);
            change(a, &places, Some(EXE)).unwrap();
            assert_eq!(link_state(a, &places, EXE), Link::On);
            change(a, &places, None).unwrap();
            assert_eq!(link_state(a, &places, EXE), Link::Off);
        }
        let left: Vec<_> = fs::read_dir(&places.home).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(left.len(), 2, "only the settings are left: {left:?}");
        fs::remove_dir_all(&base).unwrap();
    }
}
