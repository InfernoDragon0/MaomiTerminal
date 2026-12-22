//! Watches the folders a file tree shows and reports which of them need listing again. Works
//! on any folder, in a repository or not.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use notify::event::{EventKind, ModifyKind};
use notify::{Event, RecommendedWatcher, RecursiveMode};
use notify_debouncer_full::{DebounceEventResult, Debouncer, NoCache};

use crate::error::Result;
use crate::watch::notify_error;

const DEBOUNCE: Duration = Duration::from_millis(200);

/// One recursive watch on the root covers every subfolder. Linux has no such thing (inotify
/// needs a watch per folder, a lot for a home folder), so there each shown folder gets its own.
/// Windows must not do that: a watched subfolder is held open, which blocks renaming its parents.
const RECURSIVE: bool = cfg!(any(windows, target_os = "macos"));

/// Folders whose entries changed since the last callback.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FolderChange {
    pub folders: HashSet<PathBuf>,
    /// Events were lost: list every folder again.
    pub everything: bool,
}

impl FolderChange {
    pub fn merge(&mut self, more: Self) {
        self.folders.extend(more.folders);
        self.everything |= more.everything;
    }

    fn add(&mut self, event: &Event) {
        if event.need_rescan() {
            self.everything = true;
            return;
        }
        let content = match event.kind {
            EventKind::Create(_) | EventKind::Remove(_) | EventKind::Any => false,
            EventKind::Modify(ModifyKind::Name(_)) => false,
            // Contents change the size shown.
            EventKind::Modify(ModifyKind::Any | ModifyKind::Data(_)) => true,
            _ => return,
        };
        for path in &event.paths {
            // A folder is reported as modified when a child changes; the child has its own event.
            if content && path.is_dir() {
                continue;
            }
            if let Some(parent) = path.parent() {
                self.folders.insert(parent.to_path_buf());
            }
        }
    }
}

/// Dropping it stops watching.
pub struct FolderWatcher {
    debouncer: Debouncer<RecommendedWatcher, NoCache>,
    /// The per-folder watches besides the root; stays empty where [`RECURSIVE`].
    watched: HashSet<PathBuf>,
}

impl FolderWatcher {
    /// `on_change` runs on the watcher's thread. Reported folders start with `root` as given;
    /// they can lie anywhere below it, so the caller picks the ones it shows.
    pub fn new(root: &Path, on_change: impl Fn(FolderChange) + Send + 'static) -> Result<Self> {
        let handler = move |result: DebounceEventResult| match result {
            Ok(events) => {
                let mut change = FolderChange::default();
                for event in &events {
                    change.add(&event.event);
                }
                if change != FolderChange::default() {
                    on_change(change);
                }
            }
            Err(errors) => {
                for err in errors {
                    tracing::warn!(%err, "folder watcher error");
                }
            }
        };
        let mut debouncer = notify_debouncer_full::new_debouncer_opt(
            DEBOUNCE,
            None,
            handler,
            NoCache,
            notify::Config::default(),
        )
        .map_err(notify_error)?;
        let mode = if RECURSIVE {
            RecursiveMode::Recursive
        } else {
            RecursiveMode::NonRecursive
        };
        debouncer.watch(root, mode).map_err(notify_error)?;
        Ok(Self {
            debouncer,
            watched: HashSet::new(),
        })
    }

    /// Sets the open subfolders to watch besides the root.
    pub fn set_open(&mut self, folders: HashSet<PathBuf>) {
        if RECURSIVE {
            return;
        }
        for gone in self.watched.difference(&folders) {
            // Fails when the folder was deleted, which ended its watch.
            _ = self.debouncer.unwatch(gone);
        }
        for new in folders.difference(&self.watched) {
            if let Err(err) = self.debouncer.watch(new, RecursiveMode::NonRecursive) {
                tracing::warn!(%err, folder = %new.display(), "could not watch a folder");
            }
        }
        self.watched = folders;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Instant;

    /// Waits until a change names `folder`.
    fn wait_for(rx: &mpsc::Receiver<FolderChange>, folder: &Path) {
        let end = Instant::now() + Duration::from_secs(5);
        while let Some(left) = end.checked_duration_since(Instant::now()) {
            if rx
                .recv_timeout(left)
                .is_ok_and(|change| change.everything || change.folders.contains(folder))
            {
                return;
            }
        }
        panic!("no change reported for {}", folder.display());
    }

    #[test]
    fn reports_the_parent_of_added_renamed_and_removed_files() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let sub = root.join("sub");
        std::fs::create_dir(&sub).unwrap();
        let (tx, rx) = mpsc::channel();
        let mut watcher = FolderWatcher::new(&root, move |change| _ = tx.send(change)).unwrap();
        watcher.set_open(HashSet::from([sub.clone()]));

        std::fs::write(root.join("a.txt"), "a").unwrap();
        wait_for(&rx, &root);
        std::fs::write(sub.join("b.txt"), "b").unwrap();
        wait_for(&rx, &sub);
        std::thread::sleep(DEBOUNCE * 3);
        while rx.try_recv().is_ok() {}
        std::fs::rename(sub.join("b.txt"), sub.join("c.txt")).unwrap();
        wait_for(&rx, &sub);
        std::thread::sleep(DEBOUNCE * 3);
        while rx.try_recv().is_ok() {}
        std::fs::remove_file(sub.join("c.txt")).unwrap();
        wait_for(&rx, &sub);
    }
}
