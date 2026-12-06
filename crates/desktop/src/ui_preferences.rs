use std::{io, path::Path};

use dshr_agent_core::{InputPlacement, InteractivePermissionPreset};
use dshr_plugin_host::profile::{
    SESSION_REFERENCE_PLUGIN, active_builtin_override, local_builtin_overrides,
};
use gpui::{App, WindowAppearance};
use rok_ui::prelude::{Theme, ThemeMode};

#[derive(Clone, Copy, Default, Debug, Eq, PartialEq)]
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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct UiPreferences {
    pub(super) appearance: Appearance,
    pub(super) conversation_font_size: u8,
    pub(super) default_permission: Option<InteractivePermissionPreset>,
    pub(super) default_permission_unsupported: bool,
    pub(super) busy_enter: InputPlacement,
    pub(super) max_title_bytes: Option<usize>,
    pub(super) compact_performance_usage: bool,
    pub(super) mask_credentials: bool,
    pub(super) message_quotes: bool,
    pub(super) references: ReferencePreferences,
    pub(super) approval_client: bool,
}

impl Default for UiPreferences {
    fn default() -> Self {
        Self {
            appearance: Appearance::System,
            conversation_font_size: 14,
            default_permission: None,
            default_permission_unsupported: false,
            busy_enter: InputPlacement::Queue,
            max_title_bytes: Some(dshr_plugin_host::TitleSettings::default().max_title_bytes()),
            compact_performance_usage: false,
            mask_credentials: true,
            message_quotes: true,
            references: ReferencePreferences::default(),
            approval_client: true,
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
        const REFERENCE: (&str, &str) = ("ui-reference", "@deepseek-ai/dsh-client-ui-reference");
        const FILE_REFERENCE: (&str, &str) = (
            "file-reference-local",
            "@deepseek-ai/dsh-file-reference-local",
        );
        const APPROVAL: (&str, &str) = ("ui-approval", "@deepseek-ai/dsh-client-ui-approval");
        let profile = home.join("official-desktop/profiles/desktop/cordis.patch.yml");
        let entries = local_builtin_overrides(
            &profile,
            &[
                THEME,
                PERMISSION,
                CONVERSATION,
                CHAT,
                SECRET_MASK,
                MESSAGE_QUOTES,
                INPUT_TRIGGER,
                REFERENCE,
                FILE_REFERENCE,
                SESSION_REFERENCE_PLUGIN,
                APPROVAL,
            ],
        )?;
        let active_entry = |key| active_builtin_override(&entries, key);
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
            appearance,
            conversation_font_size,
            default_permission,
            default_permission_unsupported,
            busy_enter,
            max_title_bytes,
            compact_performance_usage: config_for(CHAT)
                .is_some_and(|config| config["performanceUsage"] == "compact"),
            mask_credentials: active_entry(SECRET_MASK).is_some(),
            message_quotes: active_entry(MESSAGE_QUOTES).is_some(),
            references: ReferencePreferences {
                ui: reference_ui,
                files: reference_ui && active_entry(FILE_REFERENCE).is_some(),
                sessions: reference_ui && active_entry(SESSION_REFERENCE_PLUGIN).is_some(),
            },
            approval_client: active_entry(APPROVAL).is_some(),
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
        if app.global::<Theme>().mode != mode {
            Theme::toggle_mode(app);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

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
