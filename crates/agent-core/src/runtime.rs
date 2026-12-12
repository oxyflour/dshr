use cordis_core::{Context, Service};
use dshr_plugin_host::PluginRuntime;
use std::sync::{Arc, LazyLock};

struct Compatibility(PluginRuntime);

impl Service for Compatibility {
    const NAME: &'static str = "pluginRuntime";
}

// One root for the application. Creating it must not start JS, open a profile
// or grant access to any session. Only a live client lease starts the adapter.
static ROOT: LazyLock<Context> = LazyLock::new(|| {
    let root = Context::new();
    // These services may cross the JS boundary only as Core-owned imports.
    let runtime = PluginRuntime::new(&[
        "agents",
        "sessions",
        "sessionController",
        "sessionPersistence",
        "sessionTitle",
        "agentPresets",
        "approval",
        "permission",
        "agentLoop",
    ])
    .expect("bundled services must not override the Core");
    let _publication = root
        .provide(Arc::new(Compatibility(runtime)))
        .expect("fresh Core root must accept its plugin runtime");
    let _desktop = root
        .provide(Arc::new(crate::desktop_profile::DesktopRegistry::default()))
        .expect("fresh Core root must accept its desktop registry");
    root
});

pub(crate) fn root() -> Context {
    ROOT.clone()
}

pub(crate) fn persistence_scope() -> Context {
    ROOT.with_isolated_service(crate::PersistenceService::NAME)
}
pub fn plugin_runtime() -> PluginRuntime {
    ROOT.try_service::<Compatibility>()
        .expect("Core root owns the plugin runtime")
        .0
        .clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persistence_scopes_share_only_the_application_runtime() {
        let first = persistence_scope();
        let second = persistence_scope();
        assert!(Arc::ptr_eq(
            &first.try_service::<Compatibility>().unwrap(),
            &second.try_service::<Compatibility>().unwrap()
        ));
        struct Probe;
        impl Service for Probe {
            const NAME: &'static str = crate::PersistenceService::NAME;
        }
        let _publication = first.provide(Arc::new(Probe)).unwrap();
        assert!(first.try_service::<Probe>().is_ok());
        assert!(second.try_service::<Probe>().is_err());
        assert!(ROOT.try_service::<Probe>().is_err());
    }
}
