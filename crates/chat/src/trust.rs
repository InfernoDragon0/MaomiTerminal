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

fn trusted_by(cwd: &Path, claude: Option<&Value>, maomi_trusted: &[PathBuf]) -> bool {
    let wanted = key(cwd);
    let covers = |folder: &str| {
        let folder = folder.trim_end_matches('/');
        !folder.is_empty()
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
}
