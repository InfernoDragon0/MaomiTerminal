//! A pane's file drawer: breadcrumb, filter and a tree of one folder (normally the shell's
//! cwd) as a virtual list. Rows drag into the terminal to insert their path; a folder's chevron
//! expands it in place; double-click opens a folder or inserts a file's path; Ctrl+click opens
//! a local file in its default app after asking. The pane wires the events to the terminal; the
//! window's Files dock shows the focused pane's.
//!
//! A local drawer follows changes on disk and colours entries by their git state while it is
//! on screen (see [`FileDrawer::still_shown`]).
//!
//! SSH panes get a remote drawer that lists the server over SFTP. Files dropped on it from
//! the OS or a local drawer upload; remote rows dropped on a local drawer download. Remote
//! rows have a context menu for downloading, renaming, permissions and deleting.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::fmt::Display;
use std::fs;
use std::future::Future;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering as AtomicOrdering;
use std::time::{Duration, Instant};

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, IconName, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, AppContext as _, Context, DismissEvent, Entity, EventEmitter, ExternalPaths, Hsla,
    InteractiveElement as _, IntoElement, ParentElement as _, PathPromptOptions, Render,
    SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Task,
    UniformListScrollHandle, Window, div, px, relative, uniform_list,
};
use maomi_git::folder_watch::{FolderChange, FolderWatcher};
use maomi_ssh::{Progress, RemoteEntry, Sftp, SshError, SshHandle, join_remote};

use super::drawer_git::{DrawerRepo, Mark, Marks};
use super::quick_look::{self, QuickLook};
use super::ssh::{self, TextPrompt};
use crate::{Palette, Theme, editor, recycle, repo};

pub const DEFAULT_WIDTH: f32 = 220.;
pub const MIN_WIDTH: f32 = 150.;
pub const MAX_WIDTH: f32 = 520.;
/// Larger folders show their first entries and a note; the list stays responsive.
const MAX_ENTRIES: usize = 10_000;
const ROW_HEIGHT: f32 = 24.;
/// Extra space before a row for each folder it is inside.
const INDENT: f32 = 12.;
/// Shortest time between two listings, and between two git status runs, while files keep
/// changing (a build, a growing log).
const LIST_GAP: Duration = Duration::from_millis(300);
const GIT_GAP: Duration = Duration::from_millis(700);
/// A drawer that did not draw this long after asking to is off screen.
const HIDDEN_AFTER: Duration = Duration::from_secs(2);
/// How often running transfers redraw their progress.
const PROGRESS_TICK: Duration = Duration::from_millis(120);
/// Tooltip of the header button that shows the drawer's folder in the OS file manager.
const REVEAL_LABEL: &str = if cfg!(target_os = "macos") {
    "Show in Finder"
} else if cfg!(windows) {
    "Open in Explorer"
} else {
    "Open in file manager"
};
/// Menu item that selects an entry in the OS file manager.
const REVEAL_ENTRY_LABEL: &str = if cfg!(target_os = "macos") {
    "Reveal in Finder"
} else if cfg!(windows) {
    "Reveal in Explorer"
} else {
    "Reveal in file manager"
};

/// Drag payload of a drawer row; the terminal accepts it as a drop.
#[derive(Debug, Clone)]
pub struct DraggedPath {
    pub path: PathBuf,
    /// Set for a remote row: dropping it on a local drawer downloads it.
    pub sftp: Option<Sftp>,
}

pub enum DrawerEvent {
    /// Put this path at the terminal's cursor.
    Insert(PathBuf),
    /// The user opened this folder; with shell-follow on, the pane runs `cd`.
    Navigated(PathBuf),
    /// "Start chat here": the pane's clean Claude chat moves to this folder.
    StartChat(PathBuf),
}

#[derive(Debug, Clone)]
struct Entry {
    name: SharedString,
    path: PathBuf,
    is_dir: bool,
    size: Option<u64>,
    hidden: bool,
    /// Permission bits of a remote entry.
    mode: Option<u32>,
}

/// One folder's entries.
struct Listing {
    entries: Vec<Entry>,
    /// More than [`MAX_ENTRIES`]; the rest were left out.
    truncated: bool,
}

/// A line of the tree.
struct Row {
    entry: Entry,
    /// How many folders below the drawer's own.
    depth: usize,
    expanded: bool,
}

type MenuAction = fn(&mut FileDrawer, &Entry, &mut Window, &mut Context<FileDrawer>);

/// Where the drawer lists files.
enum Source {
    Local,
    /// None until the pane's connection is up and SFTP has started.
    Remote {
        sftp: Option<Sftp>,
        home: Option<PathBuf>,
    },
}

struct Transfer {
    id: u64,
    name: SharedString,
    upload: bool,
    progress: Arc<Progress>,
    error: Option<SharedString>,
}

pub struct FileDrawer {
    source: Source,
    dir: PathBuf,
    /// Listed folders: `dir` and the expanded ones.
    listings: HashMap<PathBuf, Listing>,
    /// Kept when `dir` changes, so coming back shows the same tree.
    expanded: HashSet<PathBuf>,
    /// The tree after the filter and hidden toggle.
    rows: Vec<Row>,
    error: Option<SharedString>,
    /// The folder the user expanded last: failing to list it shows an error, while one that
    /// went away on disk just closes.
    expanding: Option<PathBuf>,
    filter: Entity<InputState>,
    show_hidden: bool,
    follow: bool,
    /// A command is running, so shell-follow cannot send `cd` right now.
    follow_blocked: bool,
    /// Folder of the pane's Claude chat while no message was sent in it: in any other
    /// folder the drawer offers "Start chat here".
    chat_dir: Option<PathBuf>,
    /// Bumped per listing request.
    epoch: u64,
    /// The latest request for each folder; an older one that finishes late is dropped.
    wanted: HashMap<PathBuf, u64>,
    /// Following changes on disk; off until the drawer draws, and again once it is hidden.
    live: bool,
    watcher: Option<FolderWatcher>,
    watch_task: Option<Task<()>>,
    git_task: Option<Task<()>>,
    /// None outside a repository.
    marks: Option<Marks>,
    /// When a redraw was asked for that has not happened yet.
    redraw_asked: Option<Instant>,
    quick_look: Option<(Entity<QuickLook>, Subscription)>,
    scroll: UniformListScrollHandle,
    transfers: Vec<Transfer>,
    next_transfer: u64,
    /// The progress redraw loop is running.
    ticking: bool,
    _filter_events: Subscription,
}

impl FileDrawer {
    pub fn new(dir: PathBuf, follow: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut drawer = Self::empty(Source::Local, follow, window, cx);
        drawer.set_dir(dir, cx);
        drawer
    }

    /// A drawer for an SSH pane; it lists files once [`Self::set_remote`] connects it.
    pub fn new_remote(follow: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let source = Source::Remote {
            sftp: None,
            home: None,
        };
        let mut drawer = Self::empty(source, follow, window, cx);
        drawer.error = Some("Waiting for the connection…".into());
        drawer
    }

    fn empty(source: Source, follow: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter"));
        let filter_events = cx.subscribe(&filter, |drawer, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                drawer.refilter(cx);
            }
        });
        Self {
            source,
            dir: PathBuf::new(),
            listings: HashMap::new(),
            expanded: HashSet::new(),
            rows: Vec::new(),
            error: None,
            expanding: None,
            filter,
            show_hidden: false,
            follow,
            follow_blocked: false,
            chat_dir: None,
            epoch: 0,
            wanted: HashMap::new(),
            live: false,
            watcher: None,
            watch_task: None,
            git_task: None,
            marks: None,
            redraw_asked: None,
            quick_look: None,
            scroll: UniformListScrollHandle::new(),
            transfers: Vec::new(),
            next_transfer: 0,
            ticking: false,
            _filter_events: filter_events,
        }
    }

    /// Starts SFTP on the pane's (new) connection. The folder stays across reconnects;
    /// the first connection opens the login folder.
    pub fn set_remote(&mut self, handle: SshHandle, cx: &mut Context<Self>) {
        self.error = Some("Starting SFTP…".into());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let started = async {
                let sftp = handle.sftp().await?;
                let home = sftp.home().await.ok().map(PathBuf::from);
                Ok::<_, SshError>((sftp, home))
            }
            .await;
            _ = this.update(cx, |drawer, cx| match started {
                Ok((sftp, home)) => {
                    let dir = if drawer.dir.as_os_str().is_empty() {
                        home.clone().unwrap_or_else(|| PathBuf::from("/"))
                    } else {
                        drawer.dir.clone()
                    };
                    drawer.source = Source::Remote {
                        sftp: Some(sftp),
                        home,
                    };
                    drawer.error = None;
                    drawer.set_dir(dir, cx);
                }
                Err(err) => {
                    drawer.error = Some(format!("SFTP: {err}").into());
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn sftp(&self) -> Option<&Sftp> {
        match &self.source {
            Source::Remote { sftp, .. } => sftp.as_ref(),
            Source::Local => None,
        }
    }

    pub fn follow(&self) -> bool {
        self.follow
    }

    /// Greys the shell-follow toggle while a command runs; the preference stays.
    pub fn set_follow_blocked(&mut self, blocked: bool, cx: &mut Context<Self>) {
        if self.follow_blocked != blocked {
            self.follow_blocked = blocked;
            cx.notify();
        }
    }

    /// The folder of the pane's Claude chat while it can still move; None hides "Start chat
    /// here".
    pub fn set_chat_dir(&mut self, dir: Option<PathBuf>, cx: &mut Context<Self>) {
        if self.chat_dir != dir {
            self.chat_dir = dir;
            cx.notify();
        }
    }

    /// Shows `dir`; the same folder again only refreshes it.
    pub fn set_dir(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        if dir != self.dir {
            self.dir = dir;
            self.scroll = UniformListScrollHandle::new();
            self.listings.clear();
            self.wanted.clear();
            self.marks = None;
            // The next draw starts following the new folder.
            self.stop_live();
        }
        self.reload(cx).detach();
    }

    /// Lists the folder on show and the expanded ones again.
    fn reload(&mut self, cx: &mut Context<Self>) -> Task<()> {
        self.list(open_folders(&self.dir, &self.expanded), cx)
    }

    fn list(&mut self, folders: Vec<PathBuf>, cx: &mut Context<Self>) -> Task<()> {
        let remote = match &self.source {
            Source::Local => None,
            Source::Remote {
                sftp: Some(sftp), ..
            } => Some(sftp.clone()),
            Source::Remote { sftp: None, .. } => return Task::ready(()),
        };
        self.epoch += 1;
        let epoch = self.epoch;
        for folder in &folders {
            self.wanted.insert(folder.clone(), epoch);
        }
        cx.spawn(async move |this, cx| {
            let listed: Vec<(PathBuf, Result<Listing, String>)> = match remote {
                None => {
                    cx.background_executor()
                        .spawn(async move {
                            folders
                                .into_iter()
                                .map(|folder| {
                                    let listing = list_dir(&folder).map_err(|e| e.to_string());
                                    (folder, listing)
                                })
                                .collect()
                        })
                        .await
                }
                Some(sftp) => {
                    let mut listed = Vec::new();
                    for folder in folders {
                        let path = remote_path(&folder);
                        let listing = sftp
                            .list(&path)
                            .await
                            .map(|entries| remote_listing(&path, entries))
                            .map_err(|e| e.to_string());
                        listed.push((folder, listing));
                    }
                    listed
                }
            };
            _ = this.update(cx, |drawer, cx| {
                for (folder, listing) in listed {
                    if drawer.wanted.get(&folder) == Some(&epoch) {
                        drawer.wanted.remove(&folder);
                        drawer.set_listing(folder, listing, cx);
                    }
                }
                drawer.refilter(cx);
            });
        })
    }

    fn set_listing(
        &mut self,
        folder: PathBuf,
        listing: Result<Listing, String>,
        cx: &mut Context<Self>,
    ) {
        let is_root = folder == self.dir;
        let asked = self.expanding.as_ref() == Some(&folder);
        if asked {
            self.expanding = None;
        }
        match listing {
            Ok(listing) => {
                let has_git = |l: &Listing| l.entries.iter().any(|e| e.name == ".git");
                // `git init` or a clone into the open folder.
                let new_repo = is_root
                    && self.live
                    && self.marks.is_none()
                    && has_git(&listing)
                    && self.listings.get(&folder).is_some_and(|old| !has_git(old));
                self.listings.insert(folder, listing);
                if is_root {
                    self.error = None;
                }
                if new_repo {
                    self.follow_git(cx);
                }
            }
            Err(err) => {
                self.listings.remove(&folder);
                if is_root {
                    self.error = Some(err.into());
                } else {
                    self.expanded.remove(&folder);
                    if asked {
                        self.error = Some(format!("{}: {err}", file_name(&folder)).into());
                    }
                }
            }
        }
    }

    /// Opens or closes a folder in place.
    fn toggle_expanded(&mut self, folder: &Path, cx: &mut Context<Self>) {
        if self.expanded.remove(folder) {
            // Folders expanded inside it open with it again, so their listings go too.
            self.listings.retain(|path, _| !path.starts_with(folder));
            self.wanted.retain(|path, _| !path.starts_with(folder));
            self.refilter(cx);
        } else {
            self.expanded.insert(folder.to_path_buf());
            self.expanding = Some(folder.to_path_buf());
            let mut folders = open_folders(&self.dir, &self.expanded);
            folders.retain(|path| path.starts_with(folder));
            self.list(folders, cx).detach();
        }
        self.sync_watcher();
    }

    fn sync_watcher(&mut self) {
        if let Some(watcher) = &mut self.watcher {
            let open = open_folders(&self.dir, &self.expanded);
            watcher.set_open(open.into_iter().filter(|path| *path != self.dir).collect());
        }
    }

    /// Called on every draw; starts following changes on disk unless that is on already.
    fn start_live(&mut self, cx: &mut Context<Self>) {
        if self.live || matches!(self.source, Source::Remote { .. }) {
            return;
        }
        self.live = true;
        // The shell reports this folder, so a network path could leak credentials.
        if repo::followable(&self.dir) {
            self.follow_folders(cx);
            self.follow_git(cx);
        }
    }

    fn stop_live(&mut self) {
        self.live = false;
        self.watcher = None;
        self.watch_task = None;
        self.git_task = None;
        self.redraw_asked = None;
    }

    /// Asks for a redraw after a change on disk. Each pane has a drawer and only the focused
    /// pane's is on screen: when the last redraw asked for never came, this one is hidden, so
    /// it stops following (false). The next draw starts it again.
    fn still_shown(&mut self, cx: &mut Context<Self>) -> bool {
        let shown = self
            .redraw_asked
            .is_none_or(|asked| asked.elapsed() < HIDDEN_AFTER);
        if shown {
            self.redraw_asked.get_or_insert_with(Instant::now);
        } else {
            self.stop_live();
        }
        cx.notify();
        shown
    }

    fn follow_folders(&mut self, cx: &mut Context<Self>) {
        let dir = self.dir.clone();
        let (tx, rx) = async_channel::unbounded::<FolderChange>();
        let starting = cx.background_executor().spawn(async move {
            FolderWatcher::new(&dir, move |change| {
                _ = tx.try_send(change);
            })
        });
        self.watch_task = Some(cx.spawn(async move |this, cx| {
            let started = starting.await;
            // Files may have changed between the last listing and the start of the watch.
            let Ok(listing) = this.update(cx, |drawer, cx| {
                match started {
                    Ok(watcher) => drawer.watcher = Some(watcher),
                    Err(err) => tracing::warn!(%err, "files drawer: no live refresh"),
                }
                drawer.sync_watcher();
                drawer.reload(cx)
            }) else {
                return;
            };
            listing.await;
            while let Ok(mut change) = rx.recv().await {
                while let Ok(more) = rx.try_recv() {
                    change.merge(more);
                }
                let Ok(Some(listing)) =
                    this.update(cx, |drawer, cx| drawer.on_folder_change(&change, cx))
                else {
                    break;
                };
                listing.await;
                cx.background_executor().timer(LIST_GAP).await;
            }
        }));
    }

    /// Lists the shown folders that changed; None once the drawer is hidden.
    fn on_folder_change(
        &mut self,
        change: &FolderChange,
        cx: &mut Context<Self>,
    ) -> Option<Task<()>> {
        let mut folders = open_folders(&self.dir, &self.expanded);
        folders.retain(|path| change.everything || change.folders.contains(path));
        if folders.is_empty() {
            return Some(Task::ready(()));
        }
        self.still_shown(cx).then(|| self.list(folders, cx))
    }

    /// Loads the git marks and keeps them fresh; does nothing outside a repository.
    fn follow_git(&mut self, cx: &mut Context<Self>) {
        let dir = self.dir.clone();
        let (tx, rx) = async_channel::unbounded::<()>();
        let opening = cx.background_executor().spawn(async move {
            let repo = DrawerRepo::open(&dir).await?;
            let watcher = repo
                .watch(move |_| {
                    _ = tx.try_send(());
                })
                .await;
            Ok::<_, maomi_git::GitError>((repo, watcher))
        });
        self.git_task = Some(cx.spawn(async move |this, cx| {
            let Ok((repo, watcher)) = opening.await else {
                return;
            };
            let watcher = watcher
                .inspect_err(|err| tracing::warn!(%err, "files drawer: git colours stay as loaded"))
                .ok();
            loop {
                let job = repo.clone();
                let status = cx
                    .background_executor()
                    .spawn(async move { job.marks().await })
                    .await;
                match status {
                    Ok((marks, ignored)) => {
                        if let Some(watcher) = &watcher {
                            watcher.set_ignored(ignored);
                        }
                        let updated = this.update(cx, |drawer, cx| {
                            if drawer.marks.as_ref() != Some(&marks) {
                                drawer.marks = Some(marks);
                                cx.notify();
                            }
                        });
                        if updated.is_err() {
                            return;
                        }
                    }
                    Err(err) => tracing::warn!(%err, "files drawer: git status failed"),
                }
                cx.background_executor().timer(GIT_GAP).await;
                if rx.recv().await.is_err() {
                    return;
                }
                while rx.try_recv().is_ok() {}
                if !this
                    .update(cx, |drawer, cx| drawer.still_shown(cx))
                    .unwrap_or(false)
                {
                    return;
                }
            }
        }));
    }

    fn refilter(&mut self, cx: &mut Context<Self>) {
        let needle = self.filter.read(cx).value().to_lowercase();
        self.rows.clear();
        push_rows(
            &self.listings,
            &self.expanded,
            &self.dir,
            0,
            self.show_hidden,
            &needle,
            &mut self.rows,
        );
        cx.notify();
    }

    /// Opens a folder in the drawer (and the shell, with shell-follow on).
    fn navigate(&mut self, dir: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.filter
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.set_dir(dir.clone(), cx);
        cx.emit(DrawerEvent::Navigated(dir));
    }

    fn open(&mut self, entry: &Entry, window: &mut Window, cx: &mut Context<Self>) {
        if entry.is_dir {
            self.navigate(entry.path.clone(), window, cx);
        } else {
            cx.emit(DrawerEvent::Insert(entry.path.clone()));
        }
    }

    /// Ctrl+click on a local file: asks, then opens it in the OS's default app for its type.
    /// Remote files would need a download first, so they are left to the context menu.
    fn open_with_system(&mut self, entry: &Entry, window: &mut Window, cx: &mut Context<Self>) {
        if entry.is_dir || matches!(self.source, Source::Remote { .. }) {
            return;
        }
        let path = entry.path.clone();
        ssh::ask_yes_no(
            format!("Open {}?", entry.name),
            "Opens the file in the default app for its type.",
            "Open",
            false,
            window,
            cx,
            move |_, cx| cx.open_with_system(&path),
        );
    }

    /// A drawer row or pane dropped here: remote rows download into a local drawer, local
    /// rows upload into a remote one.
    fn drop_path(&mut self, dragged: &DraggedPath, cx: &mut Context<Self>) {
        match (self.sftp().cloned(), &dragged.sftp) {
            (Some(_), None) => self.upload(vec![dragged.path.clone()], cx),
            (None, Some(sftp)) if matches!(self.source, Source::Local) => {
                self.download(sftp.clone(), dragged.path.clone(), self.dir.clone(), cx)
            }
            _ => {}
        }
    }

    /// Uploads local files and folders into the folder on show.
    fn upload(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let Some(sftp) = self.sftp().cloned() else {
            return;
        };
        let dir = remote_path(&self.dir);
        for path in paths {
            let name = file_name(&path);
            let (sftp, dir) = (sftp.clone(), dir.clone());
            self.start_transfer(name, true, cx, move |progress| async move {
                sftp.upload(path, &dir, progress).await
            });
        }
    }

    fn download(
        &mut self,
        sftp: Sftp,
        remote: PathBuf,
        local_dir: PathBuf,
        cx: &mut Context<Self>,
    ) {
        let name = file_name(&remote);
        let remote = remote_path(&remote);
        self.start_transfer(name, false, cx, move |progress| async move {
            sftp.download(&remote, local_dir, progress).await
        });
    }

    fn start_transfer<F>(
        &mut self,
        name: String,
        upload: bool,
        cx: &mut Context<Self>,
        work: impl FnOnce(Arc<Progress>) -> F,
    ) where
        F: Future<Output = Result<(), SshError>> + 'static,
    {
        let progress = Arc::new(Progress::default());
        let id = self.next_transfer;
        self.next_transfer += 1;
        self.transfers.push(Transfer {
            id,
            name: name.into(),
            upload,
            progress: progress.clone(),
            error: None,
        });
        let work = work(progress);
        cx.spawn(async move |this, cx| {
            let result = work.await;
            _ = this.update(cx, |drawer, cx| {
                match result {
                    Ok(()) | Err(SshError::Cancelled) => drawer.transfers.retain(|t| t.id != id),
                    Err(err) => {
                        if let Some(transfer) = drawer.transfers.iter_mut().find(|t| t.id == id) {
                            transfer.error = Some(err.to_string().into());
                        }
                    }
                }
                // The folder on show may have new files.
                drawer.reload(cx).detach();
            });
        })
        .detach();
        self.tick(cx);
    }

    /// Redraws while transfers run.
    fn tick(&mut self, cx: &mut Context<Self>) {
        if self.ticking {
            return;
        }
        self.ticking = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(PROGRESS_TICK).await;
                let running = this
                    .update(cx, |drawer, cx| {
                        cx.notify();
                        let running = drawer.transfers.iter().any(|t| t.error.is_none());
                        drawer.ticking = running;
                        running
                    })
                    .unwrap_or(false);
                if !running {
                    break;
                }
            }
        })
        .detach();
    }

    /// Runs a change to the files, then refreshes; a failure shows as a notification.
    fn change<E: Display + 'static>(
        &mut self,
        change: impl Future<Output = Result<(), E>> + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.spawn_in(window, async move |this, cx| {
            let result = change.await;
            _ = this.update_in(cx, |drawer, window, cx| {
                if let Err(err) = result {
                    window.push_notification(Notification::error(err.to_string()), cx);
                }
                drawer.reload(cx).detach();
            });
        })
        .detach();
    }

    fn download_to(&mut self, entry: &Entry, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(sftp) = self.sftp().cloned() else {
            return;
        };
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Download here".into()),
        });
        let remote = entry.path.clone();
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let Some(dir) = paths.into_iter().next() else {
                return;
            };
            _ = this.update(cx, |drawer, cx| drawer.download(sftp, remote, dir, cx));
        })
        .detach();
    }

    fn rename(&mut self, entry: &Entry, window: &mut Window, cx: &mut Context<Self>) {
        let Some(sftp) = self.sftp().cloned() else {
            return;
        };
        let parent = entry.path.parent().unwrap_or(&self.dir);
        let (from, dir) = (remote_path(&entry.path), remote_path(parent));
        let this = cx.entity().downgrade();
        ssh::ask_text(
            TextPrompt {
                title: format!("Rename {}", entry.name).into(),
                label: "New name",
                sub: "".into(),
                initial: entry.name.to_string(),
                ok_label: "Rename",
            },
            window,
            cx,
            move |name, window, cx| {
                let name = name.trim().to_owned();
                if name.is_empty() {
                    return;
                }
                let to = if name.starts_with('/') {
                    name
                } else {
                    join_remote(&dir, &name)
                };
                _ = this.update(cx, |drawer, cx| {
                    drawer.change(async move { sftp.rename(&from, &to).await }, window, cx)
                });
            },
        );
    }

    fn permissions(&mut self, entry: &Entry, window: &mut Window, cx: &mut Context<Self>) {
        let Some(sftp) = self.sftp().cloned() else {
            return;
        };
        let path = remote_path(&entry.path);
        let mode = entry
            .mode
            .unwrap_or(if entry.is_dir { 0o755 } else { 0o644 });
        let this = cx.entity().downgrade();
        ssh::ask_text(
            TextPrompt {
                title: format!("Permissions of {}", entry.name).into(),
                label: "Mode (octal)",
                sub: format!(
                    "Now {} ({mode:o}). For example 644 for files, 755 for folders and scripts.",
                    mode_string(mode)
                )
                .into(),
                initial: format!("{mode:o}"),
                ok_label: "Apply",
            },
            window,
            cx,
            move |text, window, cx| {
                let Some(mode) = u32::from_str_radix(text.trim(), 8)
                    .ok()
                    .filter(|m| *m <= 0o7777)
                else {
                    window.push_notification(
                        Notification::error(format!("{text:?} is not an octal mode like 644")),
                        cx,
                    );
                    return;
                };
                _ = this.update(cx, |drawer, cx| {
                    drawer.change(async move { sftp.set_mode(&path, mode).await }, window, cx)
                });
            },
        );
    }

    fn delete(&mut self, entry: &Entry, window: &mut Window, cx: &mut Context<Self>) {
        let Some(sftp) = self.sftp().cloned() else {
            return;
        };
        let path = remote_path(&entry.path);
        let what = if entry.is_dir {
            "This deletes the folder and everything in it on the server. It cannot be undone."
        } else {
            "This deletes the file on the server. It cannot be undone."
        };
        let this = cx.entity().downgrade();
        ssh::confirm(
            format!("Delete {}?", entry.name),
            what,
            "Delete",
            window,
            cx,
            move |window, cx| {
                _ = this.update(cx, |drawer, cx| {
                    drawer.change(async move { sftp.remove(&path).await }, window, cx)
                });
            },
        );
    }

    fn new_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(sftp) = self.sftp().cloned() else {
            return;
        };
        let dir = remote_path(&self.dir);
        let this = cx.entity().downgrade();
        ssh::ask_text(
            TextPrompt {
                title: "New folder".into(),
                label: "Name",
                sub: "".into(),
                initial: String::new(),
                ok_label: "Create",
            },
            window,
            cx,
            move |name, window, cx| {
                let name = name.trim().to_owned();
                if name.is_empty() {
                    return;
                }
                let path = join_remote(&dir, &name);
                _ = this.update(cx, |drawer, cx| {
                    drawer.change(async move { sftp.create_dir(&path).await }, window, cx)
                });
            },
        );
    }

    fn quick_look(&mut self, entry: &Entry, window: &mut Window, cx: &mut Context<Self>) {
        let (path, name) = (entry.path.clone(), entry.name.clone());
        let look = cx.new(|cx| QuickLook::new(path, name, window, cx));
        let closed = cx.subscribe_in(
            &look,
            window,
            |drawer, look, _: &DismissEvent, window, cx| {
                look.update(cx, |look, cx| look.restore_focus(window, cx));
                drawer.quick_look = None;
                cx.notify();
            },
        );
        self.quick_look = Some((look, closed));
        cx.notify();
    }

    fn open_in_editor(&mut self, entry: &Entry, window: &mut Window, cx: &mut Context<Self>) {
        if !editor::open_in_editor(&entry.path, cx) {
            window.push_notification(
                Notification::error("No code editor found. Set one in Settings > Code editor."),
                cx,
            );
        }
    }

    fn open_in_default_app(&mut self, entry: &Entry, _: &mut Window, cx: &mut Context<Self>) {
        cx.open_with_system(&entry.path);
    }

    #[cfg(windows)]
    fn choose_app(&mut self, entry: &Entry, window: &mut Window, cx: &mut Context<Self>) {
        if let Err(err) = editor::choose_app(&entry.path) {
            window.push_notification(Notification::error(err.to_string()), cx);
        }
    }

    fn reveal(&mut self, entry: &Entry, _: &mut Window, cx: &mut Context<Self>) {
        cx.reveal_path(&entry.path);
    }

    fn rename_local(&mut self, entry: &Entry, window: &mut Window, cx: &mut Context<Self>) {
        let (from, old) = (entry.path.clone(), entry.name.clone());
        let this = cx.entity().downgrade();
        ssh::ask_text(
            TextPrompt {
                title: format!("Rename {old}").into(),
                label: "New name",
                sub: "".into(),
                initial: old.to_string(),
                ok_label: "Rename",
            },
            window,
            cx,
            move |name, window, cx| {
                let name = name.trim();
                if name.is_empty() || old == name {
                    return;
                }
                if !is_plain_name(name) {
                    window.push_notification(
                        Notification::error(format!("{name:?} cannot be a file name")),
                        cx,
                    );
                    return;
                }
                let to = from.with_file_name(name);
                _ = this.update(cx, |drawer, cx| {
                    // Expanded folders stay open under the new name. If the rename fails,
                    // listing drops these paths again.
                    let moved: Vec<PathBuf> = drawer
                        .expanded
                        .iter()
                        .filter_map(|path| path.strip_prefix(&from).ok())
                        .map(|rest| to.components().chain(rest.components()).collect())
                        .collect();
                    drawer.expanded.extend(moved);
                    let work = cx
                        .background_executor()
                        .spawn(async move { rename_entry(&from, &to) });
                    drawer.change(work, window, cx)
                });
            },
        );
    }

    fn delete_local(&mut self, entry: &Entry, window: &mut Window, cx: &mut Context<Self>) {
        let path = entry.path.clone();
        let what = if entry.is_dir {
            format!(
                "Moves the folder and everything in it to the {}.",
                recycle::BIN
            )
        } else {
            format!("Moves the file to the {}.", recycle::BIN)
        };
        let this = cx.entity().downgrade();
        ssh::confirm(
            format!("Delete {}?", entry.name),
            what,
            "Delete",
            window,
            cx,
            move |window, cx| {
                // Its own thread: Windows may ask something there and wait for the answer.
                let (tx, rx) = async_channel::bounded(1);
                std::thread::spawn(move || _ = tx.send_blocking(recycle::recycle(&path)));
                _ = this.update(cx, |drawer, cx| {
                    let work = async move {
                        rx.recv()
                            .await
                            .unwrap_or_else(|_| Err("the delete stopped unexpectedly".into()))
                            .map_err(|err| format!("Could not delete: {err}"))
                    };
                    drawer.change(work, window, cx)
                });
            },
        );
    }

    /// Rows `range` of the list: `..` first (when there is a parent), then the tree.
    fn render_rows(&mut self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let p = Theme::current(cx).palette();
        let parent = self.dir.parent().map(Path::to_path_buf);
        let offset = usize::from(parent.is_some());
        range
            .map(|ix| match (&parent, ix.checked_sub(offset)) {
                (Some(up), None) => {
                    let up = up.clone();
                    row_base("drawer-up".into(), p)
                        .on_click(cx.listener(
                            move |drawer, event: &gpui_kit::ClickEvent, window, cx| {
                                if event.click_count() >= 2 {
                                    drawer.navigate(up.clone(), window, cx);
                                }
                            },
                        ))
                        .child(
                            Icon::new(IconName::FolderOpen)
                                .size(px(14.))
                                .text_color(p.muted.to_hsla()),
                        )
                        .child(div().flex_1().child(".."))
                        .into_any_element()
                }
                (_, row) => match self.rows.get(row.unwrap_or_default()) {
                    Some(row) => self.render_row(row, p, cx),
                    None => div().into_any_element(),
                },
            })
            .collect()
    }

    fn render_row(&self, row: &Row, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let entry = row.entry.clone();
        let mark = self
            .marks
            .as_ref()
            .zip(entry.path.strip_prefix(&self.dir).ok())
            .and_then(|(marks, rel)| marks.of(rel));
        let mark_color = mark.map(|mark| mark_color(mark, p));
        let icon = match (entry.is_dir, row.expanded) {
            (true, true) => IconName::FolderOpen,
            (true, false) => IconName::Folder,
            (false, _) => IconName::File,
        };
        let icon_color = if entry.is_dir && mark != Some(Mark::Ignored) {
            p.now.to_hsla()
        } else {
            p.muted.to_hsla()
        };
        let sftp = self.sftp().cloned();
        let remote = sftp.is_some();
        let drag = DraggedPath {
            path: entry.path.clone(),
            sftp,
        };
        let name = entry.name.clone();
        let menu_entry = entry.clone();
        let this = cx.entity().downgrade();

        let chevron = div()
            .id("drawer-chevron")
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .w(px(16.))
            .h_full()
            .when(entry.is_dir, |d| {
                let (folder, emph) = (entry.path.clone(), p.fg_emph.to_hsla());
                d.text_color(p.muted.to_hsla())
                    .cursor_pointer()
                    .hover(move |s| s.text_color(emph))
                    .on_click(cx.listener(move |drawer, _, _, cx| {
                        // The row must not take a quick second click as "open".
                        cx.stop_propagation();
                        drawer.toggle_expanded(&folder, cx);
                    }))
                    .child(
                        Icon::new(if row.expanded {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        })
                        .size(px(12.)),
                    )
            });
        // Files show git's letter, folders a dot for changes inside.
        let badge = mark.and_then(Mark::letter).map(|letter| {
            div()
                .flex_none()
                .w(px(10.))
                .text_center()
                .text_size(px(11.))
                .when_some(mark_color, |d, color| d.text_color(color))
                .child(if entry.is_dir { "●" } else { letter })
        });

        row_base(format!("drawer-row-{}", entry.path.display()).into(), p)
            .pl(px(2. + INDENT * row.depth as f32))
            .gap(px(4.))
            .when(entry.hidden || mark == Some(Mark::Ignored), |d| {
                d.opacity(0.6)
            })
            .on_drag(drag, move |_, _, _, cx| {
                let name = name.clone();
                cx.new(|_| DragPreview { name })
            })
            .child(chevron)
            .child(Icon::new(icon).size(px(14.)).text_color(icon_color))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .ml(px(3.))
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .when_some(mark_color, |d, color| d.text_color(color))
                    .child(entry.name.clone()),
            )
            .when_some(entry.size.map(format_size), |d, size| {
                d.child(
                    div()
                        .flex_none()
                        .text_size(px(11.))
                        .text_color(p.muted.to_hsla())
                        .child(size),
                )
            })
            .children(badge)
            .on_click(
                cx.listener(move |drawer, event: &gpui_kit::ClickEvent, window, cx| {
                    if open_modifier(&event.modifiers()) {
                        drawer.open_with_system(&entry, window, cx);
                    } else if event.click_count() >= 2 {
                        drawer.open(&entry, window, cx);
                    }
                }),
            )
            .context_menu(move |menu, window, cx| {
                let item = {
                    let (this, entry) = (this.clone(), menu_entry.clone());
                    move |label: &'static str, act: MenuAction| {
                        let (this, entry) = (this.clone(), entry.clone());
                        PopupMenuItem::new(label).on_click(move |_, window, cx| {
                            _ = this.update(cx, |drawer, cx| act(drawer, &entry, window, cx));
                        })
                    }
                };
                if remote {
                    return menu
                        .item(item("Download to…", FileDrawer::download_to))
                        .item(item("Rename…", FileDrawer::rename))
                        .item(item("Permissions…", FileDrawer::permissions))
                        .separator()
                        .item(item("Delete…", FileDrawer::delete));
                }
                let is_dir = menu_entry.is_dir;
                let open_with = item.clone();
                menu.when(!is_dir && quick_look::supports(&menu_entry.path), |menu| {
                    menu.item(item("Quick look", FileDrawer::quick_look))
                })
                .submenu("Open with", window, cx, move |menu, _, _| {
                    let menu = menu.item(open_with("Code editor", FileDrawer::open_in_editor));
                    if is_dir {
                        return menu;
                    }
                    let menu = menu.item(open_with("Default app", FileDrawer::open_in_default_app));
                    #[cfg(windows)]
                    let menu = menu.item(open_with("Choose an app…", FileDrawer::choose_app));
                    menu
                })
                .item(item(REVEAL_ENTRY_LABEL, FileDrawer::reveal))
                .separator()
                .item(item("Rename…", FileDrawer::rename_local))
                .item(item("Delete…", FileDrawer::delete_local))
            })
            .into_any_element()
    }

    fn render_crumb(&self, p: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let home = match &self.source {
            Source::Local => std::env::home_dir(),
            Source::Remote { home, .. } => home.clone(),
        };
        let mut parts = crumbs(&self.dir, home.as_deref());
        let current = parts.pop().map(|(label, _)| label).unwrap_or_default();
        // One line however deep the folder is: the drive (or `~`), then a menu of the folders
        // in between.
        let between = parts.split_off(parts.len().min(1));
        let root = parts.pop().map(|(label, path)| {
            let emph = p.fg_emph.to_hsla();
            div()
                .id("crumb-root")
                .flex_none()
                .cursor_pointer()
                .hover(move |s| s.text_color(emph))
                .on_click(cx.listener(move |drawer, _, window, cx| {
                    drawer.navigate(path.clone(), window, cx);
                }))
                .child(label)
        });
        let between = (!between.is_empty()).then(|| {
            let this = cx.entity().downgrade();
            Button::new("crumb-between")
                .ghost()
                .xsmall()
                .label("…")
                .tooltip("Folders in between")
                .dropdown_menu(move |menu, _, _| {
                    between.iter().rev().fold(menu, |menu, (label, path)| {
                        let (this, path) = (this.clone(), path.clone());
                        menu.item(PopupMenuItem::new(label.clone()).on_click(
                            move |_, window, cx| {
                                _ = this.update(cx, |drawer, cx| {
                                    drawer.navigate(path.clone(), window, cx)
                                });
                            },
                        ))
                    })
                })
        });
        let separator = || div().flex_none().opacity(0.7).child("›");
        let full_path: SharedString = match &self.source {
            Source::Local => self.dir.display().to_string().into(),
            Source::Remote { .. } => remote_path(&self.dir).into(),
        };

        let blocked = self.follow_blocked;
        let follow_tip: SharedString = match (blocked, self.follow) {
            (true, _) => "A command is running: shell-follow waits for the prompt".into(),
            (false, true) => {
                "Shell follows drawer: on (opening a folder runs cd in this shell)".into()
            }
            (false, false) => "Shell follows drawer: off".into(),
        };
        let hidden_tip = if self.show_hidden {
            "Hide hidden files"
        } else {
            "Show hidden files"
        };
        let remote = matches!(self.source, Source::Remote { .. });

        div()
            .flex()
            .items_start()
            .gap(px(6.))
            .flex_none()
            .pt(px(6.))
            .pr(px(6.))
            .pb(px(6.))
            .pl(px(10.))
            .text_size(px(11.5))
            .text_color(p.muted.to_hsla())
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_1()
                    .min_w_0()
                    .h(px(22.))
                    .gap(px(5.))
                    .when_some(root, |d, root| d.child(root).child(separator()))
                    .when_some(between, |d, menu| d.child(menu).child(separator()))
                    .child(
                        div()
                            .id("crumb-current")
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .text_color(p.fg_emph.to_hsla())
                            .tooltip(move |window, cx| {
                                Tooltip::new(full_path.clone()).build(window, cx)
                            })
                            .child(current),
                    ),
            )
            .child(
                toggle_button("drawer-hidden", self.show_hidden, false, p)
                    .tooltip(move |window, cx| Tooltip::new(hidden_tip).build(window, cx))
                    .on_click(cx.listener(|drawer, _, _, cx| {
                        drawer.show_hidden = !drawer.show_hidden;
                        drawer.refilter(cx);
                    }))
                    .child(
                        Icon::new(if self.show_hidden {
                            IconName::Eye
                        } else {
                            IconName::EyeOff
                        })
                        .size(px(14.)),
                    ),
            )
            .child(
                toggle_button("drawer-sync", self.follow, blocked, p)
                    .tooltip(move |window, cx| Tooltip::new(follow_tip.clone()).build(window, cx))
                    .on_click(cx.listener(move |drawer, _, _, cx| {
                        if !blocked {
                            drawer.follow = !drawer.follow;
                            cx.notify();
                        }
                    }))
                    .child(Icon::new(gpui_kit::assets::IconName::Link).size(px(14.))),
            )
            .map(|d| {
                if remote {
                    d.child(
                        toggle_button("drawer-new-folder", false, false, p)
                            .tooltip(|window, cx| Tooltip::new("New folder…").build(window, cx))
                            .on_click(
                                cx.listener(|drawer, _, window, cx| drawer.new_folder(window, cx)),
                            )
                            .child(Icon::new(gpui_kit::assets::IconName::FolderPlus).size(px(14.))),
                    )
                    .child(
                        toggle_button("drawer-refresh", false, false, p)
                            .tooltip(|window, cx| Tooltip::new("Refresh").build(window, cx))
                            .on_click(cx.listener(|drawer, _, _, cx| drawer.reload(cx).detach()))
                            .child(Icon::new(gpui_kit::assets::IconName::RefreshCw).size(px(14.))),
                    )
                } else {
                    d.child(
                        toggle_button("drawer-pick", false, false, p)
                            .tooltip(|window, cx| Tooltip::new("Go to a folder…").build(window, cx))
                            .on_click(
                                cx.listener(|drawer, _, window, cx| drawer.pick_folder(window, cx)),
                            )
                            .child(
                                Icon::new(gpui_kit::assets::IconName::FolderSearch).size(px(14.)),
                            ),
                    )
                    .child(
                        toggle_button("drawer-reveal", false, false, p)
                            .tooltip(|window, cx| Tooltip::new(REVEAL_LABEL).build(window, cx))
                            .on_click(
                                cx.listener(|drawer, _, _, cx| cx.open_with_system(&drawer.dir)),
                            )
                            .child(
                                Icon::new(gpui_kit::assets::IconName::ExternalLink).size(px(14.)),
                            ),
                    )
                }
            })
    }

    /// Running and failed transfers, newest last.
    fn render_transfers(&self, p: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .flex_none()
            .gap(px(6.))
            .px(px(10.))
            .py(px(8.))
            .border_t_1()
            .border_color(p.line.to_hsla())
            .children(self.transfers.iter().map(|transfer| {
                let done = transfer.progress.done.load(AtomicOrdering::Relaxed);
                let total = transfer.progress.total.load(AtomicOrdering::Relaxed);
                let fraction = if total == 0 {
                    0.
                } else {
                    (done as f64 / total as f64).min(1.) as f32
                };
                let (id, progress) = (transfer.id, transfer.progress.clone());
                let failed = transfer.error.is_some();
                let status: SharedString = match &transfer.error {
                    Some(error) => error.clone(),
                    None => format!("{}%", (fraction * 100.).round()).into(),
                };
                div()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                Icon::new(if transfer.upload {
                                    gpui_kit::assets::IconName::Upload
                                } else {
                                    gpui_kit::assets::IconName::Download
                                })
                                .size(px(13.))
                                .text_color(p.muted.to_hsla()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_color(p.fg.to_hsla())
                                    .child(transfer.name.clone()),
                            )
                            .when(!failed, |d| {
                                d.child(
                                    div()
                                        .flex_none()
                                        .text_size(px(11.))
                                        .text_color(p.muted.to_hsla())
                                        .child(status.clone()),
                                )
                            })
                            .child(
                                toggle_button_id(("transfer-close", id as usize), p)
                                    .tooltip(move |window, cx| {
                                        Tooltip::new(if failed { "Dismiss" } else { "Cancel" })
                                            .build(window, cx)
                                    })
                                    .on_click(cx.listener(move |drawer, _, _, cx| {
                                        progress.cancel.store(true, AtomicOrdering::Relaxed);
                                        if failed {
                                            drawer.transfers.retain(|t| t.id != id);
                                        }
                                        cx.notify();
                                    }))
                                    .child(Icon::new(IconName::Close).size(px(12.))),
                            ),
                    )
                    .map(|d| {
                        if failed {
                            d.child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(p.err.to_hsla())
                                    .child(status),
                            )
                        } else {
                            d.child(
                                div()
                                    .h(px(3.))
                                    .rounded(px(2.))
                                    .bg(p.surface_3.to_hsla())
                                    .child(
                                        div()
                                            .h_full()
                                            .w(relative(fraction))
                                            .rounded(px(2.))
                                            .bg(p.accent.to_hsla()),
                                    ),
                            )
                        }
                    })
            }))
    }

    /// Opens the system folder picker and navigates to the chosen folder.
    fn pick_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Go to folder".into()),
        });
        cx.spawn_in(window, async move |drawer, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let Some(dir) = paths.into_iter().next() else {
                return;
            };
            _ = drawer.update_in(cx, |drawer, window, cx| drawer.navigate(dir, window, cx));
        })
        .detach();
    }
}

impl EventEmitter<DrawerEvent> for FileDrawer {}

impl Render for FileDrawer {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.redraw_asked = None;
        self.start_live(cx);
        let p = Theme::current(cx).palette();
        let rows = self.rows.len() + usize::from(self.dir.parent().is_some());
        let truncated = self.listings.values().any(|listing| listing.truncated);
        let note = match (&self.error, truncated) {
            (Some(err), _) => Some(err.clone()),
            (None, true) => {
                Some(format!("Showing the first {MAX_ENTRIES} entries of a large folder").into())
            }
            _ => None,
        };
        let accent_soft = p.accent_soft.to_hsla();
        let remote = self.sftp().is_some();
        div()
            .id("drawer")
            .flex()
            .flex_col()
            .size_full()
            .min_h_0()
            .overflow_hidden()
            .text_size(px(12.))
            .text_color(p.fg.to_hsla())
            .bg(p.surface_2.to_hsla())
            // The drawer sits in the pane's bottom-left corner; rounding it keeps the pane's
            // focus ring visible there (GPUI clips children to a square).
            .rounded_bl(px(7.))
            // Uploads: files from the OS, or rows of a local drawer.
            .when(remote, |d| {
                d.drag_over::<ExternalPaths>(move |s, _, _, _| s.bg(accent_soft))
                    .on_drop(cx.listener(|drawer, paths: &ExternalPaths, _, cx| {
                        drawer.upload(paths.paths().to_vec(), cx)
                    }))
            })
            .drag_over::<DraggedPath>(move |s, _, _, _| s.bg(accent_soft))
            .on_drop(
                cx.listener(|drawer, dragged: &DraggedPath, _, cx| drawer.drop_path(dragged, cx)),
            )
            .child(self.render_crumb(p, cx))
            .when(
                self.chat_dir.as_ref().is_some_and(|dir| *dir != self.dir),
                |d| {
                    d.child(
                        div().flex_none().px(px(8.)).pb(px(6.)).child(
                            Button::new("drawer-start-chat")
                                .small()
                                .primary()
                                .w_full()
                                .label("Start chat here")
                                .tooltip("Moves this chat to the folder shown here. Claude starts again in it.")
                                .on_click(cx.listener(|drawer, _, _, cx| {
                                    cx.emit(DrawerEvent::StartChat(drawer.dir.clone()));
                                })),
                        ),
                    )
                },
            )
            .child(
                div()
                    .flex_none()
                    .px(px(8.))
                    .pb(px(6.))
                    .child(Input::new(&self.filter).small().cleanable(true)),
            )
            .when_some(note, |d, note| {
                d.child(
                    div()
                        .flex_none()
                        .px(px(10.))
                        .pb(px(4.))
                        .text_size(px(11.))
                        .text_color(p.muted.to_hsla())
                        .child(note),
                )
            })
            .child(
                uniform_list(
                    "drawer-rows",
                    rows,
                    cx.processor(|drawer, range, _, cx| drawer.render_rows(range, cx)),
                )
                .track_scroll(&self.scroll)
                .flex_1()
                .min_h_0()
                .px(px(4.))
                .pb(px(4.)),
            )
            .when(!self.transfers.is_empty(), |d| {
                d.child(self.render_transfers(p, cx))
            })
            .children(self.quick_look.as_ref().map(|(look, _)| look.clone()))
    }
}

/// The floating label under the mouse while a row or pane is dragged.
pub(super) struct DragPreview {
    pub(super) name: SharedString,
}

impl Render for DragPreview {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Theme::current(cx).palette();
        div()
            .px(px(8.))
            .py(px(3.))
            .rounded(px(6.))
            .text_size(px(12.))
            .text_color(p.fg_emph.to_hsla())
            .bg(p.accent_soft.to_hsla())
            .border_1()
            .border_color(p.accent.to_hsla())
            .child(self.name.clone())
    }
}

/// Ctrl on Windows/Linux, Cmd on macOS, like links in the terminal.
fn open_modifier(modifiers: &gpui_kit::Modifiers) -> bool {
    if cfg!(target_os = "macos") {
        modifiers.platform
    } else {
        modifiers.control
    }
}

/// `key` keeps an open context menu on its row when rows above it come or go.
fn row_base(key: SharedString, p: &Palette) -> gpui_kit::Stateful<gpui_kit::Div> {
    let hover = p.surface_3.to_hsla();
    div()
        .id(key)
        .w_full()
        .flex()
        .items_center()
        .gap(px(7.))
        .h(px(ROW_HEIGHT))
        .px(px(8.))
        .rounded(px(6.))
        .hover(move |s| s.bg(hover))
}

/// A 22 px icon toggle like the mockup's `.drawer-sync`: accent ring when on, dimmed when
/// `disabled`.
fn toggle_button(
    id: &'static str,
    on: bool,
    disabled: bool,
    p: &Palette,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let (hover, emph) = (p.surface_3.to_hsla(), p.fg_emph.to_hsla());
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(22.))
        .rounded(px(6.))
        .map(|d| {
            if disabled {
                d.text_color(p.muted.to_hsla()).opacity(0.45)
            } else if on {
                d.text_color(p.accent.to_hsla())
                    .bg(p.accent_soft.to_hsla())
                    .border_1()
                    .border_color(p.accent.to_hsla())
            } else {
                d.text_color(p.muted.to_hsla())
                    .hover(move |s| s.bg(hover).text_color(emph))
            }
        })
}

/// A small icon button with a numbered id, for per-row buttons.
fn toggle_button_id(id: (&'static str, usize), p: &Palette) -> gpui_kit::Stateful<gpui_kit::Div> {
    let (hover, emph) = (p.surface_3.to_hsla(), p.fg_emph.to_hsla());
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(18.))
        .rounded(px(5.))
        .text_color(p.muted.to_hsla())
        .hover(move |s| s.bg(hover).text_color(emph))
}

/// Text colour of a marked entry.
fn mark_color(mark: Mark, p: &Palette) -> Hsla {
    match mark {
        Mark::Ignored => p.muted,
        Mark::Untracked | Mark::Added => p.ok,
        Mark::Renamed => p.now,
        Mark::Modified => p.warn,
        Mark::Conflict => p.err,
    }
    .to_hsla()
}

/// Appends the rows of `folder`, going into expanded folders. A folder stays when something
/// inside it matches the filter. `needle` is lower case.
fn push_rows(
    listings: &HashMap<PathBuf, Listing>,
    expanded: &HashSet<PathBuf>,
    folder: &Path,
    depth: usize,
    show_hidden: bool,
    needle: &str,
    rows: &mut Vec<Row>,
) {
    let Some(listing) = listings.get(folder) else {
        return;
    };
    for entry in &listing.entries {
        if entry.hidden && !show_hidden {
            continue;
        }
        let at = rows.len();
        let open = entry.is_dir && expanded.contains(&entry.path);
        rows.push(Row {
            entry: entry.clone(),
            depth,
            expanded: open,
        });
        if open {
            push_rows(
                listings,
                expanded,
                &entry.path,
                depth + 1,
                show_hidden,
                needle,
                rows,
            );
        }
        let matches = needle.is_empty() || entry.name.to_lowercase().contains(needle);
        if !matches && rows.len() == at + 1 {
            rows.pop();
        }
    }
}

/// `dir` and the folders in `expanded` that show below it: those with every folder in between
/// expanded too.
fn open_folders(dir: &Path, expanded: &HashSet<PathBuf>) -> Vec<PathBuf> {
    let below = expanded.iter().filter(|folder| {
        folder.as_path() != dir
            && folder.starts_with(dir)
            && folder
                .ancestors()
                .skip(1)
                .take_while(|parent| *parent != dir)
                .all(|parent| expanded.contains(parent))
    });
    std::iter::once(dir.to_path_buf())
        .chain(below.cloned())
        .collect()
}

/// Whether `name` names an entry in the same folder, not a path elsewhere.
fn is_plain_name(name: &str) -> bool {
    !matches!(name, "" | "." | "..")
        && !name.contains(['/', '\\', '\0'])
        && !(cfg!(windows) && name.contains([':', '*', '?', '"', '<', '>', '|']))
}

/// Renames without replacing: `fs::rename` alone overwrites an existing file.
fn rename_entry(from: &Path, to: &Path) -> Result<(), String> {
    // On a case-insensitive disk `Readme` to `README` finds the file itself.
    let same = cfg!(any(windows, target_os = "macos"))
        && file_name(from).to_lowercase() == file_name(to).to_lowercase();
    if !same && fs::symlink_metadata(to).is_ok() {
        return Err(format!("{} already exists here", file_name(to)));
    }
    fs::rename(from, to).map_err(|err| format!("Could not rename: {err}"))
}

/// Breadcrumb segments, root first; paths under `home` start at `~`.
fn crumbs(dir: &Path, home: Option<&Path>) -> Vec<(SharedString, PathBuf)> {
    let mut parts: Vec<(SharedString, PathBuf)> = Vec::new();
    for ancestor in dir.ancestors() {
        if home == Some(ancestor) {
            parts.push(("~".into(), ancestor.to_path_buf()));
            break;
        }
        let label = ancestor
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| ancestor.display().to_string());
        parts.push((label.into(), ancestor.to_path_buf()));
    }
    parts.reverse();
    parts
}

/// A remote path kept in a `PathBuf`, back as the POSIX string SFTP wants.
fn remote_path(path: &Path) -> String {
    let path = path.to_string_lossy().replace('\\', "/");
    if path.is_empty() { "/".into() } else { path }
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

/// `rwxr-xr-x` for a mode.
fn mode_string(mode: u32) -> String {
    (0..9)
        .map(|bit| {
            if mode & (0o400 >> bit) == 0 {
                '-'
            } else {
                ['r', 'w', 'x'][bit % 3]
            }
        })
        .collect()
}

/// A remote listing as drawer entries, sorted and capped like a local one.
fn remote_listing(dir: &str, items: Vec<RemoteEntry>) -> Listing {
    let truncated = items.len() > MAX_ENTRIES;
    let mut entries: Vec<Entry> = items
        .into_iter()
        .take(MAX_ENTRIES)
        .map(|item| Entry {
            path: PathBuf::from(join_remote(dir, &item.name)),
            hidden: item.name.starts_with('.'),
            size: (!item.is_dir).then_some(item.size),
            is_dir: item.is_dir,
            mode: item.mode,
            name: item.name.into(),
        })
        .collect();
    sort_entries(&mut entries);
    Listing { entries, truncated }
}

/// Folders first, then by name (case-insensitive).
fn sort_entries(entries: &mut [Entry]) {
    entries.sort_by(|a, b| match (a.is_dir, b.is_dir) {
        (true, false) => Ordering::Less,
        (false, true) => Ordering::Greater,
        _ => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
    });
}

/// The folder's entries, folders first then by name (case-insensitive), at most
/// [`MAX_ENTRIES`].
fn list_dir(dir: &Path) -> std::io::Result<Listing> {
    let mut entries = Vec::new();
    let mut truncated = false;
    for item in fs::read_dir(dir)? {
        if entries.len() == MAX_ENTRIES {
            truncated = true;
            break;
        }
        let Ok(item) = item else { continue };
        let path = item.path();
        let name = item.file_name().to_string_lossy().into_owned();
        // `fs::metadata` follows links, so a link to a folder lists as a folder.
        let meta = fs::metadata(&path).or_else(|_| item.metadata());
        let is_dir = meta.as_ref().is_ok_and(|m| m.is_dir());
        let hidden = name.starts_with('.') || meta.as_ref().is_ok_and(is_hidden_attr);
        entries.push(Entry {
            size: (!is_dir)
                .then(|| meta.as_ref().map(|m| m.len()).ok())
                .flatten(),
            name: name.into(),
            path,
            is_dir,
            hidden,
            mode: None,
        });
    }
    sort_entries(&mut entries);
    Ok(Listing { entries, truncated })
}

#[cfg(windows)]
fn is_hidden_attr(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt as _;
    const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
    meta.file_attributes() & FILE_ATTRIBUTE_HIDDEN != 0
}

#[cfg(not(windows))]
fn is_hidden_attr(_: &fs::Metadata) -> bool {
    false
}

fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1024.;
    let mut unit = 0;
    while value >= 1024. && unit < UNITS.len() - 1 {
        value /= 1024.;
        unit += 1;
    }
    if value < 10. {
        format!("{value:.1} {}", UNITS[unit])
    } else {
        format!("{value:.0} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_are_short() {
        assert_eq!(format_size(512), "512 B");
        assert_eq!(format_size(1536), "1.5 KB");
        assert_eq!(format_size(20 * 1024 * 1024), "20 MB");
    }

    #[test]
    fn folders_list_first() {
        let dir = std::env::temp_dir().join(format!("maomi-drawer-{}", std::process::id()));
        _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("zeta")).unwrap();
        fs::write(dir.join("Alpha.txt"), "a").unwrap();
        fs::write(dir.join(".hidden"), "").unwrap();
        let Listing { entries, truncated } = list_dir(&dir).unwrap();
        let names: Vec<_> = entries.iter().map(|e| e.name.to_string()).collect();
        assert_eq!(names, ["zeta", ".hidden", "Alpha.txt"]);
        assert!(entries.iter().find(|e| e.name == ".hidden").unwrap().hidden);
        assert!(!truncated);
        _ = fs::remove_dir_all(dir);
    }

    fn entry(path: &str, is_dir: bool) -> Entry {
        let path = PathBuf::from(path);
        Entry {
            name: file_name(&path).into(),
            path,
            is_dir,
            size: None,
            hidden: false,
            mode: None,
        }
    }

    /// `/p` with `src/{deep/{a.rs}, b.rs}` and `c.txt`.
    fn tree() -> HashMap<PathBuf, Listing> {
        let listing = |entries| Listing {
            entries,
            truncated: false,
        };
        HashMap::from([
            (
                "/p".into(),
                listing(vec![entry("/p/src", true), entry("/p/c.txt", false)]),
            ),
            (
                "/p/src".into(),
                listing(vec![
                    entry("/p/src/deep", true),
                    entry("/p/src/b.rs", false),
                ]),
            ),
            (
                "/p/src/deep".into(),
                listing(vec![entry("/p/src/deep/a.rs", false)]),
            ),
        ])
    }

    fn shown(expanded: &[&str], needle: &str) -> Vec<(String, usize)> {
        let expanded = expanded.iter().map(PathBuf::from).collect();
        let mut rows = Vec::new();
        push_rows(
            &tree(),
            &expanded,
            Path::new("/p"),
            0,
            false,
            needle,
            &mut rows,
        );
        rows.iter()
            .map(|row| (row.entry.name.to_string(), row.depth))
            .collect()
    }

    #[test]
    fn expanded_folders_show_their_entries_below_them() {
        let row = |name: &str, depth| (name.to_owned(), depth);
        assert_eq!(shown(&[], ""), [row("src", 0), row("c.txt", 0)]);
        assert_eq!(
            shown(&["/p/src", "/p/src/deep"], ""),
            [
                row("src", 0),
                row("deep", 1),
                row("a.rs", 2),
                row("b.rs", 1),
                row("c.txt", 0)
            ]
        );
    }

    #[test]
    fn the_filter_keeps_the_folders_around_a_match() {
        let names = |needle| -> Vec<String> {
            shown(&["/p/src", "/p/src/deep"], needle)
                .into_iter()
                .map(|(name, _)| name)
                .collect()
        };
        assert_eq!(names("a.rs"), ["src", "deep", "a.rs"]);
        assert_eq!(names("b.rs"), ["src", "b.rs"]);
        assert_eq!(names("c.txt"), ["c.txt"]);
    }

    #[test]
    fn folders_inside_a_closed_one_are_not_listed() {
        let open = |expanded: &[&str]| {
            let expanded = expanded.iter().map(PathBuf::from).collect();
            let mut open = open_folders(Path::new("/p"), &expanded);
            open.sort();
            open
        };
        assert_eq!(open(&["/p/src/deep", "/other"]), [PathBuf::from("/p")]);
        assert_eq!(
            open(&["/p/src/deep", "/p/src"]),
            ["/p", "/p/src", "/p/src/deep"].map(PathBuf::from)
        );
    }

    #[test]
    fn renaming_never_replaces_or_leaves_the_folder() {
        let dir = std::env::temp_dir().join(format!("maomi-rename-{}", std::process::id()));
        _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("a.txt"), "a").unwrap();
        fs::write(dir.join("b.txt"), "b").unwrap();
        assert!(rename_entry(&dir.join("a.txt"), &dir.join("b.txt")).is_err());
        assert_eq!(fs::read_to_string(dir.join("b.txt")).unwrap(), "b");
        rename_entry(&dir.join("a.txt"), &dir.join("A.txt")).unwrap();
        rename_entry(&dir.join("A.txt"), &dir.join("c.txt")).unwrap();
        assert!(dir.join("c.txt").is_file());
        _ = fs::remove_dir_all(dir);

        assert!(is_plain_name(".env") && is_plain_name("a b.txt"));
        for name in ["", ".", "..", "a/b", "..\\x"] {
            assert!(!is_plain_name(name), "{name}");
        }
    }

    #[test]
    fn crumbs_end_at_the_folder() {
        let dir = std::env::temp_dir();
        let parts = crumbs(&dir, std::env::home_dir().as_deref());
        assert_eq!(parts.last().unwrap().1, dir);
    }

    #[test]
    fn remote_paths_list_and_crumb_with_slashes() {
        let Listing { entries, truncated } = remote_listing(
            "/home/kit",
            vec![
                RemoteEntry {
                    name: "notes.txt".into(),
                    is_dir: false,
                    size: 5,
                    mode: Some(0o644),
                },
                RemoteEntry {
                    name: ".config".into(),
                    is_dir: true,
                    size: 0,
                    mode: Some(0o700),
                },
            ],
        );
        assert!(!truncated);
        assert_eq!(entries[0].name.as_ref(), ".config");
        assert!(entries[0].hidden);
        assert_eq!(remote_path(&entries[1].path), "/home/kit/notes.txt");
        let parts = crumbs(Path::new("/home/kit/src"), Some(Path::new("/home/kit")));
        let labels: Vec<_> = parts.iter().map(|(l, _)| l.to_string()).collect();
        assert_eq!(labels, ["~", "src"]);
        assert_eq!(remote_path(&parts[0].1), "/home/kit");
    }

    #[test]
    fn modes_read_like_ls() {
        assert_eq!(mode_string(0o755), "rwxr-xr-x");
        assert_eq!(mode_string(0o640), "rw-r-----");
    }
}
