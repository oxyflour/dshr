//! Compose locked DSH configuration before loading any plugin implementation.

mod patch;
mod yaml;

use std::fmt::Display;
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::Value;

use patch::EntryTree;

pub(crate) const DSH_VERSION: &str = "0.2.2-rc.5";
pub(crate) const DSH_03: &str = "0.3.0-rc.1";

pub(crate) fn supported_pair(hello: &Value) -> bool {
    matches!(
        (hello["dsh"].as_str(), hello["cordis"].as_str()),
        (Some(DSH_VERSION), Some("4.1.0")) | (Some(DSH_03), Some("4.2.0"))
    )
}
pub const SESSION_REFERENCE_PLUGIN: (&str, &str) =
    ("session-reference", "@deepseek-ai/dsh-session-reference");
const BASE: &str = "@deepseek-ai/dsh-base";
const HEADLESS: &str = "@deepseek-ai/dsh-headless";
const PATCH_FILE: &str = "cordis.patch.yml";

/// Decode a bounded, single YAML document without JavaScript expression tags.
pub fn parse_yaml_document(path: &Path, source: &str) -> io::Result<Value> {
    if source.len() as u64 > yaml::MAX_FILE_BYTES {
        return Err(invalid(path, "YAML document is too large"));
    }
    yaml::document(path, source, false)
}
const LEGACY_HEADLESS: [&str; 3] = [BASE, "@deepseek-ai/dsh-web-app", HEADLESS];
const RETIRED: [&str; 2] = [
    "@deepseek-ai/dsh-experimental-schedule-bundle",
    "@deepseek-ai/dsh-experimental-agent-team-profile",
];

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfilePlan {
    pub profile: String,
    pub upstream_version: &'static str,
    pub directory: Option<PathBuf>,
    pub bundles: Vec<Bundle>,
    pub entries: Vec<Value>,
    pub warnings: Vec<String>,
    #[serde(skip)]
    permission_preset_order: Option<Vec<String>>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Bundle {
    pub package: String,
    pub version: String,
    pub patch_files: Vec<PathBuf>,
}

impl ProfilePlan {
    /// Compose the pinned distribution's patch files in manifest order.
    /// Expressions remain inert, as for file-backed profile inspection.
    pub fn bundle_entries<'a>(
        patches: impl IntoIterator<Item = (&'a Path, &'a str)>,
    ) -> io::Result<Vec<Value>> {
        let mut tree = EntryTree::default();
        for (path, text) in patches {
            tree.apply(path, yaml::parse(path, text)?)?;
        }
        Ok(tree.finish().0)
    }

    pub fn desktop_builtins(home: &Path, entries: Vec<Value>) -> io::Result<Self> {
        Ok(Self {
            profile: "desktop".into(),
            upstream_version: DSH_03,
            directory: Some(home.join("profiles/desktop")),
            bundles: Vec::new(),
            entries: desktop_builtin_overrides(home, entries)?,
            warnings: Vec::new(),
            permission_preset_order: None,
        })
    }

    pub fn permission_preset_order(&self) -> Option<&[String]> {
        self.permission_preset_order.as_deref()
    }

    /// Check whether Headless must let Cordis load or resolve plugin entries.
    pub fn requires_headless_cordis(
        &self,
        installation: &Path,
        directory: &Path,
    ) -> io::Result<bool> {
        let root = directory.join("cordis.yml");
        let contents = read_text(&root)?;
        // The standard root is empty. A custom root can affect the final
        // composition in ways the bundle-and-patch plan cannot resolve.
        if !matches!(yaml::document(&root, &contents, true), Ok(Value::Array(entries)) if entries.is_empty())
        {
            return Ok(true);
        }
        let stock = resolve(installation, None, "headless", &[], true)?;
        Ok(self
            .entries
            .iter()
            .filter(|entry| entry["disabled"] != true)
            .any(|entry| {
                !stock
                    .entries
                    .iter()
                    .any(|default| same_headless_entry(entry, default))
            }))
    }

    /// Read a configured top-level entry supported by the session host.
    pub fn enabled_config(&self, id: &str, package: &str) -> io::Result<&Value> {
        let context = self
            .directory
            .as_deref()
            .unwrap_or_else(|| Path::new(&self.profile));
        let entry = self
            .entries
            .iter()
            .rev()
            .find(|entry| entry["id"] == id)
            .ok_or_else(|| invalid(context, format!("profile has no {id} entry")))?;
        if entry["name"] != package || entry["group"] == true {
            return Err(invalid(context, format!("{id} must use {package}")));
        }
        match &entry["disabled"] {
            Value::Null | Value::Bool(false) => {}
            Value::Bool(true) => return Err(invalid(context, format!("{id} is disabled"))),
            _ => {
                return Err(invalid(
                    context,
                    format!("{id} needs runtime evaluation of disabled"),
                ));
            }
        }
        for field in ["inject", "intercept", "isolate"] {
            if !entry[field].is_null() {
                return Err(invalid(
                    context,
                    format!("the session host does not support {id}.{field} overrides"),
                ));
            }
        }
        Ok(&entry["config"])
    }
}

fn same_headless_entry(entry: &Value, default: &Value) -> bool {
    fn disabled(entry: &Value) -> Option<&Value> {
        entry
            .get("disabled")
            .filter(|value| !value.is_null() && **value != false)
    }
    // Rust handles ordinary plugin configuration on its native and dedicated
    // paths. Changes to identity, activation or scope need Cordis composition.
    disabled(entry) == disabled(default)
        && ["id", "name", "group", "inject", "intercept", "isolate"]
            .iter()
            .all(|&field| entry[field] == default[field])
        && (entry["group"] != true || entry["config"] == default["config"])
}

/// Read a profile over an empty root, without editing the installation or DSH home.
pub fn deepseek_api_key_env(adapter: &Value) -> io::Result<&str> {
    let Some(reference) = adapter.get("apiKeyEnv") else {
        return Ok("DEEPSEEK_API_KEY");
    };
    if let Some(reference) = reference.as_str() {
        let mut bytes = reference.bytes();
        if bytes
            .next()
            .is_some_and(|first| first.is_ascii_alphabetic() || first == b'_')
            && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        {
            return Ok(reference);
        }
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidInput,
        "llm-deepseek.apiKeyEnv must be a literal environment variable name",
    ))
}

/// Prove that all edits are literal config changes on unrelated bundled leaves.
/// This is only a registration check. It never authorizes a plugin operation.
pub fn unrelated_config_only(
    path: &Path,
    bytes: &[u8],
    bundled: &[Value],
    required: &[(&str, &str)],
) -> io::Result<bool> {
    let patches = yaml::parse(path, std::str::from_utf8(bytes).map_err(io::Error::other)?)?;
    Ok(patches.iter().all(|(patch, _)| {
        let Some(id) = patch["id"].as_str() else { return false };
        patch.as_object().is_some_and(|fields| fields.len() == 2)
            && patch["config"].is_object()
            && !crate::tools::contains_expression(patch)
            && !required.iter().any(|(service, _)| *service == id)
            && bundled.iter().any(|entry| {
                entry["id"] == id && entry["group"] != true && entry["name"].is_string()
            })
    }))
}

/// Only accept the manager's literal server map. Any other profile edit
/// requires resolving plugin activation and dependencies again.
pub fn desktop_mcp_only_patch(path: &Path, bytes: &[u8]) -> io::Result<Option<bool>> {
    let text = std::str::from_utf8(bytes).map_err(io::Error::other)?;
    let patches = yaml::parse(path, text)?;
    let [(patch, _)] = patches.as_slice() else { return Ok(None) };
    let Some(servers) = patch["config"]["servers"].as_object() else { return Ok(None) };
    if patch != &serde_json::json!({
        "id":"mcp-manager", "name":"@deepseek-ai/dsh-mcp-manager",
        "config":{"servers":servers}
    }) || crate::tools::contains_expression(patch) {
        return Ok(None);
    }
    Ok(Some(servers.values().any(|server| server["enabled"] != false)))
}

#[test]
fn manager_only_patch_excludes_activation_and_other_plugins() -> io::Result<()> {
    let path = Path::new("cordis.patch.yml");
    let entry = "- id: mcp-manager\n  name: '@deepseek-ai/dsh-mcp-manager'\n  config:\n    servers:\n      local: {enabled: false}\n";
    let parse = |text: &str| desktop_mcp_only_patch(path, text.as_bytes());
    assert_eq!(parse(entry)?, Some(false));
    assert_eq!(parse(&entry.replace("false", "true"))?, Some(true));
    for suffix in ["  disabled: true\n", "- id: tool-schedule\n  disabled: true\n"] {
        assert_eq!(parse(&format!("{entry}{suffix}"))?, None);
    }
    assert_eq!(parse(&entry.replace("false", "!!js process.platform"))?, None);
    Ok(())
}

/// Apply the editable profile layer to the named built-ins with empty upstream configuration.
pub fn local_builtin_overrides(path: &Path, builtins: &[(&str, &str)]) -> io::Result<Vec<Value>> {
    let entries: Vec<_> = builtins
        .iter()
        .map(|(id, name)| serde_json::json!({"id": id, "name": name}))
        .collect();
    local_builtin_entries(path, entries)
}

/// Resolve the locally editable layers for Desktop's built-in entries in launch order.
fn desktop_builtin_overrides(home: &Path, entries: Vec<Value>) -> io::Result<Vec<Value>> {
    let mut tree = builtin_entry_tree(&home.join(PATCH_FILE), entries)?;
    apply_file(
        &mut tree,
        &home.join("profiles/desktop").join(PATCH_FILE),
        true,
    )?;
    apply_file(&mut tree, &home.join(PATCH_FILE), true)?;
    Ok(tree.finish().0)
}

pub fn active_builtin_override<'a>(
    entries: &'a [Value],
    (id, package): (&str, &str),
) -> Option<&'a Value> {
    entries
        .iter()
        .rev()
        .find(|entry| entry["id"] == id)
        .filter(|entry| entry["name"] == package && entry["disabled"] != true)
}

pub(crate) fn local_builtin_entries(path: &Path, entries: Vec<Value>) -> io::Result<Vec<Value>> {
    let mut tree = builtin_entry_tree(path, entries)?;
    apply_file(&mut tree, path, true)?;
    let (entries, _, _) = tree.finish();
    Ok(entries)
}

fn builtin_entry_tree(path: &Path, entries: Vec<Value>) -> io::Result<EntryTree> {
    let mut tree = EntryTree::default();
    tree.apply(
        path,
        vec![(serde_json::json!({"insert": entries}), yaml::Order::Empty)],
    )?;
    Ok(tree)
}

pub fn resolve(
    installation: &Path,
    home: Option<&Path>,
    name: &str,
    overlays: &[PathBuf],
    defaults_only: bool,
) -> io::Result<ProfilePlan> {
    if !package_part(name) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid DSH profile name",
        ));
    }
    let installation = std::path::absolute(installation)?;
    let dsh = installation.join("node_modules/@deepseek-ai/dsh");
    let path = dsh.join("package.json");
    let manifest = read_manifest(&path)?;
    let upstream_version = match manifest["version"].as_str() {
        Some(DSH_03) => DSH_03,
        _ => DSH_VERSION,
    };
    require_version(&manifest, &path, "@deepseek-ai/dsh", Some(upstream_version))?;
    let home = home.map(std::path::absolute).transpose()?;
    let directory = home.as_ref().map(|path| path.join("profiles").join(name));
    let bundle_names = select_bundles(name, directory.as_deref())?;
    let mut tree = EntryTree::default();
    let mut bundles = Vec::with_capacity(bundle_names.len());
    let mut warnings = Vec::new();
    for name in bundle_names {
        let path = find_manifest(&dsh, directory.as_deref(), &name)?;
        let manifest = read_manifest(&path)?;
        let expected = (path.starts_with(&installation) && name.starts_with("@deepseek-ai/dsh-")
            || [BASE, HEADLESS].contains(&name.as_str()))
        .then_some(upstream_version);
        let version = require_version(&manifest, &path, &name, expected)?.to_owned();
        if !platform_supported(&manifest, &path)? {
            warnings.push(format!(
                "bundle {name:?} does not support this Host platform"
            ));
            continue;
        }
        let patch_files = bundle_files(&manifest, &path)?;
        for file in &patch_files {
            apply_file(&mut tree, file, false)?;
        }
        bundles.push(Bundle {
            package: name,
            version,
            patch_files,
        });
    }
    if !defaults_only {
        if let Some(path) = &directory {
            apply_file(&mut tree, &path.join(PATCH_FILE), true)?;
        }
        if let Some(path) = &home {
            apply_file(&mut tree, &path.join(PATCH_FILE), true)?;
        }
        for path in overlays {
            apply_file(&mut tree, &std::path::absolute(path)?, false)?;
        }
    }
    let (entries, patch_warnings, permission_preset_order) = tree.finish();
    warnings.extend(patch_warnings);
    Ok(ProfilePlan {
        profile: name.to_owned(),
        upstream_version,
        directory,
        bundles,
        entries,
        warnings,
        permission_preset_order,
    })
}

fn select_bundles(name: &str, directory: Option<&Path>) -> io::Result<Vec<String>> {
    if let Some(directory) = directory {
        let path = directory.join("package.json");
        match read_manifest(&path) {
            Ok(manifest) => {
                let mut bundles = manifest
                    .pointer("/dsh/profile/bundles")
                    .map(|names| {
                        names
                            .as_array()
                            .filter(|names| {
                                names
                                    .iter()
                                    .all(|name| name.as_str().is_some_and(package_name))
                            })
                            .ok_or_else(|| {
                                invalid(
                                    &path,
                                    "dsh.profile.bundles must be an array of npm package names",
                                )
                            })
                            .map(|names| {
                                names
                                    .iter()
                                    .filter_map(Value::as_str)
                                    .map(str::to_owned)
                                    .collect::<Vec<_>>()
                            })
                    })
                    .transpose()?
                    .unwrap_or_default();
                if name == "headless" && bundles == LEGACY_HEADLESS {
                    bundles.remove(1);
                }
                bundles.retain(|name| !RETIRED.contains(&name.as_str()));
                return Ok(bundles);
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    let bundles: &[&str] = match name {
        "base" => &[BASE],
        "headless" => &[BASE, HEADLESS],
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("cannot find manifest for DSH profile {name:?}"),
            ));
        }
    };
    Ok(bundles.iter().map(|name| (*name).to_owned()).collect())
}

fn package_part(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
}

fn package_name(name: &str) -> bool {
    if let Some(scoped) = name.strip_prefix('@') {
        return scoped
            .split_once('/')
            .is_some_and(|(scope, name)| package_part(scope) && package_part(name));
    }
    package_part(name)
}

fn find_manifest(installation: &Path, profile: Option<&Path>, name: &str) -> io::Result<PathBuf> {
    for directory in [Some(installation), profile].into_iter().flatten() {
        for anchor in directory
            .ancestors()
            .filter(|path| path.file_name() != Some("node_modules".as_ref()))
        {
            let manifest = anchor.join("node_modules").join(name).join("package.json");
            match manifest.try_exists() {
                Ok(true) => return Ok(manifest),
                Ok(false) => {}
                Err(error) => return Err(at_path(&manifest, error)),
            }
        }
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        format!(
            "cannot resolve DSH bundle {name:?} from {} or the profile",
            installation.display()
        ),
    ))
}

pub(crate) fn read_manifest(path: &Path) -> io::Result<Value> {
    let text = read_text(path)?;
    let manifest: Value = serde_json::from_str(text.trim_start_matches('\u{feff}'))
        .map_err(|error| invalid(path, error))?;
    if !manifest.is_object() {
        return Err(invalid(path, "expected a package manifest object"));
    }
    Ok(manifest)
}

pub(crate) fn require_version<'a>(
    manifest: &'a Value,
    path: &Path,
    name: &str,
    expected: Option<&str>,
) -> io::Result<&'a str> {
    if manifest["name"] != name {
        return Err(invalid(path, format!("expected package {name:?}")));
    }
    let version = manifest["version"]
        .as_str()
        .filter(|version| !version.is_empty())
        .ok_or_else(|| invalid(path, "missing package version"))?;
    if let Some(expected) = expected
        && version != expected
    {
        return Err(invalid(
            path,
            format!("{name} is {version}, expected locked version {expected}"),
        ));
    }
    Ok(version)
}

fn platform_supported(manifest: &Value, path: &Path) -> io::Result<bool> {
    let Some(platforms) = manifest.pointer("/dsh/bundle/platforms") else {
        return Ok(true);
    };
    let known = [
        "aix", "android", "darwin", "freebsd", "haiku", "linux", "openbsd", "sunos", "win32",
        "cygwin", "netbsd", "wsl",
    ];
    let platforms = platforms
        .as_array()
        .filter(|platforms| {
            !platforms.is_empty()
                && platforms
                    .iter()
                    .all(|item| item.as_str().is_some_and(|item| known.contains(&item)))
        })
        .ok_or_else(|| {
            invalid(
                path,
                "dsh.bundle.platforms must list supported Node platform names",
            )
        })?;
    let platform = match std::env::consts::OS {
        "windows" => "win32",
        "macos" => "darwin",
        "illumos" | "solaris" => "sunos",
        os => os,
    };
    let is_wsl = platform == "linux"
        && std::fs::read_to_string("/proc/sys/kernel/osrelease")
            .is_ok_and(|release| release.to_ascii_lowercase().contains("microsoft"));
    Ok(platforms
        .iter()
        .any(|item| item == platform || item == "wsl" && is_wsl))
}

fn bundle_files(manifest: &Value, path: &Path) -> io::Result<Vec<PathBuf>> {
    let declaration = manifest.pointer("/dsh/bundle/patch");
    let files = match declaration {
        Some(Value::String(file)) => vec![file.as_str()],
        Some(Value::Array(files)) if files.iter().all(Value::is_string) => {
            files.iter().filter_map(Value::as_str).collect()
        }
        _ => {
            return Err(invalid(
                path,
                "dsh.bundle.patch must be a path or an array of paths",
            ));
        }
    };
    let directory = path
        .parent()
        .ok_or_else(|| invalid(path, "bundle directory is missing"))?;
    files
        .into_iter()
        .map(|file| {
            let file = Path::new(file);
            if file.as_os_str().is_empty() || file.has_root() {
                return Err(invalid(
                    path,
                    "bundle patch paths must be relative to the manifest",
                ));
            }
            Ok(directory.join(file))
        })
        .collect()
}

fn apply_file(tree: &mut EntryTree, path: &Path, optional: bool) -> io::Result<()> {
    match read_text(path) {
        Ok(contents) => tree.apply(path, yaml::parse(path, &contents)?),
        Err(error) if optional && error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn read_text(path: &Path) -> io::Result<String> {
    let mut contents = String::new();
    File::open(path)
        .map_err(|error| at_path(path, error))?
        .take(yaml::MAX_FILE_BYTES + 1)
        .read_to_string(&mut contents)
        .map_err(|error| at_path(path, error))?;
    if contents.len() as u64 > yaml::MAX_FILE_BYTES {
        return Err(invalid(path, "file exceeds the profile size limit"));
    }
    Ok(contents)
}

fn at_path(path: &Path, error: io::Error) -> io::Error {
    io::Error::new(error.kind(), format!("{}: {error}", path.display()))
}

fn invalid(path: &Path, error: impl Display) -> io::Error {
    at_path(
        path,
        io::Error::new(io::ErrorKind::InvalidData, error.to_string()),
    )
}
