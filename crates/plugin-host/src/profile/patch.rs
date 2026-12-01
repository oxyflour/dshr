use std::collections::HashMap;
use std::fmt::Write;
use std::io;
use std::path::Path;

use serde_json::{Map, Value};

use super::yaml::Order;
use super::{invalid, yaml};

#[derive(Default)]
pub(super) struct EntryTree {
    root: Vec<usize>,
    rows: Vec<Row>,
    by_id: HashMap<String, usize>,
    warnings: Vec<String>,
}

struct Row {
    fields: Map<String, Value>,
    children: Option<Vec<usize>>,
    depth: usize,
    config_order: Order,
}

impl EntryTree {
    pub(super) fn apply(&mut self, file: &Path, patches: Vec<(Value, Order)>) -> io::Result<()> {
        for (index, (patch, mut order)) in patches.into_iter().enumerate() {
            let Value::Object(mut patch) = patch else {
                return Err(invalid(
                    file,
                    format!("patch {} must be a mapping", index + 1),
                ));
            };
            let id = patch.remove("id");
            let id = id
                .as_ref()
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty());
            let target = id.and_then(|id| self.by_id.get(id).copied());
            let name = patch.remove("name");
            let warning = match (patch.remove("insert"), id, target) {
                (None | Some(Value::Null), None, _) => "patch requires an id".to_owned(),
                (None | Some(Value::Null), Some(id), None) => {
                    format!("patch entry {id:?} not found")
                }
                (None | Some(Value::Null), Some(id), Some(target)) => {
                    let row = &mut self.rows[target];
                    if name.as_ref().and_then(Value::as_str).is_some_and(|name| {
                        !name.is_empty()
                            && row.fields.get("name").and_then(Value::as_str) != Some(name)
                    }) {
                        format!("patch name mismatch for {id:?}")
                    } else {
                        if patch.contains_key("config") {
                            row.children = None;
                            row.config_order = order.take_field("config");
                        }
                        row.fields.extend(patch);
                        continue;
                    }
                }
                (Some(Value::Array(rows)), None, _) => {
                    let inserted =
                        self.insert_rows(file, rows, order.take_field("insert"), 0, true)?;
                    self.root.extend(inserted);
                    continue;
                }
                (Some(Value::Array(_)), Some(id), None) => {
                    format!("insert target {id:?} not found")
                }
                (Some(Value::Array(rows)), Some(id), Some(target)) => {
                    if self.rows[target]
                        .fields
                        .get("group")
                        .and_then(Value::as_bool)
                        != Some(true)
                    {
                        format!("insert target {id:?} is not a group")
                    } else {
                        self.insert_into_group(file, target, rows, order.take_field("insert"))?;
                        continue;
                    }
                }
                _ => {
                    return Err(invalid(
                        file,
                        format!("patch {} insert must be an array", index + 1),
                    ));
                }
            };
            self.warnings
                .push(format!("{} patch {}: {warning}", file.display(), index + 1));
        }
        Ok(())
    }

    fn insert_into_group(
        &mut self,
        file: &Path,
        target: usize,
        entries: Vec<Value>,
        order: Order,
    ) -> io::Result<()> {
        let row = &mut self.rows[target];
        let depth = row.depth + 1;
        let config_order = std::mem::take(&mut row.config_order);
        let mut children = match (row.children.take(), row.fields.remove("config")) {
            (Some(children), _) => children,
            (None, Some(Value::Array(existing))) => {
                self.insert_rows(file, existing, config_order, depth, false)?
            }
            _ => Vec::new(),
        };
        children.extend(self.insert_rows(file, entries, order, depth, true)?);
        self.rows[target].children = Some(children);
        Ok(())
    }

    fn insert_rows(
        &mut self,
        file: &Path,
        entries: Vec<Value>,
        order: Order,
        depth: usize,
        index: bool,
    ) -> io::Result<Vec<usize>> {
        if depth > yaml::MAX_DEPTH {
            return Err(invalid(file, "plugin group nesting is too deep"));
        }
        let mut inserted = Vec::with_capacity(entries.len());
        for (entry, mut order) in order.items(entries) {
            let Value::Object(mut fields) = entry else {
                return Err(invalid(file, "inserted plugin entries must be mappings"));
            };
            if index && let Some(Value::String(name)) = fields.get_mut("name") {
                let path = Path::new(name);
                if path.is_absolute() || name.starts_with("./") || name.starts_with("../") {
                    *name = file_url(&file.with_file_name(path))?;
                }
            }
            let slot = self.rows.len();
            if index
                && let Some(id) = fields
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty())
            {
                self.by_id.insert(id.to_owned(), slot);
            }
            self.rows.push(Row {
                fields,
                children: None,
                depth,
                config_order: order.take_field("config"),
            });
            let row = &mut self.rows[slot];
            if row.fields.get("group").and_then(Value::as_bool) == Some(true)
                && row.fields.get("config").is_some_and(Value::is_array)
                && let Some(Value::Array(children)) = row.fields.remove("config")
            {
                let config_order = std::mem::take(&mut row.config_order);
                let children = self.insert_rows(file, children, config_order, depth + 1, index)?;
                self.rows[slot].children = Some(children);
            }
            inserted.push(slot);
        }
        Ok(inserted)
    }

    pub(super) fn finish(self) -> (Vec<Value>, Vec<String>, Option<Vec<String>>) {
        fn serialize(rows: &[Row], index: usize) -> Value {
            let row = &rows[index];
            let mut fields = row.fields.clone();
            if let Some(children) = &row.children {
                fields.insert(
                    "config".to_owned(),
                    Value::Array(
                        children
                            .iter()
                            .map(|child| serialize(rows, *child))
                            .collect(),
                    ),
                );
            }
            Value::Object(fields)
        }
        let entries = self
            .root
            .iter()
            .map(|index| serialize(&self.rows, *index))
            .collect();
        let preset_order = self
            .root
            .iter()
            .rev()
            .map(|index| &self.rows[*index])
            .find(|row| row.fields.get("id").and_then(Value::as_str) == Some("permission"))
            .and_then(|row| row.config_order.field("presets"))
            .and_then(Order::keys)
            .map(<[String]>::to_vec);
        (entries, self.warnings, preset_order)
    }
}

fn file_url(path: &Path) -> io::Result<String> {
    let absolute = std::path::absolute(path)?;
    let path = absolute
        .to_str()
        .ok_or_else(|| invalid(&absolute, "plugin path must be Unicode"))?;
    #[cfg(windows)]
    let path = path.replace('\\', "/");
    #[cfg(windows)]
    let path = path.strip_prefix("//?/").unwrap_or(&path);
    let mut url = String::from("file://");
    #[cfg(windows)]
    let path = if let Some(path) = path
        .strip_prefix("//")
        .or_else(|| path.strip_prefix("UNC/"))
    {
        path
    } else {
        url.push('/');
        path
    };
    for byte in path.bytes() {
        if byte.is_ascii_graphic() && !b"\"#%<>?^`{}|\\".contains(&byte) {
            url.push(char::from(byte));
        } else {
            let _ = write!(url, "%{byte:02X}");
        }
    }
    Ok(url)
}
