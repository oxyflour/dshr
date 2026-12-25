//! The menu and slash command share the same Core writer and permission transition.
use std::{io, path::Path};

use dshr_agent_core::{
    DeepSeekModel, InteractiveSessions, SessionModel, SessionPermission,
    compat_model::DesktopCompatModels,
};
use gpui::Context;
use serde_json::{Value, json};

use super::{Conversation, TurnScope};
use crate::{
    child_turns::ChildTurns, compatibility_host, delegation_preferences, model_preferences,
    workspace_state::WorkspaceState,
};

enum Change {
    Permission(String),
    Model(SessionModel),
    Team(bool),
    Preset(String),
}

enum Applied {
    Permission(SessionPermission, u64),
    Model(SessionModel, Option<String>),
    Team(bool),
    Preset(String),
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "当前会话不支持此选择。")
}

impl Change {
    fn parse(method: &str, args: &Value, session: &str) -> io::Result<Self> {
        if method == "session/selectModel" && args["request"]["sessionId"] == session {
            let mut model = args["request"].clone();
            model
                .as_object_mut()
                .ok_or_else(invalid)?
                .remove("sessionId");
            return Ok(Self::Model(
                serde_json::from_value::<SessionModel>(model)?.checked()?,
            ));
        }
        if args["agentId"] != session {
            return Err(invalid());
        }
        match method {
            "commands/execute" if args["submittedAttachments"] == json!([]) => {
                let preset = args["line"]
                    .as_str()
                    .and_then(|line| line.strip_prefix("/permission "))
                    .ok_or_else(invalid)?;
                Self::permission(preset)
            }
            "agentTeams/setEnabled" => {
                Ok(Self::Team(args["enabled"].as_bool().ok_or_else(invalid)?))
            }
            "agentPresets/select" => Ok(Self::Preset(
                args["agentPreset"].as_str().ok_or_else(invalid)?.into(),
            )),
            _ => Err(invalid()),
        }
    }

    fn permission(preset: &str) -> io::Result<Self> {
        match preset {
            "read-only" | "workspace-write" | "danger-full-access" => {
                Ok(Self::Permission(preset.into()))
            }
            _ => Err(io::Error::other(
                "请输入 /permission read-only、/permission workspace-write 或 /permission danger-full-access。",
            )),
        }
    }

    fn commit(
        self,
        home: &Path,
        (workspace, id): &TurnScope,
        children: &ChildTurns,
    ) -> io::Result<(Applied, Value)> {
        if WorkspaceState::load(home)?.flags(id).archived {
            return Err(io::Error::other("归档会话不可修改。"));
        }
        let store = InteractiveSessions::open(&home.join("sessions"))?;
        match self {
            Self::Permission(preset) => {
                store.save_draft(workspace, id)?;
                let saved = store.execute_permission_command_before_mode_change(
                    workspace,
                    id,
                    &preset,
                    |session| children.close_session_shell(session),
                )?;
                let receipt = compatibility_host::permission_receipt(&saved);
                Ok((
                    Applied::Permission(saved.permission, saved.through_seq),
                    json!({"kind":"success","text":format!("preset {preset}"),"receipt":receipt}),
                ))
            }
            Self::Model(selected) => {
                if selected.provider != DeepSeekModel::PROVIDER {
                    let groups = providers(home)?;
                    if !groups
                        .iter()
                        .filter(|g| g.id == selected.provider)
                        .flat_map(|g| &g.models)
                        .any(|m| {
                            m.id == selected.model
                                && selected.reasoning_effort.as_ref().is_none_or(|effort| {
                                    m.reasoning
                                        .as_ref()
                                        .is_some_and(|r| r.efforts.iter().any(|e| &e.id == effort))
                                })
                        })
                    {
                        return Err(invalid());
                    }
                    DesktopCompatModels::load(&home.join("official-desktop"))?
                        .route(&selected)?
                        .ok_or_else(invalid)?;
                }
                store.save_draft(workspace, id)?;
                let saved = store.select_existing_model_route(workspace, id, selected)?;
                let error = model_preferences::remember(home, &saved.selected)
                    .err()
                    .map(|e| e.to_string());
                let value = json!({"selected":saved.selected,"defaultSaved":error.is_none()});
                Ok((Applied::Model(saved.selected, error), value))
            }
            Self::Team(enabled) => {
                store.save_draft(workspace, id)?;
                store.set_team_mode(workspace, id, enabled)?;
                Ok((Applied::Team(enabled), json!(enabled)))
            }
            Self::Preset(preset) => {
                if !delegation_preferences::menu(home)?
                    .options
                    .iter()
                    .any(|(id, _)| id == &preset)
                {
                    return Err(invalid());
                }
                store.set_agent_preset(workspace, id, &preset, false)?;
                Ok((Applied::Preset(preset.clone()), json!(preset)))
            }
        }
    }
}

fn providers(home: &Path) -> io::Result<Vec<dshr_agent_core::compat_model::DesktopModelGroup>> {
    let profile = home.join("official-desktop");
    let models = DesktopCompatModels::load(&profile)?;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(models.catalog(&compatibility_host::desktop_installation()?, &profile))
}

impl Conversation {
    pub(super) fn build_model_catalog(&self) -> Value {
        let mut catalog = compatibility_host::native_model_catalog(&self.default_model);
        if let Some(groups) = &self.provider_models {
            let routable = catalog["routableProviders"].as_array_mut().unwrap();
            let existing: Vec<String> = routable
                .iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect();
            let mut appended = Vec::new();
            for group in groups {
                if !existing.contains(&group.id) {
                    routable.push(json!(group.id));
                    appended.push(json!(group));
                }
            }
            catalog["groups"].as_array_mut().unwrap().extend(appended);
        }
        catalog
    }

    pub(in crate::conversation) fn load_provider_models(
        &mut self,
        force: bool,
        cx: &mut Context<Self>,
    ) {
        if !force && (self.provider_models_loading || self.provider_models.is_some()) {
            return;
        }
        let Ok(home) = self.data_home.as_ref().cloned() else {
            return;
        };
        self.provider_models_generation += 1;
        let generation = self.provider_models_generation;
        self.provider_models_loading = true;
        let task = cx
            .background_executor()
            .spawn(async move { providers(&home) });
        cx.spawn(async move |view, cx| {
            let groups = task.await;
            let _ = view.update(cx, |this, cx| {
                if this.provider_models_generation != generation {
                    return;
                }
                this.provider_models_loading = false;
                match groups {
                    Ok(groups) => {
                        let changed = this.provider_models.as_ref() != Some(&groups);
                        this.provider_models = Some(groups);
                        if (changed || force)
                            && this
                                .react_input
                                .selection
                                .as_ref()
                                .is_some_and(|s| s.models)
                            && this.react_input.is_current(this)
                        {
                            let catalog = this.build_model_catalog();
                            this.react_input
                                .client
                                .send_scoped(json!({"kind": "catalog", "catalog": catalog}));
                        }
                    }
                    Err(error) => {
                        if force || this.current_model().provider != DeepSeekModel::PROVIDER {
                            this.status = Some(error.to_string());
                            cx.notify();
                        }
                    }
                }
            });
        })
        .detach();
    }

    pub(super) fn input_control(
        &mut self,
        id: u64,
        method: &str,
        args: Value,
        cx: &mut Context<Self>,
    ) {
        let Some(selection) = &self.react_input.selection else {
            return;
        };
        if method == "commands/execute"
            && !args["line"]
                .as_str()
                .is_some_and(|s| s.starts_with("/permission "))
        {
            self.input_command(id, args, cx);
            return;
        }
        let change = Change::parse(method, &args, &selection.scope.1).and_then(|change| {
            let projection = self.react_input.projection.as_ref().ok_or_else(invalid)?;
            let allowed = match &change {
                Change::Permission(_) => selection.permissions,
                Change::Model(_) => selection.models,
                Change::Team(_) => selection.team_client && projection.team_enabled.is_some(),
                Change::Preset(_) => selection.agent_preset && projection.agent_preset_editable,
            };
            let locked = if matches!(&change, Change::Permission(_)) {
                projection.permission_locked
            } else {
                projection.locked
            };
            if locked || !allowed {
                Err(invalid())
            } else {
                Ok(change)
            }
        });
        self.apply_control(change, Some(id), None, cx);
    }

    fn input_command(&mut self, id: u64, args: Value, cx: &mut Context<Self>) {
        let serial = self.react_input.client.serial;
        if self.authorized_input_command(&args).is_none() {
            return self.run_input_command(id, args, Err(invalid()), cx);
        }
        self.with_commands(cx, move |this, commands, cx| {
            if this.react_input.client.serial == serial {
                this.run_input_command(id, args, commands, cx);
            }
        });
    }

    fn run_input_command(
        &mut self,
        id: u64,
        args: Value,
        commands: io::Result<crate::input_catalog::Commands>,
        cx: &mut Context<Self>,
    ) {
        use crate::compatibility_turns::ActionResult;
        use dshr_agent_core::{GoalCommand, PlanCommand};
        let serial = self.react_input.client.serial;
        let respond = move |this: &Self, result: io::Result<Value>| {
            let result = match result {
                Ok(value) => json!({"ok":true,"value":value}),
                Err(error) => {
                    json!({"ok":false,"error":{"code":"gateway/invocation-unavailable","message":error.to_string()}})
                }
            };
            this.react_input.client.reply(serial, id, result);
        };
        let Some((name, input)) = self.authorized_input_command(&args) else {
            return respond(self, Err(invalid()));
        };
        let catalog = match commands {
            Ok(catalog) if catalog.has(&name) => catalog,
            Ok(_) => return respond(self, Err(invalid())),
            Err(error) => return respond(self, Err(error)),
        };
        // The embedded menu sends no file data. Only use the selected native
        // draft, after rechecking scope, upload completion and size limits.
        let submitted = match self.submit_attachments("") {
            Ok(parts) => parts,
            Err(error) => return respond(self, Err(error)),
        };
        let has_attachments = submitted.is_some();
        if name == "feedback" {
            let Some(task) = self.input_feedback_command(input, has_attachments, cx) else {
                return respond(self, Err(invalid()));
            };
            cx.spawn(async move |view, cx| {
                let result = task.await;
                let _ = view.update(cx, |this, _| respond(this, result));
            })
            .detach();
            return;
        }
        let (reply, result) = std::sync::mpsc::channel();
        if submitted.as_ref().is_some_and(|p| p.has_images()) && !self.supports_images() {
            return respond(self, Err(invalid()));
        }
        let attachments = submitted.map(|p| p.content).unwrap_or_default();
        let draft = (has_attachments && matches!(name.as_str(), "goal" | "plan"))
            .then(|| self.take_native_draft(args["line"].as_str().unwrap().to_owned(), cx));
        match name.as_str() {
            "goal" => self.submit_goal_command(
                GoalCommand {
                    raw_input: input,
                    attachments,
                    attachment_error: None,
                },
                Some(reply),
                draft,
                cx,
            ),
            "plan" => self.submit_plan_command(
                PlanCommand {
                    raw_input: input,
                    attachments,
                    attachment_error: None,
                },
                draft,
                Some(reply),
                Some(&catalog),
                cx,
            ),
            "compact" => {
                self.submit_compact_command(input, has_attachments, Some(reply), None, &catalog, cx)
            }
            _ => return respond(self, Err(invalid())),
        }
        cx.spawn(async move |view, cx| {
            let receipt = loop {
                match result.try_recv() {
                    Ok(ActionResult::GoalCommand(value)) => break Ok(json!(value)),
                    Ok(ActionResult::PlanCommand(value)) => break Ok(json!(value)),
                    Ok(ActionResult::CompactCommand(value)) => break Ok(value),
                    Ok(ActionResult::Busy) => break Err(io::ErrorKind::WouldBlock.into()),
                    Err(std::sync::mpsc::TryRecvError::Empty) => {
                        if view.upgrade().is_none() {
                            return;
                        }
                        cx.background_executor()
                            .timer(std::time::Duration::from_millis(15))
                            .await;
                    }
                    _ => break Err(invalid()),
                }
            };
            let _ = view.update(cx, |this, _| respond(this, receipt));
        })
        .detach();
    }

    fn authorized_input_command(&self, args: &Value) -> Option<(String, String)> {
        let selection = self.react_input.selection.as_ref()?;
        if !selection.commands
            || self.closing
            || self.is_archived()
            || self.react_input.projection.as_ref()?.locked
            || !self.is_turn_scope(&selection.scope)
            || args["agentId"] != selection.scope.1
            || args["submittedAttachments"] != json!([])
        {
            return None;
        }
        let line = args["line"].as_str()?.strip_prefix('/')?;
        let end = line.find([' ', '\t', '\n', '\r']).unwrap_or(line.len());
        let (name, input) = line.split_at(end);
        if !matches!(name, "goal" | "plan" | "compact" | "feedback")
            || (name == "feedback" && line.encode_utf16().count() >= 8192)
        {
            return None;
        }
        Some((name.into(), input.into()))
    }

    pub(in crate::conversation) fn commit_permission(
        &mut self,
        preset: &str,
        prompt: &str,
        cx: &mut Context<Self>,
    ) {
        self.apply_control(
            Change::permission(preset),
            None,
            Some(prompt.to_owned()),
            cx,
        );
    }

    fn apply_control(
        &mut self,
        change: io::Result<Change>,
        request: Option<u64>,
        prompt: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let serial = self.react_input.client.serial;
        let answer = move |this: &mut Self, result: io::Result<Value>| {
            let result = match result {
                Ok(value) => json!({"ok":true,"value":value}),
                Err(error) => {
                    this.status = Some(error.to_string());
                    json!({"ok":false,"error":{"code":"session/control-failed","message":error.to_string()}})
                }
            };
            if let Some(id) = request {
                this.react_input.client.reply(serial, id, result);
            }
        };
        let mut allow_settling_permission = false;
        let mut settling_preset: Option<String> = None;
        if let Ok(Change::Permission(preset)) = &change
            && let Some(input) = self.active_input.as_ref()
        {
            let stopping = self
                .cancellation
                .as_ref()
                .is_some_and(dshr_agent_core::Cancellation::is_cancelled);
            if self.is_archived() || !self.can_change_selection() || stopping {
                answer(self, Err(io::Error::other("会话当前不可修改。")));
                cx.notify();
                return;
            }
            match input.set_permission(preset) {
                Ok(permission) => {
                    self.permission = Some(permission);
                    self.inherits_default_permission = false;
                    if prompt
                        .as_ref()
                        .is_some_and(|p| &self.composer_draft(cx).serialized() == p)
                    {
                        self.composer.update(cx, |input, cx| input.set_text("", cx));
                    }
                    self.status = None;
                    answer(
                        self,
                        Ok(json!({"kind":"success","text":format!("preset {preset}")})),
                    );
                    cx.notify();
                    return;
                }
                Err(error) if error.kind() == io::ErrorKind::BrokenPipe => {
                    allow_settling_permission = true;
                    settling_preset = Some(preset.clone());
                }
                Err(error) => {
                    answer(self, Err(error));
                    cx.notify();
                    return;
                }
            }
        }
        let prepared = change.and_then(|change| {
            let allowed_state = if allow_settling_permission {
                self.can_change_selection()
            } else {
                self.can_navigate()
            };
            if !allowed_state || self.is_archived() {
                return Err(io::Error::other("会话当前不可修改。"));
            }
            Ok((
                change,
                self.selected_scope().ok_or_else(invalid)?,
                self.data_home
                    .as_ref()
                    .map_err(super::super::copy_io_error)?
                    .clone(),
            ))
        });
        let (change, scope, home) = match prepared {
            Ok(ready) => ready,
            Err(error) => {
                answer(self, Err(error));
                cx.notify();
                return;
            }
        };
        self.control_pending = true;
        let children = self.child_turns.clone();
        let target = scope.clone();
        let task = cx.background_executor().spawn(async move {
            if let Some(preset) = settling_preset {
                for attempt in 0..20 {
                    match Change::Permission(preset.clone()).commit(&home, &target, &children) {
                        Err(error) if error.kind() == io::ErrorKind::WouldBlock && attempt < 19 => {
                            std::thread::sleep(std::time::Duration::from_millis(25));
                        }
                        other => return other,
                    }
                }
                unreachable!()
            } else {
                change.commit(&home, &target, &children)
            }
        });
        cx.spawn(async move |view, cx| {
            let saved = task.await;
            let _ = view.update(cx, |this, cx| {
                this.control_pending = false;
                cx.notify();
                if !this.is_turn_scope(&scope) {
                    return;
                }
                let result = saved.map(|(applied, value)| {
                    match applied {
                        Applied::Permission(permission, through_seq) => {
                            this.permission = Some(permission);
                            this.permission_seq = Some(through_seq);
                            this.inherits_default_permission = false;
                            if prompt
                                .as_ref()
                                .is_some_and(|p| &this.composer_draft(cx).serialized() == p)
                            {
                                this.composer.update(cx, |input, cx| input.set_text("", cx));
                            }
                            this.status = None;
                        }
                        Applied::Model(model, error) => this.apply_model_choice(model, error),
                        Applied::Team(enabled) => this.messages.set_team_enabled(enabled),
                        Applied::Preset(preset) => {
                            this.restore_agent_preset(Some(preset));
                            this.refresh_sessions(false, cx);
                        }
                    }
                    value
                });
                answer(this, result);
            });
        })
        .detach();
    }
}

#[cfg(test)]
pub(super) fn fixture_commit(home: &Path, workspace: &Path, frame: &Value) -> io::Result<Value> {
    let change = Change::parse(
        frame["method"].as_str().unwrap(),
        &frame["args"],
        "selected",
    )?;
    Ok(change
        .commit(
            home,
            &(workspace.to_owned(), "selected".into()),
            &Default::default(),
        )?
        .1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_menu_validates_the_target_and_reopens_once() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let home = root.path();
        let workspace = home.join("workspace");
        std::fs::create_dir(&workspace)?;
        let scope = (workspace.clone(), "selected".to_owned());
        let children = ChildTurns::default();
        let store = InteractiveSessions::open(&home.join("sessions"))?;
        let permission = |id: &str, preset: &str| {
            Change::parse(
                "commands/execute",
                &json!({"agentId":id,"line":format!("/permission {preset}"),"submittedAttachments":[]}),
                "selected",
            )
        };
        assert!(permission("other", "read-only").is_err());
        assert!(permission("selected", "danger-full-access").is_ok());
        assert!(permission("selected", "auto").is_err());
        assert!(Change::parse("session/selectModel",&json!({"request":{"sessionId":"other","provider":DeepSeekModel::PROVIDER,"model":"deepseek-v4-pro"}}),"selected").is_err());
        assert!(store.committed_log(&workspace, "selected").is_err());
        permission("selected", "read-only")?.commit(home, &scope, &children)?;
        let model = SessionModel::native(
            "deepseek-v4-pro",
            Some(dshr_agent_core::ReasoningEffort::High),
        )?;
        let mut request = json!(model);
        request["sessionId"] = json!("selected");
        let select = || {
            Change::parse(
                "session/selectModel",
                &json!({"request":request}),
                "selected",
            )
        };
        select()?.commit(home, &scope, &children)?;
        let seq = store.history(&workspace, "selected")?.through_seq;
        select()?.commit(home, &scope, &children)?;
        let reopened = InteractiveSessions::open(&home.join("sessions"))?;
        let history = reopened.history(&workspace, "selected")?;
        assert_eq!(history.through_seq, seq);
        assert_eq!(history.permission.current_value, "read-only");
        assert_eq!(history.model.as_ref(), Some(&model));
        assert_eq!(model_preferences::load(home)?, model);
        assert_eq!(
            reopened
                .committed_log(&workspace, "selected")?
                .events()
                .iter()
                .filter(|event| event["type"] == "command/run")
                .count(),
            1
        );
        assert!(!home.join("compat-runtime").exists());
        Ok(())
    }
}
