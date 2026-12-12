//! The watch accelerator: a [`WatchFactory`] over the `notify` crate, so a change reaches the
//! canvas in about a debounce (100 ms) instead of a poll interval (2 s). Behind the `watch`
//! feature, which the desktop shell turns on; the crate itself stays poll-only without it.
//!
//! **The poll stays the floor.** Every reader keeps its 2 s timer whatever happens here
//! ([`crate::poll`]); a watch only brings the next pass forward. A target that cannot be
//! watched — it does not exist yet, the platform refused — is an `Err`, which the poller
//! treats as "the poll covers it" and tries again after the next pass. A watch that dies
//! later reports [`WatchEvent::Failed`] and is dropped the same way. Nothing here is ever
//! shown to anybody.
//!
//! **One watcher for the whole process.** `notify` runs a thread per watcher on some
//! platforms, and a busy session asks for one target per subagent transcript, so every
//! target shares one `RecommendedWatcher`; each target is watched once however many readers
//! ask for it, and unwatched when the last handle goes.
//!
//! **What counts as a change.** Anything but an access: on Linux a reader opening a file is
//! itself an inotify event, and a watch that heard its own reads would make the poller
//! re-read forever. An event names paths; it wakes a target when a path *is* the target or
//! sits directly inside it (a directory target hears its entries). A target is compared both
//! as it was given and as the filesystem resolves it, because FSEvents reports resolved paths
//! (`/private/var/…` for a target under `/var/…` on macOS) while ReadDirectoryChangesW and
//! inotify report the path as it was watched.
//!
//! Read-only: `notify` opens nothing for writing, and this module asks it for nothing but
//! events.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};

use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};

use crate::poll::{WatchCallback, WatchEvent, WatchFactory, WatchHandle};

/// One target: the path as given, the path as resolved (when it resolves to another), and
/// the readers holding it.
#[derive(Default)]
struct Target {
    resolved: Option<PathBuf>,
    held: Vec<(u64, WatchCallback)>,
}

impl Target {
    fn concerns(&self, given: &Path, path: &Path) -> bool {
        let is = |target: &Path| path == target || path.parent() == Some(target);
        is(given) || self.resolved.as_deref().is_some_and(is)
    }
}

type Callbacks = HashMap<PathBuf, Target>;

struct Inner {
    /// Created on the first target, so a process that never watches starts no thread.
    watcher: Mutex<Option<RecommendedWatcher>>,
    targets: Mutex<Callbacks>,
    next_id: AtomicU64,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Inner {
    /// Hand one notify result to every target it concerns. The callbacks are cloned out
    /// first, so no lock is held while a poller's channel is written to.
    fn dispatch(&self, result: notify::Result<notify::Event>) {
        let (paths, event) = match result {
            Ok(event) if matches!(event.kind, EventKind::Access(_)) => return,
            Ok(event) => (event.paths, WatchEvent::Changed),
            Err(error) => (error.paths, WatchEvent::Failed),
        };
        let wake: Vec<WatchCallback> = {
            let targets = lock(&self.targets);
            targets
                .iter()
                .filter(|(given, target)| paths.iter().any(|path| target.concerns(given, path)))
                .flat_map(|(_, target)| target.held.iter().map(|(_, callback)| callback.clone()))
                .collect()
        };
        for callback in wake {
            callback(event);
        }
    }

    fn remove(&self, target: &Path, id: u64) {
        let last = {
            let mut targets = lock(&self.targets);
            let Some(entry) = targets.get_mut(target) else {
                return;
            };
            entry.held.retain(|(held, _)| *held != id);
            let last = entry.held.is_empty();
            if last {
                targets.remove(target);
            }
            last
        };
        if last && let Some(watcher) = lock(&self.watcher).as_mut() {
            let _ = watcher.unwatch(target);
        }
    }
}

/// The shared watcher. Clone it freely; every clone is the same watcher.
#[derive(Clone)]
pub struct NotifyWatches {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for NotifyWatches {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NotifyWatches")
            .field("targets", &lock(&self.inner.targets).len())
            .finish()
    }
}

impl Default for NotifyWatches {
    fn default() -> Self {
        NotifyWatches::new()
    }
}

impl NotifyWatches {
    /// A factory holding no watch yet.
    #[must_use]
    pub fn new() -> Self {
        NotifyWatches {
            inner: Arc::new(Inner {
                watcher: Mutex::new(None),
                targets: Mutex::new(HashMap::new()),
                next_id: AtomicU64::new(0),
            }),
        }
    }

    /// How many distinct targets are watched now.
    #[must_use]
    pub fn target_count(&self) -> usize {
        lock(&self.inner.targets).len()
    }
}

/// One reader's hold on one target. Dropping it lets the target go when nobody else holds it.
struct Held {
    inner: Weak<Inner>,
    target: PathBuf,
    id: u64,
}

impl Drop for Held {
    fn drop(&mut self) {
        if let Some(inner) = self.inner.upgrade() {
            inner.remove(&self.target, self.id);
        }
    }
}

fn to_io(error: notify::Error) -> io::Error {
    match error.kind {
        notify::ErrorKind::Io(error) => error,
        notify::ErrorKind::PathNotFound | notify::ErrorKind::WatchNotFound => {
            io::Error::from(io::ErrorKind::NotFound)
        }
        other => io::Error::other(format!("{other:?}")),
    }
}

impl WatchFactory for NotifyWatches {
    fn watch(&self, target: &Path, on_event: WatchCallback) -> io::Result<Box<dyn WatchHandle>> {
        // A target that is not there yet is the poll's: `notify` would refuse it anyway, and
        // on some platforms only after a thread was started for it.
        if !target.exists() {
            return Err(io::Error::from(io::ErrorKind::NotFound));
        }
        let inner = &self.inner;
        let id = inner.next_id.fetch_add(1, Ordering::SeqCst);
        let resolved = std::fs::canonicalize(target)
            .ok()
            .filter(|resolved| resolved != target);
        let first = {
            let mut targets = lock(&inner.targets);
            let entry = targets.entry(target.to_path_buf()).or_default();
            if entry.resolved.is_none() {
                entry.resolved = resolved;
            }
            entry.held.push((id, on_event));
            entry.held.len() == 1
        };
        if first {
            let started = {
                let mut watcher = lock(&inner.watcher);
                if watcher.is_none() {
                    let weak = Arc::downgrade(inner);
                    let made = notify::recommended_watcher(move |result| {
                        if let Some(inner) = weak.upgrade() {
                            inner.dispatch(result);
                        }
                    })
                    .map_err(to_io);
                    match made {
                        Ok(made) => *watcher = Some(made),
                        Err(error) => {
                            drop(watcher);
                            inner.remove(target, id);
                            return Err(error);
                        }
                    }
                }
                watcher
                    .as_mut()
                    .map(|watcher| watcher.watch(target, RecursiveMode::NonRecursive))
            };
            if let Some(Err(error)) = started {
                inner.remove(target, id);
                return Err(to_io(error));
            }
        }
        Ok(Box::new(Held {
            inner: Arc::downgrade(inner),
            target: target.to_path_buf(),
            id,
        }))
    }
}
