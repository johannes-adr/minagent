//! Configuration, each thing in one place:
//!
//! - **Secrets** (provider API keys, `AGENT_SECRET_<NAME>`) only in `.env` or the process
//!   environment. Settings refer to them by variable name, never contain them.
//! - **Settings** in `settings.json` (edited on the web UI's settings page): the named
//!   `connections` (see [`crate::connections`]) and the [`SETTINGS`] below. A variable of the
//!   environment may override a single setting, which is useful in Docker; the environment wins
//!   over the file.
//! - **Per-agent settings** only in `agents/<name>/AGENT.md` (see [`crate::agents`]).
//! - **State** the program writes itself (devices, webhooks, login, schedules, sessions) in the
//!   data directory (see [`Paths`]).
//!
//! [`SETTINGS`] is the single source of truth: it drives [`Config`], the settings page
//! ([`Config::entries`]) and the generated `.env.example` and `settings.example.json`.
//! Values from `.env` and `settings.json` are not put into the process environment, so child
//! processes don't inherit them.

use crate::connections::{self, Access, Connection, Connections, Edit, Key, Kind, ModelRef};
use crate::envfile;
#[cfg(feature = "javascript")]
use crate::tools::execute_javascript::{Secret, Settings};
use rig_core::DynModel;
use rig_core::operation::Completion;
use rig_core::providers::anthropic::{self, AnthropicConfig};
use rig_core::providers::ollama::{self, OllamaConfig};
use rig_core::providers::openai::{self, OpenAIConfig, Route};
use rig_core::serde_json::{self, Map, Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// The settings file's name; `AGENT_SETTINGS` may name another path.
pub const FILE: &str = "settings.json";

/// Prefix of the variables that define `execute_javascript` secrets.
#[cfg(feature = "javascript")]
const SECRET_PREFIX: &str = "AGENT_SECRET_";

/// Where the program's files are: the settings file, `.env` next to it, and the data
/// directory (`data/` next to it unless `AGENT_DATA` names another).
#[derive(Clone, Debug, PartialEq)]
pub struct Paths {
    pub settings: PathBuf,
    pub env: PathBuf,
    pub data: PathBuf,
}

impl Paths {
    /// `settings.json` in the working directory unless `AGENT_SETTINGS` says otherwise, and
    /// `AGENT_DATA` for the data directory.
    pub fn from_env() -> Self {
        let settings = std::env::var_os("AGENT_SETTINGS").map_or_else(|| FILE.into(), PathBuf::from);
        let mut paths = Self::for_settings(&settings);
        if let Some(data) = std::env::var_os("AGENT_DATA").filter(|d| !d.is_empty()) {
            paths.data = data.into();
        }
        paths
    }

    /// The files around a settings file: `.env` and `data/` next to it.
    pub fn for_settings(settings: &Path) -> Self {
        let root = settings.parent().unwrap_or(Path::new(""));
        Self { settings: settings.to_owned(), env: root.join(".env"), data: root.join("data") }
    }

    /// The files of a project in `dir`.
    #[cfg(test)]
    pub fn in_dir(dir: &Path) -> Self {
        Self::for_settings(&dir.join(FILE))
    }

    /// The directory of the settings file.
    pub fn root(&self) -> &Path {
        self.settings.parent().unwrap_or(Path::new(""))
    }

    pub fn devices(&self) -> PathBuf {
        self.data.join(crate::devices::FILE)
    }

    pub fn hooks(&self) -> PathBuf {
        self.data.join(crate::hooks::FILE)
    }

    pub fn auth(&self) -> PathBuf {
        self.data.join(crate::frontend::auth::FILE)
    }

    pub fn sessions(&self) -> PathBuf {
        self.data.join(crate::sessions::DIR)
    }

    #[cfg(feature = "javascript")]
    pub fn schedules(&self) -> PathBuf {
        self.data.join(crate::schedules::DIR)
    }
}

/// One setting of `settings.json`.
pub struct Setting {
    /// Its place in the file: `timezone`, or `talk.idle_minutes` for `{"talk": {"idle_minutes": ..}}`.
    pub name: &'static str,
    /// The environment variable that overrides it.
    pub env: &'static str,
    /// How the settings page edits it: `text`, `number`, `bool` or `list` (comma separated).
    pub kind: &'static str,
    /// The value `settings.example.json` shows, as JSON.
    pub example: &'static str,
    pub doc: &'static str,
}

pub const SETTINGS: &[Setting] = &[
    Setting {
        name: "context_window",
        env: "AGENT_CONTEXT_WINDOW",
        kind: "number",
        example: "null",
        doc: "Context window of the default agent's model in tokens, for the context display in the UIs; empty uses rig's model catalog. Set it for Ollama models to the daemon's context length (num_ctx)",
    },
    Setting {
        name: "max_parallel",
        env: "AGENT_MAX_PARALLEL",
        kind: "number",
        example: "4",
        doc: "Web UI: how many conversations (the chat and webhook runs) may work at the same time; empty means 4. More are queued; the chat always keeps a slot free for itself. Applied when the program starts",
    },
    Setting {
        name: "timezone",
        env: "AGENT_TIMEZONE",
        kind: "text",
        example: "\"Europe/Berlin\"",
        doc: "Time zone (IANA name, e.g. Europe/Berlin) for scheduled jobs: the local times scripts give to schedule.call and the time the voice agent is told; empty uses the system's. Applied when the program starts",
    },
    Setting {
        name: "talk.idle_minutes",
        env: "AGENT_TALK_IDLE_MINUTES",
        kind: "number",
        example: "10",
        doc: "Voice devices (/api/talk): how many minutes a spoken conversation continues after the last answer; then the next utterance starts a new session. Empty means 5",
    },
    Setting {
        name: "talk.media_hosts",
        env: "AGENT_TALK_MEDIA_HOSTS",
        kind: "list",
        example: "[\"tagesschau-progressive.ard-mcdn.de\"]",
        doc: "Voice devices: comma-separated hosts a widget may load video or audio from (`<video data-src=\"https://...\">`); the page plays only https media from these hosts and device.show refuses others. Empty (the default) means no media. Devices read it when they connect",
    },
    Setting {
        name: "javascript.allowed_hosts",
        env: "AGENT_JS_ALLOWED_HOSTS",
        kind: "list",
        example: "[\"paperless.local\"]",
        doc: "execute_javascript (unless built with --no-default-features): comma-separated hosts its scripts may contact without asking",
    },
    Setting {
        name: "javascript.allow_writes",
        env: "AGENT_JS_ALLOW_WRITES",
        kind: "bool",
        example: "false",
        doc: "execute_javascript: let scripts also change data (POST, PUT, PATCH, DELETE, uploads) on the allowed hosts without asking; otherwise each such request asks for approval while the script runs",
    },
];

/// The API key variables the examples and the migration use.
const KEY_DOCS: &[(&str, &str)] = &[
    ("OPENAI_API_KEY", "OpenAI API key (connection kind openai)"),
    ("ANTHROPIC_API_KEY", "Anthropic API key (connection kind anthropic)"),
    ("GEMINI_API_KEY", "Google Gemini API key (connection kind gemini: chat and live voice)"),
    ("OLLAMA_API_KEY", "Ollama token, only for authenticated/proxied daemons (connection kind ollama)"),
];

/// `execute_javascript` secrets the examples show; scripts and built-in skills use them.
const SECRET_DOCS: &[(&str, &str)] = &[
    ("AGENT_SECRET_GITHUB", "execute_javascript: a secret named GITHUB as `<host> <Authorization header value>`, e.g. `api.github.com Bearer ghp_xxx`; scripts use it with fetch(..., {secret: \"GITHUB\"}) and never see the value. Add more as AGENT_SECRET_<NAME>"),
    ("AGENT_SECRET_ICLOUD", "Built-in skill `icloud-calendar`: your Apple ID and an app-specific password (appleid.apple.com → Sign-In and Security → App-Specific Passwords) as `caldav.icloud.com,<pNN-caldav.icloud.com> Basic <base64 of appleid:password>`; the skill's setup() names the second host. Add both hosts to javascript.allowed_hosts to skip approvals"),
    ("AGENT_SECRET_PAPERLESS", "Built-in skill `paperless`: the Paperless-ngx API token (web UI: My Profile) as `<host> Token <token>`, e.g. `paperless.example.com Token 0123abc`. Add the host to javascript.allowed_hosts to skip approvals"),
];

/// Variables of the old configuration that are no longer read (not the generic
/// `OPENAI_BASE_URL` and `ANTHROPIC_BASE_URL`, which other programs use too).
const OBSOLETE: &[&str] = &[
    "LLM_BACKEND",
    "LLM_MODEL",
    "OLLAMA_API_BASE_URL",
    "AGENT_TOOLS",
    "AGENT_DISABLED_SKILLS",
    "AGENT_CONFIG",
];

/// The `.env.example` contents: the secrets, and the overrides of the settings.
pub fn env_example() -> String {
    let mut out = String::from(
        "# Generated by `agent --env-example`; copy to .env and fill in.\n\
         # Secrets only. Settings and connections are in settings.json (see settings.example.json);\n\
         # a connection refers to its key by the name of the variable: \"key\": \"OPENAI_API_KEY\".\n",
    );
    for (name, doc) in KEY_DOCS.iter().chain(SECRET_DOCS) {
        out += &format!("\n# {doc}\n{name}=\n");
    }
    out += "\n# Settings can also be overridden by variables (useful in Docker); a variable wins over\n\
            # settings.json. Leave them out to use the file.\n";
    for setting in SETTINGS {
        out += &format!("\n# {}: {}\n# {}=\n", setting.name, setting.doc, setting.env);
    }
    out
}

/// The `settings.example.json` contents generated from [`SETTINGS`].
pub fn settings_example() -> String {
    let mut file = Map::new();
    file.insert(
        "connections".into(),
        json!({
            "openai": {"kind": "openai", "key": "OPENAI_API_KEY"},
            "gemini": {"kind": "gemini", "key": "GEMINI_API_KEY"},
            "local": {"kind": "ollama", "base_url": "http://host:11434"},
        }),
    );
    for setting in SETTINGS {
        let value = serde_json::from_str(setting.example).unwrap_or(Value::Null);
        set_path(&mut file, setting.name, value);
    }
    let mut text = serde_json::to_string_pretty(&file).unwrap_or_default();
    text.push('\n');
    text
}

fn get_path<'a>(map: &'a Map<String, Value>, path: &str) -> Option<&'a Value> {
    let (first, rest) = path.split_once('.').map_or((path, None), |(a, b)| (a, Some(b)));
    let value = map.get(first)?;
    match rest {
        None => Some(value),
        Some(rest) => get_path(value.as_object()?, rest),
    }
}

pub(crate) fn set_path(map: &mut Map<String, Value>, path: &str, value: Value) {
    match path.split_once('.') {
        None => {
            map.insert(path.to_owned(), value);
        }
        Some((first, rest)) => {
            let inner = map.entry(first.to_owned()).or_insert_with(|| Value::Object(Map::new()));
            if let Value::Object(inner) = inner {
                set_path(inner, rest, value);
            }
        }
    }
}

/// Removes `path`, and the objects that become empty.
fn remove_path(map: &mut Map<String, Value>, path: &str) {
    match path.split_once('.') {
        None => {
            map.remove(path);
        }
        Some((first, rest)) => {
            if let Some(Value::Object(inner)) = map.get_mut(first) {
                remove_path(inner, rest);
                if inner.is_empty() {
                    map.remove(first);
                }
            }
        }
    }
}

/// The text of a setting's value in the file.
fn render(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(_) | Value::Bool(_) => Some(value.to_string()),
        Value::Array(items) => {
            Some(items.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(","))
        }
        _ => None,
    }
}

/// The JSON value for the text the settings page sends, by the setting's kind.
pub(crate) fn parse_text(setting: &Setting, text: &str) -> Result<Value, String> {
    let text = text.trim();
    Ok(match setting.kind {
        "number" => json!(
            text.replace('_', "")
                .parse::<u64>()
                .map_err(|_| format!("{} must be a number, not {text:?}", setting.name))?
        ),
        "bool" => match text.to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" => json!(true),
            "0" | "false" | "no" => json!(false),
            _ => return Err(format!("{} must be true or false", setting.name)),
        },
        "list" => json!(text.split(',').map(str::trim).filter(|i| !i.is_empty()).collect::<Vec<_>>()),
        _ => json!(text),
    })
}

/// Whether `name` is an `execute_javascript` secret variable.
#[cfg(feature = "javascript")]
fn is_secret_name(name: &str) -> bool {
    name.strip_prefix(SECRET_PREFIX).is_some_and(|rest| {
        !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
    })
}
#[cfg(not(feature = "javascript"))]
fn is_secret_name(_name: &str) -> bool {
    false
}

/// The settings file as a JSON object; a missing file is an empty one. Unknown settings are
/// an error, so that a typo or an old `config.json` is not silently ignored.
pub fn read_settings(path: &Path) -> Result<Map<String, Value>, String> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Map::new()),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let fail = |e: String| format!("{}: {e}", path.display());
    let file: Map<String, Value> =
        serde_json::from_slice(&bytes).map_err(|e| fail(format!("must be a JSON object: {e}")))?;
    for (name, value) in &file {
        if name == "connections" {
            continue;
        }
        let known = |path: &str| SETTINGS.iter().any(|s| s.name == path);
        match value {
            Value::Object(inner) => {
                if let Some(bad) = inner.keys().find(|k| !known(&format!("{name}.{k}"))) {
                    return Err(fail(format!("unknown setting {name}.{bad}")));
                }
            }
            _ if known(name) => {}
            _ => return Err(fail(format!("unknown setting {name}"))),
        }
    }
    Ok(file)
}

/// Writes the settings file; a failure leaves the old one intact.
fn write_settings(path: &Path, file: &Map<String, Value>) -> Result<(), String> {
    let mut json = serde_json::to_vec_pretty(file).map_err(|e| e.to_string())?;
    json.push(b'\n');
    write_private(path, &json)
}

/// Writes `bytes` to `path` via a temporary file, so that a failure leaves the old file
/// intact. The files hold secrets or are the program's own state, so only the owner may read
/// them. Missing directories are created.
pub fn write_private(path: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    let fail = |e: std::io::Error| format!("could not write {}: {e}", path.display());
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).map_err(fail)?;
    }
    let mut name = path.file_name().unwrap_or_default().to_owned();
    name.push(".tmp");
    let tmp = path.with_file_name(name);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&tmp).map_err(fail)?;
    file.write_all(bytes).map_err(fail)?;
    drop(file);
    std::fs::rename(&tmp, path).map_err(fail)
}

/// Conversations that may work at the same time unless `max_parallel` says otherwise.
pub const DEFAULT_MAX_PARALLEL: usize = 4;

/// Minutes a spoken conversation continues unless `talk.idle_minutes` says otherwise.
pub const DEFAULT_TALK_IDLE_MINUTES: u64 = 5;

#[derive(Clone)]
pub struct Config {
    paths: Paths,
    /// The settings file's content, `connections` included.
    file: Map<String, Value>,
    /// `.env` and the process environment (which wins).
    env: HashMap<String, String>,
    connections: Connections,
}

impl Config {
    /// A project whose settings file is `path`, with `.env` and `data/` next to it.
    #[cfg(test)]
    pub fn load_from(path: &Path) -> Result<Self, String> {
        Self::load_paths(Paths::for_settings(path))
    }

    pub fn load_paths(paths: Paths) -> Result<Self, String> {
        let file = read_settings(&paths.settings)?;
        let mut env = envfile::read(&paths.env)?;
        env.extend(std::env::vars());
        Self::build(paths, file, env)
    }

    fn build(paths: Paths, file: Map<String, Value>, env: HashMap<String, String>) -> Result<Self, String> {
        let connections = Connections::from_json(file.get("connections"))
            .map_err(|e| format!("{}: {e}", paths.settings.display()))?;
        Ok(Self { paths, file, env, connections })
    }

    pub fn paths(&self) -> &Paths {
        &self.paths
    }

    /// The old variables that are set but no longer read.
    pub fn obsolete(&self) -> Vec<&'static str> {
        OBSOLETE.iter().copied().filter(|name| self.env(name).is_some()).collect()
    }

    /// The value of the environment variable `name`; empty counts as unset.
    fn env(&self, name: &str) -> Option<&str> {
        self.env.get(name).map(String::as_str).filter(|v| !v.is_empty())
    }

    /// A setting's text: the overriding variable, else the file's value.
    fn text(&self, name: &str) -> Option<String> {
        let setting = SETTINGS.iter().find(|s| s.name == name)?;
        self.env(setting.env)
            .map(str::to_owned)
            .or_else(|| render(get_path(&self.file, name)?))
            .filter(|v| !v.trim().is_empty())
    }

    /// Applies `changes`: for a setting a string sets it in the file, `null` or an empty string
    /// removes it (the default applies again); for an `AGENT_SECRET_<NAME>` it sets or removes
    /// the variable in `.env`. Nothing is written if the result is not a valid configuration.
    /// Returns the new configuration.
    pub fn save_changes(&self, changes: &Map<String, Value>) -> Result<Self, String> {
        let mut file = self.file.clone();
        let mut env = self.env.clone();
        let mut env_edits: Vec<(&str, Option<&str>)> = Vec::new();
        for (name, value) in changes {
            let text = match value {
                Value::Null => None,
                Value::String(text) => Some(text.as_str()),
                _ => return Err(format!("{name} must be a string or null")),
            };
            if let Some(setting) = SETTINGS.iter().find(|s| s.name == name) {
                match text.filter(|t| !t.trim().is_empty()) {
                    Some(text) => set_path(&mut file, name, parse_text(setting, text)?),
                    None => remove_path(&mut file, name),
                }
            } else if is_secret_name(name) {
                match text.filter(|t| !t.is_empty()) {
                    Some(text) => {
                        env.insert(name.clone(), text.to_owned());
                        env_edits.push((name, Some(text)));
                    }
                    None => {
                        env.remove(name);
                        env_edits.push((name, None));
                    }
                }
            } else {
                return Err(format!("unknown setting {name}"));
            }
        }
        let config = Self::build(self.paths.clone(), file, env)?;
        config.validate()?;
        for (name, value) in env_edits {
            match value {
                Some(value) => envfile::set(&self.paths.env, name, value)?,
                None => drop(envfile::remove(&self.paths.env, name)?),
            }
        }
        write_settings(&self.paths.settings, &config.file)?;
        Ok(config)
    }

    /// Adds a connection (`create`) or changes one; its key goes to `.env`, the connection
    /// only gets the variable's name.
    pub fn save_connection(&self, edit: Edit, create: bool) -> Result<Self, String> {
        let old = self.connections.get(&edit.name).cloned();
        match (create, &old) {
            (true, Some(_)) => return Err("a connection with this name exists".into()),
            (false, None) => return Err("no such connection".into()),
            _ => {}
        }
        let old_key = old.as_ref().and_then(|c| c.key.clone());
        let mut env_edit: Option<(String, Option<String>)> = None;
        let key = match edit.key {
            Key::Keep => edit.key_var.or(old_key),
            Key::Clear => {
                if let Some(var) = old_key.filter(|v| !self.connections.var_used_by_other(v, &edit.name)) {
                    env_edit = Some((var, None));
                }
                None
            }
            Key::Set(value) => {
                let var = edit.key_var.or(old_key).unwrap_or_else(|| self.free_key_var(edit.kind, &edit.name));
                if let Some(user) = self.connections.map.iter().find(|(n, c)| **n != edit.name && c.key.as_deref() == Some(&var)) {
                    return Err(format!("the variable {var} is the key of the connection {} too", user.0));
                }
                env_edit = Some((var.clone(), Some(value)));
                Some(var)
            }
        };
        let mut connections = self.connections.clone();
        connections.map.insert(edit.name, Connection { kind: edit.kind, base_url: edit.base_url, key });
        self.write_connections(connections, env_edit)
    }

    /// Removes a connection, and its key from `.env` unless another connection uses it.
    pub fn remove_connection(&self, name: &str) -> Result<Self, String> {
        let mut connections = self.connections.clone();
        let old = connections.map.remove(name).ok_or("no such connection")?;
        let env_edit = old
            .key
            .filter(|var| !connections.var_used_by_other(var, name))
            .map(|var| (var, None));
        self.write_connections(connections, env_edit)
    }

    /// The variable a new key of `kind` goes to: the kind's usual one if no other connection has it.
    fn free_key_var(&self, kind: Kind, name: &str) -> String {
        let usual = kind.key_var();
        if self.connections.var_used_by_other(usual, name) {
            format!("AGENT_KEY_{}", name.to_ascii_uppercase().replace('-', "_"))
        } else {
            usual.to_owned()
        }
    }

    fn write_connections(&self, connections: Connections, env_edit: Option<(String, Option<String>)>) -> Result<Self, String> {
        let mut file = self.file.clone();
        file.insert("connections".into(), connections.to_json());
        match &env_edit {
            Some((var, Some(value))) => envfile::set(&self.paths.env, var, value)?,
            Some((var, None)) => drop(envfile::remove(&self.paths.env, var)?),
            None => {}
        }
        write_settings(&self.paths.settings, &file)?;
        Self::load_paths(self.paths.clone())
    }

    /// Checks everything except the API keys, which the settings page may still be missing.
    pub fn validate(&self) -> Result<(), String> {
        self.context_window()?;
        self.max_parallel()?;
        self.talk_idle()?;
        #[cfg(feature = "javascript")]
        {
            self.javascript()?;
            self.timezone()?;
        }
        Ok(())
    }

    /// What is wrong with the configuration as it stands, for the settings page.
    pub fn problems(&self) -> Vec<String> {
        let mut problems = Vec::new();
        if let Err(e) = self.validate() {
            problems.push(e);
        }
        for (name, connection) in &self.connections.map {
            if !connection.kind.needs_key() || self.api_key(connection).is_some() {
                continue;
            }
            problems.push(match &connection.key {
                Some(var) => format!("connection {name}: {var} is not set (in .env or the environment)"),
                None => format!("connection {name} has no API key: enter one in its form"),
            });
        }
        problems
    }

    /// Every setting for the settings page. Secrets are never sent back: `set` says whether
    /// they have a value, and `hint` is the host of a secret.
    pub fn entries(&self) -> Vec<Value> {
        let settings = SETTINGS.iter().map(|setting| {
            let from_env = self.env(setting.env).is_some();
            let source = if from_env {
                "env"
            } else if get_path(&self.file, setting.name).and_then(render).is_some() {
                "file"
            } else {
                "default"
            };
            let value = self.text(setting.name);
            json!({
                "name": setting.name,
                "env": setting.env,
                "doc": setting.doc,
                "kind": setting.kind,
                "custom": false,
                "source": source,
                "set": value.is_some(),
                "value": value.unwrap_or_default(),
                "hint": null,
            })
        });
        let secrets = self.secret_names().into_iter().map(|name| {
            let value = self.env(&name);
            let doc = SECRET_DOCS
                .iter()
                .find(|(n, _)| *n == name)
                .map_or("execute_javascript secret as `<host> <Authorization header value>`", |(_, doc)| doc);
            json!({
                "name": name,
                "env": name,
                "doc": doc,
                "kind": "secret-host",
                "custom": !SECRET_DOCS.iter().any(|(n, _)| *n == name),
                "source": "env",
                "set": value.is_some(),
                "value": "",
                "hint": value.and_then(|v| v.split_whitespace().next()),
            })
        });
        settings.chain(secrets).collect()
    }

    /// The secrets of `.env` and the environment, and the documented ones.
    fn secret_names(&self) -> Vec<String> {
        if !cfg!(feature = "javascript") {
            return Vec::new();
        }
        let mut names: Vec<String> = SECRET_DOCS.iter().map(|(n, _)| (*n).to_owned()).collect();
        let mut others: Vec<&String> = self
            .env
            .keys()
            .filter(|n| is_secret_name(n) && !names.contains(n) && self.env(n).is_some())
            .collect();
        others.sort();
        names.extend(others.into_iter().cloned());
        names
    }

    /// A model for a new default agent, see [`Connections::suggested_llm`].
    pub fn suggested_llm(&self) -> Option<String> {
        self.connections.suggested_llm()
    }

    /// The connections for the page, without their keys: the name of the variable and whether it has a value.
    pub fn connections_public(&self) -> Vec<Value> {
        self.connections
            .map
            .iter()
            .map(|(name, c)| {
                json!({
                    "name": name,
                    "kind": c.kind.name(),
                    "base_url": c.base_url,
                    "key_var": c.key,
                    "key_set": self.api_key(c).is_some(),
                })
            })
            .collect()
    }

    pub fn connections(&self) -> &Connections {
        &self.connections
    }

    /// The context window set in `context_window`; `None` leaves it to the model catalog.
    pub fn context_window(&self) -> Result<Option<u64>, String> {
        let Some(value) = self.text("context_window") else {
            return Ok(None);
        };
        match value.trim().replace('_', "").parse::<u64>() {
            Ok(tokens) if tokens > 0 => Ok(Some(tokens)),
            _ => Err(format!("context_window must be a number of tokens, e.g. 32768, not {value:?}")),
        }
    }

    /// How many conversations may work at once (`max_parallel`).
    pub fn max_parallel(&self) -> Result<usize, String> {
        let Some(value) = self.text("max_parallel") else {
            return Ok(DEFAULT_MAX_PARALLEL);
        };
        match value.trim().parse::<usize>() {
            Ok(n) if n > 0 => Ok(n),
            _ => Err(format!("max_parallel must be a number of conversations, e.g. 4, not {value:?}")),
        }
    }

    /// How long a spoken conversation continues after its last answer (`talk.idle_minutes`).
    pub fn talk_idle(&self) -> Result<std::time::Duration, String> {
        let Some(value) = self.text("talk.idle_minutes") else {
            return Ok(std::time::Duration::from_secs(DEFAULT_TALK_IDLE_MINUTES * 60));
        };
        match value.trim().parse::<u64>() {
            Ok(minutes) if minutes > 0 => Ok(std::time::Duration::from_secs(minutes * 60)),
            _ => Err(format!("talk.idle_minutes must be a number of minutes, e.g. 5, not {value:?}")),
        }
    }

    /// The hosts widgets may load video and audio from (`talk.media_hosts`), lower case.
    pub fn talk_media_hosts(&self) -> Vec<String> {
        self.text("talk.media_hosts")
            .unwrap_or_default()
            .split(',')
            .map(|host| host.trim().to_ascii_lowercase())
            .filter(|host| !host.is_empty())
            .collect()
    }

    /// The time zone of scheduled jobs (`timezone`, else the system's).
    #[cfg(feature = "javascript")]
    pub fn timezone(&self) -> Result<jiff::tz::TimeZone, String> {
        crate::schedules::zone(self.text("timezone").as_deref())
    }

    /// The configuration of `execute_javascript`: allowed hosts and secrets
    /// (`AGENT_SECRET_<NAME>=<host> <header value>` in `.env`).
    #[cfg(feature = "javascript")]
    pub fn javascript(&self) -> Result<Settings, String> {
        let mut secrets = HashMap::new();
        for (var, value) in &self.env {
            let Some(name) = var.strip_prefix(SECRET_PREFIX).filter(|n| !n.is_empty()) else {
                continue;
            };
            if value.is_empty() {
                continue;
            }
            let (host, header) = value
                .split_once(char::is_whitespace)
                .filter(|(_, header)| !header.trim().is_empty())
                .ok_or_else(|| format!("{var} must be `<host> <header value>` (several hosts comma-separated)"))?;
            let secret = Secret {
                host: host.to_ascii_lowercase(),
                value: header.trim().to_owned(),
            };
            secrets.insert(name.to_owned(), secret);
        }
        let allowed_hosts = self
            .text("javascript.allowed_hosts")
            .unwrap_or_default()
            .split(',')
            .map(|host| host.trim().to_ascii_lowercase())
            .filter(|host| !host.is_empty())
            .collect();
        let writes = self.text("javascript.allow_writes").map(|v| v.trim().to_ascii_lowercase());
        Ok(Settings {
            allowed_hosts,
            allow_writes: matches!(writes.as_deref(), Some("1" | "true" | "yes")),
            ask_writes: false,
            secrets,
        })
    }

    /// The API key of `connection`: the value of its variable.
    fn api_key(&self, connection: &Connection) -> Option<String> {
        connection.key.as_deref().and_then(|var| self.env(var)).map(str::to_owned)
    }

    /// The connection `name` with its key looked up.
    pub fn connection(&self, name: &str) -> Result<Access, String> {
        let connection = self.connections.get(name).ok_or_else(|| {
            let known: Vec<&str> = self.connections.names().collect();
            if known.is_empty() {
                format!("unknown connection {name:?}; there are none: add one on the settings page")
            } else {
                format!("unknown connection {name:?}; available: {}", known.join(", "))
            }
        })?;
        Ok(Access { kind: connection.kind, base_url: connection.base_url.clone(), api_key: self.api_key(connection) })
    }

    /// The completion model `model` refers to; fails without the connection's API key.
    pub fn model_for(&self, model: &ModelRef) -> Result<DynModel<Completion>, String> {
        let access = self.connection(&model.connection)?;
        if access.kind.needs_key() && access.api_key.is_none() {
            return Err(self.no_key(&model.connection));
        }
        self.model_for_unchecked(model)
    }

    /// What to tell when the connection `name` has no API key.
    pub fn no_key(&self, name: &str) -> String {
        match self.connections.get(name).and_then(|c| c.key.as_deref()) {
            Some(var) => format!("the connection {name} has no API key: set {var} in .env"),
            None => format!("the connection {name} has no API key: enter one on the settings page"),
        }
    }

    /// Like [`Config::model_for`], but with an empty API key where one is missing, so that the
    /// web UI can start and the key can be entered on its settings page. Requests to the
    /// provider then fail with its own error.
    pub fn model_for_unchecked(&self, model: &ModelRef) -> Result<DynModel<Completion>, String> {
        let access = self.connection(&model.connection)?;
        let name = model.model.clone().unwrap_or_else(|| default_model(access.kind).to_owned());
        Ok(build_model(&access, &name))
    }
}

impl Config {
    /// A model for an agent that has none, so that the web UI can start: its requests fail with
    /// the provider's error.
    pub fn unconfigured_model(&self) -> DynModel<Completion> {
        let access = Access { kind: Kind::OpenAI, base_url: None, api_key: None };
        build_model(&access, default_model(Kind::OpenAI))
    }
}

/// The model a connection of `kind` uses when none is named.
pub fn default_model(kind: Kind) -> &'static str {
    match kind {
        Kind::OpenAI => openai::GPT_5_5,
        Kind::Anthropic => anthropic::CLAUDE_SONNET_5_5,
        Kind::Ollama => ollama::QWEN3,
        Kind::Gemini => "gemini-3.5-flash",
    }
}

/// The completion model `model` on `access`.
fn build_model(access: &Access, model: &str) -> DynModel<Completion> {
    let key = access.api_key.clone().unwrap_or_default();
    let url = access.base_url.as_deref();
    match access.kind {
        Kind::OpenAI | Kind::Gemini => {
            let mut c = OpenAIConfig::new(key);
            let url = if access.kind == Kind::Gemini { Some(connections::GEMINI_BASE_URL) } else { url };
            if let Some(url) = url {
                // Other OpenAI-compatible servers (Gemini, vLLM, LM Studio, ...) mostly have no
                // Responses API, which rig uses for OpenAI itself; all of them have Chat Completions.
                c = c.with_base_url(url).with_route(Route::Chat);
            }
            c.client().completion(model).into()
        }
        Kind::Anthropic => {
            let mut c = AnthropicConfig::new(key);
            if let Some(url) = url {
                c = c.with_base_url(url);
            }
            c.client().completion(model).into()
        }
        Kind::Ollama => {
            let mut c = OllamaConfig::new();
            if let Some(url) = url {
                c = c.with_base_url(url);
            }
            if let Some(key) = &access.api_key {
                c = c.with_api_key(key);
            }
            c.client().completion(model).into()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// An empty project directory.
    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("agent_config_{}_{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A project with this `settings.json` and `.env`.
    fn project(name: &str, settings: &str, env: &str) -> (Config, PathBuf) {
        let dir = temp_dir(name);
        std::fs::write(dir.join(FILE), settings).unwrap();
        std::fs::write(dir.join(".env"), env).unwrap();
        (Config::load_from(&dir.join(FILE)).unwrap(), dir)
    }

    fn entry(config: &Config, name: &str) -> Value {
        config.entries().into_iter().find(|e| e["name"] == name).unwrap()
    }

    const CONNECTIONS: &str = r#"{"connections": {
        "openai": {"kind": "openai", "key": "OPENAI_API_KEY"},
        "gemini": {"kind": "gemini", "key": "GEMINI_API_KEY"},
        "keyless": {"kind": "anthropic", "key": "NOT_SET_KEY"},
        "local": {"kind": "ollama", "base_url": "http://gpu:11434"}}}"#;
    const KEYS: &str = "OPENAI_API_KEY=sk-x\nGEMINI_API_KEY=g-x\n";

    #[test]
    fn the_examples_are_up_to_date() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        for (file, generated) in [(".env.example", env_example()), ("settings.example.json", settings_example())] {
            let committed = std::fs::read_to_string(root.join(file)).unwrap_or_default();
            assert_eq!(committed, generated, "{file} is stale; run `cargo run -- --env-example`");
        }
    }

    #[test]
    fn the_examples_list_every_setting_and_only_secrets_as_values() {
        let env = env_example();
        for setting in SETTINGS {
            assert!(env.contains(&format!("\n# {}=\n", setting.env)), "{env}");
        }
        for (name, _) in KEY_DOCS.iter().chain(SECRET_DOCS) {
            assert!(env.contains(&format!("\n{name}=\n")), "{env}");
        }
        assert!(!env.contains("LLM_BACKEND"), "{env}");
        // The example settings file is valid and the connections refer to variables.
        let dir = temp_dir("example");
        std::fs::write(dir.join(FILE), settings_example()).unwrap();
        let config = Config::load_from(&dir.join(FILE)).unwrap();
        assert_eq!(config.connections().get("gemini").unwrap().key.as_deref(), Some("GEMINI_API_KEY"));
        assert_eq!(config.max_parallel(), Ok(4));
        assert_eq!(config.talk_idle(), Ok(Duration::from_secs(600)));
    }

    #[cfg(feature = "javascript")]
    #[test]
    fn javascript_settings() {
        let (config, _) = project(
            "js",
            r#"{"javascript": {"allowed_hosts": [" API.github.com", "example.com"]}}"#,
            "AGENT_SECRET_GITHUB='api.github.com Bearer ghp_x'\nAGENT_SECRET_EMPTY=\nAGENT_SECRET_=ignored\n",
        );
        let settings = config.javascript().unwrap();
        assert_eq!(settings.allowed_hosts, ["api.github.com", "example.com"]);
        assert_eq!(settings.secrets.len(), 1);
        assert_eq!(settings.secrets["GITHUB"].host, "api.github.com");
        assert_eq!(settings.secrets["GITHUB"].value, "Bearer ghp_x");
        assert!(!settings.allow_writes);
        let (config, _) = project("js2", r#"{"javascript": {"allow_writes": true}}"#, "");
        assert!(config.javascript().unwrap().allow_writes && config.javascript().unwrap().allowed_hosts.is_empty());
    }

    #[cfg(feature = "javascript")]
    #[test]
    fn malformed_secret_is_an_error_without_the_value() {
        for value in ["api.github.com", "api.github.com   "] {
            let (config, _) = project("badsecret", "{}", &format!("AGENT_SECRET_X='{value}'\n"));
            assert_eq!(config.javascript().err().unwrap(), "AGENT_SECRET_X must be `<host> <header value>` (several hosts comma-separated)");
        }
    }

    #[test]
    fn the_environment_overrides_the_file_and_says_so() {
        let (mut config, _) = project("override", r#"{"max_parallel": 2, "talk": {"idle_minutes": 7}}"#, "");
        assert_eq!(config.max_parallel(), Ok(2));
        assert_eq!(config.talk_idle(), Ok(Duration::from_secs(420)));
        assert_eq!(entry(&config, "max_parallel")["source"], "file");
        assert_eq!(entry(&config, "timezone")["source"], "default");
        config.env.insert("AGENT_MAX_PARALLEL".into(), "9".into());
        assert_eq!(config.max_parallel(), Ok(9));
        let listed = entry(&config, "max_parallel");
        assert_eq!((&listed["source"], &listed["value"], &listed["env"]), (&json!("env"), &json!("9"), &json!("AGENT_MAX_PARALLEL")));
    }

    #[test]
    fn media_hosts_come_from_the_file_or_the_variable() {
        let (mut config, _) = project("media", r#"{"talk": {"media_hosts": [" CDN.Example ", "b.test"]}}"#, "");
        assert_eq!(config.talk_media_hosts(), ["cdn.example", "b.test"]);
        config.env.insert("AGENT_TALK_MEDIA_HOSTS".into(), "x.test, ,Y.test".into());
        assert_eq!(config.talk_media_hosts(), ["x.test", "y.test"]);
        let (config, _) = project("nomedia", "{}", "");
        assert!(config.talk_media_hosts().is_empty());
    }

    #[test]
    fn values_are_checked() {
        let (config, _) = project("checks", "{}", "");
        assert_eq!(config.context_window(), Ok(None));
        for (name, bad) in [("context_window", "0"), ("context_window", "32k"), ("max_parallel", "0"), ("max_parallel", "many"), ("talk.idle_minutes", "0")] {
            let err = config.save_changes(json!({name: bad}).as_object().unwrap()).err().unwrap();
            assert!(err.contains(name.split('.').next_back().unwrap()), "{err}");
        }
        let ok = config.save_changes(json!({"context_window": " 32_768 "}).as_object().unwrap()).unwrap();
        assert_eq!(ok.context_window(), Ok(Some(32_768)));
    }

    #[test]
    fn unknown_settings_and_old_files_are_errors() {
        let dir = temp_dir("unknown");
        for bad in [r#"{"LLM_BACKEND": "ollama"}"#, r#"{"talk": {"idle": 5}}"#, "[]", "nope", r#"{"connections": {"x": {"kind": "openai", "api_key": "sk"}}}"#] {
            std::fs::write(dir.join(FILE), bad).unwrap();
            assert!(Config::load_from(&dir.join(FILE)).is_err(), "{bad}");
        }
    }

    #[test]
    fn settings_are_saved_to_the_file_and_secrets_to_env() {
        let dir = temp_dir("save");
        std::fs::write(dir.join(".env"), "# keys\nOPENAI_API_KEY=sk-x\n").unwrap();
        let path = dir.join(FILE);
        let config = Config::load_from(&path).unwrap(); // no file yet
        let changes = json!({"timezone": "Europe/Berlin", "javascript.allowed_hosts": "a.test, b.test", "javascript.allow_writes": "1"});
        let config = config.save_changes(changes.as_object().unwrap()).unwrap();
        // The file has typed values in the documented shape and no secret; `.env` kept its lines.
        let file: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(file["javascript"], json!({"allowed_hosts": ["a.test", "b.test"], "allow_writes": true}));
        assert_eq!(file["timezone"], "Europe/Berlin");
        let env = std::fs::read_to_string(dir.join(".env")).unwrap();
        assert_eq!(env, "# keys\nOPENAI_API_KEY=sk-x\n"); // settings never touch .env
        // A fresh load sees it, and an empty value or null takes a setting out of the file again.
        assert_eq!(entry(&Config::load_from(&path).unwrap(), "timezone")["value"], "Europe/Berlin");
        let config = config.save_changes(json!({"timezone": null, "javascript.allowed_hosts": ""}).as_object().unwrap()).unwrap();
        let file: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(file, json!({"javascript": {"allow_writes": true}}));
        assert_eq!(entry(&config, "timezone")["source"], "default");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o077, 0);
        }
    }

    #[cfg(feature = "javascript")]
    #[test]
    fn secrets_are_saved_to_env_only() {
        let dir = temp_dir("secret_save");
        std::fs::write(dir.join(".env"), "# keys\nOPENAI_API_KEY=sk-x\n").unwrap();
        let config = Config::load_from(&dir.join(FILE)).unwrap();
        let set = json!({"AGENT_SECRET_GITHUB": "api.github.com Bearer ghp_x"});
        let config = config.save_changes(set.as_object().unwrap()).unwrap();
        assert_eq!(config.javascript().unwrap().secrets["GITHUB"].value, "Bearer ghp_x");
        assert!(!dir.join(FILE).exists() || !std::fs::read_to_string(dir.join(FILE)).unwrap().contains("ghp_x"));
        let env = std::fs::read_to_string(dir.join(".env")).unwrap();
        assert!(env.starts_with("# keys\nOPENAI_API_KEY=sk-x\n") && env.contains("AGENT_SECRET_GITHUB="), "{env}");
        config.save_changes(json!({"AGENT_SECRET_GITHUB": null}).as_object().unwrap()).unwrap();
        assert!(!std::fs::read_to_string(dir.join(".env")).unwrap().contains("GITHUB"));
    }

    #[test]
    fn invalid_changes_are_rejected_and_not_saved() {
        let dir = temp_dir("invalid");
        let config = Config::load_from(&dir.join(FILE)).unwrap();
        for bad in [
            json!({"context_window": "lots"}),
            json!({"NOT_A_SETTING": "x"}),
            json!({"LLM_MODEL": "x"}),
            json!({"timezone": 5}),
            json!({"javascript.allow_writes": "maybe"}),
            json!({"AGENT_SECRET_X": "no-header"}),
        ] {
            assert!(config.save_changes(bad.as_object().unwrap()).is_err(), "{bad}");
        }
        assert!(!dir.join(FILE).exists() && !dir.join(".env").exists());
    }

    #[cfg(feature = "javascript")]
    #[test]
    fn secrets_are_never_listed_with_their_value() {
        let (config, _) = project("secrets", "{}", "OPENAI_API_KEY=sk-secret\nAGENT_SECRET_GITHUB='api.github.com Bearer ghp_secret'\nAGENT_SECRET_OTHER='example.com Token t0ps3cret'\n");
        let listed = Value::Array(config.entries()).to_string();
        for secret in ["sk-secret", "ghp_secret", "t0ps3cret"] {
            assert!(!listed.contains(secret), "{listed}");
        }
        let github = entry(&config, "AGENT_SECRET_GITHUB");
        assert_eq!((&github["set"], &github["value"], &github["hint"]), (&json!(true), &json!(""), &json!("api.github.com")));
        let other = entry(&config, "AGENT_SECRET_OTHER");
        assert_eq!((&other["custom"], &other["hint"]), (&json!(true), &json!("example.com")));
        assert_eq!(entry(&config, "AGENT_SECRET_PAPERLESS")["set"], false);
    }

    #[cfg(feature = "javascript")]
    #[test]
    fn the_time_zone_is_an_iana_name_or_the_systems() {
        let (config, _) = project("tz", "{}", "");
        assert!(config.timezone().is_ok());
        let (berlin, _) = project("tz2", r#"{"timezone": "Europe/Berlin"}"#, "");
        assert_eq!(berlin.timezone().unwrap().iana_name(), Some("Europe/Berlin"));
        let (wrong, _) = project("tz3", r#"{"timezone": "Berlin, Germany"}"#, "");
        assert!(wrong.timezone().is_err() && wrong.validate().is_err());
    }

    #[test]
    fn talk_idle_and_max_parallel_have_defaults() {
        let (config, _) = project("defaults", "{}", "");
        assert_eq!(config.talk_idle(), Ok(Duration::from_secs(300)));
        assert_eq!(config.max_parallel(), Ok(DEFAULT_MAX_PARALLEL));
    }

    #[test]
    fn connections_look_their_keys_up_in_the_environment_and_nowhere_else() {
        let (config, _) = project("conn", CONNECTIONS, KEYS);
        let refer = |text: &str| ModelRef::parse(text).unwrap();
        assert!(config.model_for(&refer("openai/gpt-5.5-mini")).is_ok());
        assert!(config.model_for(&refer("gemini/gemini-3.5-flash-lite")).is_ok());
        assert!(config.model_for(&refer("local/llama3")).is_ok()); // Ollama needs no key
        let err = config.model_for(&refer("keyless/x")).err().unwrap();
        assert!(err.contains("keyless") && err.contains("NOT_SET_KEY"), "{err}");
        let err = config.model_for(&refer("nope/x")).err().unwrap();
        assert!(err.contains("unknown connection") && err.contains("available: gemini, keyless"), "{err}");
        // Unchecked models exist without a key, for the web UI.
        assert!(config.model_for_unchecked(&refer("keyless/x")).is_ok());
        assert_eq!(config.connection("gemini").unwrap().api_key.as_deref(), Some("g-x"));
        // There is no implicit connection.
        assert!(config.connection("default").is_err());
        let problems = config.problems();
        assert_eq!(problems.len(), 1);
        assert!(problems[0].contains("keyless"), "{problems:?}");
    }

    #[test]
    fn connections_are_listed_without_their_keys() {
        let (config, _) = project("hidden", CONNECTIONS, KEYS);
        let listed = Value::Array(config.connections_public()).to_string();
        assert!(!listed.contains("sk-x") && !listed.contains("g-x\""), "{listed}");
        let gemini = config.connections_public().into_iter().find(|c| c["name"] == "gemini").unwrap();
        assert_eq!((&gemini["key_var"], &gemini["key_set"]), (&json!("GEMINI_API_KEY"), &json!(true)));
        assert!(!Value::Array(config.entries()).to_string().contains("sk-x"));
    }

    fn edit(body: Value) -> Edit {
        Edit::parse(&body).unwrap()
    }

    #[test]
    fn a_connections_key_goes_to_env_and_the_settings_only_name_it() {
        let dir = temp_dir("keys");
        std::fs::write(dir.join(".env"), "# mine\nOTHER=1\n").unwrap();
        let config = Config::load_from(&dir.join(FILE)).unwrap();
        let config = config.save_connection(edit(json!({"name": "openai", "kind": "openai", "api_key": "sk-secret"})), true).unwrap();
        let config = config.save_connection(edit(json!({"name": "gemini", "kind": "gemini", "api_key": "g-secret"})), true).unwrap();
        // A second openai connection can't take OPENAI_API_KEY: it gets its own variable.
        let config = config.save_connection(edit(json!({"name": "work-ai", "kind": "openai", "api_key": "sk-work"})), true).unwrap();
        let file = std::fs::read_to_string(dir.join(FILE)).unwrap();
        assert!(!file.contains("secret") && !file.contains("sk-work"), "{file}");
        let env = std::fs::read_to_string(dir.join(".env")).unwrap();
        assert!(env.starts_with("# mine\nOTHER=1\n") && env.contains("OPENAI_API_KEY='sk-secret'") && env.contains("GEMINI_API_KEY='g-secret'") && env.contains("AGENT_KEY_WORK_AI='sk-work'"), "{env}");
        assert_eq!(config.connections().get("work-ai").unwrap().key.as_deref(), Some("AGENT_KEY_WORK_AI"));
        assert_eq!(config.connection("openai").unwrap().api_key.as_deref(), Some("sk-secret"));
        assert!(!Value::Array(config.connections_public()).to_string().contains("secret"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for file in [FILE, ".env"] {
                assert_eq!(std::fs::metadata(dir.join(file)).unwrap().permissions().mode() & 0o077, 0);
            }
        }

        // Editing without a key keeps it; naming a variable only refers to it; an empty key removes it.
        let config = config.save_connection(edit(json!({"name": "openai", "kind": "openai", "base_url": "https://x.test/v1"})), false).unwrap();
        assert_eq!(config.connection("openai").unwrap().api_key.as_deref(), Some("sk-secret"));
        let config = config.save_connection(edit(json!({"name": "work-ai", "kind": "openai", "key_var": "OPENAI_API_KEY"})), false).unwrap();
        assert_eq!(config.connection("work-ai").unwrap().api_key.as_deref(), Some("sk-secret"));
        // Sharing a variable: setting a new value on it would change the other connection's key.
        let err = config.save_connection(edit(json!({"name": "work-ai", "kind": "openai", "api_key": "new"})), false).err().unwrap();
        assert!(err.contains("OPENAI_API_KEY") && err.contains("openai"), "{err}");
        let config = config.save_connection(edit(json!({"name": "work-ai", "kind": "openai", "api_key": ""})), false).unwrap();
        assert!(config.connection("work-ai").unwrap().api_key.is_none());
        assert!(std::fs::read_to_string(dir.join(".env")).unwrap().contains("OPENAI_API_KEY")); // openai still uses it

        // Creating needs a new name, changing an existing one; removing takes the key from `.env`.
        assert!(config.save_connection(edit(json!({"name": "gemini", "kind": "gemini"})), true).is_err());
        assert!(config.save_connection(edit(json!({"name": "nope", "kind": "ollama"})), false).is_err());
        let config = config.remove_connection("gemini").unwrap();
        assert!(config.remove_connection("gemini").is_err());
        assert!(!std::fs::read_to_string(dir.join(".env")).unwrap().contains("GEMINI_API_KEY"));
        assert_eq!(Config::load_from(&dir.join(FILE)).unwrap().connections().names().collect::<Vec<_>>(), ["openai", "work-ai"]);
    }

    #[test]
    fn old_variables_are_reported_not_read() {
        let (config, _) = project("obsolete", "{}", "LLM_BACKEND=ollama\nAGENT_TOOLS=execute\nLLM_MODEL=\n");
        let obsolete = config.obsolete();
        assert!(obsolete.contains(&"LLM_BACKEND") && obsolete.contains(&"AGENT_TOOLS") && !obsolete.contains(&"LLM_MODEL"), "{obsolete:?}"); // an empty one is not set
        assert!(config.connection("default").is_err());
    }
}
