use std::{io, sync::Arc};

use serde::{Deserialize, Serialize};

use crate::{Cancellation, InteractiveInput, Notification};

#[derive(Clone, Copy, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InteractiveSubagentTools {
    pub spawn_depth: Option<u64>,
    pub fork_depth: Option<u64>,
    pub max_active: usize,
    #[serde(default)]
    pub control: bool,
    #[serde(default)]
    pub interrupt: bool,
    #[serde(default)]
    pub spawn_model_selection: bool,
    #[serde(default)]
    pub model_discovery: bool,
}

impl InteractiveSubagentTools {
    pub fn is_enabled(&self) -> bool {
        self.spawn_depth.is_some()
            || self.fork_depth.is_some()
            || self.control
            || self.model_discovery
    }
}

pub type InteractiveChildNotifications =
    Box<dyn for<'a> FnMut(Notification<'a>) -> io::Result<()> + Send>;

pub type ObserveInteractiveChild = Arc<
    dyn Fn(&str, Cancellation, InteractiveInput) -> io::Result<InteractiveChildNotifications>
        + Send
        + Sync,
>;

pub type ActiveInteractiveChild =
    Arc<dyn Fn(&str) -> Option<InteractiveChildControl> + Send + Sync>;

#[derive(Clone)]
pub struct InteractiveDelegation {
    pub tools: InteractiveSubagentTools,
    pub new_session_model_policy: Option<Vec<ChildModelRoute>>,
    pub observe: ObserveInteractiveChild,
    pub active_child: ActiveInteractiveChild,
}

#[derive(Clone, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ChildModelRoute {
    pub provider: String,
    pub model: String,
}

pub struct InteractiveChildControl {
    pub input: InteractiveInput,
    pub cancellation: Cancellation,
}
