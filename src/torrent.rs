use crate::app::{enqueue_bg_event, BgEvent};
use crate::config::TorrentSeeding;
use crate::downloads;
use librqbit::{
    api::TorrentIdOrHash, AddTorrent, AddTorrentOptions, AddTorrentResponse, DhtSessionConfig,
    ManagedTorrent, Session, SessionOptions, TorrentStatsState,
};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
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
}

enum TorrentCmd {
    AddMagnetOrUrl(String),
    AddTorrentFile(PathBuf),
    AddTorrentBytes(Vec<u8>),
    Pause(usize),
    Resume(usize),
    Remove { id: usize, delete_files: bool },
    ApplyLimits,
}

static TORRENT_TX: OnceLock<mpsc::UnboundedSender<TorrentCmd>> = OnceLock::new();

const ADD_TIMEOUT: Duration = Duration::from_secs(120);

/// Short name for a magnet link or `.torrent` path, for the "add this torrent?" prompt.
pub fn source_display_name(source: &str) -> String {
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
    let clean: String = name.chars().filter(|c| !c.is_control()).collect();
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
        let (tx, mut rx) = mpsc::unbounded_channel::<TorrentCmd>();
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
                // Only a base for `add_to_folder`, which picks the real folder for each torrent.
                let session_dir = downloads::system_downloads_dir();
                let opts = SessionOptions {
                    fastresume: false,
                    persistence: None,
                    listen: None,
                    dht: Some(DhtSessionConfig {
                        persistence: None,
                        ..Default::default()
                    }),
                    ..Default::default()
                };
                let session: Arc<Session> =
                    match Session::new_with_opts(session_dir.clone(), opts).await {
                        Ok(s) => s,
                        Err(e) => {
                            eprintln!("[edgey] Failed to initialize torrent session: {e}");
                            return;
                        }
                    };

                set_limits(&session);
                let mut auto_paused_ids: HashSet<usize> = HashSet::new();
                let mut manual_seed_ids: HashSet<usize> = HashSet::new();
                let mut tick = tokio::time::interval(Duration::from_secs(1));
                let mut had_any = false;

                loop {
                    tokio::select! {
                        maybe_cmd = rx.recv() => {
                            let Some(cmd) = maybe_cmd else { break; };
                            match cmd {
                                TorrentCmd::AddMagnetOrUrl(url) => {
                                    spawn_add(session.clone(), session_dir.clone(), async { Ok(AddTorrent::from_url(url)) });
                                }
                                TorrentCmd::AddTorrentFile(path) => {
                                    spawn_add(session.clone(), session_dir.clone(), async move {
                                        Ok(AddTorrent::from_bytes(tokio::fs::read(&path).await?))
                                    });
                                }
                                TorrentCmd::AddTorrentBytes(bytes) => {
                                    if !bytes.is_empty() {
                                        spawn_add(session.clone(), session_dir.clone(), async { Ok(AddTorrent::from_bytes(bytes)) });
                                    }
                                }
                                TorrentCmd::Pause(id) => {
                                    if let Some(handle) = session.get(TorrentIdOrHash::Id(id)) {
                                        manual_seed_ids.remove(&id);
                                        let _ = session.pause(&handle).await;
                                    }
                                }
                                TorrentCmd::Resume(id) => {
                                    if let Some(handle) = session.get(TorrentIdOrHash::Id(id)) {
                                        let st = handle.stats();
                                        if st.finished {
                                            manual_seed_ids.insert(id);
                                            auto_paused_ids.remove(&id);
                                        }
                                        let _ = session.unpause(&handle).await;
                                    }
                                }
                                TorrentCmd::Remove { id, delete_files } => {
                                    auto_paused_ids.remove(&id);
                                    manual_seed_ids.remove(&id);
                                    remove_from_session(&session, id, delete_files).await;
                                }
                                TorrentCmd::ApplyLimits => set_limits(&session),
                            }
                            emit_snapshot(&session, &mut auto_paused_ids, &manual_seed_ids, &mut had_any).await;
                        }
                        _ = tick.tick() => {
                            emit_snapshot(&session, &mut auto_paused_ids, &manual_seed_ids, &mut had_any).await;
                        }
                    }
                }
            });
        });
        tx
    })
}

/// Adds a torrent in its own task: resolving a magnet can take forever when no peer answers, and
/// must not hold up the other torrent commands.
fn spawn_add<F>(session: Arc<Session>, session_dir: PathBuf, source: F)
where
    F: std::future::Future<Output = std::io::Result<AddTorrent<'static>>> + Send + 'static,
{
    tokio::spawn(async move {
        let add = async {
            let source = source.await.map_err(|e| e.to_string())?;
            let opts = downloads::options();
            add_to_folder(&session, &session_dir, source, &opts.torrent_dir, opts.torrent_peers)
                .await
                .map(|_| ())
        };
        let result = tokio::time::timeout(ADD_TIMEOUT, add)
            .await
            .unwrap_or_else(|_| Err("no peers answered".to_string()));
        if let Err(error) = result {
            enqueue_bg_event(BgEvent::TorrentAddFailed(error));
        }
    });
}

/// Adds a torrent that saves to `folder`. The session can't change its own folder, and gives a
/// torrent with several files a subfolder only there, so look the name up first.
async fn add_to_folder(
    session: &Arc<Session>,
    session_dir: &Path,
    source: AddTorrent<'_>,
    folder: &Path,
    peers: usize,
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

async fn emit_snapshot(
    session: &Arc<Session>,
    auto_paused_ids: &mut HashSet<usize>,
    manual_seed_ids: &HashSet<usize>,
    had_any: &mut bool,
) {
    let seeding = downloads::options().seeding;
    let mut to_auto_pause: Vec<usize> = Vec::new();
    let mut snaps: Vec<TorrentSnapshot> = Vec::new();

    let handles: Vec<_> = session.with_torrents(|iter| {
        iter.map(|(id, handle)| (id, handle.clone())).collect()
    });

    for (id, handle) in handles {
        let stats = handle.stats();
        let name = handle
            .name()
            .unwrap_or_else(|| format!("Torrent #{id}"));
        let is_live = matches!(stats.state, TorrentStatsState::Live);
        let is_paused = matches!(stats.state, TorrentStatsState::Paused);
        let is_init = matches!(stats.state, TorrentStatsState::Initializing { .. });
        let is_err = matches!(stats.state, TorrentStatsState::Error);

        let keeps_sharing = manual_seed_ids.contains(&id)
            || !is_done_sharing(seeding, stats.uploaded_bytes, stats.total_bytes);
        if stats.finished && is_live && !keeps_sharing {
            to_auto_pause.push(id);
            auto_paused_ids.insert(id);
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
        });
    }

    for id in to_auto_pause {
        if let Some(handle) = session.get(TorrentIdOrHash::Id(id)) {
            let _ = session.pause(&handle).await;
        }
    }

    if !snaps.is_empty() || *had_any {
        *had_any = !snaps.is_empty();
        enqueue_bg_event(BgEvent::TorrentsSnapshot(snaps));
    }
}

pub fn add_magnet_or_url(url: String) {
    let _ = ensure_engine().send(TorrentCmd::AddMagnetOrUrl(url));
}

pub fn add_torrent_file(path: PathBuf) {
    let _ = ensure_engine().send(TorrentCmd::AddTorrentFile(path));
}

pub fn add_torrent_bytes(bytes: Vec<u8>) {
    let _ = ensure_engine().send(TorrentCmd::AddTorrentBytes(bytes));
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
            let handle = add_to_folder(&session, &session_dir, torrent_of(&path).await, &chosen, 50)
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
