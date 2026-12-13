use std::io;
use std::path::{Path, PathBuf};

use dshr_agent_core::{ApprovedProfileCall, Cancellation, ToolDefinition, ToolReply};
use dshr_plugin_host::profile::ProfilePlan;
use serde_json::{Value, json};

pub(crate) const NAME: &str = "plugin_manager";
const PACKAGE: &str = "@deepseek-ai/dsh-plugin-manager/tools";

pub(crate) struct ProfileManagement {
    installation: PathBuf,
    home: PathBuf,
    profile: String,
    pub(crate) directory: PathBuf,
    overlays: Vec<PathBuf>,
    schema: Value,
}

impl ProfileManagement {
    pub(crate) fn prepare(
        profile: Option<&ProfilePlan>,
        installation: Option<&Path>,
        overlays: &[PathBuf],
    ) -> io::Result<Self> {
        let profile = profile.ok_or_else(|| {
            invalid("plugin_manager requires an explicit initialized DSH profile")
        })?;
        profile.enabled_config("tool-plugin-manager", PACKAGE)?;
        let directory = profile
            .directory
            .as_deref()
            .filter(|dir| dir.join("package.json").is_file())
            .ok_or_else(|| {
                invalid("plugin_manager requires an initialized DSH profile directory")
            })?;
        let home = directory
            .parent()
            .and_then(Path::parent)
            .ok_or_else(|| invalid("plugin_manager could not locate the DSH Home"))?;
        Ok(Self {
            installation: installation
                .ok_or_else(|| invalid("plugin_manager requires the locked DSH installation"))?
                .to_owned(),
            directory: dshr_agent_core::win_file::unprefixed(&directory.canonicalize()?)?,
            home: home.to_owned(),
            profile: profile.profile.clone(),
            overlays: overlays.to_vec(),
            schema: serde_json::from_str(dshr_plugin_host::PROFILE_MANAGEMENT_SCHEMA)?,
        })
    }

    pub(crate) fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: NAME.into(),
            description: self.schema["description"]
                .as_str()
                .expect("locked tool description")
                .into(),
            input_schema: self.schema["parameters"].clone(),
        }
    }

    pub(crate) fn execute(
        &self,
        grant: ApprovedProfileCall<'_>,
        cancellation: &Cancellation,
    ) -> io::Result<ToolReply> {
        cancellation.check()?;
        if grant.call.name != NAME || grant.profile != self.directory {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let result = runtime.block_on(crate::plugin_runtime().execute_approved_profile_tool(
            &self.installation,
            &self.home,
            json!({
                "name": self.profile, "overlays": self.overlays, "edit": null,
                "pluginOperation": { "action": "approvedTool", "profileDir": self.directory,
                    "callId": grant.call.id, "arguments": grant.arguments, "schema": self.schema,
                    "package": PACKAGE,
                    "imports": {
                        "pluginManager": { "methods": [
                            "listPlugins", "listBundles", "listVersionExemptions",
                            "setPluginEnabled", "setBundleEnabled", "setVersionExemption",
                            "installBundle", "removeBundle"
                        ] },
                        "sandboxPolicy": { "snapshot": {
                            "resolve": [{"mode": grant.mode.name()}]
                        } }
                    } },
            }),
        ))?;
        if result["ok"] == true {
            return result["text"]
                .as_str()
                .map(|text| ToolReply::text(text.to_owned(), None))
                .ok_or_else(|| invalid("plugin_manager response omitted its text"));
        }
        Ok(ToolReply::failure(
            result["message"]
                .as_str()
                .unwrap_or("Could not execute the locked plugin manager.")
                .into(),
            "PluginManagementError",
            result["code"].as_str().unwrap_or("TOOL_EXECUTION_FAILED"),
        ))
    }
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}
