use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_CLOSED_TABS: usize = 100;

/// Speed Dial tiles (title, address, badge) in a new profile.
pub const DEFAULT_SPEED_DIAL: [(&str, &str, &str); 8] = [
    ("Google", "https://www.google.com", "G"),
    ("YouTube", "https://www.youtube.com", "YT"),
    ("GitHub", "https://github.com", "GH"),
    ("Reddit", "https://www.reddit.com", "R"),
    ("Hacker News", "https://news.ycombinator.com", "HN"),
    ("Wikipedia", "https://en.wikipedia.org", "W"),
    ("crates.io", "https://crates.io", "CR"),
    ("Rust Docs", "https://doc.rust-lang.org/std/", "RS"),
];

/// Search keywords (keyword, name, address) in a new profile.
pub const DEFAULT_KEYWORDS: [(&str, &str, &str); 4] = [
    ("g", "Google", "https://www.google.com/search?q={query}"),
    ("yt", "YouTube", "https://www.youtube.com/results?search_query={query}"),
    ("w", "Wikipedia", "https://en.wikipedia.org/wiki/Special:Search?search={query}"),
    ("gh", "GitHub", "https://github.com/search?q={query}"),
];
const SCHEMA_VERSION: i32 = 11;

enum BgDbOp {
    RecordVisit {
        url: String,
        title: String,
    },
    RecordPageText {
        url: String,
        title: String,
        body_text: String,
    },
    UpsertHostFavicon {
        host: String,
        data_uri: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageTextHit {
    pub url: String,
    pub title: String,
    pub snippet: String,
    pub indexed_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub url: String,
    pub title: String,
    pub visit_count: i64,
    pub last_visited: i64,
}

/// A page saved for later, without its content.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ArticleEntry {
    pub url: String,
    pub title: String,
    pub site: String,
    /// Estimated reading time.
    pub minutes: i64,
    pub saved_at: i64,
    pub read: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BookmarkEntry {
    pub url: String,
    pub title: String,
    pub folder: String,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpeedDialTile {
    pub id: i64,
    pub title: String,
    pub url: String,
    pub badge: String,
    pub position: i64,
    pub favicon_data: String,
    pub folder_name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SitePref {
    pub host: String,
    pub zoom_factor: f64,
    pub custom_css: String,
    pub auto_dark: bool,
    pub disable_js: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchKeyword {
    pub keyword: String,
    pub name: String,
    pub url_template: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedSessionTab {
    pub url: String,
    pub title: String,
    pub is_active: bool,
    pub is_pinned: bool,
    pub workspace_id: i64,
    pub group_id: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TabGroup {
    pub id: i64,
    pub name: String,
    pub color: String,
    pub collapsed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceEntry {
    pub id: i64,
    pub name: String,
    pub position: i64,
    #[serde(default)]
    pub isolated: bool,
}

impl WorkspaceEntry {
    pub fn webview_profile_name(&self) -> Option<String> {
        if self.isolated {
            Some(format!("ws-{}", self.id))
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordedFlow {
    pub id: i64,
    pub name: String,
    pub start_url: String,
    pub steps_json: String,
    pub step_count: usize,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClosedTabEntry {
    pub url: String,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultRecord {
    pub id: i64,
    pub origin: String,
    pub username: String,
    pub password_nonce: Vec<u8>,
    pub password_ct: Vec<u8>,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadHistoryRecord {
    pub id: i64,
    pub filename: String,
    pub path: String,
    pub source_url: String,
    pub total_bytes: u64,
    pub received_bytes: u64,
    pub status: String,
    pub is_torrent: bool,
    pub started_at: i64,
    pub completed_at: i64,
}

pub struct NewDownloadHistory<'a> {
    pub filename: &'a str,
    pub path: &'a str,
    pub source_url: &'a str,
    pub total_bytes: u64,
    pub received_bytes: u64,
    pub status: &'a str,
    pub is_torrent: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowPlacement {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub maximized: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedSessionWindow {
    pub window_id: String,
    pub active_workspace_id: i64,
    pub placement: WindowPlacement,
}

pub struct Storage {
    conn: Connection,
    bg_tx: Option<std::sync::mpsc::Sender<BgDbOp>>,
}

fn spawn_bg_db_writer(db_path: &Path) -> Option<std::sync::mpsc::Sender<BgDbOp>> {
    let path = db_path.to_path_buf();
    let (tx, rx) = std::sync::mpsc::channel::<BgDbOp>();
    let spawned = std::thread::Builder::new()
        .name("edgey-db-writer".to_string())
        .spawn(move || {
            let Ok(conn) = Connection::open(&path) else {
                return;
            };
            let _ = conn.execute_batch(
                "PRAGMA busy_timeout = 5000; PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA foreign_keys = ON; PRAGMA temp_store = MEMORY;",
            );
            while let Ok(op) = rx.recv() {
                match op {
                    BgDbOp::RecordVisit { url, title } => {
                        record_visit_on_conn(&conn, &url, &title);
                    }
                    BgDbOp::RecordPageText {
                        url,
                        title,
                        body_text,
                    } => {
                        upsert_page_text_on_conn(&conn, &url, &title, &body_text);
                    }
                    BgDbOp::UpsertHostFavicon { host, data_uri } => {
                        upsert_host_favicon_on_conn(&conn, &host, &data_uri);
                    }
                }
            }
        });
    if spawned.is_ok() {
        Some(tx)
    } else {
        None
    }
}

fn record_visit_on_conn(conn: &Connection, url: &str, title: &str) {
    if !is_trackable_url(url) {
        return;
    }
    let now = unix_now();
    let clean_title = if title.trim().is_empty() {
        url.trim()
    } else {
        title.trim()
    };
    let _ = conn.execute(
        r#"
        INSERT INTO history (url, title, visit_count, last_visited)
        VALUES (?1, ?2, 1, ?3)
        ON CONFLICT(url) DO UPDATE SET
            title = CASE WHEN length(excluded.title) > 0 THEN excluded.title ELSE history.title END,
            visit_count = history.visit_count + 1,
            last_visited = excluded.last_visited
        "#,
        params![url.trim(), clean_title, now],
    );
}

fn upsert_page_text_on_conn(conn: &Connection, url: &str, title: &str, body_text: &str) {
    let clean_url = url.trim();
    if !is_trackable_url(clean_url) {
        return;
    }
    let collapsed: String = body_text
        .split_whitespace()
        .collect::<Vec<&str>>()
        .join(" ");
    if collapsed.chars().count() < 40 {
        return;
    }
    let clipped: String = collapsed.chars().take(12_000).collect();
    let clean_title = if title.trim().is_empty() {
        clean_url
    } else {
        title.trim()
    };
    let now = unix_now();
    let _ = conn.execute(
        r#"
        INSERT INTO history_pages (url, title, body_text, indexed_at)
        VALUES (?1, ?2, ?3, ?4)
        ON CONFLICT(url) DO UPDATE SET
            title = excluded.title,
            body_text = excluded.body_text,
            indexed_at = excluded.indexed_at
        "#,
        params![clean_url, clean_title, clipped, now],
    );
    let _ = conn.execute(
        "DELETE FROM history_pages WHERE id NOT IN (SELECT id FROM history_pages ORDER BY indexed_at DESC LIMIT 3000)",
        [],
    );
}

fn upsert_host_favicon_on_conn(conn: &Connection, host: &str, data_uri: &str) {
    let h = host.trim().to_ascii_lowercase();
    if h.is_empty() || !data_uri.starts_with("data:image/") {
        return;
    }
    let _ = conn.execute(
        "INSERT OR REPLACE INTO host_favicons (host, data_uri, updated_at) VALUES (?1, ?2, ?3)",
        params![h, data_uri, unix_now()],
    );
}

impl Storage {
    pub fn open(path: &Path) -> rusqlite::Result<Self> {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let conn = Connection::open(path)?;
        let storage = Self {
            conn,
            bg_tx: None,
        };
        storage.init()?;
        let bg_tx = spawn_bg_db_writer(path);
        Ok(Self {
            conn: storage.conn,
            bg_tx,
        })
    }

    /// A second connection to a database that `open` has already prepared.
    pub fn open_existing(path: &Path) -> rusqlite::Result<Self> {
        let conn = Connection::open_with_flags(
            path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.execute_batch("PRAGMA busy_timeout = 5000; PRAGMA synchronous = NORMAL;")?;
        Ok(Self { conn, bg_tx: None })
    }

    /// For `sync`, which has to tell a read error from an empty table.
    pub(crate) fn conn(&self) -> &Connection {
        &self.conn
    }

    #[cfg(test)]
    pub fn open_in_memory() -> rusqlite::Result<Self> {
        let conn = Connection::open_in_memory()?;
        let storage = Self { conn, bg_tx: None };
        storage.init()?;
        Ok(storage)
    }

    fn init(&self) -> rusqlite::Result<()> {
        self.conn.execute_batch(
            r#"
            PRAGMA busy_timeout = 5000;
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;
            PRAGMA foreign_keys = ON;
            PRAGMA temp_store = MEMORY;
            PRAGMA cache_size = -16000;
            "#,
        )?;
        let user_ver: i32 = self
            .conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap_or(0);
        if user_ver == SCHEMA_VERSION {
            return Ok(());
        }
        self.conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS meta (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS history (
                id INTEGER PRIMARY KEY,
                url TEXT NOT NULL UNIQUE,
                title TEXT NOT NULL,
                visit_count INTEGER NOT NULL DEFAULT 1,
                last_visited INTEGER NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_history_complete
                ON history(url, visit_count, last_visited);

            CREATE VIRTUAL TABLE IF NOT EXISTS history_fts USING fts5(
                url,
                title,
                content='history',
                content_rowid='id'
            );

            CREATE TRIGGER IF NOT EXISTS history_ai AFTER INSERT ON history BEGIN
                INSERT INTO history_fts(rowid, url, title) VALUES (new.id, new.url, new.title);
            END;
            CREATE TRIGGER IF NOT EXISTS history_ad AFTER DELETE ON history BEGIN
                INSERT INTO history_fts(history_fts, rowid, url, title) VALUES('delete', old.id, old.url, old.title);
            END;
            CREATE TRIGGER IF NOT EXISTS history_au AFTER UPDATE ON history BEGIN
                INSERT INTO history_fts(history_fts, rowid, url, title) VALUES('delete', old.id, old.url, old.title);
                INSERT INTO history_fts(rowid, url, title) VALUES (new.id, new.url, new.title);
            END;

            CREATE TABLE IF NOT EXISTS articles (
                id INTEGER PRIMARY KEY,
                url TEXT NOT NULL UNIQUE,
                title TEXT NOT NULL,
                site TEXT NOT NULL,
                minutes INTEGER NOT NULL,
                saved_at INTEGER NOT NULL,
                is_read INTEGER NOT NULL DEFAULT 0,
                body_text TEXT NOT NULL,
                html TEXT NOT NULL,
                images TEXT NOT NULL
            );
            CREATE VIRTUAL TABLE IF NOT EXISTS articles_fts USING fts5(
                url,
                title,
                body_text,
                content='articles',
                content_rowid='id'
            );
            CREATE TRIGGER IF NOT EXISTS articles_ai AFTER INSERT ON articles BEGIN
                INSERT INTO articles_fts(rowid, url, title, body_text) VALUES (new.id, new.url, new.title, new.body_text);
            END;
            CREATE TRIGGER IF NOT EXISTS articles_ad AFTER DELETE ON articles BEGIN
                INSERT INTO articles_fts(articles_fts, rowid, url, title, body_text) VALUES('delete', old.id, old.url, old.title, old.body_text);
            END;

            CREATE TABLE IF NOT EXISTS history_pages (
                id INTEGER PRIMARY KEY,
                url TEXT NOT NULL UNIQUE,
                title TEXT NOT NULL,
                body_text TEXT NOT NULL,
                indexed_at INTEGER NOT NULL
            );

            CREATE VIRTUAL TABLE IF NOT EXISTS history_pages_fts USING fts5(
                url,
                title,
                body_text,
                content='history_pages',
                content_rowid='id',
                tokenize='unicode61 remove_diacritics 2'
            );

            CREATE TRIGGER IF NOT EXISTS history_pages_ai AFTER INSERT ON history_pages BEGIN
                INSERT INTO history_pages_fts(rowid, url, title, body_text) VALUES (new.id, new.url, new.title, new.body_text);
            END;
            CREATE TRIGGER IF NOT EXISTS history_pages_ad AFTER DELETE ON history_pages BEGIN
                INSERT INTO history_pages_fts(history_pages_fts, rowid, url, title, body_text) VALUES('delete', old.id, old.url, old.title, old.body_text);
            END;
            CREATE TRIGGER IF NOT EXISTS history_pages_au AFTER UPDATE ON history_pages BEGIN
                INSERT INTO history_pages_fts(history_pages_fts, rowid, url, title, body_text) VALUES('delete', old.id, old.url, old.title, old.body_text);
                INSERT INTO history_pages_fts(rowid, url, title, body_text) VALUES (new.id, new.url, new.title, new.body_text);
            END;

            CREATE TABLE IF NOT EXISTS bookmarks (
                id INTEGER PRIMARY KEY,
                url TEXT NOT NULL UNIQUE,
                title TEXT NOT NULL,
                folder TEXT NOT NULL DEFAULT '',
                created_at INTEGER NOT NULL
            );

            CREATE VIRTUAL TABLE IF NOT EXISTS bookmarks_fts USING fts5(
                url,
                title,
                content='bookmarks',
                content_rowid='id'
            );

            CREATE TRIGGER IF NOT EXISTS bookmarks_ai AFTER INSERT ON bookmarks BEGIN
                INSERT INTO bookmarks_fts(rowid, url, title) VALUES (new.id, new.url, new.title);
            END;
            CREATE TRIGGER IF NOT EXISTS bookmarks_ad AFTER DELETE ON bookmarks BEGIN
                INSERT INTO bookmarks_fts(bookmarks_fts, rowid, url, title) VALUES('delete', old.id, old.url, old.title);
            END;
            CREATE TRIGGER IF NOT EXISTS bookmarks_au AFTER UPDATE ON bookmarks BEGIN
                INSERT INTO bookmarks_fts(bookmarks_fts, rowid, url, title) VALUES('delete', old.id, old.url, old.title);
                INSERT INTO bookmarks_fts(rowid, url, title) VALUES (new.id, new.url, new.title);
            END;

            CREATE TABLE IF NOT EXISTS speed_dial (
                id INTEGER PRIMARY KEY,
                title TEXT NOT NULL,
                url TEXT NOT NULL,
                badge TEXT NOT NULL,
                position INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS search_keywords (
                keyword TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                url_template TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS session_tabs (
                position INTEGER PRIMARY KEY,
                url TEXT NOT NULL,
                title TEXT NOT NULL,
                is_active INTEGER NOT NULL,
                is_pinned INTEGER NOT NULL DEFAULT 0,
                workspace_id INTEGER NOT NULL DEFAULT 1
            );

            CREATE TABLE IF NOT EXISTS video_resume (
                video_key TEXT PRIMARY KEY,
                position_secs INTEGER NOT NULL,
                updated_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS session_windows (
                window_id TEXT PRIMARY KEY,
                z_order INTEGER NOT NULL DEFAULT 0,
                active_workspace_id INTEGER NOT NULL DEFAULT 1,
                x INTEGER NOT NULL,
                y INTEGER NOT NULL,
                width INTEGER NOT NULL,
                height INTEGER NOT NULL,
                maximized INTEGER NOT NULL DEFAULT 0,
                updated_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS window_session_tabs (
                window_id TEXT NOT NULL,
                position INTEGER NOT NULL,
                url TEXT NOT NULL,
                title TEXT NOT NULL,
                is_active INTEGER NOT NULL,
                is_pinned INTEGER NOT NULL DEFAULT 0,
                workspace_id INTEGER NOT NULL DEFAULT 1,
                group_id INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (window_id, position)
            );

            CREATE TABLE IF NOT EXISTS tab_groups (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                name TEXT NOT NULL,
                color TEXT NOT NULL DEFAULT 'ice',
                collapsed INTEGER NOT NULL DEFAULT 0
            );

            CREATE TABLE IF NOT EXISTS workspaces (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                name TEXT NOT NULL,
                position INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS notes (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                title TEXT NOT NULL,
                body TEXT NOT NULL,
                source_url TEXT NOT NULL DEFAULT '',
                updated_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS site_prefs (
                host TEXT PRIMARY KEY,
                zoom_factor REAL NOT NULL DEFAULT 1.0,
                custom_css TEXT NOT NULL DEFAULT ''
            );

            CREATE TABLE IF NOT EXISTS host_favicons (
                host TEXT PRIMARY KEY,
                data_uri TEXT NOT NULL,
                updated_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS closed_tabs (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                url TEXT NOT NULL,
                title TEXT NOT NULL,
                closed_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS vault_credentials (
                id INTEGER PRIMARY KEY,
                origin TEXT NOT NULL,
                username TEXT NOT NULL,
                password_nonce BLOB NOT NULL,
                password_ct BLOB NOT NULL,
                updated_at INTEGER NOT NULL,
                UNIQUE(origin, username)
            );

            CREATE TABLE IF NOT EXISTS download_history (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                filename TEXT NOT NULL,
                path TEXT NOT NULL,
                source_url TEXT NOT NULL DEFAULT '',
                total_bytes INTEGER NOT NULL DEFAULT 0,
                received_bytes INTEGER NOT NULL DEFAULT 0,
                status TEXT NOT NULL DEFAULT 'Complete',
                is_torrent INTEGER NOT NULL DEFAULT 0,
                started_at INTEGER NOT NULL,
                completed_at INTEGER NOT NULL DEFAULT 0
            );
            CREATE INDEX IF NOT EXISTS idx_download_history_started ON download_history(started_at DESC);

            CREATE TABLE IF NOT EXISTS recorded_flows (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                name TEXT NOT NULL,
                start_url TEXT NOT NULL DEFAULT '',
                steps_json TEXT NOT NULL,
                created_at INTEGER NOT NULL
            );
            "#,
        )?;

        // Safe migration for existing Milestone 2 databases lacking is_pinned
        let _ = self.conn.execute(
            "ALTER TABLE session_tabs ADD COLUMN is_pinned INTEGER NOT NULL DEFAULT 0",
            [],
        );
        // Safe migration for existing databases lacking workspace_id
        let _ = self.conn.execute(
            "ALTER TABLE session_tabs ADD COLUMN workspace_id INTEGER NOT NULL DEFAULT 1",
            [],
        );
        // Safe migrations for Speed Dial favicons & folders
        let _ = self.conn.execute(
            "ALTER TABLE speed_dial ADD COLUMN favicon_data TEXT NOT NULL DEFAULT ''",
            [],
        );
        let _ = self.conn.execute(
            "ALTER TABLE speed_dial ADD COLUMN folder_name TEXT NOT NULL DEFAULT ''",
            [],
        );
        // Safe migrations for Tab Groups & Power-User Site Toggles
        let _ = self.conn.execute(
            "ALTER TABLE window_session_tabs ADD COLUMN group_id INTEGER NOT NULL DEFAULT 0",
            [],
        );
        let _ = self.conn.execute(
            "ALTER TABLE site_prefs ADD COLUMN auto_dark INTEGER NOT NULL DEFAULT 0",
            [],
        );
        let _ = self.conn.execute(
            "ALTER TABLE site_prefs ADD COLUMN disable_js INTEGER NOT NULL DEFAULT 0",
            [],
        );
        // Safe migration for per-workspace isolated cookie container profiles
        let _ = self.conn.execute(
            "ALTER TABLE workspaces ADD COLUMN isolated INTEGER NOT NULL DEFAULT 0",
            [],
        );

        self.seed_defaults()?;
        self.migrate_legacy_session();
        self.cleanup_download_history();
        let _ = self
            .conn
            .execute_batch(&format!("PRAGMA user_version = {SCHEMA_VERSION};"));
        Ok(())
    }

    fn migrate_legacy_session(&self) {
        let win_count: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM session_windows", [], |r| r.get(0))
            .unwrap_or(0);
        if win_count > 0 {
            return;
        }
        let legacy_count: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM session_tabs", [], |r| r.get(0))
            .unwrap_or(0);
        if legacy_count <= 0 {
            return;
        }
        let wp = self.load_window_placement().unwrap_or(WindowPlacement {
            x: 100,
            y: 100,
            width: 1280,
            height: 820,
            maximized: false,
        });
        let active_ws = self.load_active_workspace_id().unwrap_or(1);
        let now = unix_now();
        if let Ok(tx) = self.conn.unchecked_transaction() {
            let _ = tx.execute(
                "INSERT OR IGNORE INTO session_windows (window_id, z_order, active_workspace_id, x, y, width, height, maximized, updated_at) VALUES (?1, 0, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    "w-migrated",
                    active_ws,
                    wp.x,
                    wp.y,
                    wp.width,
                    wp.height,
                    if wp.maximized { 1i64 } else { 0i64 },
                    now
                ],
            );
            let _ = tx.execute(
                "INSERT OR REPLACE INTO window_session_tabs (window_id, position, url, title, is_active, is_pinned, workspace_id) SELECT 'w-migrated', position, url, title, is_active, is_pinned, workspace_id FROM session_tabs",
                [],
            );
            let _ = tx.commit();
        }
    }

    fn seed_defaults(&self) -> rusqlite::Result<()> {
        if !self.has_meta("speed_dial_seeded") {
            for (pos, (title, url, badge)) in DEFAULT_SPEED_DIAL.iter().enumerate() {
                self.conn.execute(
                    "INSERT INTO speed_dial (title, url, badge, position) VALUES (?1, ?2, ?3, ?4)",
                    params![title, url, badge, pos as i64],
                )?;
            }
            self.set_meta("speed_dial_seeded", "1")?;
        }

        if !self.has_meta("keywords_seeded") {
            for (kw, name, tpl) in DEFAULT_KEYWORDS {
                self.conn.execute(
                    "INSERT OR IGNORE INTO search_keywords (keyword, name, url_template) VALUES (?1, ?2, ?3)",
                    params![kw, name, tpl],
                )?;
            }
            self.set_meta("keywords_seeded", "1")?;
        }

        if !self.has_meta("workspaces_seeded") {
            self.conn.execute(
                "INSERT INTO workspaces (name, position) VALUES (?1, ?2)",
                params!["Main", 0i64],
            )?;
            self.set_meta("workspaces_seeded", "1")?;
        }

        Ok(())
    }

    fn has_meta(&self, key: &str) -> bool {
        self.conn
            .query_row("SELECT 1 FROM meta WHERE key = ?1", params![key], |_| Ok(()))
            .is_ok()
    }

    pub(crate) fn set_meta(&self, key: &str, value: &str) -> rusqlite::Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
            params![key, value],
        )?;
        Ok(())
    }

    /// Like `get_meta`, but keeps a read error apart from a missing row.
    pub fn try_get_meta(&self, key: &str) -> rusqlite::Result<Option<String>> {
        self.conn
            .query_row("SELECT value FROM meta WHERE key = ?1", params![key], |r| {
                r.get(0)
            })
            .optional()
    }

    pub fn get_meta(&self, key: &str) -> Option<String> {
        self.try_get_meta(key).ok().flatten()
    }

    pub fn has_vault_credentials(&self) -> rusqlite::Result<bool> {
        self.conn
            .query_row("SELECT EXISTS(SELECT 1 FROM vault_credentials)", [], |r| r.get(0))
    }

    pub fn delete_meta(&self, key: &str) {
        let _ = self
            .conn
            .execute("DELETE FROM meta WHERE key = ?1", params![key]);
    }

    pub fn set_meta_value(&self, key: &str, value: &str) {
        let _ = self.set_meta(key, value);
    }

    pub fn load_window_placement(&self) -> Option<WindowPlacement> {
        let raw = self.get_meta("window_placement")?;
        serde_json::from_str(&raw).ok()
    }

    pub fn save_window_placement(&self, wp: &WindowPlacement) {
        if let Ok(json) = serde_json::to_string(wp) {
            self.set_meta_value("window_placement", &json);
        }
    }

    pub fn upsert_vault_credential(
        &self,
        origin: &str,
        username: &str,
        nonce: &[u8],
        ct: &[u8],
    ) {
        let _ = self.conn.execute(
            r#"
            INSERT INTO vault_credentials (origin, username, password_nonce, password_ct, updated_at)
            VALUES (?1, ?2, ?3, ?4, ?5)
            ON CONFLICT(origin, username) DO UPDATE SET
                password_nonce = excluded.password_nonce,
                password_ct = excluded.password_ct,
                updated_at = excluded.updated_at
            "#,
            params![origin.trim(), username.trim(), nonce, ct, unix_now()],
        );
    }

    pub fn list_vault_credentials(&self) -> Vec<VaultRecord> {
        let Ok(mut stmt) = self.conn.prepare(
            "SELECT id, origin, username, password_nonce, password_ct, updated_at FROM vault_credentials ORDER BY origin ASC, username ASC",
        ) else {
            return Vec::new();
        };
        stmt.query_map([], |r| {
            Ok(VaultRecord {
                id: r.get(0)?,
                origin: r.get(1)?,
                username: r.get(2)?,
                password_nonce: r.get(3)?,
                password_ct: r.get(4)?,
                updated_at: r.get(5)?,
            })
        })
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default()
    }

    pub fn find_vault_credentials_for_origin(&self, origin: &str) -> Vec<VaultRecord> {
        let Ok(mut stmt) = self.conn.prepare(
            "SELECT id, origin, username, password_nonce, password_ct, updated_at FROM vault_credentials WHERE origin = ?1 ORDER BY updated_at DESC",
        ) else {
            return Vec::new();
        };
        stmt.query_map(params![origin.trim()], |r| {
            Ok(VaultRecord {
                id: r.get(0)?,
                origin: r.get(1)?,
                username: r.get(2)?,
                password_nonce: r.get(3)?,
                password_ct: r.get(4)?,
                updated_at: r.get(5)?,
            })
        })
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default()
    }

    pub fn find_vault_credentials_for_site(&self, origin: &str) -> Vec<VaultRecord> {
        let mut out = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for variant in crate::vault::origin_www_variants(origin) {
            for rec in self.find_vault_credentials_for_origin(&variant) {
                if seen.insert(rec.id) {
                    out.push(rec);
                }
            }
        }
        out
    }

    pub fn delete_vault_credential(&self, id: i64) {
        let _ = self
            .conn
            .execute("DELETE FROM vault_credentials WHERE id = ?1", params![id]);
    }

    pub fn record_visit(&self, url: &str, title: &str) {
        record_visit_on_conn(&self.conn, url, title);
    }

    pub fn record_visit_async(&self, url: &str, title: &str) {
        if !is_trackable_url(url) {
            return;
        }
        if let Some(ref tx) = self.bg_tx {
            let _ = tx.send(BgDbOp::RecordVisit {
                url: url.to_string(),
                title: title.to_string(),
            });
        } else {
            self.record_visit(url, title);
        }
    }

    pub fn search_history(&self, query: &str, limit: usize) -> Vec<HistoryEntry> {
        let q = query.trim();
        let fts = build_fts_query(q);
        if let Some(fts_q) = fts {
            let sql = r#"
                SELECT h.url, h.title, h.visit_count, h.last_visited
                FROM history_fts f
                JOIN history h ON h.id = f.rowid
                WHERE history_fts MATCH ?1
                ORDER BY bm25(history_fts), h.visit_count DESC, h.last_visited DESC
                LIMIT ?2
            "#;
            if let Ok(mut stmt) = self.conn.prepare(sql) {
                if let Ok(rows) = stmt.query_map(params![fts_q, limit as i64], |r| {
                    Ok(HistoryEntry {
                        url: r.get(0)?,
                        title: r.get(1)?,
                        visit_count: r.get(2)?,
                        last_visited: r.get(3)?,
                    })
                }) {
                    return rows.flatten().collect();
                }
            }
            return Vec::new();
        }

        let sql = r#"
            SELECT url, title, visit_count, last_visited
            FROM history
            ORDER BY last_visited DESC, visit_count DESC
            LIMIT ?1
        "#;
        let Ok(mut stmt) = self.conn.prepare(sql) else {
            return Vec::new();
        };
        stmt.query_map(params![limit as i64], |r| {
            Ok(HistoryEntry {
                url: r.get(0)?,
                title: r.get(1)?,
                visit_count: r.get(2)?,
                last_visited: r.get(3)?,
            })
        })
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default()
    }

    pub fn clear_history(&self) {
        if let Err(e) = self.try_clear_history() {
            eprintln!("Clearing history failed: {e}");
        }
    }

    fn try_clear_history(&self) -> rusqlite::Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        for table in ["history", "history_pages", "closed_tabs", "video_resume"] {
            tx.execute(&format!("DELETE FROM {table}"), [])?;
        }
        // Keep only the favicons that bookmarks and Speed Dial still show.
        let keep: std::collections::HashSet<String> = {
            let mut stmt = tx.prepare("SELECT url FROM bookmarks UNION SELECT url FROM speed_dial")?;
            let urls = stmt.query_map([], |r| r.get::<_, String>(0))?;
            urls.map(|u| u.map(|u| crate::omnibox::extract_host(&u)))
                .collect::<rusqlite::Result<_>>()?
        };
        let hosts: Vec<String> = {
            let mut stmt = tx.prepare("SELECT host FROM host_favicons")?;
            let rows = stmt.query_map([], |r| r.get(0))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        for host in hosts.iter().filter(|h| !keep.contains(*h)) {
            tx.execute("DELETE FROM host_favicons WHERE host = ?1", params![host])?;
        }
        tx.commit()
    }

    pub fn delete_history_url(&self, url: &str) {
        let clean = url.trim();
        let _ = self
            .conn
            .execute("DELETE FROM history WHERE url = ?1", params![clean]);
        let _ = self
            .conn
            .execute("DELETE FROM history_pages WHERE url = ?1", params![clean]);
    }

    #[cfg(test)]
    pub fn upsert_page_text(&self, url: &str, title: &str, body_text: &str) {
        upsert_page_text_on_conn(&self.conn, url, title, body_text);
    }

    pub fn upsert_page_text_async(&self, url: &str, title: &str, body_text: &str) {
        if !is_trackable_url(url.trim()) {
            return;
        }
        if let Some(ref tx) = self.bg_tx {
            let _ = tx.send(BgDbOp::RecordPageText {
                url: url.to_string(),
                title: title.to_string(),
                body_text: body_text.to_string(),
            });
        } else {
            upsert_page_text_on_conn(&self.conn, url, title, body_text);
        }
    }

    pub fn search_page_text(&self, query: &str, limit: usize) -> Vec<PageTextHit> {
        let q = query.trim();
        let Some(fts_q) = build_fts_query(q) else {
            return Vec::new();
        };
        let sql = r#"
            SELECT p.url, p.title, snippet(history_pages_fts, 2, '', '', '…', 14), p.indexed_at
            FROM history_pages_fts f
            JOIN history_pages p ON p.id = f.rowid
            WHERE history_pages_fts MATCH ?1
            ORDER BY bm25(history_pages_fts), p.indexed_at DESC
            LIMIT ?2
        "#;
        let Ok(mut stmt) = self.conn.prepare(sql) else {
            return Vec::new();
        };
        stmt.query_map(params![fts_q, limit as i64], |r| {
            Ok(PageTextHit {
                url: r.get(0)?,
                title: r.get(1)?,
                snippet: r.get(2)?,
                indexed_at: r.get(3)?,
            })
        })
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default()
    }

    pub fn autocomplete_url_candidates(&self, query: &str, limit: usize) -> Vec<String> {
        let mut q = query.trim();
        let lower = q.to_ascii_lowercase();
        if let Some(rest) = lower
            .strip_prefix("https://")
            .or_else(|| lower.strip_prefix("http://"))
        {
            q = &q[(q.len() - rest.len())..];
        }
        let lower = q.to_ascii_lowercase();
        if let Some(rest) = lower.strip_prefix("www.") {
            q = &q[(q.len() - rest.len())..];
        }
        if q.is_empty() || q.chars().any(char::is_whitespace) || limit == 0 {
            return Vec::new();
        }
        let escaped = q
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_");
        let pattern = format!("%{escaped}%");

        let mut out = Vec::new();
        let mut seen = std::collections::HashSet::new();

        if let Ok(mut stmt) = self.conn.prepare(
            "SELECT url FROM bookmarks WHERE lower(url) LIKE lower(?1) ESCAPE '\\' ORDER BY created_at DESC LIMIT ?2",
        ) {
            if let Ok(rows) = stmt.query_map(params![pattern, limit as i64], |r| r.get::<_, String>(0)) {
                for url in rows.flatten() {
                    if seen.insert(url.clone()) {
                        out.push(url);
                    }
                }
            }
        }

        // Inline completion only uses addresses that start with the typed text, so look those up in
        // `idx_history_complete` instead of reading the whole history. Browsers store hosts in
        // lower case; the rest of the address is compared without regard to case.
        let host_len = q.find(['/', '?', '#']).map_or(q.len(), |i| i + 1);
        let host = q[..host_len].to_ascii_lowercase();
        let mut args: Vec<String> = Vec::with_capacity(9);
        let mut ranges = Vec::with_capacity(4);
        for scheme in ["https://", "https://www.", "http://", "http://www."] {
            args.push(format!("{scheme}{host}"));
            args.push(format!("{scheme}{host}\u{10FFFF}"));
            let n = args.len();
            ranges.push(format!(
                "SELECT url, visit_count, last_visited FROM history WHERE url >= ?{} AND url < ?{n}",
                n - 1
            ));
        }
        let path_filter = if host_len < q.len() {
            args.push(format!("%://%{escaped}%"));
            "WHERE url LIKE ?9 ESCAPE '\\'"
        } else {
            ""
        };
        let sql = format!(
            "SELECT url FROM ({}) {path_filter} ORDER BY visit_count DESC, last_visited DESC LIMIT {limit}",
            ranges.join(" UNION ALL ")
        );
        if let Ok(mut stmt) = self.conn.prepare(&sql) {
            if let Ok(rows) = stmt.query_map(rusqlite::params_from_iter(&args), |r| r.get::<_, String>(0)) {
                for url in rows.flatten() {
                    if seen.insert(url.clone()) {
                        out.push(url);
                    }
                }
            }
        }

        out
    }

    pub fn is_bookmarked(&self, url: &str) -> bool {
        self.conn
            .query_row(
                "SELECT 1 FROM bookmarks WHERE url = ?1",
                params![url.trim()],
                |_| Ok(()),
            )
            .is_ok()
    }

    /// Toggles bookmark state for `url`. Returns `true` if now bookmarked, `false` if removed.
    pub fn toggle_bookmark(&self, url: &str, title: &str) -> bool {
        let clean_url = url.trim();
        if clean_url.is_empty() {
            return false;
        }
        if self.is_bookmarked(clean_url) {
            let _ = self
                .conn
                .execute("DELETE FROM bookmarks WHERE url = ?1", params![clean_url]);
            return false;
        }
        let clean_title = if title.trim().is_empty() {
            clean_url
        } else {
            title.trim()
        };
        let _ = self.conn.execute(
            "INSERT INTO bookmarks (url, title, folder, created_at) VALUES (?1, ?2, '', ?3)",
            params![clean_url, clean_title, unix_now()],
        );
        true
    }

    /// Inserts a bookmark if not already present. Returns `true` if newly added.
    pub fn import_bookmark(&self, url: &str, title: &str) -> bool {
        let clean_url = url.trim();
        if clean_url.is_empty() || self.is_bookmarked(clean_url) {
            return false;
        }
        let clean_title = if title.trim().is_empty() {
            clean_url
        } else {
            title.trim()
        };
        self.conn
            .execute(
                "INSERT OR IGNORE INTO bookmarks (url, title, folder, created_at) VALUES (?1, ?2, '', ?3)",
                params![clean_url, clean_title, unix_now()],
            )
            .map(|n| n > 0)
            .unwrap_or(false)
    }

    /// Inserts or updates a bookmark's title and folder for `url`, preserving `created_at` on update.
    pub fn upsert_bookmark(&self, url: &str, title: &str, folder: &str) {
        let clean_url = url.trim();
        if clean_url.is_empty() {
            return;
        }
        let clean_title = if title.trim().is_empty() {
            clean_url
        } else {
            title.trim()
        };
        let clean_folder = folder.trim();
        if self.is_bookmarked(clean_url) {
            let _ = self.conn.execute(
                "UPDATE bookmarks SET title = ?2, folder = ?3 WHERE url = ?1",
                params![clean_url, clean_title, clean_folder],
            );
        } else {
            let _ = self.conn.execute(
                "INSERT INTO bookmarks (url, title, folder, created_at) VALUES (?1, ?2, ?3, ?4)",
                params![clean_url, clean_title, clean_folder, unix_now()],
            );
        }
    }

    pub fn list_bookmarks_all(&self) -> Vec<BookmarkEntry> {
        self.search_bookmarks("", 10_000)
    }

    pub fn delete_bookmark_url(&self, url: &str) {
        let _ = self
            .conn
            .execute("DELETE FROM bookmarks WHERE url = ?1", params![url.trim()]);
    }

    pub fn search_bookmarks(&self, query: &str, limit: usize) -> Vec<BookmarkEntry> {
        let q = query.trim();
        if let Some(fts_q) = build_fts_query(q) {
            let sql = r#"
                SELECT b.url, b.title, b.folder, b.created_at
                FROM bookmarks_fts f
                JOIN bookmarks b ON b.id = f.rowid
                WHERE bookmarks_fts MATCH ?1
                ORDER BY bm25(bookmarks_fts), b.created_at DESC
                LIMIT ?2
            "#;
            if let Ok(mut stmt) = self.conn.prepare(sql) {
                if let Ok(rows) = stmt.query_map(params![fts_q, limit as i64], |r| {
                    Ok(BookmarkEntry {
                        url: r.get(0)?,
                        title: r.get(1)?,
                        folder: r.get(2)?,
                        created_at: r.get(3)?,
                    })
                }) {
                    return rows.flatten().collect();
                }
            }
            return Vec::new();
        }

        let sql = r#"
            SELECT url, title, folder, created_at
            FROM bookmarks
            ORDER BY created_at DESC
            LIMIT ?1
        "#;
        let Ok(mut stmt) = self.conn.prepare(sql) else {
            return Vec::new();
        };
        stmt.query_map(params![limit as i64], |r| {
            Ok(BookmarkEntry {
                url: r.get(0)?,
                title: r.get(1)?,
                folder: r.get(2)?,
                created_at: r.get(3)?,
            })
        })
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default()
    }

    /// Saves an article for later, replacing an older copy of the same page.
    pub fn save_article(&self, a: &crate::read_later::Article) -> Result<(), String> {
        let words = a.text.split_whitespace().count();
        let title = if a.title.trim().is_empty() { &a.url } else { a.title.trim() };
        let images = serde_json::to_string(&a.images).map_err(|e| e.to_string())?;
        let save = || -> rusqlite::Result<()> {
            let tx = self.conn.unchecked_transaction()?;
            tx.execute("DELETE FROM articles WHERE url = ?1", params![article_key(&a.url)])?;
            tx.execute(
                "INSERT INTO articles (url, title, site, minutes, saved_at, body_text, html, images)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    article_key(&a.url),
                    title,
                    a.site,
                    words.div_ceil(220).max(1) as i64,
                    unix_now(),
                    a.text,
                    a.html,
                    images
                ],
            )?;
            tx.commit()
        };
        save().map_err(|e| e.to_string())
    }

    /// Saved articles that match `query`, or all of them, newest first.
    pub fn list_articles(&self, query: &str, limit: usize) -> Vec<ArticleEntry> {
        const COLUMNS: &str = "a.url, a.title, a.site, a.minutes, a.saved_at, a.is_read";
        let fts = build_fts_query(query);
        if fts.is_none() && !query.trim().is_empty() {
            return Vec::new();
        }
        let sql = if fts.is_some() {
            format!(
                "SELECT {COLUMNS} FROM articles_fts f JOIN articles a ON a.id = f.rowid
                 WHERE articles_fts MATCH ?1 ORDER BY bm25(articles_fts), a.saved_at DESC LIMIT ?2"
            )
        } else {
            format!("SELECT {COLUMNS} FROM articles a WHERE ?1 IS NULL ORDER BY a.saved_at DESC, a.id DESC LIMIT ?2")
        };
        let Ok(mut stmt) = self.conn.prepare_cached(&sql) else {
            return Vec::new();
        };
        stmt.query_map(params![fts, limit as i64], |r| {
            Ok(ArticleEntry {
                url: r.get(0)?,
                title: r.get(1)?,
                site: r.get(2)?,
                minutes: r.get(3)?,
                saved_at: r.get(4)?,
                read: r.get(5)?,
            })
        })
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default()
    }

    /// The saved HTML of an article and its images.
    pub fn article_content(&self, url: &str) -> Option<(String, Vec<String>)> {
        let (html, images): (String, String) = self
            .conn
            .query_row(
                "SELECT html, images FROM articles WHERE url = ?1",
                params![url],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .ok()?;
        Some((html, serde_json::from_str(&images).unwrap_or_default()))
    }

    pub fn delete_article(&self, url: &str) {
        let _ = self
            .conn
            .execute("DELETE FROM articles WHERE url = ?1", params![url]);
    }

    pub fn set_article_read(&self, url: &str, read: bool) {
        let _ = self.conn.execute(
            "UPDATE articles SET is_read = ?2 WHERE url = ?1",
            params![url, read],
        );
    }

    pub fn list_speed_dial(&self) -> Vec<SpeedDialTile> {
        let fav_map: std::collections::HashMap<String, String> = self
            .conn
            .prepare("SELECT host, data_uri FROM host_favicons")
            .ok()
            .and_then(|mut s| {
                s.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                    .ok()
                    .map(|rows| rows.flatten().collect())
            })
            .unwrap_or_default();

        let Ok(mut stmt) = self.conn.prepare(
            "SELECT id, title, url, badge, position, favicon_data, folder_name FROM speed_dial ORDER BY position ASC, url ASC, id ASC",
        ) else {
            return Vec::new();
        };
        stmt.query_map([], |r| {
            let url: String = r.get(2)?;
            let mut fav: String = r.get(5)?;
            if fav.is_empty() {
                let host = crate::omnibox::extract_host(&url);
                let host_no_www = host.strip_prefix("www.").unwrap_or(&host);
                if let Some(cached) = fav_map.get(&host).or_else(|| fav_map.get(host_no_www)) {
                    fav = cached.clone();
                }
            }
            Ok(SpeedDialTile {
                id: r.get(0)?,
                title: r.get(1)?,
                url,
                badge: r.get(3)?,
                position: r.get(4)?,
                favicon_data: fav,
                folder_name: r.get(6)?,
            })
        })
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default()
    }

    pub fn import_speed_dial_tile(&self, tile: &SpeedDialTile) -> bool {
        let clean_url = tile.url.trim();
        if clean_url.is_empty() {
            return false;
        }
        let exists: bool = self
            .conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM speed_dial WHERE url = ?1)",
                params![clean_url],
                |r| r.get(0),
            )
            .unwrap_or(false);
        if exists {
            return false;
        }
        let final_title = if tile.title.trim().is_empty() {
            clean_url
        } else {
            tile.title.trim()
        };
        let badge = if tile.badge.trim().is_empty() {
            derive_badge(final_title, clean_url)
        } else {
            tile.badge.trim().to_string()
        };
        let next_pos: i64 = self
            .conn
            .query_row(
                "SELECT COALESCE(MAX(position), -1) + 1 FROM speed_dial",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);
        self.conn
            .execute(
                "INSERT INTO speed_dial (title, url, badge, position, favicon_data, folder_name) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    final_title,
                    clean_url,
                    badge,
                    next_pos,
                    tile.favicon_data,
                    tile.folder_name.trim()
                ],
            )
            .map(|n| n > 0)
            .unwrap_or(false)
    }

    #[cfg(test)]
    pub fn add_speed_dial(&self, title: &str, url: &str) -> Vec<SpeedDialTile> {
        self.add_speed_dial_with_folder(title, url, "")
    }

    pub fn add_speed_dial_with_folder(
        &self,
        title: &str,
        url: &str,
        folder_name: &str,
    ) -> Vec<SpeedDialTile> {
        let clean_title = title.trim();
        let clean_url = url.trim();
        let clean_folder = folder_name.trim();
        if !clean_url.is_empty() {
            let final_title = if clean_title.is_empty() {
                clean_url
            } else {
                clean_title
            };
            let badge = derive_badge(final_title, clean_url);
            let next_pos: i64 = self
                .conn
                .query_row(
                    "SELECT COALESCE(MAX(position), -1) + 1 FROM speed_dial",
                    [],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            let _ = self.conn.execute(
                "INSERT INTO speed_dial (title, url, badge, position, folder_name) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![final_title, clean_url, badge, next_pos, clean_folder],
            );
        }
        self.list_speed_dial()
    }

    #[cfg(test)]
    pub fn update_speed_dial(&self, id: i64, title: &str, url: &str) -> Vec<SpeedDialTile> {
        self.update_speed_dial_with_folder(id, title, url, None)
    }

    pub fn update_speed_dial_with_folder(
        &self,
        id: i64,
        title: &str,
        url: &str,
        folder_name: Option<&str>,
    ) -> Vec<SpeedDialTile> {
        let clean_title = title.trim();
        let clean_url = url.trim();
        if !clean_url.is_empty() {
            let final_title = if clean_title.is_empty() {
                clean_url
            } else {
                clean_title
            };
            let badge = derive_badge(final_title, clean_url);
            if let Some(folder) = folder_name {
                let _ = self.conn.execute(
                    "UPDATE speed_dial SET title = ?1, url = ?2, badge = ?3, folder_name = ?4 WHERE id = ?5",
                    params![final_title, clean_url, badge, folder.trim(), id],
                );
            } else {
                let _ = self.conn.execute(
                    "UPDATE speed_dial SET title = ?1, url = ?2, badge = ?3 WHERE id = ?4",
                    params![final_title, clean_url, badge, id],
                );
            }
        }
        self.list_speed_dial()
    }

    pub fn reorder_speed_dial(&self, from_id: i64, to_id: i64) -> Vec<SpeedDialTile> {
        if from_id == to_id {
            return self.list_speed_dial();
        }
        let mut tiles = self.list_speed_dial();
        let Some(from_idx) = tiles.iter().position(|t| t.id == from_id) else {
            return tiles;
        };
        let Some(to_idx) = tiles.iter().position(|t| t.id == to_id) else {
            return tiles;
        };
        let item = tiles.remove(from_idx);
        tiles.insert(to_idx, item);
        if let Ok(tx) = self.conn.unchecked_transaction() {
            for (pos, t) in tiles.iter().enumerate() {
                let _ = tx.execute(
                    "UPDATE speed_dial SET position = ?1 WHERE id = ?2",
                    params![pos as i64, t.id],
                );
            }
            let _ = tx.commit();
        }
        self.list_speed_dial()
    }

    pub fn reorder_speed_dial_root(
        &self,
        from_tile_id: Option<i64>,
        from_folder: Option<&str>,
        to_root_idx: usize,
    ) -> Vec<SpeedDialTile> {
        let tiles = self.list_speed_dial();
        let mut entries: Vec<(Option<i64>, Option<String>, Vec<SpeedDialTile>)> = Vec::new();
        let mut folder_idx: std::collections::HashMap<String, usize> =
            std::collections::HashMap::new();
        for t in tiles {
            let fname = t.folder_name.trim();
            if !fname.is_empty() {
                if let Some(&idx) = folder_idx.get(fname) {
                    entries[idx].2.push(t);
                } else {
                    let idx = entries.len();
                    folder_idx.insert(fname.to_string(), idx);
                    entries.push((None, Some(fname.to_string()), vec![t]));
                }
            } else {
                let tid = t.id;
                entries.push((Some(tid), None, vec![t]));
            }
        }
        let from_idx = entries.iter().position(|(tid, fname, _)| {
            if let Some(target_tid) = from_tile_id {
                *tid == Some(target_tid)
            } else if let Some(target_f) = from_folder {
                fname.as_deref() == Some(target_f.trim())
            } else {
                false
            }
        });
        let Some(from_idx) = from_idx else {
            return self.list_speed_dial();
        };
        let item = entries.remove(from_idx);
        let insert_idx = to_root_idx.min(entries.len());
        entries.insert(insert_idx, item);
        if let Ok(tx) = self.conn.unchecked_transaction() {
            let mut pos: i64 = 0;
            for (_, _, group) in entries {
                for t in group {
                    let _ = tx.execute(
                        "UPDATE speed_dial SET position = ?1 WHERE id = ?2",
                        params![pos, t.id],
                    );
                    pos += 1;
                }
            }
            let _ = tx.commit();
        }
        self.list_speed_dial()
    }

    pub fn add_speed_dial_to_folder(&self, tile_id: i64, folder_name: &str) -> Vec<SpeedDialTile> {
        let clean = folder_name.trim();
        if clean.is_empty() {
            return self.list_speed_dial();
        }
        let mut tiles = self.list_speed_dial();
        let Some(from_idx) = tiles.iter().position(|t| t.id == tile_id) else {
            return tiles;
        };
        let mut moved = tiles.remove(from_idx);
        moved.folder_name = clean.to_string();
        let insert_idx = tiles
            .iter()
            .rposition(|t| t.folder_name.trim() == clean)
            .map(|i| i + 1)
            .unwrap_or(tiles.len());
        tiles.insert(insert_idx, moved);
        if let Ok(tx) = self.conn.unchecked_transaction() {
            for (pos, t) in tiles.iter().enumerate() {
                let _ = tx.execute(
                    "UPDATE speed_dial SET position = ?1, folder_name = ?2 WHERE id = ?3",
                    params![pos as i64, t.folder_name.trim(), t.id],
                );
            }
            let _ = tx.commit();
        }
        self.list_speed_dial()
    }

    pub fn remove_speed_dial_from_folder(&self, tile_id: i64) -> Option<String> {
        let mut tiles = self.list_speed_dial();
        let idx = tiles.iter().position(|t| t.id == tile_id)?;
        let prev_folder = tiles[idx].folder_name.trim().to_string();
        if prev_folder.is_empty() {
            return None;
        }
        let mut moved = tiles.remove(idx);
        moved.folder_name.clear();
        tiles.push(moved);
        if let Ok(tx) = self.conn.unchecked_transaction() {
            for (pos, t) in tiles.iter().enumerate() {
                let _ = tx.execute(
                    "UPDATE speed_dial SET position = ?1, folder_name = ?2 WHERE id = ?3",
                    params![pos as i64, t.folder_name.trim(), t.id],
                );
            }
            let _ = tx.commit();
        }
        Some(prev_folder)
    }

    pub fn merge_speed_dial_into_folder(
        &self,
        dragged_id: i64,
        target_id: i64,
    ) -> (String, Vec<SpeedDialTile>) {
        if dragged_id == target_id {
            return (String::new(), self.list_speed_dial());
        }
        let mut tiles = self.list_speed_dial();
        let Some(target_pos) = tiles.iter().position(|t| t.id == target_id) else {
            return (String::new(), tiles);
        };
        if !tiles.iter().any(|t| t.id == dragged_id) {
            return (String::new(), tiles);
        }
        let existing_target_folder = tiles[target_pos].folder_name.trim().to_string();
        if !existing_target_folder.is_empty() {
            let updated = self.add_speed_dial_to_folder(dragged_id, &existing_target_folder);
            return (existing_target_folder, updated);
        }

        let used: std::collections::HashSet<String> = tiles
            .iter()
            .map(|t| t.folder_name.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect();
        let mut chosen = "Folder".to_string();
        if used.contains("folder") {
            for n in 2..1000 {
                let cand = format!("Folder {n}");
                if !used.contains(&cand.to_ascii_lowercase()) {
                    chosen = cand;
                    break;
                }
            }
        }

        let from_idx = tiles.iter().position(|t| t.id == dragged_id).unwrap();
        let mut dragged = tiles.remove(from_idx);
        dragged.folder_name = chosen.clone();
        let new_target_idx = tiles.iter().position(|t| t.id == target_id).unwrap();
        tiles[new_target_idx].folder_name = chosen.clone();
        tiles.insert(new_target_idx + 1, dragged);

        if let Ok(tx) = self.conn.unchecked_transaction() {
            for (pos, t) in tiles.iter().enumerate() {
                let _ = tx.execute(
                    "UPDATE speed_dial SET position = ?1, folder_name = ?2 WHERE id = ?3",
                    params![pos as i64, t.folder_name.trim(), t.id],
                );
            }
            let _ = tx.commit();
        }
        (chosen, self.list_speed_dial())
    }

    pub fn rename_speed_dial_folder(&self, old_name: &str, new_name: &str) -> Vec<SpeedDialTile> {
        let old_clean = old_name.trim();
        let new_clean = new_name.trim();
        if old_clean.is_empty() || new_clean.is_empty() || old_clean == new_clean {
            return self.list_speed_dial();
        }
        let _ = self.conn.execute(
            "UPDATE speed_dial SET folder_name = ?1 WHERE TRIM(folder_name) = ?2",
            params![new_clean, old_clean],
        );
        self.list_speed_dial()
    }

    #[cfg(test)]
    pub fn upsert_host_favicon(&self, host: &str, data_uri: &str) {
        upsert_host_favicon_on_conn(&self.conn, host, data_uri);
    }

    pub fn upsert_host_favicon_async(&self, host: &str, data_uri: &str) {
        let h = host.trim();
        if h.is_empty() || !data_uri.starts_with("data:image/") {
            return;
        }
        if let Some(ref tx) = self.bg_tx {
            let _ = tx.send(BgDbOp::UpsertHostFavicon {
                host: h.to_string(),
                data_uri: data_uri.to_string(),
            });
        } else {
            upsert_host_favicon_on_conn(&self.conn, h, data_uri);
        }
    }

    pub fn has_host_favicon(&self, host: &str) -> bool {
        let h = host.trim().to_ascii_lowercase();
        self.conn
            .query_row("SELECT 1 FROM host_favicons WHERE host = ?1", params![h], |_| Ok(()))
            .is_ok()
    }

    pub fn get_host_favicon(&self, host: &str) -> Option<String> {
        let h = host.trim().to_ascii_lowercase();
        if h.is_empty() {
            return None;
        }
        self.conn
            .query_row(
                "SELECT data_uri FROM host_favicons WHERE host = ?1",
                params![h],
                |r| r.get(0),
            )
            .ok()
            .filter(|s: &String| s.starts_with("data:image/"))
    }

    pub fn get_site_prefs(&self, host: &str) -> Option<SitePref> {
        let h = host.trim().to_ascii_lowercase();
        if h.is_empty() {
            return None;
        }
        self.conn
            .query_row(
                "SELECT host, zoom_factor, custom_css, auto_dark, disable_js FROM site_prefs WHERE host = ?1",
                params![h],
                |r| {
                    let ad: i64 = r.get(3)?;
                    let dj: i64 = r.get(4)?;
                    Ok(SitePref {
                        host: r.get(0)?,
                        zoom_factor: r.get(1)?,
                        custom_css: r.get(2)?,
                        auto_dark: ad != 0,
                        disable_js: dj != 0,
                    })
                },
            )
            .ok()
    }

    pub fn set_site_zoom(&self, host: &str, zoom: f64) {
        let h = host.trim().to_ascii_lowercase();
        if h.is_empty() {
            return;
        }
        let z = zoom.clamp(0.5, 3.0);
        let _ = self.conn.execute(
            r#"
            INSERT INTO site_prefs (host, zoom_factor, custom_css) VALUES (?1, ?2, '')
            ON CONFLICT(host) DO UPDATE SET zoom_factor = excluded.zoom_factor
            "#,
            params![h, z],
        );
    }

    pub fn set_site_css(&self, host: &str, css: &str) {
        let h = host.trim().to_ascii_lowercase();
        if h.is_empty() {
            return;
        }
        let _ = self.conn.execute(
            r#"
            INSERT INTO site_prefs (host, zoom_factor, custom_css) VALUES (?1, 1.0, ?2)
            ON CONFLICT(host) DO UPDATE SET custom_css = excluded.custom_css
            "#,
            params![h, css],
        );
    }

    pub fn delete_site_pref(&self, host: &str) {
        let _ = self.conn.execute(
            "DELETE FROM site_prefs WHERE host = ?1",
            params![host.trim().to_ascii_lowercase()],
        );
    }

    pub fn set_site_auto_dark(&self, host: &str, enabled: bool) {
        let h = host.trim().to_ascii_lowercase();
        if h.is_empty() {
            return;
        }
        let _ = self.conn.execute(
            r#"
            INSERT INTO site_prefs (host, zoom_factor, custom_css, auto_dark, disable_js) VALUES (?1, 1.0, '', ?2, 0)
            ON CONFLICT(host) DO UPDATE SET auto_dark = excluded.auto_dark
            "#,
            params![h, if enabled { 1i64 } else { 0i64 }],
        );
    }

    pub fn set_site_disable_js(&self, host: &str, disabled: bool) {
        let h = host.trim().to_ascii_lowercase();
        if h.is_empty() {
            return;
        }
        let _ = self.conn.execute(
            r#"
            INSERT INTO site_prefs (host, zoom_factor, custom_css, auto_dark, disable_js) VALUES (?1, 1.0, '', 0, ?2)
            ON CONFLICT(host) DO UPDATE SET disable_js = excluded.disable_js
            "#,
            params![h, if disabled { 1i64 } else { 0i64 }],
        );
    }

    pub fn upsert_site_pref(&self, pref: &SitePref) {
        let h = pref.host.trim().to_ascii_lowercase();
        if h.is_empty() {
            return;
        }
        let _ = self.conn.execute(
            r#"
            INSERT INTO site_prefs (host, zoom_factor, custom_css, auto_dark, disable_js)
            VALUES (?1, ?2, ?3, ?4, ?5)
            ON CONFLICT(host) DO UPDATE SET
                zoom_factor = excluded.zoom_factor,
                custom_css = excluded.custom_css,
                auto_dark = excluded.auto_dark,
                disable_js = excluded.disable_js
            "#,
            params![
                h,
                pref.zoom_factor.clamp(0.5, 3.0),
                pref.custom_css,
                if pref.auto_dark { 1i64 } else { 0i64 },
                if pref.disable_js { 1i64 } else { 0i64 }
            ],
        );
    }

    pub fn list_site_prefs(&self) -> Vec<SitePref> {
        let Ok(mut stmt) = self
            .conn
            .prepare("SELECT host, zoom_factor, custom_css, auto_dark, disable_js FROM site_prefs ORDER BY host ASC")
        else {
            return Vec::new();
        };
        stmt.query_map([], |r| {
            let ad: i64 = r.get(3)?;
            let dj: i64 = r.get(4)?;
            Ok(SitePref {
                host: r.get(0)?,
                zoom_factor: r.get(1)?,
                custom_css: r.get(2)?,
                auto_dark: ad != 0,
                disable_js: dj != 0,
            })
        })
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default()
    }

    pub fn load_fx_rates(&self) -> Option<(std::collections::HashMap<String, f64>, i64)> {
        let raw = self.get_meta("fx_rates_json")?;
        let fetched_at = self
            .get_meta("fx_rates_updated_at")
            .and_then(|s| s.parse::<i64>().ok())
            .unwrap_or(0);
        let map: std::collections::HashMap<String, f64> = serde_json::from_str(&raw).ok()?;
        Some((map, fetched_at))
    }

    pub fn save_fx_rates(&self, rates_json: &str, fetched_at: i64) {
        self.set_meta_value("fx_rates_json", rates_json);
        self.set_meta_value("fx_rates_updated_at", &fetched_at.to_string());
    }

    pub fn list_tab_groups(&self) -> Vec<TabGroup> {
        let Ok(mut stmt) = self
            .conn
            .prepare("SELECT id, name, color, collapsed FROM tab_groups ORDER BY id ASC")
        else {
            return Vec::new();
        };
        stmt.query_map([], |r| {
            let collapsed: i64 = r.get(3)?;
            Ok(TabGroup {
                id: r.get(0)?,
                name: r.get(1)?,
                color: r.get(2)?,
                collapsed: collapsed != 0,
            })
        })
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default()
    }

    pub fn create_tab_group(&self, name: &str, color: &str) -> TabGroup {
        let clean = name.trim();
        let final_name = if clean.is_empty() { "Group" } else { clean };
        let clean_color = if color.trim().is_empty() { "ice" } else { color.trim() };
        let _ = self.conn.execute(
            "INSERT INTO tab_groups (name, color, collapsed) VALUES (?1, ?2, 0)",
            params![final_name, clean_color],
        );
        TabGroup {
            id: self.conn.last_insert_rowid(),
            name: final_name.to_string(),
            color: clean_color.to_string(),
            collapsed: false,
        }
    }

    pub fn rename_tab_group(&self, id: i64, name: &str) {
        let clean = name.trim();
        if clean.is_empty() {
            return;
        }
        let _ = self.conn.execute(
            "UPDATE tab_groups SET name = ?1 WHERE id = ?2",
            params![clean, id],
        );
    }

    pub fn set_tab_group_color(&self, id: i64, color: &str) {
        let _ = self.conn.execute(
            "UPDATE tab_groups SET color = ?1 WHERE id = ?2",
            params![color.trim(), id],
        );
    }

    pub fn set_tab_group_collapsed(&self, id: i64, collapsed: bool) {
        let _ = self.conn.execute(
            "UPDATE tab_groups SET collapsed = ?1 WHERE id = ?2",
            params![if collapsed { 1i64 } else { 0i64 }, id],
        );
    }

    pub fn delete_tab_group(&self, id: i64) {
        let _ = self.conn.execute(
            "UPDATE window_session_tabs SET group_id = 0 WHERE group_id = ?1",
            params![id],
        );
        let _ = self.conn.execute("DELETE FROM tab_groups WHERE id = ?1", params![id]);
    }

    pub fn remove_speed_dial(&self, id: i64) -> Vec<SpeedDialTile> {
        let _ = self
            .conn
            .execute("DELETE FROM speed_dial WHERE id = ?1", params![id]);
        self.list_speed_dial()
    }

    pub fn recent_speed_dial_suggestions(&self, limit: usize) -> Vec<(String, String, String)> {
        if limit == 0 {
            return Vec::new();
        }
        let mut seen: std::collections::HashSet<String> = self
            .list_speed_dial()
            .into_iter()
            .map(|t| t.url.trim().trim_end_matches('/').to_ascii_lowercase())
            .collect();

        let Ok(mut stmt) = self.conn.prepare(
            "SELECT url, title FROM history ORDER BY last_visited DESC, visit_count DESC LIMIT 50",
        ) else {
            return Vec::new();
        };

        let mut out = Vec::new();
        if let Ok(rows) = stmt.query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        }) {
            for (url, title) in rows.flatten() {
                if !is_trackable_url(&url) {
                    continue;
                }
                let norm = url.trim().trim_end_matches('/').to_ascii_lowercase();
                if !seen.insert(norm) {
                    continue;
                }
                let final_title = if title.trim().is_empty() {
                    url.trim()
                } else {
                    title.trim()
                };
                let badge = derive_badge(final_title, &url);
                out.push((final_title.to_string(), url.trim().to_string(), badge));
                if out.len() >= limit {
                    break;
                }
            }
        }
        out
    }

    pub fn list_search_keywords(&self) -> Vec<SearchKeyword> {
        let Ok(mut stmt) = self.conn.prepare(
            "SELECT keyword, name, url_template FROM search_keywords ORDER BY keyword ASC",
        ) else {
            return Vec::new();
        };
        stmt.query_map([], |r| {
            Ok(SearchKeyword {
                keyword: r.get(0)?,
                name: r.get(1)?,
                url_template: r.get(2)?,
            })
        })
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default()
    }

    pub fn upsert_search_keyword(&self, keyword: &str, name: &str, url_template: &str) {
        let kw = keyword.trim().to_ascii_lowercase();
        let nm = name.trim();
        let tpl = url_template.trim();
        if kw.is_empty() || nm.is_empty() || !tpl.contains("{query}") {
            return;
        }
        let _ = self.conn.execute(
            "INSERT OR REPLACE INTO search_keywords (keyword, name, url_template) VALUES (?1, ?2, ?3)",
            params![kw, nm, tpl],
        );
    }

    pub fn delete_search_keyword(&self, keyword: &str) {
        let _ = self.conn.execute(
            "DELETE FROM search_keywords WHERE keyword = ?1",
            params![keyword.trim().to_ascii_lowercase()],
        );
    }

    pub fn upsert_video_resume(&self, video_key: &str, position_secs: i64) {
        if video_key.trim().is_empty() || position_secs < 0 {
            return;
        }
        let now = unix_now();
        let _ = self.conn.execute(
            "INSERT OR REPLACE INTO video_resume (video_key, position_secs, updated_at) VALUES (?1, ?2, ?3)",
            params![video_key, position_secs, now],
        );
        let _ = self.conn.execute(
            "DELETE FROM video_resume WHERE video_key NOT IN (SELECT video_key FROM video_resume ORDER BY updated_at DESC LIMIT 500)",
            [],
        );
    }

    pub fn delete_video_resume(&self, video_key: &str) {
        let _ = self.conn.execute(
            "DELETE FROM video_resume WHERE video_key = ?1",
            params![video_key],
        );
    }

    pub fn get_video_resume(&self, video_key: &str) -> Option<i64> {
        self.conn
            .query_row(
                "SELECT position_secs FROM video_resume WHERE video_key = ?1",
                params![video_key],
                |r| r.get(0),
            )
            .ok()
    }

    pub fn insert_download_history(&self, item: &NewDownloadHistory<'_>) -> i64 {
        let now = unix_now();
        let completed_at = if item.status == "Complete" || item.status == "Interrupted" {
            now
        } else {
            0
        };
        if self
            .conn
            .execute(
                "INSERT INTO download_history (filename, path, source_url, total_bytes, received_bytes, status, is_torrent, started_at, completed_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    item.filename,
                    item.path,
                    item.source_url,
                    item.total_bytes as i64,
                    item.received_bytes as i64,
                    item.status,
                    if item.is_torrent { 1i64 } else { 0i64 },
                    now,
                    completed_at
                ],
            )
            .is_ok()
        {
            self.conn.last_insert_rowid()
        } else {
            0
        }
    }

    pub fn update_download_history(
        &self,
        id: i64,
        received_bytes: u64,
        total_bytes: u64,
        status: &str,
        completed: bool,
    ) {
        if id <= 0 {
            return;
        }
        let completed_at = if completed { unix_now() } else { 0 };
        let _ = self.conn.execute(
            "UPDATE download_history SET received_bytes = ?2, total_bytes = CASE WHEN ?3 > 0 THEN ?3 ELSE total_bytes END, status = ?4, completed_at = CASE WHEN ?5 > 0 THEN ?5 ELSE completed_at END WHERE id = ?1",
            params![id, received_bytes as i64, total_bytes as i64, status, completed_at],
        );
    }

    pub fn list_download_history(&self, limit: usize) -> Vec<DownloadHistoryRecord> {
        let mut out = Vec::new();
        let Ok(mut stmt) = self.conn.prepare(
            "SELECT id, filename, path, source_url, total_bytes, received_bytes, status, is_torrent, started_at, completed_at FROM download_history ORDER BY started_at DESC, id DESC LIMIT ?1",
        ) else {
            return out;
        };
        let rows = stmt.query_map(params![limit as i64], |r| {
            let total: i64 = r.get(4)?;
            let received: i64 = r.get(5)?;
            let is_t: i64 = r.get(7)?;
            Ok(DownloadHistoryRecord {
                id: r.get(0)?,
                filename: r.get(1)?,
                path: r.get(2)?,
                source_url: r.get(3)?,
                total_bytes: total.max(0) as u64,
                received_bytes: received.max(0) as u64,
                status: r.get(6)?,
                is_torrent: is_t != 0,
                started_at: r.get(8)?,
                completed_at: r.get(9)?,
            })
        });
        if let Ok(iter) = rows {
            for item in iter.flatten() {
                out.push(item);
            }
        }
        out
    }

    /// Forgets the downloads that ended and were saved as `path`.
    pub fn delete_replaced_download_history(&self, path: &str) {
        let _ = self.conn.execute(
            "DELETE FROM download_history WHERE lower(path) = lower(?1) AND status IN ('Complete', 'Interrupted') AND is_torrent = 0",
            params![path],
        );
    }

    pub fn delete_download_history(&self, id: i64) {
        let _ = self
            .conn
            .execute("DELETE FROM download_history WHERE id = ?1", params![id]);
    }

    pub fn upsert_completed_torrent_history(
        &self,
        filename: &str,
        path: &str,
        total_bytes: u64,
        received_bytes: u64,
    ) -> i64 {
        let existing_id: Option<i64> = self
            .conn
            .query_row(
                "SELECT id FROM download_history WHERE is_torrent = 1 AND lower(filename) = lower(?1) AND lower(path) = lower(?2) ORDER BY id DESC LIMIT 1",
                params![filename, path],
                |r| r.get(0),
            )
            .ok();
        if let Some(id) = existing_id {
            let now = unix_now();
            let _ = self.conn.execute(
                "UPDATE download_history SET received_bytes = ?2, total_bytes = CASE WHEN ?3 > 0 THEN ?3 ELSE total_bytes END, status = 'Complete', completed_at = CASE WHEN completed_at > 0 THEN completed_at ELSE ?4 END WHERE id = ?1",
                params![id, received_bytes as i64, total_bytes as i64, now],
            );
            return id;
        }
        self.insert_download_history(&NewDownloadHistory {
            filename,
            path,
            source_url: "",
            total_bytes,
            received_bytes,
            status: "Complete",
            is_torrent: true,
        })
    }

    pub fn cleanup_download_history(&self) {
        let _ = self.conn.execute(
            "DELETE FROM download_history
             WHERE is_torrent = 1
               AND id NOT IN (
                   SELECT MAX(id) FROM download_history
                   WHERE is_torrent = 1
                   GROUP BY lower(filename), lower(path)
               )",
            [],
        );
        let _ = self.conn.execute(
            "DELETE FROM download_history
             WHERE lower(source_url) LIKE '%permanently-removed.invalid%'
                OR (lower(replace(path, '/', '\\')) LIKE '%\\ebwebview\\webstore downloads\\%' AND lower(filename) LIKE '%.crx')",
            [],
        );
    }

    pub fn clear_completed_download_history(&self) {
        let _ = self.conn.execute(
            "DELETE FROM download_history WHERE status IN ('Complete', 'Interrupted')",
            [],
        );
    }

    #[cfg(test)]
    pub fn save_session(&self, tabs: &[(String, String, bool, bool, i64)]) {
        if let Ok(tx) = self.conn.unchecked_transaction() {
            let _ = tx.execute("DELETE FROM session_tabs", []);
            for (idx, (url, title, is_active, is_pinned, workspace_id)) in tabs.iter().enumerate() {
                let _ = tx.execute(
                    "INSERT INTO session_tabs (position, url, title, is_active, is_pinned, workspace_id) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![
                        idx as i64,
                        url,
                        title,
                        if *is_active { 1i64 } else { 0i64 },
                        if *is_pinned { 1i64 } else { 0i64 },
                        workspace_id
                    ],
                );
            }
            let _ = tx.commit();
        }
    }

    #[cfg(test)]
    pub fn clear_session(&self) {
        let _ = self.conn.execute("DELETE FROM session_tabs", []);
    }

    #[cfg(test)]
    pub fn load_session(&self) -> Vec<SavedSessionTab> {
        let Ok(mut stmt) = self.conn.prepare(
            "SELECT url, title, is_active, is_pinned, workspace_id FROM session_tabs ORDER BY position ASC",
        ) else {
            return Vec::new();
        };
        stmt.query_map([], |r| {
            let active: i64 = r.get(2)?;
            let pinned: i64 = r.get(3)?;
            Ok(SavedSessionTab {
                url: r.get(0)?,
                title: r.get(1)?,
                is_active: active != 0,
                is_pinned: pinned != 0,
                workspace_id: r.get(4)?,
                group_id: 0,
            })
        })
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default()
    }

    pub fn save_window_session(
        &self,
        window_id: &str,
        active_workspace_id: i64,
        placement: &WindowPlacement,
        tabs: &[(String, String, bool, bool, i64, i64)],
    ) {
        if window_id.is_empty() {
            return;
        }
        let now = unix_now();
        if let Ok(tx) = self.conn.unchecked_transaction() {
            let existing_z: Option<i64> = tx
                .query_row(
                    "SELECT z_order FROM session_windows WHERE window_id = ?1",
                    params![window_id],
                    |r| r.get(0),
                )
                .ok();
            let z_order = existing_z.unwrap_or_else(|| {
                tx.query_row(
                    "SELECT COALESCE(MAX(z_order) + 1, 0) FROM session_windows",
                    [],
                    |r| r.get(0),
                )
                .unwrap_or(0)
            });
            let _ = tx.execute(
                "INSERT INTO session_windows (window_id, z_order, active_workspace_id, x, y, width, height, maximized, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                 ON CONFLICT(window_id) DO UPDATE SET
                   active_workspace_id = excluded.active_workspace_id,
                   x = excluded.x,
                   y = excluded.y,
                   width = excluded.width,
                   height = excluded.height,
                   maximized = excluded.maximized,
                   updated_at = excluded.updated_at",
                params![
                    window_id,
                    z_order,
                    active_workspace_id,
                    placement.x,
                    placement.y,
                    placement.width,
                    placement.height,
                    if placement.maximized { 1i64 } else { 0i64 },
                    now
                ],
            );
            let _ = tx.execute(
                "DELETE FROM window_session_tabs WHERE window_id = ?1",
                params![window_id],
            );
            for (idx, (url, title, is_active, is_pinned, workspace_id, group_id)) in tabs.iter().enumerate() {
                let _ = tx.execute(
                    "INSERT INTO window_session_tabs (window_id, position, url, title, is_active, is_pinned, workspace_id, group_id) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    params![
                        window_id,
                        idx as i64,
                        url,
                        title,
                        if *is_active { 1i64 } else { 0i64 },
                        if *is_pinned { 1i64 } else { 0i64 },
                        workspace_id,
                        group_id
                    ],
                );
            }
            let _ = tx.commit();
        }
    }

    pub fn update_session_window_placement(
        &self,
        window_id: &str,
        active_workspace_id: i64,
        placement: &WindowPlacement,
    ) {
        self.save_window_placement(placement);
        if window_id.is_empty() {
            return;
        }
        let now = unix_now();
        let _ = self.conn.execute(
            "UPDATE session_windows SET active_workspace_id = ?1, x = ?2, y = ?3, width = ?4, height = ?5, maximized = ?6, updated_at = ?7 WHERE window_id = ?8",
            params![
                active_workspace_id,
                placement.x,
                placement.y,
                placement.width,
                placement.height,
                if placement.maximized { 1i64 } else { 0i64 },
                now,
                window_id
            ],
        );
    }

    pub fn delete_session_window(&self, window_id: &str) {
        if window_id.is_empty() {
            return;
        }
        if let Ok(tx) = self.conn.unchecked_transaction() {
            let _ = tx.execute(
                "DELETE FROM window_session_tabs WHERE window_id = ?1",
                params![window_id],
            );
            let _ = tx.execute(
                "DELETE FROM session_windows WHERE window_id = ?1",
                params![window_id],
            );
            let _ = tx.commit();
        }
    }

    pub fn prune_empty_session_windows(&self) {
        let _ = self.conn.execute(
            "DELETE FROM session_windows WHERE NOT EXISTS (SELECT 1 FROM window_session_tabs t WHERE t.window_id = session_windows.window_id)",
            [],
        );
    }

    pub fn list_session_windows(&self) -> Vec<SavedSessionWindow> {
        let Ok(mut stmt) = self.conn.prepare(
            "SELECT window_id, active_workspace_id, x, y, width, height, maximized
             FROM session_windows
             WHERE EXISTS (SELECT 1 FROM window_session_tabs t WHERE t.window_id = session_windows.window_id)
             ORDER BY z_order ASC, updated_at ASC",
        ) else {
            return Vec::new();
        };
        stmt.query_map([], |r| {
            let maximized: i64 = r.get(6)?;
            Ok(SavedSessionWindow {
                window_id: r.get(0)?,
                active_workspace_id: r.get(1)?,
                placement: WindowPlacement {
                    x: r.get(2)?,
                    y: r.get(3)?,
                    width: r.get(4)?,
                    height: r.get(5)?,
                    maximized: maximized != 0,
                },
            })
        })
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default()
    }

    pub fn load_window_tabs(&self, window_id: &str) -> Vec<SavedSessionTab> {
        let Ok(mut stmt) = self.conn.prepare(
            "SELECT url, title, is_active, is_pinned, workspace_id, group_id
             FROM window_session_tabs
             WHERE window_id = ?1
             ORDER BY position ASC",
        ) else {
            return Vec::new();
        };
        stmt.query_map(params![window_id], |r| {
            let active: i64 = r.get(2)?;
            let pinned: i64 = r.get(3)?;
            Ok(SavedSessionTab {
                url: r.get(0)?,
                title: r.get(1)?,
                is_active: active != 0,
                is_pinned: pinned != 0,
                workspace_id: r.get(4)?,
                group_id: r.get(5)?,
            })
        })
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default()
    }

    pub fn list_workspaces(&self) -> Vec<WorkspaceEntry> {
        let Ok(mut stmt) = self
            .conn
            .prepare("SELECT id, name, position, isolated FROM workspaces ORDER BY position ASC, id ASC")
        else {
            return Vec::new();
        };
        stmt.query_map([], |r| {
            Ok(WorkspaceEntry {
                id: r.get(0)?,
                name: r.get(1)?,
                position: r.get(2)?,
                isolated: r.get::<_, i64>(3)? != 0,
            })
        })
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default()
    }

    pub fn create_workspace(&self, name: &str) -> WorkspaceEntry {
        let clean = name.trim();
        let final_name = if clean.is_empty() { "Workspace" } else { clean };
        let next_pos: i64 = self
            .conn
            .query_row(
                "SELECT COALESCE(MAX(position), -1) + 1 FROM workspaces",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);
        let _ = self.conn.execute(
            "INSERT INTO workspaces (name, position, isolated) VALUES (?1, ?2, 0)",
            params![final_name, next_pos],
        );
        let id = self.conn.last_insert_rowid();
        WorkspaceEntry {
            id,
            name: final_name.to_string(),
            position: next_pos,
            isolated: false,
        }
    }

    pub fn upsert_workspace_by_name(&self, name: &str, isolated: bool) -> bool {
        let clean = name.trim();
        if clean.is_empty() {
            return false;
        }
        let existing: Option<i64> = self
            .conn
            .query_row(
                "SELECT id FROM workspaces WHERE lower(name) = lower(?1) LIMIT 1",
                params![clean],
                |r| r.get(0),
            )
            .ok();
        if let Some(id) = existing {
            self.set_workspace_isolated(id, isolated);
            return false;
        }
        let ws = self.create_workspace(clean);
        if isolated {
            self.set_workspace_isolated(ws.id, true);
        }
        true
    }

    pub fn set_workspace_isolated(&self, id: i64, isolated: bool) {
        let _ = self.conn.execute(
            "UPDATE workspaces SET isolated = ?1 WHERE id = ?2",
            params![if isolated { 1i64 } else { 0i64 }, id],
        );
    }

    pub fn list_recorded_flows(&self) -> Vec<RecordedFlow> {
        let Ok(mut stmt) = self.conn.prepare(
            "SELECT id, name, start_url, steps_json, created_at FROM recorded_flows ORDER BY created_at DESC, id DESC",
        ) else {
            return Vec::new();
        };
        stmt.query_map([], |r| {
            let steps_json: String = r.get(3)?;
            let step_count = serde_json::from_str::<Vec<serde_json::Value>>(&steps_json)
                .map(|v| v.len())
                .unwrap_or(0);
            Ok(RecordedFlow {
                id: r.get(0)?,
                name: r.get(1)?,
                start_url: r.get(2)?,
                steps_json,
                step_count,
                created_at: r.get(4)?,
            })
        })
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default()
    }

    pub fn get_recorded_flow(&self, id: i64) -> Option<RecordedFlow> {
        self.conn
            .query_row(
                "SELECT id, name, start_url, steps_json, created_at FROM recorded_flows WHERE id = ?1",
                params![id],
                |r| {
                    let steps_json: String = r.get(3)?;
                    let step_count = serde_json::from_str::<Vec<serde_json::Value>>(&steps_json)
                        .map(|v| v.len())
                        .unwrap_or(0);
                    Ok(RecordedFlow {
                        id: r.get(0)?,
                        name: r.get(1)?,
                        start_url: r.get(2)?,
                        steps_json,
                        step_count,
                        created_at: r.get(4)?,
                    })
                },
            )
            .ok()
    }

    pub fn find_recorded_flow_by_name(&self, name: &str) -> Option<RecordedFlow> {
        let clean = name.trim();
        if clean.is_empty() {
            return None;
        }
        self.conn
            .query_row(
                "SELECT id, name, start_url, steps_json, created_at FROM recorded_flows WHERE LOWER(name) = LOWER(?1) ORDER BY id DESC LIMIT 1",
                params![clean],
                |r| {
                    let steps_json: String = r.get(3)?;
                    let step_count = serde_json::from_str::<Vec<serde_json::Value>>(&steps_json)
                        .map(|v| v.len())
                        .unwrap_or(0);
                    Ok(RecordedFlow {
                        id: r.get(0)?,
                        name: r.get(1)?,
                        start_url: r.get(2)?,
                        steps_json,
                        step_count,
                        created_at: r.get(4)?,
                    })
                },
            )
            .ok()
    }

    pub fn upsert_recorded_flow(&self, name: &str, start_url: &str, steps_json: &str) -> bool {
        if self.find_recorded_flow_by_name(name).is_some() {
            return false;
        }
        self.save_recorded_flow(name, start_url, steps_json);
        true
    }

    pub fn save_recorded_flow(&self, name: &str, start_url: &str, steps_json: &str) -> RecordedFlow {
        let clean = name.trim();
        let final_name = if clean.is_empty() { "Untitled Flow" } else { clean };
        let now = unix_now();
        let _ = self.conn.execute(
            "INSERT INTO recorded_flows (name, start_url, steps_json, created_at) VALUES (?1, ?2, ?3, ?4)",
            params![final_name, start_url.trim(), steps_json, now],
        );
        let id = self.conn.last_insert_rowid();
        let step_count = serde_json::from_str::<Vec<serde_json::Value>>(steps_json)
            .map(|v| v.len())
            .unwrap_or(0);
        RecordedFlow {
            id,
            name: final_name.to_string(),
            start_url: start_url.trim().to_string(),
            steps_json: steps_json.to_string(),
            step_count,
            created_at: now,
        }
    }

    pub fn delete_recorded_flow(&self, id: i64) {
        let _ = self
            .conn
            .execute("DELETE FROM recorded_flows WHERE id = ?1", params![id]);
    }

    pub fn rename_workspace(&self, id: i64, name: &str) {
        let clean = name.trim();
        if clean.is_empty() {
            return;
        }
        let _ = self.conn.execute(
            "UPDATE workspaces SET name = ?1 WHERE id = ?2",
            params![clean, id],
        );
    }

    pub fn delete_workspace(&self, id: i64) -> bool {
        let count: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM workspaces", [], |r| r.get(0))
            .unwrap_or(0);
        if count <= 1 {
            return false;
        }
        self.conn
            .execute("DELETE FROM workspaces WHERE id = ?1", params![id])
            .map(|n| n > 0)
            .unwrap_or(false)
    }

    pub fn load_active_workspace_id(&self) -> Option<i64> {
        self.get_meta("active_workspace_id")?.parse().ok()
    }

    pub fn save_active_workspace_id(&self, id: i64) {
        self.set_meta_value("active_workspace_id", &id.to_string());
    }

    pub fn push_closed_tab(&self, url: &str, title: &str) {
        if url.trim().is_empty() {
            return;
        }
        let _ = self.conn.execute(
            "INSERT INTO closed_tabs (url, title, closed_at) VALUES (?1, ?2, ?3)",
            params![url.trim(), title.trim(), unix_now()],
        );
        // Prune oldest beyond MAX_CLOSED_TABS
        let _ = self.conn.execute(
            r#"
            DELETE FROM closed_tabs
            WHERE id NOT IN (
                SELECT id FROM closed_tabs ORDER BY id DESC LIMIT ?1
            )
            "#,
            params![MAX_CLOSED_TABS as i64],
        );
    }

    pub fn pop_closed_tab(&self) -> Option<ClosedTabEntry> {
        let row: Option<(i64, String, String)> = self
            .conn
            .query_row(
                "SELECT id, url, title FROM closed_tabs ORDER BY id DESC LIMIT 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .ok();
        let (id, url, title) = row?;
        let _ = self
            .conn
            .execute("DELETE FROM closed_tabs WHERE id = ?1", params![id]);
        Some(ClosedTabEntry { url, title })
    }

    pub fn closed_tab_count(&self) -> usize {
        self.conn
            .query_row("SELECT COUNT(*) FROM closed_tabs", [], |r| r.get::<_, i64>(0))
            .unwrap_or(0)
            .max(0) as usize
    }

    pub fn list_recent_closed_tabs(&self, limit: usize) -> Vec<(String, String, i64)> {
        if limit == 0 {
            return Vec::new();
        }
        let fetch = (limit.saturating_mul(3)).max(limit) as i64;
        let Ok(mut stmt) = self
            .conn
            .prepare("SELECT url, title, closed_at FROM closed_tabs ORDER BY id DESC LIMIT ?1")
        else {
            return Vec::new();
        };
        let Ok(rows) = stmt.query_map(params![fetch], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
            ))
        }) else {
            return Vec::new();
        };
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        for (url, title, closed_at) in rows.flatten() {
            let norm = url.trim().trim_end_matches('/').to_ascii_lowercase();
            if norm.is_empty() || !seen.insert(norm) {
                continue;
            }
            out.push((url, title, closed_at));
            if out.len() >= limit {
                break;
            }
        }
        out
    }

    pub fn list_recent_history(&self, limit: usize) -> Vec<(String, String, i64)> {
        if limit == 0 {
            return Vec::new();
        }
        let Ok(mut stmt) = self
            .conn
            .prepare("SELECT url, title, last_visited FROM history ORDER BY last_visited DESC LIMIT ?1")
        else {
            return Vec::new();
        };
        let Ok(rows) = stmt.query_map(params![limit as i64], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
            ))
        }) else {
            return Vec::new();
        };
        rows.flatten().collect()
    }
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn is_trackable_url(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

/// Converts user search text into a safe FTS5 prefix query, stripping punctuation that could break MATCH syntax.
/// Address that identifies a saved article. Links into the same page share one copy, but `#/` and
/// `#!` name separate pages on some sites.
fn article_key(url: &str) -> &str {
    match url.split_once('#') {
        Some((page, part)) if !part.starts_with(['/', '!']) => page,
        _ => url,
    }
}

fn build_fts_query(raw: &str) -> Option<String> {
    let tokens: Vec<String> = raw
        .split_whitespace()
        .map(|tok| {
            tok.chars()
                .filter(|c| c.is_alphanumeric() || *c == '_')
                .collect::<String>()
        })
        .filter(|t| !t.is_empty())
        .map(|t| format!("\"{t}\"*"))
        .collect();

    if tokens.is_empty() {
        None
    } else {
        Some(tokens.join(" "))
    }
}

fn strip_unread_prefix(title: &str) -> &str {
    let mut s = title.trim();
    loop {
        let rest = if let Some(after) = s.strip_prefix('(') {
            after
                .split_once(')')
                .filter(|(inner, _)| {
                    !inner.is_empty() && inner.chars().all(|c| c.is_ascii_digit() || c == '+')
                })
                .map(|(_, r)| r.trim_start())
        } else if let Some(after) = s.strip_prefix('[') {
            after
                .split_once(']')
                .filter(|(inner, _)| {
                    !inner.is_empty() && inner.chars().all(|c| c.is_ascii_digit() || c == '+')
                })
                .map(|(_, r)| r.trim_start())
        } else {
            None
        };
        match rest {
            Some(next) if !next.is_empty() => s = next,
            _ => break,
        }
    }
    s
}

pub(crate) fn derive_badge(title: &str, url: &str) -> String {
    let cleaned = strip_unread_prefix(title);
    let alpha_words: Vec<&str> = cleaned
        .split_whitespace()
        .filter(|w| w.chars().any(|c| c.is_alphabetic()))
        .collect();
    if alpha_words.len() >= 2 {
        let a = alpha_words[0].chars().find(|c| c.is_alphabetic());
        let b = alpha_words[1].chars().find(|c| c.is_alphabetic());
        if let (Some(a), Some(b)) = (a, b) {
            return format!("{}{}", a.to_ascii_uppercase(), b.to_ascii_uppercase());
        }
    }
    if let Some(first) = alpha_words.first() {
        let chars: String = first
            .chars()
            .filter(|c| c.is_alphabetic())
            .take(2)
            .map(|c| c.to_ascii_uppercase())
            .collect();
        if !chars.is_empty() {
            return chars;
        }
    }

    let words: Vec<&str> = cleaned
        .split_whitespace()
        .filter(|w| w.chars().any(|c| c.is_alphanumeric()))
        .collect();
    if words.len() >= 2 {
        let a = words[0].chars().find(|c| c.is_alphanumeric());
        let b = words[1].chars().find(|c| c.is_alphanumeric());
        if let (Some(a), Some(b)) = (a, b) {
            return format!("{}{}", a.to_ascii_uppercase(), b.to_ascii_uppercase());
        }
    }
    if let Some(first) = words.first() {
        let chars: String = first
            .chars()
            .filter(|c| c.is_alphanumeric())
            .take(2)
            .map(|c| c.to_ascii_uppercase())
            .collect();
        if !chars.is_empty() {
            return chars;
        }
    }
    url.chars()
        .find(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_uppercase().to_string())
        .unwrap_or_else(|| "E".to_string())
}

pub fn normalize_video_key(raw_url: &str) -> Option<String> {
    let url = url::Url::parse(raw_url.trim()).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let host = url.host_str()?.to_ascii_lowercase();
    if matches!(
        host.as_str(),
        "youtube.com" | "www.youtube.com" | "m.youtube.com"
    ) && url.path() == "/watch"
    {
        if let Some((_, v)) = url
            .query_pairs()
            .find(|(k, v)| k == "v" && !v.trim().is_empty())
        {
            return Some(format!("yt:{}", v.trim()));
        }
    }
    if host == "youtu.be" {
        if let Some(id) = url.path_segments().and_then(|mut s| s.next()) {
            let trimmed = id.trim();
            if !trimmed.is_empty() {
                return Some(format!("yt:{trimmed}"));
            }
        }
    }
    Some(format!("{}://{}{}", url.scheme(), host, url.path()))
}

pub fn url_has_explicit_timestamp(raw_url: &str) -> bool {
    let Ok(url) = url::Url::parse(raw_url.trim()) else {
        return false;
    };
    url.query_pairs().any(|(k, v)| {
        let kl = k.to_ascii_lowercase();
        !v.trim().is_empty() && matches!(kl.as_str(), "t" | "start" | "time_continue")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_fts5_and_visit_counts() {
        let db = Storage::open_in_memory().unwrap();
        db.record_visit("https://rust-lang.org/", "Rust Programming Language");
        db.record_visit("https://rust-lang.org/", "Rust Language");
        db.record_visit("https://sqlite.org/fts5.html", "SQLite FTS5 Extension");
        // Non-http URLs ignored
        db.record_visit("edgey://newtab", "Speed Dial");

        let all = db.search_history("", 10);
        assert_eq!(all.len(), 2);
        let rust = all.iter().find(|h| h.url.contains("rust-lang")).unwrap();
        assert_eq!(rust.visit_count, 2);
        assert_eq!(rust.title, "Rust Language");

        let hits = db.search_history("ft\"", 10);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].url, "https://sqlite.org/fts5.html");

        db.push_closed_tab("https://sqlite.org/fts5.html", "FTS5");
        db.toggle_bookmark("https://kept.example/", "Kept");
        db.upsert_host_favicon("kept.example", "data:image/png;base64,AA");
        db.upsert_host_favicon("sqlite.org", "data:image/png;base64,AA");
        db.clear_history();
        assert!(db.search_history("", 10).is_empty());
        assert!(db.pop_closed_tab().is_none());
        assert!(db.has_host_favicon("kept.example"));
        assert!(!db.has_host_favicon("sqlite.org"));
    }

    #[test]
    fn bookmarks_toggle_and_fts5() {
        let db = Storage::open_in_memory().unwrap();
        assert!(!db.is_bookmarked("https://github.com/brave/adblock-rust"));
        assert!(db.toggle_bookmark("https://github.com/brave/adblock-rust", "adblock-rust"));
        assert!(db.is_bookmarked("https://github.com/brave/adblock-rust"));

        let hits = db.search_bookmarks("adbl", 10);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].title, "adblock-rust");

        assert!(!db.toggle_bookmark("https://github.com/brave/adblock-rust", "adblock-rust"));
        assert!(!db.is_bookmarked("https://github.com/brave/adblock-rust"));
        assert!(db.search_bookmarks("adbl", 10).is_empty());
    }

    #[test]
    fn speed_dial_seed_add_remove() {
        let db = Storage::open_in_memory().unwrap();
        let initial = db.list_speed_dial();
        assert_eq!(initial.len(), 8);
        assert_eq!(initial[0].title, "Google");

        let after_add = db.add_speed_dial("Docs RS", "https://docs.rs");
        assert_eq!(after_add.len(), 9);
        let added = after_add.last().unwrap();
        assert_eq!(added.badge, "DR");

        let after_remove = db.remove_speed_dial(added.id);
        assert_eq!(after_remove.len(), 8);
    }

    #[test]
    fn session_and_closed_tabs_cap() {
        let db = Storage::open_in_memory().unwrap();
        db.save_session(&[
            ("edgey://newtab".into(), "Speed Dial".into(), false, true, 1),
            ("https://github.com".into(), "GitHub".into(), true, false, 1),
        ]);
        let loaded = db.load_session();
        assert_eq!(loaded.len(), 2);
        assert!(!loaded[0].is_active);
        assert!(loaded[0].is_pinned);
        assert!(loaded[1].is_active);
        assert!(!loaded[1].is_pinned);
        assert_eq!(loaded[1].url, "https://github.com");

        for i in 0..105 {
            db.push_closed_tab(&format!("https://example.com/{i}"), &format!("Page {i}"));
        }
        assert_eq!(db.closed_tab_count(), MAX_CLOSED_TABS);
        let popped = db.pop_closed_tab().unwrap();
        assert_eq!(popped.url, "https://example.com/104");
        assert_eq!(db.closed_tab_count(), MAX_CLOSED_TABS - 1);
    }

    #[test]
    fn vault_credentials_crud() {
        let db = Storage::open_in_memory().unwrap();
        db.upsert_vault_credential("https://github.com", "robbi", &[1u8; 12], &[2u8; 20]);
        let list = db.list_vault_credentials();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].username, "robbi");

        // Update existing origin+username
        db.upsert_vault_credential("https://github.com", "robbi", &[3u8; 12], &[4u8; 20]);
        let found = db.find_vault_credentials_for_origin("https://github.com");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].password_nonce, vec![3u8; 12]);

        db.delete_vault_credential(found[0].id);
        assert!(db.list_vault_credentials().is_empty());
    }

    #[test]
    fn clear_session_empties_saved_tabs_keeps_closed_stack() {
        let db = Storage::open_in_memory().unwrap();
        db.save_session(&[("https://example.com".into(), "Example".into(), true, false, 1)]);
        db.push_closed_tab("https://example.com", "Example");
        assert_eq!(db.load_session().len(), 1);
        assert_eq!(db.closed_tab_count(), 1);

        db.clear_session();
        assert!(db.load_session().is_empty());
        assert_eq!(db.closed_tab_count(), 1);
        assert_eq!(
            db.pop_closed_tab().unwrap().url,
            "https://example.com"
        );
    }

    #[test]
    fn pinned_session_and_keywords_crud() {
        let db = Storage::open_in_memory().unwrap();
        assert!(db.import_bookmark("https://crates.io", "crates.io"));
        assert!(!db.import_bookmark("https://crates.io", "duplicate"));

        db.upsert_search_keyword("cr", "crates.io", "https://crates.io/search?q={query}");
        assert!(db.list_search_keywords().iter().any(|k| k.keyword == "cr"));

        db.delete_search_keyword("cr");
        assert!(!db.list_search_keywords().iter().any(|k| k.keyword == "cr"));
    }

    #[test]
    fn autocomplete_url_candidates_matches_bookmarks_and_history() {
        let db = Storage::open_in_memory().unwrap();
        assert!(db.import_bookmark("https://github.com/brave/adblock-rust", "adblock-rust"));
        db.record_visit("https://github.com/rust-lang/rust", "Rust");
        db.record_visit("https://www.youtube.com/watch?v=123", "Video");

        let cands = db.autocomplete_url_candidates("git", 10);
        assert_eq!(cands.len(), 2);
        assert_eq!(cands[0], "https://github.com/brave/adblock-rust");
        assert_eq!(cands[1], "https://github.com/rust-lang/rust");

        let cands2 = db.autocomplete_url_candidates("github.c", 10);
        assert_eq!(cands2.len(), 2);

        let cands3 = db.autocomplete_url_candidates("https://www.you", 10);
        assert_eq!(cands3, vec!["https://www.youtube.com/watch?v=123"]);

        // The path keeps its case but matches in any case; other sites that only mention the text
        // can't be completed, so they are left out.
        db.record_visit("https://example.org/?next=github.com", "Elsewhere");
        db.record_visit("https://docs.example/Guide/Intro_1", "Guide");
        db.record_visit("https://docs.example/Guide/IntroX1", "Guide X");
        assert_eq!(db.autocomplete_url_candidates("github.c", 10).len(), 2);
        assert_eq!(
            db.autocomplete_url_candidates("Docs.example/guide/intro_", 10),
            vec!["https://docs.example/Guide/Intro_1"]
        );

        assert!(db.autocomplete_url_candidates("g foo", 10).is_empty());
        assert!(db.autocomplete_url_candidates("", 10).is_empty());
    }

    #[test]
    fn speed_dial_edit_updates_title_url_and_badge() {
        let db = Storage::open_in_memory().unwrap();
        let tiles = db.add_speed_dial("Old Docs", "https://example.com");
        let added = tiles.iter().find(|t| t.title == "Old Docs").unwrap();
        let id = added.id;
        let pos = added.position;

        let updated = db.update_speed_dial(id, "Rust Book", "https://doc.rust-lang.org/book/");
        let tile = updated.iter().find(|t| t.id == id).unwrap();
        assert_eq!(tile.position, pos);
        assert_eq!(tile.title, "Rust Book");
        assert_eq!(tile.url, "https://doc.rust-lang.org/book/");
        assert_eq!(tile.badge, "RB");
    }

    #[test]
    fn recent_speed_dial_suggestions_excludes_existing_tiles_and_orders_most_recent() {
        let db = Storage::open_in_memory().unwrap();
        // Default speed dial includes https://github.com (no trailing slash) and https://www.google.com
        db.conn
            .execute(
                "INSERT INTO history (url, title, visit_count, last_visited) VALUES (?1, ?2, 1, 100)",
                params!["https://old.example/", "Old Site"],
            )
            .unwrap();
        db.conn
            .execute(
                "INSERT INTO history (url, title, visit_count, last_visited) VALUES (?1, ?2, 1, 300)",
                params!["https://new.example/path", "New Site"],
            )
            .unwrap();
        db.conn
            .execute(
                "INSERT INTO history (url, title, visit_count, last_visited) VALUES (?1, ?2, 5, 400)",
                params!["https://github.com/", "GitHub"],
            )
            .unwrap();
        db.conn
            .execute(
                "INSERT INTO history (url, title, visit_count, last_visited) VALUES (?1, ?2, 2, 200)",
                params!["https://mid.example", "Mid Site"],
            )
            .unwrap();

        let suggestions = db.recent_speed_dial_suggestions(8);
        let urls: Vec<&str> = suggestions.iter().map(|s| s.1.as_str()).collect();
        assert_eq!(
            urls,
            vec!["https://new.example/path", "https://mid.example", "https://old.example/"]
        );
        assert_eq!(suggestions[0].0, "New Site");
        assert_eq!(suggestions[0].2, "NS");
    }

    #[test]
    fn derive_badge_strips_unread_and_numeric_prefixes() {
        assert_eq!(derive_badge("(9) Twitch hired a real one.. - YouTube", "https://youtube.com/watch?v=1"), "TH");
        assert_eq!(derive_badge("[12+] Inbox - Mail", "https://mail.example"), "IM");
        assert_eq!(derive_badge("0.11 → 0.12 Upgrade guide | Wiki", "https://wiki.example"), "UG");
        assert_eq!(derive_badge("Docs.rs", "https://docs.rs"), "DO");
        assert_eq!(derive_badge("123 456", "https://example.com"), "14");
    }

    #[test]
    fn recent_closed_and_history_for_speed_dial() {
        let db = Storage::open_in_memory().unwrap();
        db.conn
            .execute(
                "INSERT INTO closed_tabs (url, title, closed_at) VALUES (?1, ?2, ?3)",
                params!["https://old.example/", "Old Closed", 100],
            )
            .unwrap();
        db.conn
            .execute(
                "INSERT INTO closed_tabs (url, title, closed_at) VALUES (?1, ?2, ?3)",
                params!["https://dup.example/", "Dup Older", 200],
            )
            .unwrap();
        db.conn
            .execute(
                "INSERT INTO closed_tabs (url, title, closed_at) VALUES (?1, ?2, ?3)",
                params!["https://dup.example", "Dup Newer", 300],
            )
            .unwrap();
        db.conn
            .execute(
                "INSERT INTO closed_tabs (url, title, closed_at) VALUES (?1, ?2, ?3)",
                params!["https://latest.example/page", "Latest Closed", 400],
            )
            .unwrap();

        let closed = db.list_recent_closed_tabs(2);
        assert_eq!(closed.len(), 2);
        assert_eq!(closed[0].0, "https://latest.example/page");
        assert_eq!(closed[0].1, "Latest Closed");
        assert_eq!(closed[1].0, "https://dup.example");
        assert_eq!(closed[1].1, "Dup Newer");

        let closed_all = db.list_recent_closed_tabs(5);
        assert_eq!(closed_all.len(), 3);
        assert_eq!(closed_all[2].0, "https://old.example/");

        db.conn
            .execute(
                "INSERT INTO history (url, title, visit_count, last_visited) VALUES (?1, ?2, 1, 150)",
                params!["https://h1.example", "H1"],
            )
            .unwrap();
        db.conn
            .execute(
                "INSERT INTO history (url, title, visit_count, last_visited) VALUES (?1, ?2, 1, 350)",
                params!["https://h2.example", "H2"],
            )
            .unwrap();
        db.conn
            .execute(
                "INSERT INTO history (url, title, visit_count, last_visited) VALUES (?1, ?2, 1, 250)",
                params!["https://h3.example", "H3"],
            )
            .unwrap();
        let hist = db.list_recent_history(2);
        assert_eq!(hist.len(), 2);
        assert_eq!(hist[0].0, "https://h2.example");
        assert_eq!(hist[1].0, "https://h3.example");
    }

    #[test]
    fn window_placement_round_trip() {
        let db = Storage::open_in_memory().unwrap();
        assert_eq!(db.load_window_placement(), None);
        let wp = WindowPlacement {
            x: 120,
            y: 80,
            width: 1440,
            height: 900,
            maximized: true,
        };
        db.save_window_placement(&wp);
        assert_eq!(db.load_window_placement(), Some(wp));
    }

    #[test]
    fn vault_site_lookup_matches_www_variant() {
        let db = Storage::open_in_memory().unwrap();
        db.upsert_vault_credential("https://www.reddit.com", "alice", &[1u8; 12], &[2u8; 20]);
        db.upsert_vault_credential("https://reddit.com", "bob", &[3u8; 12], &[4u8; 20]);
        db.upsert_vault_credential("https://old.reddit.com", "charlie", &[5u8; 12], &[6u8; 20]);

        let found = db.find_vault_credentials_for_site("https://reddit.com");
        let users: Vec<&str> = found.iter().map(|r| r.username.as_str()).collect();
        // Exact origin first, then www. variant; unrelated subdomain excluded
        assert_eq!(users, vec!["bob", "alice"]);
    }

    #[test]
    fn workspaces_crud_and_session_workspace_id() {
        let db = Storage::open_in_memory().unwrap();
        let initial = db.list_workspaces();
        assert_eq!(initial.len(), 1);
        assert_eq!(initial[0].name, "Main");
        assert!(!db.delete_workspace(initial[0].id));

        let dev = db.create_workspace("Dev");
        assert_eq!(dev.name, "Dev");
        db.rename_workspace(dev.id, "Code");
        assert_eq!(db.list_workspaces()[1].name, "Code");

        db.save_active_workspace_id(dev.id);
        assert_eq!(db.load_active_workspace_id(), Some(dev.id));

        db.save_session(&[
            ("https://a.example".into(), "A".into(), false, false, initial[0].id),
            ("https://b.example".into(), "B".into(), true, true, dev.id),
        ]);
        let loaded = db.load_session();
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded[0].workspace_id, initial[0].id);
        assert_eq!(loaded[1].workspace_id, dev.id);
        assert!(loaded[1].is_pinned);

        assert!(db.delete_workspace(dev.id));
        assert_eq!(db.list_workspaces().len(), 1);
    }

    #[test]
    fn site_prefs_zoom_and_css_crud() {
        let db = Storage::open_in_memory().unwrap();
        assert!(db.get_site_prefs("example.com").is_none());
        db.set_site_zoom("Example.com", 1.25);
        db.set_site_css("example.com", "body { max-width: 900px; }");
        let p = db.get_site_prefs("example.com").unwrap();
        assert!((p.zoom_factor - 1.25).abs() < 0.001);
        assert_eq!(p.custom_css, "body { max-width: 900px; }");
        assert_eq!(db.list_site_prefs().len(), 1);
        db.delete_site_pref("example.com");
        assert!(db.list_site_prefs().is_empty());
    }

    #[test]
    fn speed_dial_reorder_folders_and_favicons() {
        let db = Storage::open_in_memory().unwrap();
        let tiles = db.add_speed_dial_with_folder("Crates", "https://crates.example", "Dev");
        let added = tiles.iter().find(|t| t.title == "Crates").unwrap();
        assert_eq!(added.folder_name, "Dev");

        db.upsert_host_favicon("crates.example", "data:image/png;base64,AAAA");
        assert!(db.has_host_favicon("crates.example"));
        let refreshed = db.list_speed_dial();
        assert_eq!(
            refreshed.iter().find(|t| t.id == added.id).unwrap().favicon_data,
            "data:image/png;base64,AAAA"
        );

        let first_id = refreshed[0].id;
        let reordered = db.reorder_speed_dial(added.id, first_id);
        assert_eq!(reordered[0].id, added.id);
    }

    #[test]
    fn speed_dial_root_reorder_and_folder_merge() {
        let db = Storage::open_in_memory().unwrap();
        let initial = db.list_speed_dial();
        assert!(initial.len() >= 4);
        let a = initial[0].id;
        let b = initial[1].id;
        let c = initial[2].id;
        let d = initial[3].id;

        // Merge a onto b -> creates "Folder" at b's slot (index 0)
        let (f1, after1) = db.merge_speed_dial_into_folder(a, b);
        assert_eq!(f1, "Folder");
        assert_eq!(after1[0].id, b);
        assert_eq!(after1[0].folder_name, "Folder");
        assert_eq!(after1[1].id, a);
        assert_eq!(after1[1].folder_name, "Folder");

        // Merge c onto d -> creates "Folder 2"
        let (f2, after2) = db.merge_speed_dial_into_folder(c, d);
        assert_eq!(f2, "Folder 2");
        assert!(after2.iter().any(|t| t.id == c && t.folder_name == "Folder 2"));
        assert!(after2.iter().any(|t| t.id == d && t.folder_name == "Folder 2"));

        // Add an extra tile e at end, then add e into "Folder" -> stays after a/b without jumping Folder 2
        let with_e = db.add_speed_dial_with_folder("Extra", "https://extra.example", "");
        let e = with_e.iter().find(|t| t.title == "Extra").unwrap().id;
        let after_add = db.add_speed_dial_to_folder(e, "Folder");
        let f1_ids: Vec<i64> = after_add
            .iter()
            .filter(|t| t.folder_name == "Folder")
            .map(|t| t.id)
            .collect();
        assert_eq!(f1_ids, vec![b, a, e]);

        // Reorder "Folder" to root index 1 (after "Folder 2")
        let after_move = db.reorder_speed_dial_root(None, Some("Folder"), 1);
        assert_eq!(after_move[0].folder_name, "Folder 2");
        assert_eq!(after_move[1].folder_name, "Folder 2");
        assert_eq!(after_move[2].folder_name, "Folder");
        assert_eq!(after_move[3].folder_name, "Folder");
        assert_eq!(after_move[4].folder_name, "Folder");
    }

    #[test]
    fn rename_speed_dial_folder_updates_all_tiles() {
        let db = Storage::open_in_memory().unwrap();
        let initial = db.list_speed_dial();
        let a = initial[0].id;
        let b = initial[1].id;
        let c = initial[2].id;
        let d = initial[3].id;
        db.merge_speed_dial_into_folder(a, b);
        db.merge_speed_dial_into_folder(c, d);

        let renamed = db.rename_speed_dial_folder("Folder", "Work");
        assert_eq!(
            renamed.iter().filter(|t| t.folder_name == "Work").count(),
            2
        );
        assert_eq!(
            renamed.iter().filter(|t| t.folder_name == "Folder").count(),
            0
        );
        assert_eq!(
            renamed.iter().filter(|t| t.folder_name == "Folder 2").count(),
            2
        );

        let removed_from = db.remove_speed_dial_from_folder(a);
        assert_eq!(removed_from.as_deref(), Some("Work"));
        let after = db.list_speed_dial();
        let moved = after.iter().find(|t| t.id == a).unwrap();
        assert!(moved.folder_name.is_empty());
        assert_eq!(after.iter().filter(|t| t.folder_name == "Work").count(), 1);
        assert!(db.remove_speed_dial_from_folder(a).is_none());
    }

    #[test]
    fn multi_window_session_crud_and_migration() {
        let db = Storage::open_in_memory().unwrap();
        let wp1 = WindowPlacement {
            x: 100,
            y: 120,
            width: 1200,
            height: 800,
            maximized: false,
        };
        let wp2 = WindowPlacement {
            x: 200,
            y: 240,
            width: 1400,
            height: 900,
            maximized: true,
        };
        db.save_window_session(
            "w1",
            1,
            &wp1,
            &[("https://one.example".into(), "One".into(), true, false, 1, 0)],
        );
        db.save_window_session(
            "w2",
            2,
            &wp2,
            &[
                ("https://two-a.example".into(), "TwoA".into(), false, true, 2, 0),
                ("https://two-b.example".into(), "TwoB".into(), true, false, 2, 0),
            ],
        );
        db.save_window_session("w-empty", 1, &wp1, &[]);
        db.prune_empty_session_windows();

        let windows = db.list_session_windows();
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0].window_id, "w1");
        assert_eq!(windows[0].placement, wp1);
        assert_eq!(windows[1].window_id, "w2");
        assert_eq!(windows[1].active_workspace_id, 2);
        assert_eq!(windows[1].placement, wp2);

        let t1 = db.load_window_tabs("w1");
        let t2 = db.load_window_tabs("w2");
        assert_eq!(t1.len(), 1);
        assert_eq!(t1[0].url, "https://one.example");
        assert_eq!(t2.len(), 2);
        assert!(t2[0].is_pinned);
        assert_eq!(t2[1].url, "https://two-b.example");

        db.delete_session_window("w1");
        let after = db.list_session_windows();
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].window_id, "w2");
    }

    #[test]
    fn tab_groups_crud_and_session_group_id() {
        let db = Storage::open_in_memory().unwrap();
        let g = db.create_tab_group("Research", "sage");
        assert_eq!(g.name, "Research");
        assert_eq!(g.color, "sage");
        assert!(!g.collapsed);
        db.rename_tab_group(g.id, "Docs");
        db.set_tab_group_color(g.id, "amber");
        db.set_tab_group_collapsed(g.id, true);
        let list = db.list_tab_groups();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].name, "Docs");
        assert_eq!(list[0].color, "amber");
        assert!(list[0].collapsed);

        let wp = WindowPlacement {
            x: 0,
            y: 0,
            width: 1200,
            height: 800,
            maximized: false,
        };
        db.save_window_session(
            "wg",
            1,
            &wp,
            &[("https://rust-lang.org".into(), "Rust".into(), true, false, 1, g.id)],
        );
        assert_eq!(db.load_window_tabs("wg")[0].group_id, g.id);

        db.delete_tab_group(g.id);
        assert!(db.list_tab_groups().is_empty());
        assert_eq!(db.load_window_tabs("wg")[0].group_id, 0);
    }

    #[test]
    fn site_prefs_auto_dark_and_disable_js() {
        let db = Storage::open_in_memory().unwrap();
        db.set_site_auto_dark("news.example", true);
        db.set_site_disable_js("news.example", true);
        let p = db.get_site_prefs("news.example").unwrap();
        assert!(p.auto_dark);
        assert!(p.disable_js);
        assert!((p.zoom_factor - 1.0).abs() < 0.001);
        db.set_site_auto_dark("news.example", false);
        let p2 = db.get_site_prefs("news.example").unwrap();
        assert!(!p2.auto_dark);
        assert!(p2.disable_js);
    }

    #[test]
    fn fx_rates_meta_round_trip() {
        let db = Storage::open_in_memory().unwrap();
        assert!(db.load_fx_rates().is_none());
        db.save_fx_rates(r#"{"EUR":1.0,"USD":1.1}"#, 12345);
        let (map, ts) = db.load_fx_rates().unwrap();
        assert_eq!(ts, 12345);
        assert!((map["USD"] - 1.1).abs() < 0.0001);
    }

    #[test]
    fn video_resume_key_and_crud() {
        assert_eq!(
            normalize_video_key("https://www.youtube.com/watch?v=abc123&list=PL999"),
            Some("yt:abc123".to_string())
        );
        assert_eq!(
            normalize_video_key("https://youtu.be/abc123?si=xyz"),
            Some("yt:abc123".to_string())
        );
        assert_eq!(
            normalize_video_key("https://m.youtube.com/watch?v=abc123"),
            Some("yt:abc123".to_string())
        );
        assert_eq!(
            normalize_video_key("https://example.com/video.mp4?token=1"),
            Some("https://example.com/video.mp4".to_string())
        );
        assert!(url_has_explicit_timestamp("https://www.youtube.com/watch?v=abc&t=120s"));
        assert!(url_has_explicit_timestamp("https://youtu.be/abc?start=45"));
        assert!(!url_has_explicit_timestamp("https://www.youtube.com/watch?v=abc&list=xyz"));

        let db = Storage::open_in_memory().unwrap();
        assert!(db.get_video_resume("yt:abc123").is_none());
        db.upsert_video_resume("yt:abc123", 185);
        assert_eq!(db.get_video_resume("yt:abc123"), Some(185));
        db.upsert_video_resume("yt:abc123", 320);
        assert_eq!(db.get_video_resume("yt:abc123"), Some(320));
        db.delete_video_resume("yt:abc123");
        assert!(db.get_video_resume("yt:abc123").is_none());
    }

    #[test]
    fn download_history_crud_and_clear_completed() {
        let db = Storage::open_in_memory().unwrap();
        let id1 = db.insert_download_history(&NewDownloadHistory {
            filename: "setup.exe",
            path: "C:\\Downloads\\setup.exe",
            source_url: "https://example.com/setup.exe",
            total_bytes: 1024,
            received_bytes: 0,
            status: "Downloading",
            is_torrent: false,
        });
        assert!(id1 > 0);
        db.update_download_history(id1, 1024, 1024, "Complete", true);

        let id2 = db.insert_download_history(&NewDownloadHistory {
            filename: "ubuntu.iso",
            path: "C:\\Downloads\\ubuntu.iso",
            source_url: "magnet:?xt=urn:btih:123",
            total_bytes: 4096,
            received_bytes: 2048,
            status: "Downloading",
            is_torrent: true,
        });
        let id3 = db.insert_download_history(&NewDownloadHistory {
            filename: "broken.zip",
            path: "C:\\Downloads\\broken.zip",
            source_url: "https://example.com/broken.zip",
            total_bytes: 2048,
            received_bytes: 100,
            status: "Interrupted",
            is_torrent: false,
        });

        let list = db.list_download_history(20);
        assert_eq!(list.len(), 3);
        assert_eq!(list[0].id, id3);
        assert!(list.iter().any(|r| r.id == id1 && r.status == "Complete" && r.completed_at > 0));
        assert!(list.iter().any(|r| r.id == id2 && r.is_torrent));

        let replaced = db.insert_download_history(&NewDownloadHistory {
            filename: "again.zip",
            path: "C:\\Downloads\\Again.zip",
            source_url: "https://example.com/again.zip",
            total_bytes: 10,
            received_bytes: 10,
            status: "Complete",
            is_torrent: false,
        });
        db.delete_replaced_download_history("c:\\downloads\\again.zip");
        assert!(db.list_download_history(20).iter().all(|r| r.id != replaced));
        assert_eq!(db.list_download_history(20).len(), 3);

        db.clear_completed_download_history();
        let after_clear = db.list_download_history(20);
        assert_eq!(after_clear.len(), 1);
        assert_eq!(after_clear[0].id, id2);

        db.delete_download_history(id2);
        assert!(db.list_download_history(20).is_empty());
    }

    #[test]
    fn download_history_dedups_torrents_and_cleans_webstore_crx() {
        let db = Storage::open_in_memory().unwrap();
        let t1 = db.upsert_completed_torrent_history(
            "Show.S01.COMPLETE",
            "C:\\Downloads\\Show.S01.COMPLETE",
            1000,
            1000,
        );
        let t2 = db.upsert_completed_torrent_history(
            "show.s01.complete",
            "c:\\downloads\\show.s01.complete",
            1000,
            1000,
        );
        assert_eq!(t1, t2);
        assert_eq!(db.list_download_history(20).len(), 1);

        // Insert legacy duplicates and bogus internal WebStore CRX rows
        db.insert_download_history(&NewDownloadHistory {
            filename: "Show.S01.COMPLETE",
            path: "C:\\Downloads\\Show.S01.COMPLETE",
            source_url: "",
            total_bytes: 1000,
            received_bytes: 1000,
            status: "Complete",
            is_torrent: true,
        });
        db.insert_download_history(&NewDownloadHistory {
            filename: "hdhinadidafjejdhmfkjgnolgimiaplp_18547.crx",
            path: "C:\\Users\\u\\AppData\\Local\\Edgey\\profile\\EBWebView\\Webstore Downloads\\hdhinadidafjejdhmfkjgnolgimiaplp_18547.crx",
            source_url: "https://permanently-removed.invalid/?response=redirect",
            total_bytes: 0,
            received_bytes: 0,
            status: "Interrupted",
            is_torrent: false,
        });
        db.insert_download_history(&NewDownloadHistory {
            filename: "custom.crx",
            path: "C:\\Users\\u\\Downloads\\custom.crx",
            source_url: "https://example.com/custom.crx",
            total_bytes: 2048,
            received_bytes: 2048,
            status: "Complete",
            is_torrent: false,
        });

        db.cleanup_download_history();
        let rows = db.list_download_history(20);
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().any(|r| r.filename == "Show.S01.COMPLETE" && r.is_torrent));
        assert!(rows.iter().any(|r| r.filename == "custom.crx" && !r.is_torrent));
    }

    #[test]
    fn history_delete_and_bookmark_upsert_delete() {
        let db = Storage::open_in_memory().unwrap();
        db.record_visit("https://a.example", "Site A");
        db.record_visit("https://b.example", "Site B");
        db.delete_history_url("https://a.example");
        let hist = db.search_history("", 20);
        assert_eq!(hist.len(), 1);
        assert_eq!(hist[0].url, "https://b.example");

        db.upsert_bookmark("https://rust-lang.org", "Rust", "Dev");
        let b1 = db.search_bookmarks("", 20);
        assert_eq!(b1.len(), 1);
        assert_eq!(b1[0].title, "Rust");
        assert_eq!(b1[0].folder, "Dev");
        let created = b1[0].created_at;

        db.upsert_bookmark("https://rust-lang.org", "Rust Lang", "Systems");
        let b2 = db.search_bookmarks("", 20);
        assert_eq!(b2.len(), 1);
        assert_eq!(b2[0].title, "Rust Lang");
        assert_eq!(b2[0].folder, "Systems");
        assert_eq!(b2[0].created_at, created);

        db.delete_bookmark_url("https://rust-lang.org");
        assert!(db.search_bookmarks("", 20).is_empty());
    }

    #[test]
    fn workspace_isolation_and_profile_name() {
        let db = Storage::open_in_memory().unwrap();
        let main = &db.list_workspaces()[0];
        assert!(!main.isolated);
        assert_eq!(main.webview_profile_name(), None);

        let work = db.create_workspace("Work");
        assert!(!work.isolated);
        assert_eq!(work.webview_profile_name(), None);

        db.set_workspace_isolated(work.id, true);
        let refreshed = db.list_workspaces();
        let work_after = refreshed.iter().find(|w| w.id == work.id).unwrap();
        assert!(work_after.isolated);
        assert_eq!(
            work_after.webview_profile_name(),
            Some(format!("ws-{}", work.id))
        );

        db.set_workspace_isolated(work.id, false);
        let work_off = db
            .list_workspaces()
            .into_iter()
            .find(|w| w.id == work.id)
            .unwrap();
        assert!(!work_off.isolated);
        assert_eq!(work_off.webview_profile_name(), None);
    }

    #[test]
    fn recorded_flows_crud() {
        let db = Storage::open_in_memory().unwrap();
        assert!(db.list_recorded_flows().is_empty());
        let steps_json = r##"[{"action":"click","selector":"#go"},{"action":"fill","selector":"#q","text":"rust"}]"##;
        let saved = db.save_recorded_flow("Search Rust", "https://example.com", steps_json);
        assert_eq!(saved.name, "Search Rust");
        assert_eq!(saved.start_url, "https://example.com");
        assert_eq!(saved.step_count, 2);

        let fetched = db.get_recorded_flow(saved.id).unwrap();
        assert_eq!(fetched.steps_json, steps_json);

        let by_name = db.find_recorded_flow_by_name("search rust").unwrap();
        assert_eq!(by_name.id, saved.id);

        assert_eq!(db.list_recorded_flows().len(), 1);
        db.delete_recorded_flow(saved.id);
        assert!(db.list_recorded_flows().is_empty());
        assert!(db.get_recorded_flow(saved.id).is_none());
    }

    #[test]
    fn page_text_fts5_indexes_searches_and_clears() {
        let db = Storage::open_in_memory().unwrap();
        db.upsert_page_text(
            "https://example.com/rust-guide",
            "Rust Guide",
            "Ownership and borrowing prevent data races at compile time without a garbage collector.",
        );
        // Short text skipped
        db.upsert_page_text("https://example.com/tiny", "Tiny", "too short");
        let hits = db.search_page_text("borrowing", 10);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].url, "https://example.com/rust-guide");
        assert!(hits[0].snippet.to_lowercase().contains("borrowing"));

        db.delete_history_url("https://example.com/rust-guide");
        assert!(db.search_page_text("borrowing", 10).is_empty());

        db.upsert_page_text(
            "https://example.com/sqlite",
            "SQLite FTS5",
            "Full text search inside SQLite allows fast local phrase queries over indexed web pages.",
        );
        assert_eq!(db.search_page_text("indexed", 10).len(), 1);
        db.clear_history();
        assert!(db.search_page_text("indexed", 10).is_empty());
    }

    #[test]
    fn saved_articles_are_found_replaced_and_removed() {
        let store = Storage::open_in_memory().unwrap();
        let article = |url: &str, title: &str, text: &str| crate::read_later::Article {
            url: url.into(),
            title: title.into(),
            site: "example.com".into(),
            html: format!("<p>{text}</p>"),
            text: text.into(),
            images: vec!["data:image/png;base64,AA==".into(), String::new()],
        };
        let long = "word ".repeat(500);
        store.save_article(&article("https://example.com/a#part", "Old title", "rhubarb")).unwrap();
        store.save_article(&article("https://example.com/b", "Other", &long)).unwrap();
        store.set_article_read("https://example.com/a", true);
        assert!(store.list_articles("rhub", 9)[0].read);

        // Saving the page again replaces the copy and puts it back in the reading list.
        store.save_article(&article("https://example.com/a", "New title", "celery")).unwrap();
        assert!(store.list_articles("rhubarb", 9).is_empty());
        let all = store.list_articles("", 9);
        assert_eq!(all.len(), 2);
        assert_eq!((all[0].title.as_str(), all[0].read, all[0].minutes), ("New title", false, 1));
        assert_eq!(all[1].minutes, 3);
        assert!(store.list_articles("?!", 9).is_empty());
        let (html, images) = store.article_content("https://example.com/a").unwrap();
        assert_eq!((html.as_str(), images.len()), ("<p>celery</p>", 2));

        // Clearing history leaves saved articles alone.
        store.clear_history();
        store.delete_article("https://example.com/a");
        assert!(store.list_articles("celery", 9).is_empty());
        assert_eq!(store.list_articles("", 9).len(), 1);
    }

    #[test]
    fn schema_user_version_fast_path_reopens_cleanly() {
        let tmp = std::env::temp_dir().join(format!(
            "edgey_schema_ver_{}_{}.db",
            std::process::id(),
            unix_now()
        ));
        {
            let db = Storage::open(&tmp).unwrap();
            let ver: i32 = db
                .conn
                .query_row("PRAGMA user_version", [], |r| r.get(0))
                .unwrap();
            assert_eq!(ver, SCHEMA_VERSION);
            db.record_visit("https://fastpath.example/", "FastPath");
        }
        {
            let db2 = Storage::open(&tmp).unwrap();
            let ver2: i32 = db2
                .conn
                .query_row("PRAGMA user_version", [], |r| r.get(0))
                .unwrap();
            assert_eq!(ver2, SCHEMA_VERSION);
            let hist = db2.search_history("fastpath", 5);
            assert_eq!(hist.len(), 1);
            assert_eq!(hist[0].title, "FastPath");
        }
        let _ = std::fs::remove_file(&tmp);
        let _ = std::fs::remove_file(tmp.with_extension("db-wal"));
        let _ = std::fs::remove_file(tmp.with_extension("db-shm"));
    }
}
