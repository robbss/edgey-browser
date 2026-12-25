use crate::app::{enqueue_bg_event, BgEvent};
use crate::config::TorrentSeeding;
use crate::downloads;
use librqbit::{
    api::TorrentIdOrHash, AddTorrent, AddTorrentOptions, AddTorrentResponse, DhtSessionConfig,
    ManagedTorrent, Session, SessionOptions, SessionPersistenceConfig, TorrentStatsState,
};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::sync::mpsc;

#[derive(Debug, Clone)]
pub struct TorrentSnapshot {
    pub torrent_id: usize,
    pub name: String,
    pub output_dir: String,
    pub received_bytes: u64,
    pub total_bytes: u64,
    pub speed_bps: u64,
    pub peers: usize,
    pub status: String,
    pub can_pause: bool,
    pub can_resume: bool,
    /// Added from a private window.
    pub private: bool,
}

enum TorrentSource {
    MagnetOrUrl(String),
    File(PathBuf),
    Bytes(Vec<u8>),
}

impl TorrentSource {
    fn name(&self) -> String {
        match self {
            Self::MagnetOrUrl(url) => source_name(url),
            Self::File(path) => source_name(&path.to_string_lossy()),
            Self::Bytes(_) => "Torrent".to_string(),
        }
    }
}

enum TorrentCmd {
    /// Start the engine for the torrents saved by an earlier run.
    ResumeSaved,
    Add { source: TorrentSource, private: bool },
    /// The torrent with this id was added, or can't be.
    AddEnded { id: usize, error: Option<String> },
    Pause(usize),
    Resume(usize),
    Remove { id: usize, delete_files: bool },
    ApplyLimits,
}

static TORRENT_TX: OnceLock<mpsc::UnboundedSender<TorrentCmd>> = OnceLock::new();

/// Ids are never reused while Edgey runs, also not between the two sessions in `Engine`.
static NEXT_ID: AtomicUsize = AtomicUsize::new(0);

const ADD_TIMEOUT: Duration = Duration::from_secs(120);

/// Unfinished torrents, kept on disk so they continue after a restart. librqbit writes the list
/// (`session.json`), each `.torrent` and which pieces are done; Edgey adds a `.done` file holding
/// the bytes shared so far once a torrent has everything.
struct SavedTorrents {
    dir: PathBuf,
    /// Held while Edgey runs, so that a second process leaves the list alone.
    _lock: std::fs::File,
}

fn saved_dir() -> PathBuf {
    crate::gestures::default_config_dir().join("torrents")
}

impl SavedTorrents {
    fn open(dir: PathBuf) -> Option<Self> {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::create_dir_all(&dir).ok()?;
        let lock = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(0)
            .open(dir.join("lock"))
            .ok()?;
        Some(Self { dir, _lock: lock })
    }

    fn done_file(&self, hash: &str) -> PathBuf {
        self.dir.join(format!("{hash}.done"))
    }

    /// Drops what must not start again from the saved list, and returns the ids that stay, with
    /// the bytes shared so far for finished torrents. A finished torrent stays only while it was
    /// still sharing and its files are in place: librqbit would download missing files again.
    fn tidy(&self) -> HashMap<usize, Option<u64>> {
        let list = self.dir.join("session.json");
        let Ok(text) = std::fs::read_to_string(&list) else {
            return HashMap::new();
        };
        let mut kept = HashMap::new();
        let mut hashes = HashSet::new();
        let json = serde_json::from_str::<serde_json::Value>(&text).ok();
        match json {
            Some(mut json) if json["torrents"].is_object() => {
                if let Some(torrents) = json["torrents"].as_object_mut() {
                    torrents.retain(|id, t| {
                        let (Ok(id), Some(hash)) = (id.parse(), t["info_hash"].as_str()) else {
                            return false;
                        };
                        let Ok(bytes) = std::fs::read(self.dir.join(format!("{hash}.torrent"))) else {
                            return false;
                        };
                        let done = std::fs::read_to_string(self.done_file(hash))
                            .ok()
                            .map(|n| n.trim().parse::<u64>().unwrap_or(0));
                        let folder = Path::new(t["output_folder"].as_str().unwrap_or_default());
                        let paused = t["is_paused"].as_bool().unwrap_or(false);
                        if done.is_some() && (paused || !has_all_files(&bytes, folder)) {
                            return false;
                        }
                        hashes.insert(hash.to_string());
                        kept.insert(id, done);
                        true
                    });
                }
                let _ = crate::config::atomic_write(&list, json.to_string().as_bytes());
            }
            // Keep a damaged list out of the way: the engine can't start with it.
            _ => {
                let _ = std::fs::rename(&list, self.dir.join("session.damaged.json"));
            }
        }
        for entry in std::fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            let path = entry.path();
            let ours = path
                .extension()
                .is_some_and(|e| e == "torrent" || e == "bitv" || e == "done");
            let known = path
                .file_stem()
                .is_some_and(|n| hashes.contains(n.to_string_lossy().as_ref()));
            if ours && !known {
                let _ = std::fs::remove_file(path);
            }
        }
        kept
    }
}

/// Whether every file of the torrent is in `folder` at its full size.
fn has_all_files(torrent: &[u8], folder: &Path) -> bool {
    let Ok(meta) = librqbit::torrent_from_bytes(torrent) else {
        return false;
    };
    let Ok(info) = meta.info.data.validate() else {
        return false;
    };
    let complete = info.iter_file_details().all(|f| {
        f.attrs().padding
            || std::fs::metadata(folder.join(f.filename.to_pathbuf()))
                .is_ok_and(|m| m.len() == f.len)
    });
    complete
}

/// How much of a finished torrent was shared.
#[derive(Default, Clone, Copy)]
struct Shared {
    /// Before this run.
    earlier: u64,
    /// What the `.done` file says.
    saved: u64,
}

/// A torrent whose files are not known yet, because nobody who has them answered so far.
struct Searching {
    id: usize,
    name: String,
    private: bool,
    task: tokio::task::AbortHandle,
}

fn source_name(source: &str) -> String {
    let name = if is_magnet_url(source) {
        url::Url::parse(source.trim()).ok().and_then(|u| {
            u.query_pairs()
                .find(|(k, _)| k == "dn")
                .map(|(_, v)| v.into_owned())
        })
    } else {
        Path::new(source)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
    };
    let name = name.unwrap_or_else(|| "(unnamed)".to_string());
    name.chars().filter(|c| !c.is_control()).collect()
}

/// Short name for a magnet link or `.torrent` path, for the "add this torrent?" prompt.
pub fn source_display_name(source: &str) -> String {
    let clean = source_name(source);
    if clean.chars().count() > 24 {
        format!("{}…", clean.chars().take(23).collect::<String>())
    } else {
        clean
    }
}

pub fn is_magnet_url(url: &str) -> bool {
    url.trim_start()
        .get(..7)
        .map(|p| p.eq_ignore_ascii_case("magnet:"))
        .unwrap_or(false)
}

fn ensure_engine() -> &'static mpsc::UnboundedSender<TorrentCmd> {
    TORRENT_TX.get_or_init(|| {
        let (tx, rx) = mpsc::unbounded_channel::<TorrentCmd>();
        std::thread::spawn(move || {
            let rt = match tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(e) => {
                    eprintln!("[edgey] Failed to start torrent runtime: {e}");
                    return;
                }
            };
            rt.block_on(async move {
                match Engine::start().await {
                    Ok(engine) => engine.run(rx).await,
                    Err(e) => eprintln!("[edgey] Failed to initialize torrent session: {e}"),
                }
            });
        });
        tx
    })
}

struct Engine {
    /// Only a base for `add_to_folder`, which picks the real folder for each torrent.
    session_dir: PathBuf,
    session: Arc<Session>,
    /// Torrents from private windows, which are never written to the saved list.
    private_session: Option<Arc<Session>>,
    saved: Option<SavedTorrents>,
    searching: Vec<Searching>,
    /// Finished torrents in `session`.
    shared: HashMap<usize, Shared>,
    /// Finished torrents that the user started again, so they keep sharing.
    manual_seed_ids: HashSet<usize>,
    had_any: bool,
}

async fn new_session(dir: &Path, saved: Option<&SavedTorrents>) -> Result<Arc<Session>, String> {
    let opts = SessionOptions {
        fastresume: saved.is_some(),
        persistence: saved.map(|s| SessionPersistenceConfig::Json {
            folder: Some(s.dir.clone()),
        }),
        // For the saved torrents; others get theirs in `add_to_folder`.
        peer_limit: Some(downloads::options().torrent_peers),
        listen: None,
        dht: Some(DhtSessionConfig {
            persistence: None,
            ..Default::default()
        }),
        ..Default::default()
    };
    let session = Session::new_with_opts(dir.to_path_buf(), opts)
        .await
        .map_err(|e| format!("{e:#}"))?;
    set_limits(&session);
    Ok(session)
}

impl Engine {
    async fn start() -> Result<Self, String> {
        let session_dir = downloads::system_downloads_dir();
        let mut saved = SavedTorrents::open(saved_dir());
        let resumed = saved.as_ref().map(|s| s.tidy()).unwrap_or_default();
        NEXT_ID.store(resumed.keys().max().map_or(0, |id| id + 1), Ordering::Relaxed);
        let session = match new_session(&session_dir, saved.as_ref()).await {
            Err(e) if saved.is_some() => {
                eprintln!("[edgey] Continuing without the saved torrents: {e}");
                saved = None;
                new_session(&session_dir, None).await?
            }
            result => result?,
        };
        let missing = resumed
            .keys()
            .filter(|id| session.get(TorrentIdOrHash::Id(**id)).is_none())
            .count();
        if missing > 0 {
            notify(match missing {
                1 => "A torrent can't continue: its folder can't be opened".to_string(),
                n => format!("{n} torrents can't continue: their folders can't be opened"),
            });
        }
        // A finished torrent that was running although the setting says it is done sharing was
        // started again by the user.
        let seeding = downloads::options().seeding;
        let mut manual_seed_ids = HashSet::new();
        let mut shared = HashMap::new();
        for (id, earlier) in resumed.into_iter().filter_map(|(id, done)| Some((id, done?))) {
            let total = session
                .get(TorrentIdOrHash::Id(id))
                .map_or(0, |h| h.stats().total_bytes);
            if is_done_sharing(seeding, earlier, total) {
                manual_seed_ids.insert(id);
            }
            shared.insert(id, Shared { earlier, saved: earlier });
        }
        Ok(Self {
            session_dir,
            session,
            private_session: None,
            saved,
            searching: Vec::new(),
            shared,
            manual_seed_ids,
            had_any: false,
        })
    }

    async fn run(mut self, mut rx: mpsc::UnboundedReceiver<TorrentCmd>) {
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        loop {
            tokio::select! {
                maybe_cmd = rx.recv() => {
                    let Some(cmd) = maybe_cmd else { break; };
                    self.handle(cmd).await;
                }
                _ = tick.tick() => {}
            }
            self.emit_snapshot().await;
        }
    }

    async fn handle(&mut self, cmd: TorrentCmd) {
        match cmd {
            TorrentCmd::ResumeSaved => {}
            TorrentCmd::Add { source, private } => {
                let session = if private {
                    if self.private_session.is_none() {
                        self.private_session = new_session(&self.session_dir, None).await.ok();
                    }
                    self.private_session.clone()
                } else {
                    Some(self.session.clone())
                };
                match session {
                    Some(session) => {
                        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
                        let name = source.name();
                        let task = spawn_add(session, self.session_dir.clone(), source, id);
                        self.searching.push(Searching { id, name, private, task });
                    }
                    None => notify("Torrent not added: the torrent engine didn't start".to_string()),
                }
            }
            TorrentCmd::AddEnded { id, error } => {
                self.searching.retain(|s| s.id != id);
                if let Some(error) = error {
                    notify(format!("Torrent not added: {error}"));
                }
            }
            TorrentCmd::Pause(id) => {
                if let Some((session, handle)) = self.find(id) {
                    self.manual_seed_ids.remove(&id);
                    let _ = session.pause(&handle).await;
                }
            }
            TorrentCmd::Resume(id) => {
                if let Some((session, handle)) = self.find(id) {
                    if handle.stats().finished {
                        self.manual_seed_ids.insert(id);
                    }
                    let _ = session.unpause(&handle).await;
                }
            }
            TorrentCmd::Remove { id, delete_files } => {
                self.searching.retain(|s| {
                    if s.id == id {
                        s.task.abort();
                    }
                    s.id != id
                });
                self.manual_seed_ids.remove(&id);
                self.shared.remove(&id);
                if let Some((session, handle)) = self.find(id) {
                    remove_from_session(&session, id, delete_files).await;
                    if let Some(saved) = &self.saved {
                        let _ = std::fs::remove_file(saved.done_file(&handle.info_hash().as_string()));
                    }
                }
            }
            TorrentCmd::ApplyLimits => self.sessions().for_each(|s| set_limits(s)),
        }
    }

    fn sessions(&self) -> impl Iterator<Item = &Arc<Session>> {
        std::iter::once(&self.session).chain(self.private_session.as_ref())
    }

    fn find(&self, id: usize) -> Option<(Arc<Session>, Arc<ManagedTorrent>)> {
        self.sessions()
            .find_map(|s| Some((s.clone(), s.get(TorrentIdOrHash::Id(id))?)))
    }

    /// Notes in the saved list that a torrent has everything, and how much of it was shared.
    fn save_shared(&mut self, id: usize, handle: &ManagedTorrent, uploaded: u64, total: u64) {
        let Some(saved) = &self.saved else {
            return;
        };
        let known = self.shared.get(&id).copied();
        if known.is_some_and(|k| uploaded < k.saved + (total / 50).max(1)) {
            return;
        }
        let file = saved.done_file(&handle.info_hash().as_string());
        if crate::config::atomic_write(&file, uploaded.to_string().as_bytes()).is_ok() {
            self.shared.entry(id).or_default().saved = uploaded;
        }
    }

    async fn emit_snapshot(&mut self) {
        let seeding = downloads::options().seeding;
        let mut to_auto_pause = Vec::new();
        let mut snaps: Vec<TorrentSnapshot> = Vec::new();

        let handles: Vec<_> = self
            .sessions()
            .flat_map(|session| {
                session.with_torrents(|iter| {
                    iter.map(|(id, handle)| (session.clone(), id, handle.clone()))
                        .collect::<Vec<_>>()
                })
            })
            .collect();

        for (session, id, handle) in handles {
            let private = !Arc::ptr_eq(&session, &self.session);
            let stats = handle.stats();
            let name = handle
                .name()
                .unwrap_or_else(|| format!("Torrent #{id}"));
            let is_live = matches!(stats.state, TorrentStatsState::Live);
            let is_paused = matches!(stats.state, TorrentStatsState::Paused);
            let is_init = matches!(stats.state, TorrentStatsState::Initializing { .. });
            let is_err = matches!(stats.state, TorrentStatsState::Error);

            let uploaded =
                stats.uploaded_bytes + self.shared.get(&id).map_or(0, |shared| shared.earlier);
            if stats.finished && !private {
                self.save_shared(id, &handle, uploaded, stats.total_bytes);
            }
            let keeps_sharing = self.manual_seed_ids.contains(&id)
                || !is_done_sharing(seeding, uploaded, stats.total_bytes);
            if stats.finished && is_live && !keeps_sharing {
                to_auto_pause.push((session, handle.clone()));
            }

            let status = if is_err {
                "Error"
            } else if is_init {
                "Initializing"
            } else if stats.finished {
                if is_live && keeps_sharing {
                    "Seeding"
                } else {
                    "Complete"
                }
            } else if is_paused {
                "Paused"
            } else {
                "Downloading"
            };

            let (speed_bps, peers) = if let Some(ref live) = stats.live {
                (
                    live.download_speed.as_bytes(),
                    live.snapshot.peer_stats.live,
                )
            } else {
                (0, 0)
            };

            let can_pause = is_live || is_init;
            let can_resume = is_paused || (stats.finished && !is_live);

            let folder = handle.output_folder();
            let file = folder.join(&name);
            let output_path = if !name.is_empty()
                && is_single_file(&handle)
                && tokio::fs::try_exists(&file).await.unwrap_or(false)
            {
                file
            } else {
                folder.to_path_buf()
            };

            snaps.push(TorrentSnapshot {
                torrent_id: id,
                name,
                output_dir: output_path.to_string_lossy().to_string(),
                received_bytes: stats.progress_bytes,
                total_bytes: stats.total_bytes,
                speed_bps,
                peers: peers as usize,
                status: status.to_string(),
                can_pause,
                can_resume,
                private,
            });
        }

        for s in &self.searching {
            if snaps.iter().any(|t| t.torrent_id == s.id) {
                continue;
            }
            snaps.push(TorrentSnapshot {
                torrent_id: s.id,
                name: s.name.clone(),
                output_dir: String::new(),
                received_bytes: 0,
                total_bytes: 0,
                speed_bps: 0,
                peers: 0,
                status: crate::download_menu::SEARCHING.to_string(),
                can_pause: false,
                can_resume: false,
                private: s.private,
            });
        }

        for (session, handle) in to_auto_pause {
            let _ = session.pause(&handle).await;
        }

        if !snaps.is_empty() || self.had_any {
            self.had_any = !snaps.is_empty();
            enqueue_bg_event(BgEvent::TorrentsSnapshot(snaps));
        }
    }
}

fn notify(message: String) {
    enqueue_bg_event(BgEvent::TorrentNotice(message));
}

/// Adds a torrent in its own task: resolving a magnet can take forever when no peer answers, and
/// must not hold up the other torrent commands. A magnet keeps looking until the user removes it,
/// in rounds, because librqbit tries each peer only once.
fn spawn_add(
    session: Arc<Session>,
    session_dir: PathBuf,
    source: TorrentSource,
    id: usize,
) -> tokio::task::AbortHandle {
    let task = tokio::spawn(async move {
        let add = async || {
            let source = match &source {
                TorrentSource::MagnetOrUrl(url) => AddTorrent::from_url(url.clone()),
                TorrentSource::File(path) => {
                    AddTorrent::from_bytes(tokio::fs::read(path).await.map_err(|e| e.to_string())?)
                }
                TorrentSource::Bytes(bytes) => AddTorrent::from_bytes(bytes.clone()),
            };
            let opts = downloads::options();
            add_to_folder(&session, &session_dir, source, &opts.torrent_dir, opts.torrent_peers, id)
                .await
                .map(|_| ())
        };
        let keeps_looking = matches!(&source, TorrentSource::MagnetOrUrl(url) if is_magnet_url(url));
        let result = loop {
            match tokio::time::timeout(ADD_TIMEOUT, add()).await {
                Ok(result) => break result,
                Err(_) if keeps_looking => {}
                Err(_) => break Err("no answer".to_string()),
            }
        };
        if let Some(tx) = TORRENT_TX.get() {
            let _ = tx.send(TorrentCmd::AddEnded { id, error: result.err() });
        }
    });
    task.abort_handle()
}

/// Adds a torrent that saves to `folder`. The session can't change its own folder, and gives a
/// torrent with several files a subfolder only there, so look the name up first.
async fn add_to_folder(
    session: &Arc<Session>,
    session_dir: &Path,
    source: AddTorrent<'_>,
    folder: &Path,
    peers: usize,
    id: usize,
) -> Result<Option<Arc<ManagedTorrent>>, String> {
    let lookup = AddTorrentOptions {
        list_only: true,
        ..Default::default()
    };
    let listed = match session.add_torrent(source, Some(lookup)).await {
        Ok(AddTorrentResponse::ListOnly(listed)) => listed,
        Ok(other) => return Ok(other.into_handle()),
        Err(e) => return Err(e.to_string()),
    };
    let subfolder = listed
        .output_folder
        .strip_prefix(session_dir)
        .map_err(|e| e.to_string())?;
    let opts = AddTorrentOptions {
        overwrite: false,
        output_folder: Some(folder.join(subfolder).to_string_lossy().into_owned()),
        only_files: listed.only_files,
        initial_peers: Some(listed.seen_peers),
        peer_limit: Some(peers),
        preferred_id: Some(id),
        ..Default::default()
    };
    session
        .add_torrent(AddTorrent::from_bytes(listed.torrent_bytes), Some(opts))
        .await
        .map(|added| added.into_handle())
        .map_err(|e| {
            let exists = e.chain().any(|c| {
                c.downcast_ref::<std::io::Error>()
                    .is_some_and(|io| io.kind() == std::io::ErrorKind::AlreadyExists)
            });
            if exists {
                format!("a file with the same name is already in {}", folder.display())
            } else {
                e.to_string()
            }
        })
}

/// Whether the torrent has a single file, which is saved straight into the chosen folder.
fn is_single_file(handle: &Arc<ManagedTorrent>) -> bool {
    handle
        .with_metadata(|m| m.file_infos.len() < 2)
        .unwrap_or(true)
}

async fn remove_from_session(session: &Arc<Session>, id: usize, delete_files: bool) {
    let shared_folder = session
        .get(TorrentIdOrHash::Id(id))
        .filter(is_single_file)
        .map(|h| h.output_folder().to_path_buf());
    let _ = session.delete(TorrentIdOrHash::Id(id), delete_files).await;
    // Deleting the files also deletes the torrent's folder once it is empty. For a single file
    // that is the folder the user picked, so put it back.
    if let (true, Some(folder)) = (delete_files, shared_folder) {
        let _ = tokio::fs::create_dir_all(folder).await;
    }
}

fn set_limits(session: &Session) {
    let opts = downloads::options();
    session.ratelimits.set_download_bps(opts.torrent_down);
    session.ratelimits.set_upload_bps(opts.torrent_up);
}

/// Whether a finished torrent is done sharing.
fn is_done_sharing(seeding: TorrentSeeding, uploaded: u64, total: u64) -> bool {
    match seeding {
        TorrentSeeding::Stop => true,
        TorrentSeeding::Ratio => uploaded >= total,
        TorrentSeeding::Always => false,
    }
}

fn add(source: TorrentSource, private: bool) {
    let _ = ensure_engine().send(TorrentCmd::Add { source, private });
}

pub fn add_magnet_or_url(url: String, private: bool) {
    add(TorrentSource::MagnetOrUrl(url), private);
}

pub fn add_torrent_file(path: PathBuf, private: bool) {
    add(TorrentSource::File(path), private);
}

pub fn add_torrent_bytes(bytes: Vec<u8>, private: bool) {
    add(TorrentSource::Bytes(bytes), private);
}

/// Continues the torrents that were running when Edgey closed, once the window had time to open.
pub fn resume_saved() {
    std::thread::spawn(|| {
        if saved_dir().join("session.json").exists() {
            std::thread::sleep(Duration::from_secs(3));
            let _ = ensure_engine().send(TorrentCmd::ResumeSaved);
        }
    });
}

/// Makes running torrents follow the speed limits in `downloads::options`.
pub fn apply_limits() {
    if let Some(tx) = TORRENT_TX.get() {
        let _ = tx.send(TorrentCmd::ApplyLimits);
    }
}

pub fn pause_torrent(id: usize) {
    if let Some(tx) = TORRENT_TX.get() {
        let _ = tx.send(TorrentCmd::Pause(id));
    }
}

pub fn resume_torrent(id: usize) {
    if let Some(tx) = TORRENT_TX.get() {
        let _ = tx.send(TorrentCmd::Resume(id));
    }
}

pub fn remove_torrent(id: usize, delete_files: bool) {
    if let Some(tx) = TORRENT_TX.get() {
        let _ = tx.send(TorrentCmd::Remove { id, delete_files });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn offline_session(dir: &Path) -> Arc<Session> {
        let opts = SessionOptions {
            dht: None,
            disable_trackers: true,
            disable_local_service_discovery: true,
            ..Default::default()
        };
        Session::new_with_opts(dir.to_path_buf(), opts).await.unwrap()
    }

    async fn torrent_of(path: &Path) -> AddTorrent<'static> {
        let made = librqbit::create_torrent(path, Default::default(), &librqbit::spawn_utils::BlockingSpawner::new(1))
            .await
            .unwrap();
        AddTorrent::from_bytes(made.as_bytes().unwrap())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn torrents_are_saved_in_the_chosen_folder() {
        let base = std::env::temp_dir().join(format!("edgey_torrent_dir_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (src, session_dir, chosen) = (base.join("src"), base.join("session"), base.join("chosen"));
        for d in [&src.join("album"), &session_dir, &chosen] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(src.join("one.bin"), [1u8; 40_000]).unwrap();
        std::fs::write(src.join("album/a.bin"), [2u8; 40_000]).unwrap();
        std::fs::write(src.join("album/b.bin"), [3u8; 40_000]).unwrap();

        let session = offline_session(&session_dir).await;
        let add = async |path: PathBuf| {
            let handle = add_to_folder(&session, &session_dir, torrent_of(&path).await, &chosen, 50, NEXT_ID.fetch_add(1, Ordering::Relaxed))
                .await
                .unwrap()
                .unwrap();
            handle.wait_until_initialized().await.unwrap();
            handle
        };

        // Several files stay together in their own subfolder.
        let album = add(src.join("album")).await;
        assert_eq!(album.output_folder(), chosen.join("album"));
        assert!(chosen.join("album/a.bin").exists());
        remove_from_session(&session, album.id(), true).await;
        assert!(!chosen.join("album").exists());

        // One file goes straight into the folder, which outlives the file.
        let one = add(src.join("one.bin")).await;
        assert_eq!(one.output_folder(), chosen);
        assert!(chosen.join("one.bin").exists());
        remove_from_session(&session, one.id(), true).await;
        assert!(!chosen.join("one.bin").exists());
        assert!(chosen.is_dir());

        assert_eq!(std::fs::read_dir(&session_dir).unwrap().count(), 0);
        session.stop().await;
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Closes an offline session that keeps its torrents in `saved`, and opens the next one.
    async fn reopen(dir: &Path, saved: &SavedTorrents, old: Option<Arc<Session>>) -> Arc<Session> {
        if let Some(old) = old {
            old.stop().await;
        }
        let opts = SessionOptions {
            dht: None,
            disable_trackers: true,
            disable_local_service_discovery: true,
            fastresume: true,
            persistence: Some(SessionPersistenceConfig::Json {
                folder: Some(saved.dir.clone()),
            }),
            ..Default::default()
        };
        Session::new_with_opts(dir.to_path_buf(), opts).await.unwrap()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn torrents_continue_after_a_restart() {
        let base = std::env::temp_dir().join(format!("edgey_torrent_resume_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (src, session_dir, chosen) = (base.join("src"), base.join("session"), base.join("chosen"));
        for d in [&src, &session_dir, &chosen] {
            std::fs::create_dir_all(d).unwrap();
        }
        let data: Vec<u8> = (0..12_000_000u32).map(|i| (i / 7) as u8).collect();
        std::fs::write(src.join("part.bin"), &data).unwrap();
        std::fs::write(src.join("full.bin"), &data[..100_000]).unwrap();
        let part = torrent_of(&src.join("part.bin")).await;
        let full = torrent_of(&src.join("full.bin")).await;
        // One torrent has its first half, the other everything.
        std::fs::write(chosen.join("part.bin"), &data[..7_000_000]).unwrap();
        std::fs::write(chosen.join("full.bin"), &data[..100_000]).unwrap();

        let saved = SavedTorrents::open(base.join("saved")).unwrap();
        assert!(SavedTorrents::open(base.join("saved")).is_none(), "one process at a time");
        assert!(saved.tidy().is_empty());
        let session = reopen(&session_dir, &saved, None).await;
        let mut ids = Vec::new();
        for (torrent, id) in [(part, 4), (full, 7)] {
            let opts = AddTorrentOptions {
                overwrite: true,
                output_folder: Some(chosen.to_string_lossy().into_owned()),
                preferred_id: Some(id),
                ..Default::default()
            };
            let handle = session.add_torrent(torrent, Some(opts)).await.unwrap().into_handle().unwrap();
            handle.wait_until_initialized().await.unwrap();
            ids.push(handle);
        }
        let (part, full) = (ids.remove(0), ids.remove(0));
        let half = part.stats().progress_bytes;
        assert!(half > 4_000_000 && half < 8_000_000, "{half}");
        assert!(full.stats().finished);
        let full_hash = full.info_hash().as_string();
        std::fs::write(saved.done_file(&full_hash), "123").unwrap();
        drop((part, full));

        // Both were running: both come back, with what they already had.
        let kept = saved.tidy();
        assert_eq!(kept, HashMap::from([(4, None), (7, Some(123))]));
        let session = reopen(&session_dir, &saved, Some(session)).await;
        let part = session.get(TorrentIdOrHash::Id(4)).unwrap();
        part.wait_until_initialized().await.unwrap();
        assert_eq!(part.stats().progress_bytes, half);
        assert_eq!(part.output_folder(), chosen);
        assert!(session.get(TorrentIdOrHash::Id(7)).is_some());

        // A paused torrent stays paused. A finished one whose file was moved away does not start
        // again, and leaves nothing behind.
        session.pause(&part).await.unwrap();
        drop(part);
        session.stop().await;
        std::fs::remove_file(chosen.join("full.bin")).unwrap();
        assert_eq!(saved.tidy(), HashMap::from([(4, None)]));
        assert!(!saved.done_file(&full_hash).exists());
        let session = reopen(&session_dir, &saved, Some(session)).await;
        assert!(session.get(TorrentIdOrHash::Id(4)).unwrap().is_paused());
        assert!(session.get(TorrentIdOrHash::Id(7)).is_none());
        assert!(!chosen.join("full.bin").exists());
        session.stop().await;

        // A damaged list is set aside instead of stopping the engine.
        std::fs::write(saved.dir.join("session.json"), "{oops").unwrap();
        assert!(saved.tidy().is_empty());
        assert!(!saved.dir.join("session.json").exists());
        drop(saved);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn sharing_stops_when_the_setting_says_so() {
        use TorrentSeeding::*;
        assert!(is_done_sharing(Stop, 0, 100));
        assert!(!is_done_sharing(Ratio, 99, 100));
        assert!(is_done_sharing(Ratio, 100, 100));
        assert!(!is_done_sharing(Always, 1000, 100));
    }

    #[test]
    fn validates_magnet_prefix() {
        assert!(is_magnet_url("magnet:?xt=urn:btih:abc"));
        assert!(is_magnet_url("  MAGNET:?xt=urn:btih:abc"));
        assert!(!is_magnet_url("https://example.com"));
    }
}
