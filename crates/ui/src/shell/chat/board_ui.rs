//! Board glue for the chat stream: answering a handoff question from the Daydream card.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use gpui_kit::Context;

use super::ChatPanel;

thread_local! {
    /// Answers sent from the stream this run, by `plan|question text`.
    static ANSWERED: RefCell<HashMap<String, String>> = RefCell::new(HashMap::new());
}

pub(super) fn answer_key(plan_id: &str, question: &str) -> String {
    format!("{plan_id}|{question}")
}

/// The answers sent so far, for the stream snapshot.
pub(super) fn answered() -> Rc<HashMap<String, String>> {
    Rc::new(ANSWERED.with(|a| a.borrow().clone()))
}

impl ChatPanel {
    /// Writes `answer` to the open question `question` of the newest handoff of `plan_id`, as the user.
    pub(super) fn answer_handoff_question(
        &mut self,
        plan_id: String,
        question: String,
        answer: String,
        cx: &mut Context<Self>,
    ) {
        let Some(board) = self.board.clone() else {
            return;
        };
        // The id comes from a transcript and names a file in the board folder.
        if !super::is_board_id(&plan_id) {
            return;
        }
        let path = board.board_dir.join(format!("{plan_id}.json"));
        let lookup_path = path.clone();
        let lookup_text = question.clone();
        let find = cx.background_executor().spawn(async move {
            let handoff = maomi_workbench::read_handoff(&lookup_path).handoff?;
            let q = handoff
                .questions
                .iter()
                .find(|q| q.answer.is_none() && q.text.trim() == lookup_text)?;
            Some((handoff.id.clone(), q.id.clone()))
        });
        cx.spawn(async move |this, cx| {
            let Some((handoff_id, question_id)) = find.await else {
                return;
            };
            let Ok(task) = this.update(cx, |_, cx| {
                crate::shell::workbench::answer_question(
                    &path,
                    &handoff_id,
                    &question_id,
                    &answer,
                    cx,
                )
            }) else {
                return;
            };
            if task.await.is_ok() {
                ANSWERED.with(|a| {
                    a.borrow_mut()
                        .insert(answer_key(&plan_id, &question), answer)
                });
                _ = this.update(cx, |_, cx| cx.notify());
            }
        })
        .detach();
    }
}
