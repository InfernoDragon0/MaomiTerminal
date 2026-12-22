//! Moves files and folders to the Recycle Bin / Trash with what each OS ships.
#![allow(unsafe_code)]

use std::path::Path;

/// What this OS calls the place deleted files go.
pub const BIN: &str = if cfg!(windows) {
    "Recycle Bin"
} else {
    "Trash"
};

/// Moves `path` (absolute) to the bin. Blocks, so call it off the UI thread. Windows asks the
/// user itself before deleting something the bin cannot hold (too large, a network drive).
#[cfg(windows)]
pub fn recycle(path: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt as _;
    use windows_sys::Win32::UI::Shell::{
        FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT,
        FOF_WANTNUKEWARNING, SHFILEOPSTRUCTW, SHFileOperationW,
    };

    if !path.is_absolute() {
        return Err("not an absolute path".into());
    }
    // The list of paths ends with an empty one, hence two NULs.
    let from: Vec<u16> = path.as_os_str().encode_wide().chain([0, 0]).collect();
    // SAFETY: the struct is plain data for which all zeroes is valid (null handles, no flags).
    let mut op: SHFILEOPSTRUCTW = unsafe { std::mem::zeroed() };
    op.wFunc = FO_DELETE;
    op.pFrom = from.as_ptr();
    op.fFlags =
        (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT | FOF_WANTNUKEWARNING)
            as u16;
    // SAFETY: `from` outlives the call and is double-NUL terminated; `op` is a valid struct.
    let code = unsafe { SHFileOperationW(&mut op) };
    match code {
        // 1223: the user answered No to Windows' own question.
        0 | 1223 => Ok(()),
        // The shell's own codes for these predate Win32's and have no system message.
        0x78 => Err("access denied (is it open in a program?)".into()),
        0x7C => Err("the path is not valid".into()),
        0x79 | 0xB7 => Err("the path is too long for the Recycle Bin".into()),
        code => Err(std::io::Error::from_raw_os_error(code).to_string()),
    }
}

/// Moves `path` (absolute) to the bin. Blocks, so call it off the UI thread.
#[cfg(not(windows))]
pub fn recycle(path: &Path) -> Result<(), String> {
    use std::process::Command;

    if !path.is_absolute() {
        return Err("not an absolute path".into());
    }
    let mut cmd = if cfg!(target_os = "macos") {
        let mut cmd = Command::new("osascript");
        cmd.args([
            "-e",
            "on run argv",
            "-e",
            "tell application \"Finder\" to delete (POSIX file (item 1 of argv) as alias)",
            "-e",
            "end run",
        ]);
        cmd
    } else {
        let mut cmd = Command::new("gio");
        cmd.args(["trash", "--"]);
        cmd
    };
    let out = cmd.arg(path).output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "leaves a small folder in the real Recycle Bin / Trash"]
    fn a_folder_with_files_goes_to_the_bin() {
        let dir = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("maomi recycle {}", std::process::id()));
        // The shell does not take the `\\?\` form `canonicalize` returns.
        let dir = std::path::PathBuf::from(dir.to_string_lossy().trim_start_matches(r"\\?\"));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("sub/a.txt"), "a").unwrap();
        recycle(&dir).unwrap();
        assert!(!dir.exists());
        assert!(recycle(&dir).is_err());
    }
}
