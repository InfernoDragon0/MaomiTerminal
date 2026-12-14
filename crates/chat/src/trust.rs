//! Folder trust for Claude tabs. The Agent SDK loads a folder's `.claude` settings (hooks, MCP
//! servers) without Claude Code's "Do you trust this folder?" dialog, so a Claude pane asks
//! first unless Claude Code or Maomi already trusts the folder or one of its parents.

use std::path::{Path, PathBuf};

use serde_json::Value;

/// Claude Code's own config file: `$CLAUDE_CONFIG_DIR/.claude.json`, else `~/.claude.json`.
pub fn claude_json_path() -> Option<PathBuf> {
    match std::env::var_os("CLAUDE_CONFIG_DIR") {
        Some(dir) => Some(PathBuf::from(dir).join(".claude.json")),
        None => std::env::home_dir().map(|h| h.join(".claude.json")),
    }
}

/// Whether `cwd` may load its project settings: trusted in Claude Code's config
/// (`projects[folder].hasTrustDialogAccepted`) or listed in `maomi_trusted`, itself or a parent.
pub fn is_trusted(cwd: &Path, maomi_trusted: &[PathBuf]) -> bool {
    let claude = claude_json_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|text| serde_json::from_str::<Value>(&text).ok());
    trusted_by(cwd, claude.as_ref(), maomi_trusted)
}

/// [`is_trusted`] for folders a paired phone asks for. Trust given to a drive root, the home folder or a folder
/// above it is ignored here: one click of trust on `C:/` should not let the phone open Claude anywhere on the drive.
pub fn is_trusted_remote(cwd: &Path, maomi_trusted: &[PathBuf]) -> bool {
    let claude = claude_json_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|text| serde_json::from_str::<Value>(&text).ok());
    let home = std::env::home_dir().map(|h| key(&h));
    trusted_with(cwd, claude.as_ref(), maomi_trusted, |folder| {
        !too_broad(folder, home.as_deref())
    })
}

/// A drive root (`c:`), the home folder, or a folder that holds the home folder.
fn too_broad(folder: &str, home: Option<&str>) -> bool {
    let parts: Vec<&str> = folder.split('/').filter(|p| !p.is_empty()).collect();
    let drive_root = parts.len() == 1 && parts[0].len() == 2 && parts[0].ends_with(':');
    let holds_home = home.is_some_and(|h| {
        let h = h.trim_end_matches('/');
        h == folder
            || h.strip_prefix(folder)
                .is_some_and(|rest| rest.starts_with('/'))
    });
    drive_root || holds_home
}

fn trusted_by(cwd: &Path, claude: Option<&Value>, maomi_trusted: &[PathBuf]) -> bool {
    trusted_with(cwd, claude, maomi_trusted, |_| true)
}

/// `root_ok` gets each trusted folder's key; a folder it refuses trusts nothing.
fn trusted_with(
    cwd: &Path,
    claude: Option<&Value>,
    maomi_trusted: &[PathBuf],
    root_ok: impl Fn(&str) -> bool,
) -> bool {
    let wanted = key(cwd);
    let covers = |folder: &str| {
        let folder = folder.trim_end_matches('/');
        !folder.is_empty()
            && root_ok(folder)
            && (wanted == folder
                || wanted
                    .strip_prefix(folder)
                    .is_some_and(|rest| rest.starts_with('/')))
    };
    if maomi_trusted.iter().any(|p| covers(&key(p))) {
        return true;
    }
    let Some(projects) = claude
        .and_then(|c| c.get("projects"))
        .and_then(Value::as_object)
    else {
        return false;
    };
    projects.iter().any(|(folder, entry)| {
        entry.get("hasTrustDialogAccepted").and_then(Value::as_bool) == Some(true)
            && covers(&key(Path::new(folder)))
    })
}

/// A folder as Claude Code keys it: `/` separators, no trailing `/`; case-blind on Windows.
fn key(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    let text = text.trim_end_matches('/').to_owned();
    if cfg!(windows) {
        text.to_lowercase()
    } else {
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn claude() -> Value {
        json!({ "projects": {
            "f:/Work/Trusted": { "hasTrustDialogAccepted": true },
            "f:/Work/Seen": { "hasTrustDialogAccepted": false },
        }})
    }

    #[test]
    fn claude_trust_covers_the_folder_and_children() {
        let c = claude();
        assert!(trusted_by(Path::new("f:/Work/Trusted"), Some(&c), &[]));
        assert!(trusted_by(Path::new("f:/Work/Trusted/sub"), Some(&c), &[]));
        assert!(!trusted_by(Path::new("f:/Work/TrustedNot"), Some(&c), &[]));
        assert!(!trusted_by(Path::new("f:/Work/Seen"), Some(&c), &[]));
        assert!(!trusted_by(Path::new("f:/Work"), Some(&c), &[]));
        assert!(!trusted_by(Path::new("f:/Work/Trusted"), None, &[]));
    }

    #[cfg(windows)]
    #[test]
    fn windows_paths_match_claude_keys() {
        let c = claude();
        assert!(trusted_by(
            Path::new(r"F:\Work\Trusted\sub\"),
            Some(&c),
            &[]
        ));
    }

    #[test]
    fn maomi_list_trusts_too() {
        let list = [PathBuf::from("/home/me/repo")];
        assert!(trusted_by(Path::new("/home/me/repo/crate"), None, &list));
        assert!(!trusted_by(Path::new("/home/me/repo2"), None, &list));
        // A bare root is never a trusted folder.
        assert!(!trusted_by(
            Path::new("/home/me"),
            None,
            &[PathBuf::from("/")]
        ));
    }

    #[test]
    fn remote_ignores_drive_roots_and_the_home_folder() {
        let home = Some("c:/users/me");
        assert!(too_broad("c:", home));
        assert!(too_broad("c:/users", home));
        assert!(too_broad("c:/users/me", home));
        assert!(!too_broad("c:/users/me/repo", home));
        assert!(!too_broad("c:/users/mel", home));
        assert!(!too_broad("f:/work", home));
        assert!(too_broad("/home", Some("/home/me")));

        let c = json!({ "projects": {
            "c:/": { "hasTrustDialogAccepted": true },
            "f:/Work/Trusted": { "hasTrustDialogAccepted": true },
        }});
        let ok = |f: &str| !too_broad(f, home);
        assert!(!trusted_with(Path::new("c:/anything"), Some(&c), &[], ok));
        assert!(trusted_with(
            Path::new("f:/Work/Trusted/sub"),
            Some(&c),
            &[],
            ok
        ));
        // The desktop check still honours the broad entry.
        assert!(trusted_by(Path::new("c:/anything"), Some(&c), &[]));
    }
}
