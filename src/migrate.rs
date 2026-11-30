//! The one-time move from the old configuration to the new one, run on startup:
//!
//! - `config.json`, `connections.json` and the settings in `.env` become `settings.json`; the
//!   implicit default connection (`LLM_BACKEND`, `*_BASE_URL`, `*_API_KEY`) becomes a named
//!   connection, and `agents/default/AGENT.md` gets its model, `AGENT_TOOLS` and
//!   `AGENT_DISABLED_SKILLS`;
//! - API keys (from `connections.json`, `config.json`, `.geminikey`) move into `.env`, which is
//!   only appended to and edited line by line; a connection refers to its key by variable name;
//! - Gemini connections (`kind: openai` with Google's address) become `kind: gemini`;
//! - `devices.json`, `hooks.json`, `auth.json`, `schedules/` and `sessions/` move into the data
//!   directory.
//!
//! The old files are renamed to `*.old`, never deleted. It runs only while `settings.json` does
//! not exist, so it happens once; moving the state files is checked every time.

use crate::agents::{self, DefaultProfile};
use crate::config::{self, Paths, SETTINGS};
use crate::connections::{Connection, Connections, Kind, ModelRef};
use crate::envfile;
use crate::voice::live::Backend;
use rig_core::serde_json::{self, Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

/// The files that held the settings before.
const OLD_CONFIG: &str = "config.json";
const OLD_CONNECTIONS: &str = "connections.json";
const OLD_GEMINI_KEY: &str = ".geminikey";
/// State files and directories that move into the data directory.
const STATE: [&str; 5] = ["devices.json", "hooks.json", "auth.json", "schedules", "sessions"];
/// Variables of `.env` that were settings and now live in `settings.json` or an agent profile.
const MOVED: [&str; 14] = [
    "LLM_BACKEND",
    "LLM_MODEL",
    "OPENAI_BASE_URL",
    "ANTHROPIC_BASE_URL",
    "OLLAMA_API_BASE_URL",
    "AGENT_TOOLS",
    "AGENT_DISABLED_SKILLS",
    "AGENT_CONTEXT_WINDOW",
    "AGENT_MAX_PARALLEL",
    "AGENT_TALK_IDLE_MINUTES",
    "AGENT_TIMEZONE",
    "AGENT_JS_ALLOWED_HOSTS",
    "AGENT_JS_ALLOW_WRITES",
    "AGENT_CONFIG",
];
const KIND_VARS: [(Kind, &str, &str); 3] = [
    (Kind::OpenAI, "OPENAI_API_KEY", "OPENAI_BASE_URL"),
    (Kind::Anthropic, "ANTHROPIC_API_KEY", "ANTHROPIC_BASE_URL"),
    (Kind::Ollama, "OLLAMA_API_KEY", "OLLAMA_API_BASE_URL"),
];

/// What the old files said.
struct Legacy {
    /// The old settings file, flat: names of the old variables to values.
    config: BTreeMap<String, String>,
    config_file: Option<PathBuf>,
    /// (name, kind, base URL, API key) of `connections.json`.
    connections: Vec<(String, String, Option<String>, Option<String>)>,
    connections_file: Option<PathBuf>,
    gemini_key: Option<String>,
    gemini_key_file: Option<PathBuf>,
    /// The entries of `.env`.
    env: HashMap<String, String>,
}

impl Legacy {
    fn read(paths: &Paths, old_config: &Path) -> Result<Self, String> {
        let fail = |file: &Path, e: String| format!("{}: {e}", file.display());
        let mut legacy = Legacy {
            config: BTreeMap::new(),
            config_file: None,
            connections: Vec::new(),
            connections_file: None,
            gemini_key: None,
            gemini_key_file: None,
            env: envfile::read(&paths.env)?,
        };
        if old_config.is_file() {
            let text = std::fs::read(old_config).map_err(|e| fail(old_config, e.to_string()))?;
            let object: Map<String, Value> = serde_json::from_slice(&text).map_err(|e| fail(old_config, e.to_string()))?;
            for (name, value) in object {
                match value {
                    Value::String(text) => legacy.config.insert(name, text),
                    Value::Bool(_) | Value::Number(_) => legacy.config.insert(name, value.to_string()),
                    _ => None,
                };
            }
            legacy.config_file = Some(old_config.to_owned());
        }
        let connections = old_config.with_file_name(OLD_CONNECTIONS);
        if connections.is_file() {
            let text = std::fs::read(&connections).map_err(|e| fail(&connections, e.to_string()))?;
            let value: Value = serde_json::from_slice(&text).map_err(|e| fail(&connections, e.to_string()))?;
            let text = |entry: &Value, key: &str| {
                entry[key].as_str().map(str::trim).filter(|v| !v.is_empty()).map(str::to_owned)
            };
            for (name, entry) in value["connections"].as_object().unwrap_or(&Map::new()) {
                let kind = text(entry, "kind").unwrap_or_default();
                legacy.connections.push((name.clone(), kind, text(entry, "base_url"), text(entry, "api_key")));
            }
            legacy.connections_file = Some(connections);
        }
        let gemini = paths.root().join(OLD_GEMINI_KEY);
        if gemini.is_file() {
            let key = std::fs::read_to_string(&gemini).map_err(|e| fail(&gemini, e.to_string()))?;
            legacy.gemini_key = Some(key.trim().to_owned()).filter(|k| !k.is_empty());
            legacy.gemini_key_file = Some(gemini);
        }
        Ok(legacy)
    }

    /// The old value of a setting: the old settings file wins over `.env`; empty is unset.
    fn value(&self, name: &str) -> Option<String> {
        self.config
            .get(name)
            .or_else(|| self.env.get(name))
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
    }

    /// Whether there is anything to migrate: an old file, or a setting or key in `.env`.
    fn found(&self) -> bool {
        self.config_file.is_some()
            || self.connections_file.is_some()
            || self.gemini_key_file.is_some()
            || MOVED.iter().chain(KIND_VARS.iter().map(|(_, key, _)| key)).any(|name| self.value(name).is_some())
    }
}

/// The variables that hold keys in `.env`, with the lines the migration adds or changes.
struct Env {
    entries: HashMap<String, String>,
    added: Vec<(String, String)>,
    changed: Vec<(String, String)>,
}

impl Env {
    /// The variable that holds `value`, from `preferred` in this order: one that has this value
    /// already, else the first free one (which is added), else a numbered fallback.
    fn claim(&mut self, preferred: &[String], value: &str) -> String {
        let numbered = (2..).map(|n| format!("{}_{n}", preferred.last().map_or("AGENT_KEY", String::as_str)));
        for var in preferred.iter().cloned().chain(numbered) {
            match self.entries.get(&var) {
                Some(have) if have == value => return var,
                Some(_) => continue,
                None => {
                    self.entries.insert(var.clone(), value.to_owned());
                    self.added.push((var.clone(), value.to_owned()));
                    return var;
                }
            }
        }
        unreachable!("the numbered names never run out")
    }

    /// Makes `var` hold `value` (the old settings file's value won over `.env`'s).
    fn put(&mut self, var: &str, value: &str) {
        match self.entries.get(var) {
            Some(have) if have == value => {}
            Some(_) => {
                self.entries.insert(var.to_owned(), value.to_owned());
                self.changed.push((var.to_owned(), value.to_owned()));
            }
            None => {
                self.entries.insert(var.to_owned(), value.to_owned());
                self.added.push((var.to_owned(), value.to_owned()));
            }
        }
    }
}

/// `AGENT_KEY_<NAME>`, the variable of a connection whose usual one is taken.
fn own_var(name: &str) -> String {
    format!("AGENT_KEY_{}", name.to_ascii_uppercase().replace('-', "_"))
}

fn is_google(url: &str) -> bool {
    url.trim_end_matches('/').starts_with("https://generativelanguage.googleapis.com")
}

/// Names of the old settings file's secrets: they move to `.env`.
fn is_secret(name: &str) -> bool {
    KIND_VARS.iter().any(|(_, key, _)| *key == name) || name.starts_with("AGENT_SECRET_")
}

/// Runs the migration where it is due; the lines to tell the user.
pub fn run(paths: &Paths, agents_dir: &Path) -> Result<Vec<String>, String> {
    let old_config = std::env::var_os("AGENT_CONFIG")
        .map_or_else(|| paths.root().join(OLD_CONFIG), PathBuf::from);
    let mut summary = Vec::new();
    if !paths.settings.exists() {
        let legacy = Legacy::read(paths, &old_config)?;
        if legacy.found() {
            summary = settings(paths, agents_dir, &legacy)?;
        }
    }
    summary.extend(move_state(paths, old_config.parent().unwrap_or(Path::new(""))));
    Ok(summary)
}

/// Renames `file` to `<file>.old`.
fn retire(file: &Path) -> Result<(), String> {
    let mut name = file.file_name().unwrap_or_default().to_owned();
    name.push(".old");
    std::fs::rename(file, file.with_file_name(name)).map_err(|e| format!("could not rename {}: {e}", file.display()))
}

fn settings(paths: &Paths, agents_dir: &Path, legacy: &Legacy) -> Result<Vec<String>, String> {
    let mut summary = Vec::new();
    let mut env = Env { entries: legacy.env.clone(), added: Vec::new(), changed: Vec::new() };
    // The old settings page kept keys in config.json; they belong in .env.
    for (name, value) in legacy.config.iter().filter(|(n, v)| is_secret(n) && !v.is_empty()) {
        env.put(name, value);
    }

    // The named connections.
    let mut connections = Connections::default();
    for (name, kind, base_url, key) in &legacy.connections {
        let mut kind = Kind::parse(kind).map_err(|e| format!("{OLD_CONNECTIONS}: {name}: {e}"))?;
        let mut base_url = base_url.clone();
        if kind == Kind::OpenAI && base_url.as_deref().is_some_and(is_google) {
            (kind, base_url) = (Kind::Gemini, None);
            summary.push(format!("connection {name}: kind openai with Google's address is now kind gemini"));
        }
        let var = key.as_deref().map(|key| env.claim(&[kind.key_var().to_owned(), own_var(name)], key));
        connections.map.insert(name.clone(), Connection { kind, base_url, key: var });
    }

    // The implicit default connection of the old settings.
    let mut default_llm = None;
    let backend = legacy.value("LLM_BACKEND").map(|b| b.to_ascii_lowercase());
    let backend_kind = match backend.as_deref() {
        None => Some(Kind::OpenAI),
        Some(name) => KIND_VARS.iter().map(|(k, ..)| *k).find(|k| k.name() == name),
    };
    match backend_kind {
        None => summary.push(format!("LLM_BACKEND {:?} is not a backend; no default connection made", backend.unwrap_or_default())),
        Some(kind) => {
            let (_, key_var, url_var) = KIND_VARS.iter().find(|(k, ..)| *k == kind).copied().unwrap_or(KIND_VARS[0]);
            let key = legacy.value(key_var);
            let mut base_url = legacy.value(url_var);
            let model = legacy.value("LLM_MODEL");
            let in_use = backend.is_some() || model.is_some() || key.is_some() || base_url.is_some();
            if in_use {
                let mut kind = kind;
                if kind == Kind::OpenAI && base_url.as_deref().is_some_and(is_google) {
                    (kind, base_url) = (Kind::Gemini, None);
                }
                // An existing connection with the same access is the default one.
                let key_value = |c: &Connection| c.key.as_ref().and_then(|v| env.entries.get(v)).cloned();
                let same = connections
                    .map
                    .iter()
                    .find(|(_, c)| c.kind == kind && c.base_url == base_url && key_value(c) == key)
                    .map(|(name, _)| name.clone());
                let name = match same {
                    Some(name) => name,
                    None => {
                        let name = [kind.name().to_owned(), format!("{}-default", kind.name())]
                            .into_iter()
                            .chain((2..).map(|n| format!("{}-default-{n}", kind.name())))
                            .find(|name| !connections.map.contains_key(name))
                            .unwrap_or_default();
                        let var = key.as_deref().map(|key| env.claim(&[key_var.to_owned(), own_var(&name)], key));
                        connections.map.insert(name.clone(), Connection { kind, base_url, key: var });
                        summary.push(format!("the default connection ({}) is now the connection {name}", kind.name()));
                        name
                    }
                };
                let model = model.unwrap_or_else(|| config::default_model(kind).to_owned());
                default_llm = Some(format!("{name}/{model}"));
            }
        }
    }

    // The Gemini key: the live voice used .geminikey or GEMINI_API_KEY; now a gemini connection has it.
    let gemini_key = legacy.gemini_key.clone().or_else(|| legacy.value("GEMINI_API_KEY"));
    if let Some(key) = &gemini_key {
        let existing = connections.first_of(Kind::Gemini).map(str::to_owned);
        match existing {
            Some(name) => {
                let var = connections.map[&name].key.clone();
                if var.as_deref().and_then(|v| env.entries.get(v)).is_some_and(|have| have != key) {
                    summary.push(format!("the Gemini key of {OLD_GEMINI_KEY} differs from the key of the connection {name}; the connection's key is used for the live voice now"));
                }
            }
            None => {
                let var = env.claim(&[Kind::Gemini.key_var().to_owned()], key);
                connections.map.insert("gemini".to_owned(), Connection { kind: Kind::Gemini, base_url: None, key: Some(var) });
                summary.push(format!("the Gemini key is now the connection gemini ({})", Kind::Gemini.key_var()));
            }
        }
    }

    // The settings.
    let mut file = Map::new();
    for setting in SETTINGS {
        let Some(text) = legacy.value(setting.env) else { continue };
        match config::parse_text(setting, &text) {
            Ok(value) => config::set_path(&mut file, setting.name, value),
            Err(e) => summary.push(format!("{} left out: {e}", setting.env)),
        }
    }
    file.insert("connections".into(), connections.to_json());

    // The agent profiles.
    let tools: Option<Vec<String>> = legacy
        .value("AGENT_TOOLS")
        .map(|t| t.split(',').map(|n| n.trim().to_owned()).filter(|n| !n.is_empty()).collect::<Vec<_>>())
        .filter(|t| !t.is_empty());
    let disabled: Vec<String> = legacy
        .value("AGENT_DISABLED_SKILLS")
        .map(|t| t.split(',').map(|n| n.trim().to_owned()).filter(|n| !n.is_empty()).collect())
        .unwrap_or_default();
    let llm = default_llm.or_else(|| connections.suggested_llm());
    let wanted = DefaultProfile { llm, tools, disabled_skills: disabled };
    summary.extend(profiles(agents_dir, &wanted, &connections)?);

    // Write: keys, then the settings file (after which this does not run again), then the rest.
    backup_env(&paths.env)?;
    for (var, value) in &env.changed {
        envfile::set(&paths.env, var, value)?;
    }
    envfile::append(&paths.env, "keys moved here by the migration to settings.json", &env.added)?;
    let mut text = serde_json::to_vec_pretty(&file).map_err(|e| e.to_string())?;
    text.push(b'\n');
    config::write_private(&paths.settings, &text)?;
    let commented = envfile::comment_out(&paths.env, &MOVED, "moved to settings.json or agents/default/AGENT.md")?;
    if !commented.is_empty() {
        summary.push(format!("settings of .env now in settings.json: {} (the lines are commented out)", commented.join(", ")));
    }
    if !env.added.is_empty() {
        let names: Vec<&str> = env.added.iter().map(|(n, _)| n.as_str()).collect();
        summary.push(format!("keys added to .env: {}", names.join(", ")));
    }
    for (file, what) in [
        (&legacy.config_file, "config.json"),
        (&legacy.connections_file, "connections.json"),
        (&legacy.gemini_key_file, ".geminikey"),
    ] {
        if let Some(file) = file {
            retire(file)?;
            summary.push(format!("{what} -> {what}.old"));
        }
    }
    let names: Vec<&str> = connections.names().collect();
    summary.insert(0, format!("wrote {} with the connections: {}", paths.settings.display(), if names.is_empty() { "none".to_owned() } else { names.join(", ") }));
    Ok(summary)
}

/// A private copy of `.env` before the first change, kept as `.env.old`.
fn backup_env(env: &Path) -> Result<(), String> {
    let mut name = env.file_name().unwrap_or_default().to_owned();
    name.push(".old");
    let backup = env.with_file_name(name);
    match std::fs::read(env) {
        Ok(bytes) if !backup.exists() => config::write_private(&backup, &bytes),
        _ => Ok(()),
    }
}

/// Creates the default agent's profile, or adds what it and the other agents are missing: a
/// model (they used the implicit default connection), and the old global tools and skills.
fn profiles(dir: &Path, wanted: &DefaultProfile, connections: &Connections) -> Result<Vec<String>, String> {
    let mut summary = Vec::new();
    if agents::ensure_default(dir, wanted)? {
        summary.push(format!("created {}/{}/{}", dir.display(), agents::DEFAULT, agents::FILE));
    }
    for profile in agents::discover(dir).profiles {
        let mut add: Vec<(&str, String)> = Vec::new();
        if profile.llm.is_none() {
            match &wanted.llm {
                Some(llm) => add.push(("llm", llm.clone())),
                None => summary.push(format!("agent {}: no model; set `llm: <connection>/<model>`", profile.name)),
            }
        }
        if let (None, Some(tools)) = (&profile.tools, &wanted.tools) {
            add.push(("tools", format!("[{}]", tools.join(", "))));
        }
        if profile.skills.is_none() && profile.disabled_skills.is_none() && !wanted.disabled_skills.is_empty() {
            add.push(("disabled_skills", format!("[{}]", wanted.disabled_skills.join(", "))));
        }
        if !add.is_empty() {
            let text = std::fs::read_to_string(&profile.location).map_err(|e| format!("{}: {e}", profile.location.display()))?;
            if let Some(changed) = agents::with_fields(&text, &add) {
                std::fs::write(&profile.location, changed).map_err(|e| format!("{}: {e}", profile.location.display()))?;
                let fields: Vec<&str> = add.iter().map(|(k, _)| *k).collect();
                summary.push(format!("agent {}: added {}", profile.name, fields.join(", ")));
            }
        }
        summary.extend(live_warning(&profile.name, profile.live.as_deref(), connections));
    }
    Ok(summary)
}

/// Gemini live models used to take any label before the `/`; now it names a gemini connection.
fn live_warning(agent: &str, live: Option<&str>, connections: &Connections) -> Option<String> {
    let reference = ModelRef::parse(live?).ok()?;
    let model = reference.model.as_deref()?;
    let ok = connections.get(&reference.connection).is_some_and(|c| c.kind == Kind::Gemini);
    (Backend::for_model(model) == Backend::Gemini && !ok).then(|| match connections.first_of(Kind::Gemini) {
        Some(gemini) => format!("agent {agent}: `live: {live}` needs a gemini connection; change it to `live: {gemini}/{model}`", live = live.unwrap_or_default()),
        None => format!("agent {agent}: `live: {}` needs a connection of kind gemini", live.unwrap_or_default()),
    })
}

/// Moves the state files from next to the old settings file (`sessions/` from the working
/// directory) into the data directory, where they are not yet.
fn move_state(paths: &Paths, old_dir: &Path) -> Vec<String> {
    let mut summary = Vec::new();
    for name in STATE {
        let from = if name == "sessions" { paths.root().join(name) } else { old_dir.join(name) };
        let to = paths.data.join(name);
        if !from.exists() || from == to {
            continue;
        }
        if to.exists() {
            summary.push(format!("{} exists in {} and in {}: left both", name, from.parent().unwrap_or(Path::new("")).display(), paths.data.display()));
            continue;
        }
        let moved = std::fs::create_dir_all(&paths.data).and_then(|()| std::fs::rename(&from, &to));
        summary.push(match moved {
            Ok(()) => format!("moved {} to {}", from.display(), to.display()),
            Err(e) => format!("could not move {} to {}: {e}", from.display(), to.display()),
        });
    }
    summary
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("agent_migrate_{}_{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("agents/talk")).unwrap();
        dir
    }

    /// A layout like a real checkout: an OpenAI and a Gemini connection (Gemini through
    /// the OpenAI-compatible address), a talk agent on Gemini chat and Gemini live, the
    /// tools limited in `.env`, a Gemini key in `.geminikey`, state files next to the settings.
    fn old_project(name: &str) -> (Paths, PathBuf) {
        let dir = dir(name);
        fs::write(dir.join(".env"), "# my setup\nLLM_BACKEND=\nOPENAI_API_KEY=sk-env\nOLLAMA_API_BASE_URL=\nAGENT_TOOLS=\nAGENT_JS_ALLOWED_HOSTS=paperless.local\nAGENT_SECRET_PAPERLESS='paperless.local Token abc'\n").unwrap();
        fs::write(dir.join("config.json"), r#"{"AGENT_TOOLS": "use_skill,agent,ask_user,execute", "AGENT_DISABLED_SKILLS": "creating-skills", "AGENT_TIMEZONE": "Europe/Berlin", "AGENT_MAX_PARALLEL": "3"}"#).unwrap();
        fs::write(
            dir.join("connections.json"),
            r#"{"connections": {
                "openai": {"kind": "openai", "base_url": null, "api_key": "sk-conn"},
                "gemini": {"kind": "openai", "base_url": "https://generativelanguage.googleapis.com/v1beta/openai", "api_key": "g-conn"}}}"#,
        )
        .unwrap();
        fs::write(dir.join(".geminikey"), "g-live\n").unwrap();
        fs::write(dir.join("devices.json"), "{}").unwrap();
        fs::write(dir.join("auth.json"), "{}").unwrap();
        fs::create_dir_all(dir.join("sessions")).unwrap();
        fs::write(dir.join("sessions/one.json"), "{}").unwrap();
        fs::create_dir_all(dir.join("schedules")).unwrap();
        fs::write(
            dir.join("agents/talk/AGENT.md"),
            "---\nname: talk\ndescription: Voice\nllm: gemini/gemini-3.5-flash-lite\nlive: gemini/gemini-3.8-live\nvoice: Aoede\ntools: [use_skill]\n---\nTalk.\n",
        )
        .unwrap();
        fs::create_dir_all(dir.join("agents/plain")).unwrap();
        fs::write(dir.join("agents/plain/AGENT.md"), "---\nname: plain\ndescription: No model\n---\nPlain.\n").unwrap();
        (Paths::in_dir(&dir), dir)
    }

    fn read(path: &Path) -> String {
        fs::read_to_string(path).unwrap()
    }

    #[test]
    fn a_real_looking_layout_is_migrated() {
        let (paths, dir) = old_project("real");
        let summary = run(&paths, &dir.join("agents")).unwrap();
        let text = summary.join("\n");

        // Settings: connections by name with variable references, no keys; settings moved.
        let settings = read(&paths.settings);
        assert!(!settings.contains("sk-") && !settings.contains("g-conn") && !settings.contains("g-live"), "{settings}");
        let file: Value = serde_json::from_str(&settings).unwrap();
        assert_eq!(file["connections"]["gemini"], serde_json::json!({"kind": "gemini", "key": "GEMINI_API_KEY"}));
        assert_eq!(file["connections"]["openai"]["kind"], "openai");
        assert_eq!((&file["timezone"], &file["max_parallel"]), (&serde_json::json!("Europe/Berlin"), &serde_json::json!(3)));
        assert_eq!(file["javascript"]["allowed_hosts"], serde_json::json!(["paperless.local"]));
        // It is a valid configuration, and the keys resolve.
        let config = config::Config::load_from(&paths.settings).unwrap();
        config.validate().unwrap();
        assert_eq!(config.connection("openai").unwrap().api_key.as_deref(), Some("sk-conn"));
        assert_eq!(config.connection("gemini").unwrap().api_key.as_deref(), Some("g-conn"));

        // .env: appended to, comments kept, moved settings commented out, nothing else rewritten.
        let env = read(&paths.env);
        assert!(env.starts_with("# my setup\n# moved to settings.json or agents/default/AGENT.md: LLM_BACKEND=\nOPENAI_API_KEY=sk-env\n"), "{env}");
        assert!(env.contains("AGENT_SECRET_PAPERLESS='paperless.local Token abc'"), "{env}");
        assert!(env.contains("AGENT_KEY_OPENAI='sk-conn'") && env.contains("GEMINI_API_KEY='g-conn'"), "{env}");
        assert_eq!(read(&dir.join(".env.old")).lines().next(), Some("# my setup"));

        // The implicit default (OpenAI, key from .env) is a connection of its own: the key differs.
        assert!(file["connections"]["openai-default"]["key"] == "OPENAI_API_KEY", "{file}");
        let profile = read(&dir.join("agents/default/AGENT.md"));
        assert!(profile.contains("llm: openai-default/") && profile.contains("tools: [use_skill, agent, ask_user, execute]") && profile.contains("disabled_skills: [creating-skills]"), "{profile}");
        let agents = agents::discover(&dir.join("agents"));
        assert!(agents.warnings.is_empty(), "{:?}", agents.warnings);
        // Agents without a model get the default one and the old tools; the talk agent keeps its own.
        let plain = agents.get("plain").unwrap();
        assert_eq!(plain.llm.as_ref().unwrap().connection, "openai-default");
        assert_eq!(plain.tools.as_deref(), Some(&["use_skill".to_owned(), "agent".into(), "ask_user".into(), "execute".into()][..]));
        let talk = agents.get("talk").unwrap();
        assert_eq!((talk.llm.as_ref().unwrap().to_string().as_str(), talk.live.as_deref()), ("gemini/gemini-3.5-flash-lite", Some("gemini/gemini-3.8-live")));
        assert_eq!(talk.tools.as_deref(), Some(&["use_skill".to_owned()][..]));

        // Old files are renamed, the state is in data/.
        for old in ["config.json", "connections.json", ".geminikey"] {
            assert!(!dir.join(old).exists() && dir.join(format!("{old}.old")).exists(), "{old}");
        }
        for state in ["devices.json", "auth.json", "sessions/one.json", "schedules"] {
            assert!(paths.data.join(state).exists() && !dir.join(state).exists(), "{state}");
        }
        assert!(text.contains("gemini is now kind gemini") || text.contains("kind gemini"), "{text}");
        assert!(!text.contains("sk-") && !text.contains("g-conn"), "the summary shows no key: {text}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn it_runs_once_and_changes_nothing_the_second_time() {
        let (paths, dir) = old_project("twice");
        run(&paths, &dir.join("agents")).unwrap();
        let before = (read(&paths.settings), read(&paths.env), read(&dir.join("agents/default/AGENT.md")));
        assert!(run(&paths, &dir.join("agents")).unwrap().is_empty());
        assert_eq!(before, (read(&paths.settings), read(&paths.env), read(&dir.join("agents/default/AGENT.md"))));
        // Old files that come back are left alone once settings.json exists.
        fs::write(dir.join("config.json"), r#"{"AGENT_TIMEZONE": "UTC"}"#).unwrap();
        assert!(run(&paths, &dir.join("agents")).unwrap().is_empty());
        assert!(!read(&paths.settings).contains("UTC"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_fresh_directory_has_nothing_to_migrate() {
        let dir = dir("fresh");
        let paths = Paths::in_dir(&dir);
        assert!(run(&paths, &dir.join("agents")).unwrap().is_empty());
        assert!(!paths.settings.exists() && !paths.data.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_implicit_default_connection_becomes_a_named_one() {
        let dir = dir("implicit");
        let paths = Paths::in_dir(&dir);
        fs::write(dir.join(".env"), "LLM_BACKEND=ollama\nLLM_MODEL=qwen3\nOLLAMA_API_BASE_URL=http://gpu:11434\nOLLAMA_API_KEY=tok\n").unwrap();
        run(&paths, &dir.join("agents")).unwrap();
        let config = config::Config::load_from(&paths.settings).unwrap();
        let local = config.connections().get("ollama").unwrap();
        assert_eq!((local.kind, local.base_url.as_deref(), local.key.as_deref()), (Kind::Ollama, Some("http://gpu:11434"), Some("OLLAMA_API_KEY")));
        assert!(read(&dir.join("agents/default/AGENT.md")).contains("llm: ollama/qwen3\n"));
        // The key stayed where it was: nothing was appended.
        assert!(!read(&paths.env).contains("migration"), "{}", read(&paths.env));
        // Only a key in .env (the old default backend was OpenAI) works as well.
        let dir2 = self::dir("keyonly");
        fs::write(dir2.join(".env"), "OPENAI_API_KEY=sk-x\n").unwrap();
        let paths = Paths::in_dir(&dir2);
        run(&paths, &dir2.join("agents")).unwrap();
        assert!(read(&dir2.join("agents/default/AGENT.md")).contains("llm: openai/gpt"));
        let config = config::Config::load_from(&paths.settings).unwrap();
        assert!(config.model_for(&ModelRef::parse("openai/gpt-5.5").unwrap()).is_ok());
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&dir2);
    }

    #[test]
    fn keys_move_into_env_and_are_shared_when_identical() {
        let dir = dir("keys");
        let paths = Paths::in_dir(&dir);
        fs::write(dir.join(".env"), "OPENAI_API_KEY=sk-same\n").unwrap();
        // The old settings page kept keys in config.json, where they won over .env.
        fs::write(dir.join("config.json"), r#"{"ANTHROPIC_API_KEY": "sk-ant", "OPENAI_API_KEY": "sk-page"}"#).unwrap();
        fs::write(
            dir.join("connections.json"),
            r#"{"connections": {"a": {"kind": "openai", "api_key": "sk-page"}, "b": {"kind": "openai", "api_key": "sk-other"}, "c": {"kind": "anthropic", "api_key": "sk-ant"}}}"#,
        )
        .unwrap();
        run(&paths, &dir.join("agents")).unwrap();
        let config = config::Config::load_from(&paths.settings).unwrap();
        let var = |name: &str| config.connections().get(name).unwrap().key.clone().unwrap();
        // `a` has the key that .env now has (config.json's replaced it); `b` gets a variable of its own.
        assert_eq!((var("a").as_str(), var("b").as_str(), var("c").as_str()), ("OPENAI_API_KEY", "AGENT_KEY_B", "ANTHROPIC_API_KEY"));
        assert_eq!(config.connection("b").unwrap().api_key.as_deref(), Some("sk-other"));
        assert_eq!(config.connection("a").unwrap().api_key.as_deref(), Some("sk-page"));
        assert!(!read(&paths.settings).contains("sk-"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn state_moves_only_where_it_is_not_yet() {
        let dir = dir("state");
        let paths = Paths::in_dir(&dir);
        fs::write(dir.join("hooks.json"), "old").unwrap();
        fs::create_dir_all(&paths.data).unwrap();
        fs::write(paths.data.join("hooks.json"), "new").unwrap();
        fs::write(dir.join("devices.json"), "{}").unwrap();
        let summary = run(&paths, &dir.join("agents")).unwrap();
        assert_eq!(read(&paths.data.join("hooks.json")), "new");
        assert!(dir.join("hooks.json").exists() && summary.iter().any(|l| l.contains("left both")), "{summary:?}");
        assert!(paths.data.join("devices.json").exists() && !dir.join("devices.json").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn live_voice_labels_that_are_not_connections_are_pointed_out() {
        let mut connections = Connections::default();
        connections.map.insert("gemini".into(), Connection { kind: Kind::Gemini, base_url: None, key: None });
        assert!(live_warning("a", Some("gemini/gemini-3.8-live"), &connections).is_none());
        let warning = live_warning("a", Some("google/gemini-3.8-live"), &connections).unwrap();
        assert!(warning.contains("live: gemini/gemini-3.8-live"), "{warning}");
        assert!(live_warning("a", Some("openai/gpt-live-1.1"), &connections).is_none());
    }
}
