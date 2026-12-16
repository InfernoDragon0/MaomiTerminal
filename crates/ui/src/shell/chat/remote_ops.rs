//! What remote control (`shell/remote.rs`) does to a chat. A paired phone goes through the same
//! methods as the desktop's composer and dock, so both always show the same chat.

use std::sync::Arc;

use gpui_kit::{Context, Task};
use maomi_chat::Sidecar;
use maomi_chat::protocol::{Config, Image, Mode, PromptAnswer};
use maomi_chat::state::Phase;
use maomi_remote::PanelStatus;

use super::{ChatPanel, Setup};

/// File names one `chatFindFiles` answer holds.
const MAX_FOUND: usize = 50;

impl ChatPanel {
    /// The sidecar's id of the running chat; it changes when the chat restarts.
    pub(crate) fn sidecar_chat_id(&self) -> Option<&str> {
        self.session.chat_id.as_deref()
    }

    pub(crate) fn remote_status(&self) -> PanelStatus {
        panel_status(self.session.phase, !self.session.prompts.is_empty())
    }

    /// The sidecar and chat id while the chat runs, for calls whose answer the phone waits for.
    pub(crate) fn running_chat(&self) -> Option<(Sidecar, String)> {
        Some((self.sidecar.clone()?, self.session.chat_id.clone()?))
    }

    /// A message from the phone named `device`: shown (marked as the phone's) and sent or queued like one typed
    /// here.
    pub(crate) fn remote_send(
        &mut self,
        text: String,
        images: Vec<Image>,
        device: String,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if self.setup != Setup::Ready {
            return Err("This chat cannot start yet; open it on the desktop.".into());
        }
        self.send_text(text.clone(), text, images, Some(device), cx);
        Ok(())
    }

    pub(crate) fn remote_interrupt(&mut self, cx: &mut Context<Self>) {
        self.interrupt(cx);
    }

    /// Answers an open prompt of this chat; other prompt ids fail.
    pub(crate) fn remote_answer(
        &mut self,
        prompt_id: &str,
        answer: PromptAnswer,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if self.session.chat_id.is_none() || !self.session.prompts.iter().any(|p| p.id == prompt_id)
        {
            return Err("This prompt is not open.".into());
        }
        self.answer(prompt_id, answer, cx);
        Ok(())
    }

    /// The tab's folder and current session, for listing its past sessions.
    pub(crate) fn remote_session_facts(&self) -> (String, Option<String>) {
        (self.session.cwd.clone(), self.session.session_id.clone())
    }

    /// "New chat" (None) or "Resume" (a session of this folder, checked by the caller).
    pub(crate) fn remote_switch(&mut self, resume: Option<String>, cx: &mut Context<Self>) {
        self.switch_session(resume, cx);
    }

    /// The folder's open board plans, newest first.
    pub(crate) fn remote_plans(&self) -> Vec<maomi_chat::board::OpenPlan> {
        maomi_chat::board::open_plans(self.board.as_deref())
    }

    /// The next page of card titles of one column; `None` when the plan is not an open one.
    pub(crate) fn remote_plan_cards(
        &self,
        plan_id: &str,
        column: &str,
        offset: usize,
    ) -> Option<Vec<String>> {
        maomi_chat::board::plan_cards(self.board.as_deref(), plan_id, column, offset)
    }

    /// Model, effort and mode picks for this chat only: unlike the desktop's pickers they are not
    /// saved as the defaults of new chats, so a phone cannot weaken the desktop's permission mode.
    pub(crate) fn remote_configure(&mut self, config: Config, cx: &mut Context<Self>) {
        if config.model.is_some() || config.effort.is_some() {
            self.pick_model(config.model, config.effort, false, cx);
        }
        if let Some(mode) = config.mode {
            self.pick_mode(mode, false, cx);
        }
    }

    /// Project files matching `query`, best first.
    pub(crate) fn remote_find_files(
        &mut self,
        query: String,
        cx: &mut Context<Self>,
    ) -> Task<Vec<String>> {
        let files = self.project_files(cx);
        cx.spawn(async move |_, cx| {
            let files = files.await;
            cx.background_executor()
                .spawn(async move { match_files(&files, &query, MAX_FOUND) })
                .await
        })
    }
}

/// The phone's status of a pane.
pub(crate) fn panel_status(phase: Phase, prompt_open: bool) -> PanelStatus {
    if prompt_open {
        return PanelStatus::Waiting;
    }
    match phase {
        Phase::Starting | Phase::Working => PanelStatus::Working,
        Phase::Idle => PanelStatus::Idle,
        Phase::LoggedOut | Phase::Error => PanelStatus::Error,
        Phase::None | Phase::Closed => PanelStatus::None,
    }
}

/// Paths whose file name starts with `query` first, then paths containing it; shorter first.
/// Case-blind, like the composer's `@` list.
pub(crate) fn match_files(files: &Arc<Vec<String>>, query: &str, max: usize) -> Vec<String> {
    let q = query.to_ascii_lowercase();
    let mut hits: Vec<(u8, &String)> = files
        .iter()
        .filter_map(|f| {
            let lower = f.to_ascii_lowercase();
            let base = lower.rsplit('/').next().unwrap_or(&lower);
            if base.starts_with(&q) {
                Some((0, f))
            } else if lower.contains(&q) {
                Some((1, f))
            } else {
                None
            }
        })
        .take(2_000)
        .collect();
    hits.sort_by_key(|(rank, f)| (*rank, f.len()));
    hits.into_iter().take(max).map(|(_, f)| f.clone()).collect()
}

/// A permission mode the phone may pick: never one outside [`Mode`] (bypass-permissions has no variant).
pub(crate) fn phone_mode(wire: &str) -> Option<Mode> {
    if wire.eq_ignore_ascii_case("bypassPermissions") {
        return None;
    }
    Mode::from_wire(wire)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_follows_phase_and_prompts() {
        assert_eq!(panel_status(Phase::Working, true), PanelStatus::Waiting);
        assert_eq!(panel_status(Phase::Starting, false), PanelStatus::Working);
        assert_eq!(panel_status(Phase::Idle, false), PanelStatus::Idle);
        assert_eq!(panel_status(Phase::LoggedOut, false), PanelStatus::Error);
        assert_eq!(panel_status(Phase::Closed, false), PanelStatus::None);
    }

    #[test]
    fn files_rank_name_prefix_first() {
        let files = Arc::new(vec![
            "src/lib.rs".to_owned(),
            "src/remote/main.rs".to_owned(),
            "main.rs".to_owned(),
            "docs/domain.md".to_owned(),
        ]);
        assert_eq!(
            match_files(&files, "MAIN", 50),
            ["main.rs", "src/remote/main.rs", "docs/domain.md"]
        );
        assert_eq!(match_files(&files, "", 2).len(), 2);
    }

    #[test]
    fn bypass_mode_is_never_accepted() {
        assert_eq!(phone_mode("bypassPermissions"), None);
        assert_eq!(phone_mode("BYPASSPERMISSIONS"), None);
        assert_eq!(phone_mode("plan"), Some(Mode::Plan));
        assert_eq!(phone_mode("nope"), None);
    }
}
