use std::{io, path::Path};

use dshr_agent_core::{InputPlacement, InteractivePermissionPreset};
use dshr_plugin_host::profile::{
    SESSION_REFERENCE_PLUGIN, active_builtin_override, local_builtin_overrides,
};
use gpui::{App, WindowAppearance, rgb, rgba};
use rok_ui::prelude::{Theme, ThemeMode};

#[derive(Clone, Copy, Default, Debug, Eq, PartialEq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Appearance {
    Light,
    Dark,
    #[default]
    System,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct ReferencePreferences {
    pub(super) ui: bool,
    pub(super) files: bool,
    pub(super) sessions: bool,
}

impl Default for ReferencePreferences {
    fn default() -> Self {
        Self {
            ui: true,
            files: true,
            sessions: true,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum TranscriptView {
    Compact,
    #[default]
    Standard,
    Detailed,
    Verbose,
}

// Keep preference snapshots Copy. The bit positions exist only for the
// current binary and are never persisted or accepted from the Client.
const CLIENTS: &[(&str, &str)] = include!(concat!(env!("OUT_DIR"), "/client-identities.rs"));

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct DisabledClients([bool; CLIENTS.len()]);

impl Default for DisabledClients {
    fn default() -> Self {
        Self([false; CLIENTS.len()])
    }
}

impl DisabledClients {
    pub(super) fn names(self) -> Vec<&'static str> {
        CLIENTS
            .iter()
            .zip(self.0)
            .filter_map(|(&(_, name), disabled)| disabled.then_some(name))
            .collect()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct UiPreferences {
    pub(super) disabled_clients: DisabledClients,
    pub(super) appearance: Appearance,
    pub(super) conversation_font_size: u8,
    pub(super) default_permission: Option<InteractivePermissionPreset>,
    pub(super) default_permission_unsupported: bool,
    pub(super) busy_enter: InputPlacement,
    pub(super) max_title_bytes: Option<usize>,
    pub(super) compact_performance_usage: bool,
    pub(super) transcript_view: TranscriptView,
    pub(super) defer_process_collapse: bool,
    pub(super) keep_final_reply: bool,
    pub(super) mask_credentials: bool,
    pub(super) message_quotes: bool,
    pub(super) command_menu: bool,
    pub(super) skill_client: bool,
    pub(super) model_client: bool,
    pub(super) team_client: bool,
    pub(super) permission_client: bool,
    pub(super) agent_preset_client: bool,
    pub(super) references: ReferencePreferences,
    pub(super) approval_client: bool,
    pub(super) question_client: bool,
    pub(super) plan_client: bool,
}

impl Default for UiPreferences {
    fn default() -> Self {
        Self {
            disabled_clients: DisabledClients::default(),
            appearance: Appearance::System,
            conversation_font_size: 14,
            default_permission: None,
            default_permission_unsupported: false,
            busy_enter: InputPlacement::Queue,
            max_title_bytes: Some(dshr_plugin_host::TitleSettings::default().max_title_bytes()),
            compact_performance_usage: false,
            transcript_view: TranscriptView::Standard,
            defer_process_collapse: false,
            keep_final_reply: false,
            mask_credentials: true,
            message_quotes: true,
            command_menu: true,
            skill_client: true,
            model_client: true,
            team_client: true,
            permission_client: true,
            agent_preset_client: true,
            references: ReferencePreferences::default(),
            approval_client: true,
            question_client: true,
            plan_client: true,
        }
    }
}

impl UiPreferences {
    pub(super) fn load(home: &Path) -> io::Result<Self> {
        const THEME: (&str, &str) = ("ui-theme", "@deepseek-ai/dsh-client-ui-theme");
        const PERMISSION: (&str, &str) = ("permission", "@deepseek-ai/dsh-permission-presets");
        const CONVERSATION: (&str, &str) =
            ("ui-conversation", "@deepseek-ai/dsh-client-ui-conversation");
        const CHAT: (&str, &str) = ("ui-chat", "@deepseek-ai/dsh-client-ui-chat");
        const SECRET_MASK: (&str, &str) =
            ("ui-secret-mask", "@deepseek-ai/dsh-client-ui-secret-mask");
        const MESSAGE_QUOTES: (&str, &str) = ("message-quotes", "@deepseek-ai/dsh-message-quotes");
        const INPUT_TRIGGER: (&str, &str) = (
            "ui-input-trigger",
            "@deepseek-ai/dsh-client-ui-input-trigger",
        );
        const COMMANDS: (&str, &str) = ("ui-commands", "@deepseek-ai/dsh-client-ui-commands");
        const SKILL: (&str, &str) = ("ui-skill", "@deepseek-ai/dsh-client-ui-skill");
        const MODEL_UI: (&str, &str) = (
            "ui-model-selection",
            "@deepseek-ai/dsh-client-ui-model-selection",
        );
        const PERMISSION_UI: (&str, &str) = (
            "ui-permission",
            "@deepseek-ai/dsh-client-ui-permission-presets",
        );
        const AGENT_PRESET_UI: (&str, &str) =
            ("ui-agent-preset", "@deepseek-ai/dsh-client-ui-agent-preset");
        const TEAM_UI: (&str, &str) = ("ui-agent-team", "@deepseek-ai/dsh-client-ui-agent-team");
        const REFERENCE: (&str, &str) = ("ui-reference", "@deepseek-ai/dsh-client-ui-reference");
        const FILE_REFERENCE: (&str, &str) = (
            "file-reference-local",
            "@deepseek-ai/dsh-file-reference-local",
        );
        const APPROVAL: (&str, &str) = ("ui-approval", "@deepseek-ai/dsh-client-ui-approval");
        const QUESTIONS: (&str, &str) = (
            "ui-user-questions",
            "@deepseek-ai/dsh-client-ui-user-questions",
        );
        const PLAN: (&str, &str) = ("ui-plan", "@deepseek-ai/dsh-client-ui-plan");
        let profile = home.join("official-desktop/profiles/desktop/cordis.patch.yml");
        let mut identities = CLIENTS.to_vec();
        for binding in [
            THEME,
            PERMISSION,
            CONVERSATION,
            CHAT,
            SECRET_MASK,
            MESSAGE_QUOTES,
            INPUT_TRIGGER,
            COMMANDS,
            SKILL,
            MODEL_UI,
            TEAM_UI,
            PERMISSION_UI,
            AGENT_PRESET_UI,
            REFERENCE,
            FILE_REFERENCE,
            SESSION_REFERENCE_PLUGIN,
            APPROVAL,
            QUESTIONS,
            PLAN,
        ] {
            if !identities.iter().any(|row| row.0 == binding.0) {
                identities.push(binding);
            }
        }
        let entries = local_builtin_overrides(&profile, &identities)?;
        let active_entry = |key| active_builtin_override(&entries, key);
        let mut disabled_clients = DisabledClients::default();
        for (i, &row) in CLIENTS.iter().enumerate() {
            disabled_clients.0[i] = active_entry(row).is_none();
        }
        let config_for = |key| active_entry(key).and_then(|entry| entry.get("config"));
        let reference_ui =
            active_entry(INPUT_TRIGGER).is_some() && active_entry(REFERENCE).is_some();
        let theme = config_for(THEME);
        let appearance = match theme.and_then(|config| config["preference"].as_str()) {
            Some("light") => Appearance::Light,
            Some("dark") => Appearance::Dark,
            _ => Appearance::System,
        };
        let conversation_font_size = theme
            .and_then(|config| config["fontSize"].as_u64())
            .filter(|px| (10..=22).contains(px))
            .unwrap_or(14) as u8;
        let (default_permission, default_permission_unsupported) =
            match config_for(PERMISSION).and_then(|config| config.get("defaultPreset")) {
                None | Some(serde_json::Value::Null) => (None, false),
                Some(value) if value == "workspace-write" => {
                    (Some(InteractivePermissionPreset::WorkspaceWrite), false)
                }
                Some(value) if value == "danger-full-access" => {
                    (Some(InteractivePermissionPreset::FullAccess), false)
                }
                Some(value) => (
                    Some(InteractivePermissionPreset::ReadOnly),
                    value != "read-only",
                ),
            };
        let busy_enter =
            match config_for(CONVERSATION).and_then(|config| config["busyEnter"].as_str()) {
                Some("steer") => InputPlacement::Steer,
                _ => InputPlacement::Queue,
            };
        let max_title_bytes =
            dshr_plugin_host::TitleSettings::desktop_profile(&home.join("official-desktop"))
                .ok()
                .flatten()
                .map(dshr_plugin_host::TitleSettings::max_title_bytes);
        Ok(Self {
            disabled_clients,
            appearance,
            conversation_font_size,
            default_permission,
            default_permission_unsupported,
            busy_enter,
            max_title_bytes,
            compact_performance_usage: config_for(CHAT)
                .is_some_and(|config| config["performanceUsage"] == "compact"),
            transcript_view: match config_for(CHAT)
                .and_then(|config| config["transcriptView"].as_str())
            {
                Some("compact") => TranscriptView::Compact,
                Some("detailed" | "normal" | "expanded") => TranscriptView::Detailed,
                Some("verbose") => TranscriptView::Verbose,
                _ => TranscriptView::Standard,
            },
            defer_process_collapse: config_for(CHAT)
                .is_some_and(|config| config["collapseTiming"] == "next-input"),
            keep_final_reply: config_for(CHAT)
                .is_some_and(|config| config["foldedReplies"] == "final"),
            mask_credentials: active_entry(SECRET_MASK).is_some(),
            message_quotes: active_entry(MESSAGE_QUOTES).is_some(),
            command_menu: active_entry(INPUT_TRIGGER).is_some() && active_entry(COMMANDS).is_some(),
            skill_client: active_entry(INPUT_TRIGGER).is_some() && active_entry(SKILL).is_some(),
            team_client: active_entry(TEAM_UI).is_some(),
            model_client: active_entry(MODEL_UI).is_some(),
            permission_client: active_entry(PERMISSION_UI).is_some()
                && active_entry(PERMISSION).is_some(),
            agent_preset_client: active_entry(AGENT_PRESET_UI).is_some(),
            references: ReferencePreferences {
                ui: reference_ui,
                files: reference_ui && active_entry(FILE_REFERENCE).is_some(),
                sessions: reference_ui && active_entry(SESSION_REFERENCE_PLUGIN).is_some(),
            },
            approval_client: active_entry(APPROVAL).is_some(),
            question_client: active_entry(QUESTIONS).is_some(),
            plan_client: active_entry(PLAN).is_some(),
        })
    }

    pub(super) fn apply_theme(self, system: WindowAppearance, app: &mut App) {
        let mode = match self.appearance {
            Appearance::Dark => ThemeMode::Dark,
            Appearance::Light => ThemeMode::Light,
            Appearance::System => match system {
                WindowAppearance::Dark | WindowAppearance::VibrantDark => ThemeMode::Dark,
                WindowAppearance::Light | WindowAppearance::VibrantLight => ThemeMode::Light,
            },
        };
        let current = app.global::<Theme>();
        let mut theme = if current.mode == mode {
            current.clone()
        } else {
            Theme::from_preset(current.preset, mode)
        };
        // DSH-ADAPT[native-theme] 全局覆盖 rok-ui 色板以匹配锁定版 DSH，所有读取这些颜色的原生控件都会受影响。
        let dark = mode.is_dark();
        let colors = &mut theme.colors;
        colors.background = rgb(if dark { 0x151517 } else { 0xffffff }).into();
        colors.muted = rgb(if dark { 0x1b1b1c } else { 0xf9fafb }).into();
        colors.primary = rgb(if dark { 0x7aaaff } else { 0x4176e6 }).into();
        colors.primary_foreground = rgb(0xffffff).into();
        colors.ring = colors.primary;
        colors.accent = rgba(if dark { 0xffffff14 } else { 0x2631480f }).into();
        colors.secondary = rgb(if dark { 0x353638 } else { 0xf5f6f7 }).into();
        colors.secondary_foreground = rgb(if dark { 0xcfd3d6 } else { 0x61666b }).into();
        colors.muted_foreground = rgb(if dark { 0xadb2b8 } else { 0x81858c }).into();
        if current != &theme {
            Theme::set_global(theme, app);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn client_overrides_follow_the_locked_identity() -> io::Result<()> {
        let home = tempfile::tempdir()?;
        let profile = home.path().join("official-desktop/profiles/desktop");
        fs::create_dir_all(&profile)?;
        let patch = profile.join("cordis.patch.yml");
        fs::write(
            &patch,
            "- id: ui-jobs\n  disabled: true\n- insert:\n    - id: ui-schedule\n      name: other\n",
        )?;
        let disabled = UiPreferences::load(home.path())?.disabled_clients.names();
        assert!(disabled.contains(&"@deepseek-ai/dsh-client-ui-jobs"));
        assert!(disabled.contains(&"@deepseek-ai/dsh-client-ui-schedule"));
        fs::write(patch, "[]")?;
        assert!(
            UiPreferences::load(home.path())?
                .disabled_clients
                .names()
                .is_empty()
        );
        Ok(())
    }

    #[test]
    fn reference_preferences_follow_the_owner_and_each_provider() -> io::Result<()> {
        let home = tempfile::tempdir()?;
        let profile = home.path().join("official-desktop/profiles/desktop");
        fs::create_dir_all(&profile)?;
        let patch = profile.join("cordis.patch.yml");
        let current = || UiPreferences::load(home.path()).map(|settings| settings.references);
        assert_eq!(current()?, ReferencePreferences::default());
        for (id, expected) in [
            ("file-reference-local", (true, false, true)),
            ("session-reference", (true, true, false)),
            ("ui-reference", (false, false, false)),
            ("ui-input-trigger", (false, false, false)),
        ] {
            fs::write(&patch, format!("- id: {id}\n  disabled: true\n"))?;
            let settings = current()?;
            assert_eq!(
                (settings.ui, settings.files, settings.sessions),
                expected,
                "{id}"
            );
        }
        fs::write(patch, "- id: ui-input-trigger\n  disabled: false\n")?;
        assert_eq!(current()?, ReferencePreferences::default());
        Ok(())
    }
}
