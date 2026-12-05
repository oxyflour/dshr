use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::{collections::BTreeSet, env, fs::File};

use dshr_plugin_host::{
    DesktopProviderEnvironment, DesktopWebAuth, DesktopWebConfig, desktop_provider_environment,
    profile::{deepseek_api_key_env, local_builtin_overrides, parse_yaml_document},
};
use serde_json::Value;

const BUILTINS: &[(&str, &str)] = &[
    ("llm-deepseek", "@deepseek-ai/dsh-llm-deepseek-api-key"),
    ("credentials", "@deepseek-ai/dsh-credentials-local"),
];

pub(crate) const MODEL_ENDPOINT: &str = "DEEPSEEK_BASE_URL";

pub(crate) fn connection_environment(
    home: &Path,
    executable: Option<&Path>,
    key_ref: Option<&str>,
    need_base_url: bool,
) -> io::Result<DesktopProviderEnvironment> {
    if (key_ref.is_none() && !need_base_url)
        || !(home.join("profiles/desktop/.env").exists() || home.join(".env").exists())
    {
        return Ok(DesktopProviderEnvironment {
            key: None,
            base_url: None,
        });
    }
    let executable =
        executable.ok_or_else(|| invalid("读取桌面 .env 需要锁定版 DeepSeek Harness Desktop"))?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(desktop_provider_environment(executable, home, key_ref))
}

pub(crate) struct InteractiveConnection {
    pub(crate) adapter: Value,
    credentials: Option<PathBuf>,
}

impl InteractiveConnection {
    pub(crate) fn open(home: &Path) -> io::Result<Self> {
        let patched =
            local_builtin_overrides(&home.join("profiles/desktop/cordis.patch.yml"), BUILTINS)
                .map_err(|_| {
                    invalid("无法读取桌面的模型配置。请检查设置中的 DeepSeek API 配置。")
                })?;
        let entry = |(id, name): (&str, &str)| {
            patched
                .iter()
                .rev()
                .find(|entry| entry["id"] == id)
                .filter(|entry| entry["name"] == name)
        };
        let adapter_entry =
            entry(BUILTINS[0]).ok_or_else(|| invalid("桌面 DeepSeek API 模块已替换"))?;
        if !matches!(
            adapter_entry.get("disabled"),
            None | Some(Value::Null | Value::Bool(false))
        ) {
            return Err(invalid("桌面 DeepSeek API 模块未启用"));
        }
        let adapter = adapter_entry["config"].clone();
        if !adapter.is_null() && (!adapter.is_object() || adapter.get("__jsExpr").is_some()) {
            return Err(invalid("桌面 DeepSeek API 需要静态模型配置"));
        }
        let credentials = entry(BUILTINS[1])
            .filter(|entry| {
                matches!(
                    entry.get("disabled"),
                    None | Some(Value::Null | Value::Bool(false))
                )
            })
            .map(|entry| {
                if !entry["config"]["path"].is_null() {
                    return Err(invalid("桌面 Rust Core 需要官方配置目录内的凭据文件"));
                }
                Ok(home.join(".credentials.yaml"))
            })
            .transpose()?;
        Ok(Self {
            adapter,
            credentials,
        })
    }

    pub(crate) fn managed_key(&self, reference: &str) -> io::Result<Option<String>> {
        let Some(path) = self.credentials.as_deref() else {
            return Ok(None);
        };
        let file = match File::open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(invalid("无法读取桌面凭据文件")),
        };
        let mut text = String::new();
        file.take(8 * 1024 * 1024 + 1)
            .read_to_string(&mut text)
            .map_err(|_| invalid("无法读取桌面凭据文件"))?;
        if text
            .lines()
            .all(|line| line.trim().is_empty() || line.trim_start().starts_with('#'))
        {
            return Ok(None);
        }
        let document =
            parse_yaml_document(path, &text).map_err(|_| invalid("桌面凭据文件的格式无效"))?;
        if document
            .as_object()
            .is_some_and(|entries| entries.is_empty())
        {
            return Ok(None);
        }
        if document["version"] != 1 {
            return Err(invalid("桌面凭据文件的版本不受支持"));
        }
        match document.get("refs") {
            None | Some(Value::Null) => Ok(None),
            Some(Value::Object(refs)) => refs
                .get(reference)
                .map(|value| {
                    value
                        .as_str()
                        .map(str::to_owned)
                        .ok_or_else(|| invalid("桌面 API 密钥的格式无效"))
                })
                .transpose(),
            _ => Err(invalid("桌面凭据文件的格式无效")),
        }
    }

    pub(crate) fn explicit_key(&self, reference: &str) -> io::Result<Option<String>> {
        if let Some(key) = self.managed_key(reference)? {
            return Ok(Some(key));
        }
        match env::var(reference) {
            Ok(key) => Ok((!key.is_empty()).then_some(key)),
            Err(env::VarError::NotPresent) => Ok(None),
            Err(_) => Err(invalid("桌面 API 密钥环境变量必须使用有效的 Unicode")),
        }
    }
}

pub(crate) fn desktop_web_auth(
    home: Option<&Path>,
    web: Option<&DesktopWebConfig>,
) -> io::Result<DesktopWebAuth> {
    let mut auth = DesktopWebAuth::default();
    let Some(web) = web else { return Ok(auth) };
    let messages = web.uses_messages_search();
    let search_api = web.uses_search_api();
    let fetch_api = web.uses_fetch_api();
    if !messages && !search_api && !fetch_api {
        return Ok(auth);
    }
    const DEFAULT_REF: &str = "DEEPSEEK_API_KEY";
    const SEARCH_ENDPOINT: &str = "DEEPSEEK_SEARCH_BASE_URL";
    let managed = home.map(InteractiveConnection::open).transpose()?;
    let mut references = BTreeSet::new();
    if messages {
        let search = web.search.as_ref().expect("registered Messages search");
        let reference = search
            .get("apiKeyEnv")
            .map_or(Some(DEFAULT_REF), Value::as_str)
            .ok_or_else(|| invalid("桌面网页搜索的凭据引用格式无效"))?;
        references.insert(reference);
        if let Ok(base) = env::var(SEARCH_ENDPOINT) {
            auth.environment.insert(SEARCH_ENDPOINT.into(), base);
        }
    }
    if search_api || fetch_api {
        let api = web.api.as_ref().expect("registered Web API");
        let mut uses_model_key = false;
        for (active, base, reference, billing) in [
            (
                search_api,
                "searchBaseURL",
                "searchApiKeyEnv",
                "searchBilling",
            ),
            (fetch_api, "fetchBaseURL", "fetchApiKeyEnv", "fetchBilling"),
        ] {
            if !active {
                continue;
            }
            let reference = api[reference].as_str().filter(|value| !value.is_empty());
            if reference.is_some() || api[base].as_str().is_some_and(|value| !value.is_empty()) {
                references.insert(reference.unwrap_or(DEFAULT_REF));
            } else if api[billing] != "account" {
                uses_model_key = true;
            }
        }
        if uses_model_key {
            if let Some(model) = &managed {
                references.insert(deepseek_api_key_env(&model.adapter)?);
                // These are the only model fields used to select the Web API origin and key reference.
                auth.official_route = Some(Value::Object(
                    ["baseURL", "apiKeyEnv"]
                        .into_iter()
                        .filter_map(|key| {
                            model
                                .adapter
                                .get(key)
                                .cloned()
                                .map(|value| (key.to_owned(), value))
                        })
                        .collect(),
                ));
                if let Ok(base) = env::var(MODEL_ENDPOINT) {
                    auth.environment.insert(MODEL_ENDPOINT.into(), base);
                }
            } else {
                references.insert(DEFAULT_REF);
            }
        }
    }
    for reference in references {
        if reference.is_empty()
            || [MODEL_ENDPOINT, SEARCH_ENDPOINT].contains(&reference)
            || reference.contains(['=', '\0'])
        {
            return Err(invalid("桌面网页工具的凭据引用格式无效"));
        }
        let stored = managed
            .as_ref()
            .map(|connection| connection.managed_key(reference))
            .transpose()?
            .flatten();
        if let Some(key) = stored.or_else(|| env::var(reference).ok()) {
            auth.environment.insert(reference.to_owned(), key);
        }
    }
    Ok(auth)
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
