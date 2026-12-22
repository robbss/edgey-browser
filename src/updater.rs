use crate::app::{enqueue_bg_event, BgEvent};
use serde::Serialize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;
use velopack::sources::GithubSource;
use velopack::{UpdateCheck, UpdateInfo, UpdateManager};

pub const REPO_URL: &str = "https://github.com/robbss/edgey-browser";
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const PERIODIC_UPDATE_CHECK_SECS: u64 = 15 * 60;

pub fn should_run_periodic_check(status: &UpdateStatus, elapsed_secs: u64) -> bool {
    elapsed_secs >= PERIODIC_UPDATE_CHECK_SECS
        && !matches!(
            status,
            UpdateStatus::ReadyToRestart { .. }
                | UpdateStatus::Downloading { .. }
                | UpdateStatus::Checking { .. }
                | UpdateStatus::NotInstalled { .. }
        )
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum UpdateStatus {
    Idle {
        current: String,
    },
    Checking {
        current: String,
    },
    UpToDate {
        current: String,
    },
    NotInstalled {
        current: String,
    },
    Downloading {
        current: String,
        version: String,
        progress: i16,
    },
    ReadyToRestart {
        current: String,
        version: String,
        notes: String,
    },
    Error {
        current: String,
        message: String,
    },
}

static PENDING_UPDATE: Mutex<Option<(UpdateManager, UpdateInfo)>> = Mutex::new(None);
static CHECK_IN_PROGRESS: AtomicBool = AtomicBool::new(false);

struct CheckGuard;
impl Drop for CheckGuard {
    fn drop(&mut self) {
        CHECK_IN_PROGRESS.store(false, Ordering::SeqCst);
    }
}

pub fn default_status() -> UpdateStatus {
    UpdateStatus::Idle {
        current: CURRENT_VERSION.to_string(),
    }
}

pub fn check_for_updates_async(manual: bool, delay_secs: u64) {
    if CHECK_IN_PROGRESS.swap(true, Ordering::SeqCst) {
        return;
    }

    let spawned = std::thread::Builder::new()
        .name("edgey-updater".to_string())
        .spawn(move || {
        let _guard = CheckGuard;
        if delay_secs > 0 {
            std::thread::sleep(Duration::from_secs(delay_secs));
        }

        let current = CURRENT_VERSION.to_string();
        if manual {
            enqueue_bg_event(BgEvent::UpdateStatusChanged {
                status: UpdateStatus::Checking {
                    current: current.clone(),
                },
                manual,
            });
        }

        let source = GithubSource::new(REPO_URL, None, false);
        let um = match UpdateManager::new(source, None, None) {
            Ok(m) => m,
            Err(_) => {
                enqueue_bg_event(BgEvent::UpdateStatusChanged {
                    status: UpdateStatus::NotInstalled { current },
                    manual,
                });
                return;
            }
        };

        match um.check_for_updates() {
            Ok(UpdateCheck::UpdateAvailable(info)) => {
                let version = info.TargetFullRelease.Version.clone();
                let notes = info.TargetFullRelease.NotesMarkdown.clone();
                enqueue_bg_event(BgEvent::UpdateStatusChanged {
                    status: UpdateStatus::Downloading {
                        current: current.clone(),
                        version: version.clone(),
                        progress: 0,
                    },
                    manual,
                });

                let (tx, rx) = std::sync::mpsc::channel::<i16>();
                let cur_p = current.clone();
                let ver_p = version.clone();
                let _ = std::thread::Builder::new()
                    .name("edgey-updater-progress".to_string())
                    .spawn(move || {
                    let mut last_sent = -10i16;
                    while let Ok(pct) = rx.recv() {
                        let clamped = pct.clamp(0, 100);
                        if clamped == 100 || clamped - last_sent >= 10 {
                            last_sent = clamped;
                            enqueue_bg_event(BgEvent::UpdateStatusChanged {
                                status: UpdateStatus::Downloading {
                                    current: cur_p.clone(),
                                    version: ver_p.clone(),
                                    progress: clamped,
                                },
                                manual: false,
                            });
                        }
                    }
                });

                match um.download_updates(&info, Some(tx)) {
                    Ok(()) => {
                        if let Ok(mut pending) = PENDING_UPDATE.lock() {
                            *pending = Some((um, *info));
                        }
                        enqueue_bg_event(BgEvent::UpdateStatusChanged {
                            status: UpdateStatus::ReadyToRestart {
                                current,
                                version,
                                notes,
                            },
                            manual: true,
                        });
                    }
                    Err(e) => {
                        enqueue_bg_event(BgEvent::UpdateStatusChanged {
                            status: UpdateStatus::Error {
                                current,
                                message: format!("Download failed: {e}"),
                            },
                            manual: true,
                        });
                    }
                }
            }
            Ok(UpdateCheck::NoUpdateAvailable | UpdateCheck::RemoteIsEmpty) => {
                if manual {
                    enqueue_bg_event(BgEvent::UpdateStatusChanged {
                        status: UpdateStatus::UpToDate { current },
                        manual,
                    });
                }
            }
            Err(e) => {
                if manual {
                    enqueue_bg_event(BgEvent::UpdateStatusChanged {
                        status: UpdateStatus::Error {
                            current,
                            message: e.to_string(),
                        },
                        manual,
                    });
                }
            }
        }
    });
    if spawned.is_err() {
        CHECK_IN_PROGRESS.store(false, Ordering::SeqCst);
    }
}

/// Stages Velopack to wait for this process to exit, apply the downloaded update,
/// and relaunch Edgey. Call `broadcast_exit_all(hwnd)` immediately after `Ok(())`
/// so all open windows & tabs are saved and restored on relaunch.
pub fn stage_apply_and_restart() -> Result<(), String> {
    let entry = {
        let mut guard = PENDING_UPDATE
            .lock()
            .map_err(|_| "Update lock poisoned".to_string())?;
        guard.take()
    };
    let Some((um, info)) = entry else {
        return Err("No downloaded update ready".to_string());
    };
    if let Err(e) = um.wait_exit_then_apply_updates(&info, false, true, Vec::<String>::new()) {
        if let Ok(mut guard) = PENDING_UPDATE.lock() {
            *guard = Some((um, info));
        }
        return Err(e.to_string());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn updater_default_status_uses_cargo_version() {
        let status = default_status();
        let json = serde_json::to_string(&status).expect("serialize UpdateStatus");
        assert!(json.contains("\"state\":\"idle\""));
        assert!(json.contains(env!("CARGO_PKG_VERSION")));
    }

    #[test]
    fn periodic_check_eligibility_rules() {
        let cur = "1.1.0".to_string();
        assert!(!should_run_periodic_check(&UpdateStatus::Idle { current: cur.clone() }, PERIODIC_UPDATE_CHECK_SECS - 1));
        assert!(should_run_periodic_check(&UpdateStatus::Idle { current: cur.clone() }, PERIODIC_UPDATE_CHECK_SECS));
        assert!(should_run_periodic_check(&UpdateStatus::UpToDate { current: cur.clone() }, PERIODIC_UPDATE_CHECK_SECS));
        assert!(should_run_periodic_check(&UpdateStatus::Error { current: cur.clone(), message: "offline".into() }, PERIODIC_UPDATE_CHECK_SECS));
        assert!(!should_run_periodic_check(&UpdateStatus::NotInstalled { current: cur.clone() }, PERIODIC_UPDATE_CHECK_SECS));
        assert!(!should_run_periodic_check(&UpdateStatus::Checking { current: cur.clone() }, PERIODIC_UPDATE_CHECK_SECS));
        assert!(!should_run_periodic_check(&UpdateStatus::Downloading { current: cur.clone(), version: "1.2.0".into(), progress: 50 }, PERIODIC_UPDATE_CHECK_SECS));
        assert!(!should_run_periodic_check(&UpdateStatus::ReadyToRestart { current: cur, version: "1.2.0".into(), notes: String::new() }, PERIODIC_UPDATE_CHECK_SECS));
    }
}
