//! Embeds the web client (`web/dist`) as a static table: `(path, mime, bytes)`.
//!
//! The server looks files up in this table by exact path and never reads the disk at runtime. When `web/dist` is
//! missing the table holds one placeholder `index.html`, so the crate always builds.

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

fn main() {
    let manifest =
        PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    let web = manifest.join("web");
    let dist = web.join("dist");

    // Watch the closest folder that exists, so creating `dist` later reruns this script.
    if dist.is_dir() {
        println!("cargo:rerun-if-changed=web/dist");
    } else if web.is_dir() {
        println!("cargo:rerun-if-changed=web");
    } else {
        println!("cargo:rerun-if-changed=.");
    }
    println!("cargo:rerun-if-changed=build.rs");

    let mut files = Vec::new();
    if dist.is_dir() {
        collect(&dist, &dist, &mut files);
    }
    files.sort();

    let mut code = String::from("pub static FILES: &[(&str, &str, &[u8])] = &[\n");
    let has_index = files.iter().any(|(rel, _)| rel == "index.html");
    for (rel, abs) in &files {
        let abs = abs.to_str().expect("web/dist paths must be UTF-8");
        writeln!(
            code,
            "    ({rel:?}, {:?}, include_bytes!({abs:?})),",
            mime(rel)
        )
        .unwrap();
    }
    if !has_index {
        let placeholder = out.join("placeholder-index.html");
        fs::write(
            &placeholder,
            "<!doctype html><meta charset=\"utf-8\"><title>Maomi Remote</title>\
             <p>The web client is not built. Build crates/remote/web, then rebuild the app.</p>\n",
        )
        .expect("write placeholder");
        let abs = placeholder.to_str().expect("OUT_DIR must be UTF-8");
        writeln!(
            code,
            "    (\"index.html\", \"text/html; charset=utf-8\", include_bytes!({abs:?})),"
        )
        .unwrap();
    }
    code.push_str("];\n");
    fs::write(out.join("web_files.rs"), code).expect("write web_files.rs");
}

/// Every file under `dir`, as (`/`-separated path relative to `root`, absolute path). Names that are not plain
/// ASCII are skipped: the server only matches exact request paths, and the bundler emits ASCII names.
fn collect(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) {
    let Ok(read) = fs::read_dir(dir) else {
        return;
    };
    for entry in read.flatten() {
        let path = entry.path();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            collect(root, &path, out);
        } else if kind.is_file() {
            let Ok(rel) = path.strip_prefix(root) else {
                continue;
            };
            let parts: Option<Vec<&str>> =
                rel.components().map(|c| c.as_os_str().to_str()).collect();
            let Some(parts) = parts else {
                continue;
            };
            let rel = parts.join("/");
            let plain = rel
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b'/'));
            if plain {
                out.push((rel, path));
            }
        }
    }
}

fn mime(path: &str) -> &'static str {
    let ext = path
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" | "map" => "application/json",
        "webmanifest" => "application/manifest+json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "ttf" => "font/ttf",
        "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}
