//! Git state of the files a drawer shows, for their colours and letters.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use bstr::ByteSlice as _;
use maomi_git::parse::status::{self, EntryKind, FileState, Status, StatusEntry};
use maomi_git::watch::{self, ChangeSet, RepoWatcher};
use maomi_git::{CliRepo, GitCommand, GitError, GitRepo as _, GitRunner};

/// What git says about an entry. A folder shows the greatest mark of what is inside it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Mark {
    Ignored,
    Untracked,
    Added,
    Renamed,
    Modified,
    Conflict,
}

impl Mark {
    /// The letter VS Code shows for it; ignored files have none.
    pub fn letter(self) -> Option<&'static str> {
        match self {
            Mark::Ignored => None,
            Mark::Untracked => Some("U"),
            Mark::Added => Some("A"),
            Mark::Renamed => Some("R"),
            Mark::Modified => Some("M"),
            Mark::Conflict => Some("!"),
        }
    }

    fn of(entry: &StatusEntry) -> Self {
        match entry.kind {
            EntryKind::Ignored => Mark::Ignored,
            EntryKind::Untracked => Mark::Untracked,
            EntryKind::Unmerged => Mark::Conflict,
            EntryKind::RenamedOrCopied { .. } => Mark::Renamed,
            // `git add -N` leaves the added state on the worktree side.
            EntryKind::Ordinary
                if entry.index == FileState::Added || entry.worktree == FileState::Added =>
            {
                Mark::Added
            }
            EntryKind::Ordinary => Mark::Modified,
        }
    }
}

/// The marks of one repository, looked up by path relative to the drawer's folder.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Marks {
    /// The drawer's folder relative to the repository root: empty or `a/b/`.
    prefix: String,
    /// Entries git lists. A folder that is ignored or untracked as a whole is one entry.
    listed: HashMap<String, Mark>,
    /// Folders with changes somewhere inside.
    parents: HashMap<String, Mark>,
}

impl Marks {
    fn new(prefix: String, status: &Status) -> Self {
        let mut marks = Self {
            prefix,
            ..Self::default()
        };
        for entry in &status.entries {
            let path = entry.path.to_str_lossy();
            let path = key(path.trim_end_matches('/'));
            let mark = Mark::of(entry);
            if mark != Mark::Ignored {
                for (slash, _) in path.match_indices('/') {
                    let parent = marks
                        .parents
                        .entry(path[..slash].to_owned())
                        .or_insert(mark);
                    *parent = mark.max(*parent);
                }
            }
            marks.listed.insert(path, mark);
        }
        marks
    }

    /// The mark of `rel`, a path relative to the drawer's folder.
    pub fn of(&self, rel: &Path) -> Option<Mark> {
        let rel = rel.to_string_lossy().replace('\\', "/");
        let path = key(&format!("{}{rel}", self.prefix));
        if let Some(mark) = self.listed.get(&path).or_else(|| self.parents.get(&path)) {
            return Some(*mark);
        }
        // Inside a folder listed as a whole.
        path.rmatch_indices('/')
            .find_map(|(slash, _)| self.listed.get(&path[..slash]))
            .copied()
            .filter(|mark| matches!(mark, Mark::Ignored | Mark::Untracked))
    }
}

/// Windows paths may differ in case from what git recorded.
fn key(path: &str) -> String {
    if cfg!(windows) {
        path.to_lowercase()
    } else {
        path.to_owned()
    }
}

/// The repository around a drawer's folder.
#[derive(Clone)]
pub struct DrawerRepo {
    repo: CliRepo,
    prefix: String,
}

impl DrawerRepo {
    /// Fails when `dir` is not in a work tree. Only for folders [`crate::repo::followable`]
    /// accepts. The first call blocks shortly to look for git.
    pub async fn open(dir: &Path) -> Result<Self, GitError> {
        let runner = GitRunner::detect()?;
        let repo = CliRepo::open(runner.clone(), dir).await?;
        // Asked from git rather than cut from the path: links and letter case can differ.
        let out = runner
            .run(GitCommand::read(dir).args(["rev-parse", "--show-prefix"]))
            .await?;
        let prefix = out.to_str_lossy();
        Ok(Self {
            repo,
            prefix: prefix.trim_end_matches(['\r', '\n']).to_owned(),
        })
    }

    /// Runs git status; also returns the ignored paths, for [`RepoWatcher::set_ignored`].
    pub async fn marks(&self) -> Result<(Marks, Vec<PathBuf>), GitError> {
        let cmd = GitCommand::read(self.repo.root()).args([
            "status",
            "--porcelain=v2",
            "-z",
            "--ignored=matching",
            "--untracked-files=normal",
            // See `status::ARGS`: a submodule's own status would run under its config.
            "--ignore-submodules=dirty",
        ]);
        let status = status::parse(&self.repo.runner().run(cmd).await?)?;
        let ignored = status
            .entries
            .iter()
            .filter(|e| e.kind == EntryKind::Ignored)
            .map(|e| e.path.to_path_lossy().into_owned())
            .collect();
        Ok((Marks::new(self.prefix.clone(), &status), ignored))
    }

    /// Reports changes that can alter the marks.
    pub async fn watch(
        &self,
        on_change: impl Fn(ChangeSet) + Send + 'static,
    ) -> Result<RepoWatcher, GitError> {
        let root = self.repo.root();
        let git_dir = watch::git_dir(self.repo.runner(), root).await?;
        RepoWatcher::new(root, &git_dir, Vec::new(), on_change)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OID: &str = "0000000000000000000000000000000000000000";

    fn marks(prefix: &str) -> Marks {
        let changed =
            |xy: &str, path: &str| format!("1 {xy} N... 100644 100644 100644 {OID} {OID} {path}\0");
        let out = [
            changed(".M", "src/deep/lib.rs"),
            changed("A.", "src/new.rs"),
            "? notes/\0".to_owned(),
            "? src/draft.txt\0".to_owned(),
            "! target/\0".to_owned(),
            "! src/debug.log\0".to_owned(),
        ]
        .concat();
        Marks::new(prefix.into(), &status::parse(out.as_bytes()).unwrap())
    }

    #[test]
    fn files_and_the_folders_around_them_are_marked() {
        let m = marks("");
        let of = |path: &str| m.of(Path::new(path));
        assert_eq!(of("src/deep/lib.rs"), Some(Mark::Modified));
        assert_eq!(of("src/new.rs"), Some(Mark::Added));
        assert_eq!(of("src/draft.txt"), Some(Mark::Untracked));
        // The greatest mark inside wins.
        assert_eq!(of("src"), Some(Mark::Modified));
        assert_eq!(of("src/clean.rs"), None);
        assert_eq!(of("src/debug.log"), Some(Mark::Ignored));
    }

    #[test]
    fn everything_in_a_wholly_listed_folder_shares_its_mark() {
        let m = marks("");
        assert_eq!(m.of(Path::new("target")), Some(Mark::Ignored));
        assert_eq!(m.of(Path::new("target/debug/app")), Some(Mark::Ignored));
        assert_eq!(m.of(Path::new("notes/a/b.md")), Some(Mark::Untracked));
        assert_eq!(m.of(Path::new("targets")), None);
    }

    #[test]
    fn a_drawer_below_the_root_looks_up_from_its_folder() {
        assert_eq!(
            marks("src/").of(Path::new("deep/lib.rs")),
            Some(Mark::Modified)
        );
        assert_eq!(
            marks("target/debug/").of(Path::new("app")),
            Some(Mark::Ignored)
        );
    }
}
