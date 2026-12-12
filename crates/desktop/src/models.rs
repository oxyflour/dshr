use dshr_agent_core::SessionModel;

use super::Conversation;

impl Conversation {
    pub(super) fn current_model(&self) -> &SessionModel {
        self.model.as_ref().unwrap_or(&self.default_model)
    }

    pub(super) fn apply_model_choice(
        &mut self,
        selected: SessionModel,
        preference_error: Option<String>,
    ) {
        if preference_error.is_none() {
            self.default_model = selected.clone();
        }
        self.model = Some(selected);
        self.status = preference_error
            .map(|error| format!("会话模型已更新，保存新会话默认模型失败。{error}"));
    }
}
