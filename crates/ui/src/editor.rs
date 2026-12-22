//! Opens files in the user's code editor at a line (Settings > Code editor). Pictures, web
//! pages and PDFs open in the OS's default app for their type, and so does every file when no
//! editor is set or found.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use gpui_kit::App;

use crate::settings;

/// Editors tried in order when Settings name none: (program, args before the target).
const KNOWN: &[(&str, &[&str])] = &[("code", &["-g"]), ("cursor", &["-g"]), ("zed", &[])];

/// File types a viewer shows better than a code editor: pictures, web pages, PDFs.
const VIEWED: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "webp", "bmp", "ico", "tif", "tiff", "avif", "heic", "html",
    "htm", "pdf",
];

/// Opens `path` (at `line` when given) in the code editor, or in the default app. Paths come
/// from terminal output and Claude's replies, so network paths are refused and a file the
/// default app would run (a script, a shortcut) is shown in its folder instead.
pub fn open_file(path: &Path, line: Option<u32>, cx: &mut App) {
    if is_network_path(path) {
        tracing::warn!(path = %path.display(), "refused to open a network path");
        return;
    }
    let command = settings::config(cx).editor.command;
    if !opens_in_viewer(path, line)
        && let Some(argv) = editor_argv(command.as_deref(), path, line, find_program)
        && spawn(&argv)
    {
        return;
    }
    if runs_when_opened(path) {
        cx.reveal_path(path);
    } else {
        cx.open_with_system(path);
    }
}

/// Opens `path` (a file or folder) in the code editor, whatever its type; false when none is
/// set or found.
pub fn open_in_editor(path: &Path, cx: &App) -> bool {
    let command = settings::config(cx).editor.command;
    editor_argv(command.as_deref(), path, None, find_program).is_some_and(|argv| spawn(&argv))
}

/// Shows Windows' "Open with" app picker for a file.
#[cfg(windows)]
pub fn choose_app(path: &Path) -> std::io::Result<()> {
    use std::os::windows::process::CommandExt as _;
    let system = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    // The entry point takes the rest of the command line as the path, without quotes.
    Command::new(Path::new(&system).join(r"System32\rundll32.exe"))
        .raw_arg("shell32.dll,OpenAs_RunDLL")
        .raw_arg(path)
        .spawn()
        .map(drop)
}

/// Whether `path` skips the code editor: a [`VIEWED`] type named without a line. With a line
/// (`page.html:12`) the link points into the source, so the editor opens it.
fn opens_in_viewer(path: &Path, line: Option<u32>) -> bool {
    line.is_none()
        && path
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .is_some_and(|ext| VIEWED.contains(&ext.as_str()))
}

/// The file a `file:` URL names (a terminal hyperlink); None for any other scheme. A URL that
/// names another computer gives a network path, which [`open_file`] refuses.
pub fn file_url_path(url: &str) -> Option<PathBuf> {
    let rest = url.get(..5).filter(|s| s.eq_ignore_ascii_case("file:"))?;
    let rest = &url[rest.len()..];
    let rest = rest.split(['?', '#']).next().unwrap_or(rest);
    let (host, path) = match rest.strip_prefix("//") {
        Some(after) => match after.find('/') {
            Some(slash) => after.split_at(slash),
            None => (after, ""),
        },
        None => ("", rest),
    };
    let path = percent_decode(path);
    let local = host.is_empty()
        || host.eq_ignore_ascii_case("localhost")
        || ["COMPUTERNAME", "HOSTNAME"]
            .iter()
            .filter_map(|name| std::env::var(name).ok())
            .any(|name| name.eq_ignore_ascii_case(host));
    if !local {
        return Some(PathBuf::from(format!("//{host}{path}")));
    }
    // `/C:/p/a.png` is the URL form of `C:/p/a.png`.
    let bytes = path.as_bytes();
    let drive =
        bytes.len() >= 3 && bytes[0] == b'/' && bytes[1].is_ascii_alphabetic() && bytes[2] == b':';
    Some(PathBuf::from(if drive { &path[1..] } else { &path[..] }))
}

/// `%41` → `A`; a `%` without two hex digits stays as written.
fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let hex = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let (Some(hi), Some(lo)) = (
                bytes.get(i + 1).copied().and_then(hex),
                bytes.get(i + 2).copied().and_then(hex),
            )
        {
            out.push(hi * 16 + lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A UNC or device path (`\\server\share`, `//server/share`, `\\?\…`). Touching one makes
/// Windows connect to that server and offer the user's NTLM credentials.
pub fn is_network_path(path: &Path) -> bool {
    let text = path.as_os_str().to_string_lossy();
    let mut chars = text.chars();
    matches!(
        (chars.next(), chars.next()),
        (Some('\\' | '/'), Some('\\' | '/'))
    )
}

/// File types Windows runs (or follows) instead of showing when opened with the default app.
const RUNNABLE: &[&str] = &[
    "exe",
    "com",
    "bat",
    "cmd",
    "ps1",
    "psm1",
    "psd1",
    "vbs",
    "vbe",
    "js",
    "jse",
    "wsf",
    "wsh",
    "hta",
    "msi",
    "msp",
    "mst",
    "scr",
    "pif",
    "lnk",
    "url",
    "cpl",
    "reg",
    "inf",
    "scf",
    "msc",
    "application",
    "appref-ms",
    "jar",
    "py",
    "pyw",
    "sh",
    "chm",
    "library-ms",
    "search-ms",
    "settingcontent-ms",
    "website",
    "gadget",
    "xll",
    "diagcab",
    "iqy",
    "ade",
    "adp",
    "appx",
    "msix",
    "msixbundle",
    "appinstaller",
    "vhd",
    "vhdx",
    "iso",
    "img",
];

/// Whether opening `path` with the default app would run something: a [`RUNNABLE`] type, any
/// type in `PATHEXT`, a file without an extension, or a folder.
fn runs_when_opened(path: &Path) -> bool {
    if path.is_dir() {
        return false;
    }
    let Some(ext) = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
    else {
        return true;
    };
    if RUNNABLE.contains(&ext.as_str()) {
        return true;
    }
    std::env::var("PATHEXT")
        .unwrap_or_default()
        .split(';')
        .any(|p| p.trim_start_matches('.').eq_ignore_ascii_case(&ext))
}

/// The editor command for `path`: the configured one with `{file}` / `{line}` filled in, or
/// the first known editor `find` locates. None = no editor.
fn editor_argv(
    command: Option<&str>,
    path: &Path,
    line: Option<u32>,
    find: impl Fn(&str) -> Option<PathBuf>,
) -> Option<Vec<String>> {
    let file = path.display().to_string();
    let target = match line {
        Some(line) => format!("{file}:{line}"),
        None => file.clone(),
    };
    if let Some(command) = command.map(str::trim).filter(|c| !c.is_empty()) {
        let line = line.unwrap_or(1).to_string();
        let mut words = split_words(command);
        if words.is_empty() {
            return None;
        }
        let has_file = words.iter().any(|w| w.contains("{file}"));
        for w in &mut words {
            *w = w.replace("{file}", &file).replace("{line}", &line);
        }
        if !has_file {
            words.push(target);
        }
        return Some(words);
    }
    KNOWN.iter().find_map(|(name, args)| {
        let program = find(name)?;
        let mut argv = vec![program.display().to_string()];
        argv.extend(args.iter().map(|a| (*a).to_owned()));
        argv.push(target.clone());
        Some(argv)
    })
}

/// Words of a command line; `"…"` keeps spaces (a program under `Program Files`).
fn split_words(command: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quoted = false;
    let mut started = false;
    for c in command.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                started = true;
            }
            c if c.is_whitespace() && !quoted => {
                if started {
                    words.push(std::mem::take(&mut word));
                    started = false;
                }
            }
            c => {
                word.push(c);
                started = true;
            }
        }
    }
    if started {
        words.push(word);
    }
    words
}

/// A program on `PATH`; on Windows editors install `.cmd` launchers (`code.cmd`).
fn find_program(name: &str) -> Option<PathBuf> {
    let exts: &[&str] = if cfg!(windows) {
        &[".cmd", ".exe"]
    } else {
        &[""]
    };
    maomi_git::detect::absolute_path_dirs(std::env::var_os("PATH"))
        .into_iter()
        .flat_map(|dir| exts.iter().map(move |ext| dir.join(format!("{name}{ext}"))))
        .find(|p| p.is_file())
}

/// Starts the editor detached from the terminal; false when it could not start.
fn spawn(argv: &[String]) -> bool {
    let Some((program, args)) = argv.split_first() else {
        return false;
    };
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    match cmd.spawn() {
        Ok(_) => true,
        Err(err) => {
            tracing::warn!(%err, program, "code editor did not start");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn none(_: &str) -> Option<PathBuf> {
        None
    }

    #[test]
    fn network_paths_are_spotted() {
        for p in [
            r"\\server\share\a.png",
            "//server/share/a.png",
            r"\\?\UNC\s\x",
            r"\\.\pipe\x",
            r"/\s\x",
        ] {
            assert!(is_network_path(Path::new(p)), "{p}");
        }
        for p in [r"C:\p\a.rs", "/p/a.rs", "src/a.rs", r"\p\a.rs"] {
            assert!(!is_network_path(Path::new(p)), "{p}");
        }
    }

    #[test]
    fn runnable_types_are_not_opened() {
        for p in [
            "/p/x.bat",
            "/p/x.LNK",
            "/p/x.ps1",
            "/p/x.url",
            "/p/Makefile",
        ] {
            assert!(runs_when_opened(Path::new(p)), "{p}");
        }
        for p in ["/p/a.rs", "/p/notes.md", "/p/shot.png"] {
            assert!(!runs_when_opened(Path::new(p)), "{p}");
        }
    }

    #[test]
    fn pictures_and_pages_skip_the_editor() {
        for p in ["/p/shot.PNG", "/p/a.jpeg", "/p/index.html", "/p/doc.pdf"] {
            assert!(opens_in_viewer(Path::new(p), None), "{p}");
        }
        assert!(!opens_in_viewer(Path::new("/p/index.html"), Some(12)));
        for p in ["/p/a.rs", "/p/notes.md", "/p/icon.svg", "/p/Makefile"] {
            assert!(!opens_in_viewer(Path::new(p), None), "{p}");
        }
    }

    #[test]
    fn file_urls_become_paths() {
        let path = |url| file_url_path(url).map(|p| p.display().to_string());
        assert_eq!(
            path("file:///C:/p/my%20shot.png").as_deref(),
            Some("C:/p/my shot.png")
        );
        assert_eq!(
            path("FILE://localhost/home/me/a.rs").as_deref(),
            Some("/home/me/a.rs")
        );
        assert_eq!(path("file:/home/me/a.rs").as_deref(), Some("/home/me/a.rs"));
        assert_eq!(path("file:///p/a.html#top").as_deref(), Some("/p/a.html"));
        assert_eq!(path("file:///p/100%.txt").as_deref(), Some("/p/100%.txt"));
        assert_eq!(path("https://example.com/a.png"), None);
        assert_eq!(path("files:///p/a"), None);
    }

    #[test]
    fn file_url_of_another_computer_is_a_network_path() {
        let path = file_url_path("file://fileserver/share/a.png").unwrap();
        assert!(is_network_path(&path), "{}", path.display());
    }

    #[test]
    fn known_editor_gets_file_and_line() {
        let found = |name: &str| (name == "cursor").then(|| PathBuf::from("/bin/cursor"));
        let argv = editor_argv(None, Path::new("/p/a.rs"), Some(12), found).unwrap();
        assert_eq!(argv, ["/bin/cursor", "-g", "/p/a.rs:12"]);
    }

    #[test]
    fn no_editor_found_gives_none() {
        assert!(editor_argv(None, Path::new("/p/a.rs"), Some(1), none).is_none());
        assert!(editor_argv(Some("  "), Path::new("/p/a.rs"), Some(1), none).is_none());
    }

    #[test]
    fn custom_command_fills_placeholders_and_keeps_quotes() {
        let argv = editor_argv(
            Some(r#""C:\Program Files\Ed\ed.exe" --line {line} {file}"#),
            Path::new("/p/a.rs"),
            Some(7),
            none,
        )
        .unwrap();
        assert_eq!(
            argv,
            [r"C:\Program Files\Ed\ed.exe", "--line", "7", "/p/a.rs"]
        );
    }

    #[test]
    fn custom_command_without_placeholder_gets_the_target() {
        let argv = editor_argv(Some("subl"), Path::new("/p/a.rs"), Some(3), none).unwrap();
        assert_eq!(argv, ["subl", "/p/a.rs:3"]);
        let argv = editor_argv(Some("subl"), Path::new("/p/a.rs"), None, none).unwrap();
        assert_eq!(argv, ["subl", "/p/a.rs"]);
    }
}
