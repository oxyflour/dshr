//! The Core plugin runtime owns registration lifetimes per executor.
//! The executor reports declarations, never its own service grants.
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
};

#[derive(Deserialize, PartialEq)]
struct Entry {
    id: String,
    name: String,
    inject: Vec<String>,
    digest: String,
}
#[derive(Deserialize)]
struct Grant {
    id: String,
    name: String,
    #[serde(default)]
    required: bool,
    #[serde(default)]
    requires: BTreeSet<String>,
    provides: Option<String>,
    extends: Option<String>,
}
#[derive(Deserialize)]
struct Plan {
    token: String,
    grants: Vec<Grant>,
    #[serde(default)]
    extensions: Vec<Grant>,
    imports: BTreeSet<String>,
    #[serde(default)]
    projected: BTreeSet<String>,
    services: BTreeSet<String>,
}
struct Lease {
    entries: Vec<Entry>,
    bindings: BTreeMap<String, Value>,
    ready: bool,
    bridge: bool,
    private: bool,
}
#[derive(Default)]
pub(crate) struct Leases(BTreeMap<String, Lease>);
impl Leases {
    // Synchronous decisions only. Never hold a lock across IPC or disposal.
    pub fn bind(&mut self, plan: &Value, metadata: Value) -> io::Result<Value> {
        let Plan {
            token,
            grants,
            extensions,
            mut imports,
            projected,
            services,
        } = serde_json::from_value(plan.clone())?;
        let entries: Vec<Entry> = serde_json::from_value(metadata)?;
        let denied = io::ErrorKind::PermissionDenied;
        let bridge = !imports.is_empty();
        if !projected.is_empty() && (bridge || !extensions.is_empty()) {
            return Err(denied.into());
        }
        let private = !projected.is_empty();
        imports.extend(projected);
        if bridge && self.0.values().any(|lease| lease.bridge) {
            return Err(io::Error::other("Core subscription already active"));
        }
        if self.0.contains_key(&token) || !services.is_disjoint(&imports) {
            return Err(denied.into());
        }
        let mut available = imports.clone();
        let mut bindings = BTreeMap::new();
        let mut sources = Vec::<(&String, &String, BTreeSet<String>)>::new();
        let mut rows = entries.iter().peekable();
        let mut seen = BTreeSet::new();
        let mut mount = vec![];
        for (grant, extension) in grants
            .iter()
            .map(|g| (g, false))
            .chain(extensions.iter().map(|g| (g, true)))
        {
            if !seen.insert(&grant.id) {
                return Err(denied.into());
            }
            let Some(row) = rows.next_if(|row| row.id == grant.id) else {
                if grant.required || extension {
                    return Err(denied.into());
                }
                continue;
            };
            if extension
                && (grant.provides.is_some()
                    || grant.extends.is_some()
                    || !grant.requires.is_empty())
                || row.name != grant.name
                || row.inject.iter().any(|key| !available.contains(key))
                || grant
                    .extends
                    .as_ref()
                    .is_some_and(|key| !available.contains(key))
                || extension
                    && (row.inject.is_empty()
                        || row.inject.iter().any(|key| !services.contains(key)))
                || grant
                    .provides
                    .as_ref()
                    .is_some_and(|key| !available.insert(key.clone()))
            {
                return Err(denied.into());
            }
            // Pass only the service handles in this registration's dependency
            // closure. Include backends mounted by extensions of a dependency.
            let mut keys = grant.requires.clone();
            keys.extend(row.inject.iter().cloned());
            keys.extend(grant.extends.iter().cloned());
            let native: Vec<_> = keys.intersection(&imports).cloned().collect();
            // Bundled providers can mount children using transitive JS dependencies.
            // Native imports and local extension grants never propagate this way.
            if !extension {
                for (key, _, deps) in sources.iter().rev() {
                    if keys.contains(*key) {
                        keys.extend(deps.difference(&imports).cloned());
                    }
                }
            }
            // Extensions mutate an existing service. Only its registered owner
            // can publish the handle, even when a child provides extra services.
            let providers: BTreeMap<_, _> = sources
                .iter()
                .filter(|(key, _, _)| keys.contains(*key))
                .map(|(key, id, _)| (*key, *id))
                .collect();
            bindings.insert(
                row.id.clone(),
                json!({"providers":providers,"native":native,"export":grant.provides,"local":extension}),
            );
            if let Some(key) = grant.provides.as_ref() {
                sources.push((key, &row.id, keys));
            } else if let Some(target) = &grant.extends {
                if let Some((_, _, deps)) = sources.iter_mut().find(|(key, _, _)| *key == target) {
                    deps.extend(keys);
                }
            }
            let mut reuse = false;
            for lease in self.0.values() {
                if let Some(old) = lease.entries.iter().find(|old| old.id == row.id) {
                    if private
                        || lease.private
                        || !lease.ready
                        || old != row
                        || lease.bindings[&row.id] != bindings[&row.id]
                    {
                        return Err(io::Error::other(format!(
                            "registration changed or pending: {}",
                            row.id
                        )));
                    }
                    reuse = true;
                }
            }
            if !reuse {
                mount.push(&row.id);
            }
        }
        if rows.next().is_some() || !services.is_subset(&available) {
            return Err(denied.into());
        }
        let result = json!({"mount":mount,"verify":available,"bindings":bindings});
        self.0.insert(
            token,
            Lease {
                entries,
                bindings,
                ready: false,
                bridge,
                private,
            },
        );
        Ok(result)
    }
    pub fn ready(&mut self, token: &str) -> io::Result<Value> {
        let lease = self
            .0
            .get_mut(token)
            .filter(|lease| !lease.ready)
            .ok_or(io::ErrorKind::PermissionDenied)?;
        lease.ready = true;
        Ok(Value::Null)
    }
    pub fn release(&mut self, token: &str) -> Value {
        let Some(lease) = self.0.remove(token) else {
            return json!([]);
        };
        let unload: Vec<_> = lease
            .entries
            .into_iter()
            .rev()
            .filter(|row| {
                !self
                    .0
                    .values()
                    .any(|other| other.entries.iter().any(|live| live.id == row.id))
            })
            .map(|row| row.id)
            .collect();
        json!(unload)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn plan(token: &str) -> Value {
        json!({"token":token,"imports":[],"services":["api"],"grants":[
            {"id":"a","name":"first","provides":"base","required":true},
            {"id":"b","name":"second","provides":"api","required":true},
            {"id":"c","name":"extra","extends":"api"}]})
    }
    fn rows() -> Value {
        json!([{"id":"a","name":"first","inject":[],"digest":"1"},
            {"id":"b","name":"second","inject":["base"],"digest":"2"}])
    }
    #[test]
    fn private_inputs_cannot_cross_leases_or_claim_the_callback_channel() {
        let mut leases = Leases::default();
        let mut view = plan("one");
        view["projected"] = json!(["loader"]);
        leases.bind(&view, rows()).unwrap();
        leases.ready("one").unwrap();
        assert!(leases.bind(&plan("two"), rows()).is_err());
        let mut bridge = plan("bridge");
        bridge["grants"] = json!([]);
        bridge["imports"] = json!(["sessions"]);
        bridge["services"] = json!([]);
        leases.bind(&bridge, json!([])).unwrap();
        assert_eq!(leases.release("one"), json!(["b", "a"]));
        view["imports"] = json!(["sessions"]);
        leases.release("bridge");
        assert!(leases.bind(&view, rows()).is_err());
    }

    #[test]
    fn only_the_last_owner_unloads_in_reverse_order() {
        let mut leases = Leases::default();
        assert_eq!(
            leases.bind(&plan("one"), rows()).unwrap()["mount"],
            json!(["a", "b"])
        );
        assert!(leases.bind(&plan("two"), rows()).is_err());
        leases.ready("one").unwrap();
        assert_eq!(
            leases.bind(&plan("two"), rows()).unwrap()["mount"],
            json!([])
        );
        leases.ready("two").unwrap();
        assert_eq!(leases.release("one"), json!([]));
        assert_eq!(leases.release("two"), json!(["b", "a"]));
        assert_eq!(leases.release("two"), json!([]));
    }
    #[test]
    fn only_bound_services_reach_each_frame() {
        let mut leases = Leases::default();
        let mut input = plan("one");
        input["imports"] = json!(["sessions", "agents"]);
        input["grants"][1]["requires"] = json!(["agents"]);
        let reply = leases.bind(&input, rows()).unwrap();
        assert_eq!(
            reply["bindings"]["a"],
            json!({"providers":{},"native":[],"export":"base","local":false})
        );
        assert_eq!(
            reply["bindings"]["b"],
            json!({"providers":{"base":"a"},"native":["agents"],"export":"api","local":false})
        );
        leases.ready("one").unwrap();
        assert!(leases.bind(&plan("two"), rows()).is_err());
        assert_eq!(leases.release("one"), json!(["b", "a"]));
    }
    #[test]
    fn local_extensions_cannot_publish_or_import_transitive_services() {
        let mut input = plan("one");
        input["extensions"] = json!([{"id":"local","name":"file:ext"}]);
        let mut metadata = rows();
        metadata
            .as_array_mut()
            .unwrap()
            .push(json!({"id":"local","name":"file:ext","inject":["api","base"],"digest":"3"}));
        let mut leases = Leases::default();
        assert!(leases.bind(&input, metadata.clone()).is_err());
        metadata[2]["inject"] = json!(["api"]);
        input["extensions"][0]["provides"] = json!("sessions");
        assert!(leases.bind(&input, metadata.clone()).is_err());
        input["extensions"][0]
            .as_object_mut()
            .unwrap()
            .remove("provides");
        let bound = leases.bind(&input, metadata).unwrap();
        assert_eq!(
            bound["bindings"]["local"],
            json!({
                "providers":{"api":"b"},"native":[],"export":null,"local":true
            })
        );
    }
    #[test]
    fn failed_bind_never_borrows_another_owners_grants() {
        let mut leases = Leases::default();
        leases.bind(&plan("one"), rows()).unwrap();
        leases.ready("one").unwrap();
        for (field, value) in [
            ("digest", json!("changed")),
            ("name", json!("other")),
            ("inject", json!(["sessions"])),
        ] {
            let mut changed = rows();
            changed[1][field] = value;
            assert!(leases.bind(&plan("two"), changed).is_err());
        }
        let mut missing = plan("two");
        missing["grants"].as_array_mut().unwrap().remove(0);
        assert!(leases.bind(&missing, json!([rows()[1]])).is_err());
        assert_eq!(leases.release("one"), json!(["b", "a"]));
    }
}
