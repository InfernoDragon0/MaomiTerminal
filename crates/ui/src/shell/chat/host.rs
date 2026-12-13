//! The one chat sidecar every Claude tab of the app shares, started on first use.

use std::path::PathBuf;

use gpui_kit::{App, Global};
use maomi_chat::{HostError, Sidecar, SidecarOptions, find_claude, find_node};

use crate::settings;

#[derive(Default)]
struct ChatHost {
    sidecar: Option<Sidecar>,
}

impl Global for ChatHost {}

/// The running sidecar, started (or restarted after it died) with the Node and `claude`
/// paths from Settings > Claude. A path changed in Settings applies at the next start, so open
/// chats keep running.
pub(crate) fn sidecar(cx: &mut App) -> Result<Sidecar, HostError> {
    if let Some(sidecar) = cx
        .try_global::<ChatHost>()
        .and_then(|h| h.sidecar.as_ref())
        .filter(|s| s.is_alive())
    {
        return Ok(sidecar.clone());
    }
    let sidecar = Sidecar::start(&options(cx)?)?;
    cx.default_global::<ChatHost>().sidecar = Some(sidecar.clone());
    crate::shell::remote::sidecar_started(&sidecar, cx);
    Ok(sidecar)
}

/// The running sidecar, if one is up; never starts one.
pub(crate) fn current(cx: &App) -> Option<Sidecar> {
    cx.try_global::<ChatHost>()
        .and_then(|h| h.sidecar.clone())
        .filter(Sidecar::is_alive)
}

/// Ends the sidecar (and every chat in it) so the next [`sidecar`] call starts a fresh one,
/// e.g. after the Node path changed and the old one never started.
pub(crate) fn stop(cx: &mut App) {
    if cx.has_global::<ChatHost>() {
        cx.global_mut::<ChatHost>().sidecar = None;
    }
}

/// Where Node and `claude` are; `NoNode` when Node is missing.
pub(crate) fn options(cx: &App) -> Result<SidecarOptions, HostError> {
    let claude = settings::config(cx).claude;
    let node = find_node(claude.node.as_deref()).ok_or(HostError::NoNode)?;
    let data_dir = maomi_config::chat_data_dir().map_err(|err| HostError::Io {
        message: err.to_string(),
    })?;
    Ok(SidecarOptions {
        node,
        data_dir,
        claude: find_claude(claude.claude.as_deref()),
    })
}

/// The Node and `claude` the sidecar would use, for Settings to show; None = not found.
pub(crate) fn found_paths(cx: &App) -> (Option<PathBuf>, Option<PathBuf>) {
    let claude = settings::config(cx).claude;
    (
        find_node(claude.node.as_deref()),
        find_claude(claude.claude.as_deref()),
    )
}
