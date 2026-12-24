use crate::app::{enqueue_bg_event, BgEvent};
use librqbit::{
    api::TorrentIdOrHash, AddTorrent, AddTorrentOptions, DhtSessionConfig, Session, SessionOptions,
    TorrentStatsState,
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

pub fn default_downloads_dir() -> PathBuf {
    if let Ok(profile) = std::env::var("USERPROFILE") {
        let dir = PathBuf::from(profile).join("Downloads");
        let _ = std::fs::create_dir_all(&dir);
        return dir;
    }
    let fallback = PathBuf::from("Downloads");
    let _ = std::fs::create_dir_all(&fallback);
    fallback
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
                let downloads_dir = default_downloads_dir();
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
                    match Session::new_with_opts(downloads_dir.clone(), opts).await {
                        Ok(s) => s,
                        Err(e) => {
                            eprintln!("[edgey] Failed to initialize torrent session: {e}");
                            return;
                        }
                    };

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
                                    spawn_add(session.clone(), async { Ok(AddTorrent::from_url(url)) });
                                }
                                TorrentCmd::AddTorrentFile(path) => {
                                    spawn_add(session.clone(), async move {
                                        Ok(AddTorrent::from_bytes(tokio::fs::read(&path).await?))
                                    });
                                }
                                TorrentCmd::AddTorrentBytes(bytes) => {
                                    if !bytes.is_empty() {
                                        spawn_add(session.clone(), async { Ok(AddTorrent::from_bytes(bytes)) });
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
                                    let _ = session.delete(TorrentIdOrHash::Id(id), delete_files).await;
                                }
                            }
                            emit_snapshot(&session, &downloads_dir, &mut auto_paused_ids, &manual_seed_ids, &mut had_any).await;
                        }
                        _ = tick.tick() => {
                            emit_snapshot(&session, &downloads_dir, &mut auto_paused_ids, &manual_seed_ids, &mut had_any).await;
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
fn spawn_add<F>(session: Arc<Session>, source: F)
where
    F: std::future::Future<Output = std::io::Result<AddTorrent<'static>>> + Send + 'static,
{
    tokio::spawn(async move {
        let add = async {
            let source = source.await.map_err(|e| e.to_string())?;
            let opts = AddTorrentOptions {
                overwrite: false,
                ..Default::default()
            };
            session
                .add_torrent(source, Some(opts))
                .await
                .map(|_| ())
                .map_err(|e| {
                    let exists = e.chain().any(|c| {
                        c.downcast_ref::<std::io::Error>()
                            .is_some_and(|io| io.kind() == std::io::ErrorKind::AlreadyExists)
                    });
                    if exists {
                        "a file with the same name is already in Downloads".to_string()
                    } else {
                        e.to_string()
                    }
                })
        };
        let result = tokio::time::timeout(ADD_TIMEOUT, add)
            .await
            .unwrap_or_else(|_| Err("no peers answered".to_string()));
        if let Err(error) = result {
            enqueue_bg_event(BgEvent::TorrentAddFailed(error));
        }
    });
}

async fn emit_snapshot(
    session: &Arc<Session>,
    downloads_dir: &Path,
    auto_paused_ids: &mut HashSet<usize>,
    manual_seed_ids: &HashSet<usize>,
    had_any: &mut bool,
) {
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

        if stats.finished && is_live && !manual_seed_ids.contains(&id) {
            to_auto_pause.push(id);
            auto_paused_ids.insert(id);
        }

        let status = if is_err {
            "Error"
        } else if is_init {
            "Initializing"
        } else if stats.finished {
            if is_live && manual_seed_ids.contains(&id) {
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

        let candidate = downloads_dir.join(&name);
        let output_path = if !name.is_empty() && tokio::fs::try_exists(&candidate).await.unwrap_or(false) {
            candidate
        } else {
            downloads_dir.to_path_buf()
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

    #[test]
    fn default_downloads_dir_is_non_empty() {
        assert!(!default_downloads_dir().to_string_lossy().is_empty());
    }

    #[test]
    fn validates_magnet_prefix() {
        assert!(is_magnet_url("magnet:?xt=urn:btih:abc"));
        assert!(is_magnet_url("  MAGNET:?xt=urn:btih:abc"));
        assert!(!is_magnet_url("https://example.com"));
    }
}
