//! Connections: named access to an LLM provider (kind, base URL, API key), stored in
//! `connections.json` next to the settings file and edited on the web UI's settings page.
//!
//! The `LLM_BACKEND`, `*_BASE_URL` and `*_API_KEY` settings form the implicit connection
//! [`DEFAULT`], so setups without this file keep working. Models are referred to as
//! `<connection>/<model>` (see [`ModelRef`]). Keys are never sent back to the page: the
//! public form only says whether a key is set.

use crate::config::write_private;
use crate::hooks::valid_name;
use rig_core::serde_json::{self, Map, Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const FILE: &str = "connections.json";

/// The name of the implicit connection made of the configured backend and its settings.
pub const DEFAULT: &str = "default";

/// The connections file next to the settings file.
pub fn path_for(config: &Path) -> PathBuf {
    config.with_file_name(FILE)
}

/// The kind of provider a connection talks to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    /// OpenAI, or any server with an OpenAI-compatible API (with a base URL).
    OpenAI,
    Anthropic,
    Ollama,
}

impl Kind {
    pub const ALL: [Kind; 3] = [Kind::OpenAI, Kind::Anthropic, Kind::Ollama];

    pub fn name(self) -> &'static str {
        match self {
            Self::OpenAI => "openai",
            Self::Anthropic => "anthropic",
            Self::Ollama => "ollama",
        }
    }

    pub fn parse(name: &str) -> Result<Self, String> {
        Self::ALL
            .into_iter()
            .find(|kind| kind.name() == name)
            .ok_or_else(|| format!("unknown kind {name:?}; use openai, anthropic or ollama"))
    }

    /// Whether requests need an API key (Ollama's is optional).
    pub fn needs_key(self) -> bool {
        self != Self::Ollama
    }
}

/// Access to one provider.
#[derive(Clone, PartialEq)]
pub struct Connection {
    pub kind: Kind,
    /// The API's address; `None` uses the provider's default.
    pub base_url: Option<String>,
    pub api_key: Option<String>,
}

// Not derived: the key must not end up in a log.
impl std::fmt::Debug for Connection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Connection")
            .field("kind", &self.kind)
            .field("base_url", &self.base_url)
            .field("key_set", &self.api_key.is_some())
            .finish()
    }
}

/// What an edit does to a connection's key.
#[derive(Clone, Debug, PartialEq)]
pub enum Key {
    /// The stored key stays (the page never has it).
    Keep,
    Clear,
    Set(String),
}

impl Connection {
    /// What the page may see: everything but the key.
    pub fn to_public(&self, name: &str) -> Value {
        json!({
            "name": name,
            "kind": self.kind.name(),
            "base_url": self.base_url,
            "key_set": self.api_key.is_some(),
        })
    }

    fn to_json(&self) -> Value {
        json!({"kind": self.kind.name(), "base_url": self.base_url, "api_key": self.api_key})
    }

    fn from_json(value: &Value) -> Result<Self, String> {
        let text = |key: &str| {
            value[key]
                .as_str()
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_owned)
        };
        Ok(Self {
            kind: Kind::parse(value["kind"].as_str().unwrap_or_default())?,
            base_url: text("base_url"),
            api_key: text("api_key"),
        })
    }
}

/// The checked fields of an edit as the page sends them.
#[derive(Debug, PartialEq)]
pub struct Edit {
    pub name: String,
    pub kind: Kind,
    pub base_url: Option<String>,
    pub key: Key,
}

impl Edit {
    /// `{"name", "kind", "base_url", "api_key"}`; an absent or `null` key stays as it is, an
    /// empty one removes it.
    pub fn parse(body: &Value) -> Result<Self, String> {
        let name = body["name"].as_str().unwrap_or_default().trim().to_owned();
        if !valid_name(&name) {
            return Err("the name may have lowercase letters, digits, - and _ (at most 40)".into());
        }
        if name == DEFAULT {
            return Err(format!(
                "{DEFAULT} is the connection made of the LLM_* settings; choose another name"
            ));
        }
        let base_url = match body["base_url"].as_str().map(str::trim) {
            None | Some("") => None,
            Some(url) => match reqwest::Url::parse(url) {
                Ok(parsed) if matches!(parsed.scheme(), "http" | "https") && parsed.host().is_some() => {
                    Some(url.to_owned())
                }
                _ => return Err("the base URL must be a http(s) URL".into()),
            },
        };
        let key = match &body["api_key"] {
            Value::Null => Key::Keep,
            Value::String(key) if key.trim().is_empty() => Key::Clear,
            Value::String(key) => Key::Set(key.trim().to_owned()),
            _ => return Err("api_key must be text".into()),
        };
        Ok(Self {
            name,
            kind: Kind::parse(body["kind"].as_str().unwrap_or_default())?,
            base_url,
            key,
        })
    }
}

/// All named connections, kept in sync with the file.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Connections {
    map: BTreeMap<String, Connection>,
}

impl Connections {
    /// A missing file means no connections.
    pub fn load(path: &Path) -> Result<Self, String> {
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        let fail = |e: String| format!("{}: {e}", path.display());
        let value: Value = serde_json::from_slice(&bytes).map_err(|e| fail(e.to_string()))?;
        let mut map = BTreeMap::new();
        for (name, entry) in value["connections"].as_object().unwrap_or(&Map::new()) {
            if !valid_name(name) || name == DEFAULT {
                return Err(fail(format!("{name:?} is not a valid connection name")));
            }
            let connection = Connection::from_json(entry).map_err(|e| fail(format!("{name}: {e}")))?;
            map.insert(name.clone(), connection);
        }
        Ok(Self { map })
    }

    fn save(&self, path: &Path) -> Result<(), String> {
        let connections: Map<String, Value> =
            self.map.iter().map(|(name, c)| (name.clone(), c.to_json())).collect();
        let mut bytes = serde_json::to_vec_pretty(&json!({"connections": connections}))
            .map_err(|e| e.to_string())?;
        bytes.push(b'\n');
        write_private(path, &bytes)
    }

    pub fn get(&self, name: &str) -> Option<&Connection> {
        self.map.get(name)
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.map.keys().map(String::as_str)
    }

    /// The connections for the page, without their keys.
    pub fn to_public(&self) -> Vec<Value> {
        self.map.iter().map(|(name, c)| c.to_public(name)).collect()
    }

    /// Adds a connection or changes an existing one, and writes the file; a failure leaves
    /// both as they were. `create` refuses a name that exists, a change one that doesn't.
    pub fn upsert(&mut self, path: &Path, edit: Edit, create: bool) -> Result<(), String> {
        let old = self.map.get(&edit.name).cloned();
        match (create, &old) {
            (true, Some(_)) => return Err("a connection with this name exists".into()),
            (false, None) => return Err("no such connection".into()),
            _ => {}
        }
        let api_key = match edit.key {
            Key::Keep => old.and_then(|c| c.api_key),
            Key::Clear => None,
            Key::Set(key) => Some(key),
        };
        let connection = Connection { kind: edit.kind, base_url: edit.base_url, api_key };
        let previous = self.map.insert(edit.name.clone(), connection);
        self.saved_or_restored(path, &edit.name, previous)
    }

    /// Removes a connection and writes the file.
    pub fn remove(&mut self, path: &Path, name: &str) -> Result<(), String> {
        let previous = self.map.remove(name).ok_or("no such connection")?;
        self.saved_or_restored(path, name, Some(previous))
    }

    /// Writes the file; if that fails `name` gets its `previous` value back.
    fn saved_or_restored(&mut self, path: &Path, name: &str, previous: Option<Connection>) -> Result<(), String> {
        self.save(path).inspect_err(|_| match previous {
            Some(connection) => {
                self.map.insert(name.to_owned(), connection);
            }
            None => {
                self.map.remove(name);
            }
        })
    }
}

/// A model on a connection: `<connection>/<model>`, e.g. `openai/gpt-5.5-mini`. Without a
/// model the connection's default is used; `default` alone is the configured backend and model.
#[derive(Clone, Debug, PartialEq)]
pub struct ModelRef {
    pub connection: String,
    pub model: Option<String>,
}

impl Default for ModelRef {
    fn default() -> Self {
        Self { connection: DEFAULT.to_owned(), model: None }
    }
}

impl std::fmt::Display for ModelRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.model {
            Some(model) => write!(f, "{}/{model}", self.connection),
            None => f.write_str(&self.connection),
        }
    }
}

impl ModelRef {
    /// Splits at the first `/`: model names may contain more (`openrouter/openai/gpt-4o`).
    pub fn parse(text: &str) -> Result<Self, String> {
        let text = text.trim();
        let (connection, model) = match text.split_once('/') {
            Some((connection, model)) => (connection, Some(model.trim())),
            None => (text, None),
        };
        if connection.is_empty() && model.is_none() {
            return Ok(Self::default());
        }
        if !valid_name(connection) {
            return Err(format!(
                "{text:?} is not a model reference: use <connection>/<model>, e.g. openai/gpt-5.5-mini"
            ));
        }
        if model.is_some_and(str::is_empty) {
            return Err(format!("{text:?} names no model after the /"));
        }
        Ok(Self { connection: connection.to_owned(), model: model.map(str::to_owned) })
    }

    /// Whether this is the configured backend with its configured model.
    pub fn is_default(&self) -> bool {
        self.connection == DEFAULT && self.model.is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("agent_connections_{}_{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join(FILE)
    }

    fn edit(body: Value) -> Edit {
        Edit::parse(&body).unwrap()
    }

    #[test]
    fn model_references_are_parsed() {
        let parse = |text: &str| ModelRef::parse(text).unwrap();
        assert!(parse("").is_default() && parse("default").is_default() && parse(" default ").is_default());
        let openai = parse("openai/gpt-5.5-mini");
        assert_eq!((openai.connection.as_str(), openai.model.as_deref()), ("openai", Some("gpt-5.5-mini")));
        assert_eq!(openai.to_string(), "openai/gpt-5.5-mini");
        // Only the first slash separates; the model may have more.
        assert_eq!(parse("router/openai/gpt-4o").model.as_deref(), Some("openai/gpt-4o"));
        // A connection alone uses its default model; `default/<model>` another model on the configured backend.
        assert_eq!(parse("local"), ModelRef { connection: "local".into(), model: None });
        assert!(!parse("default/other").is_default());
        for bad in ["Has Space/m", "openai/", "/m", "a b"] {
            assert!(ModelRef::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn edits_are_checked() {
        let ok = edit(json!({"name": "local", "kind": "ollama", "base_url": " http://gpu:11434 "}));
        assert_eq!(ok, Edit { name: "local".into(), kind: Kind::Ollama, base_url: Some("http://gpu:11434".into()), key: Key::Keep });
        assert_eq!(edit(json!({"name": "a", "kind": "openai", "api_key": "  "})).key, Key::Clear);
        assert_eq!(edit(json!({"name": "a", "kind": "openai", "api_key": " sk "})).key, Key::Set("sk".into()));
        assert_eq!(edit(json!({"name": "a", "kind": "openai", "base_url": ""})).base_url, None);
        for bad in [
            json!({"name": "default", "kind": "openai"}),
            json!({"name": "A b", "kind": "openai"}),
            json!({"name": "a", "kind": "gemini"}),
            json!({"name": "a", "kind": "openai", "base_url": "ftp://x"}),
            json!({"name": "a", "kind": "openai", "base_url": "not a url"}),
            json!({"name": "a", "kind": "openai", "api_key": 5}),
        ] {
            assert!(Edit::parse(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn connections_are_saved_privately_and_keys_are_never_listed() {
        let path = temp("save");
        assert_eq!(Connections::load(&path).unwrap(), Connections::default()); // no file yet
        let mut connections = Connections::default();
        connections.upsert(&path, edit(json!({"name": "openai", "kind": "openai", "api_key": "sk-secret"})), true).unwrap();
        connections.upsert(&path, edit(json!({"name": "local", "kind": "ollama", "base_url": "http://gpu:11434"})), true).unwrap();

        let listed = Value::Array(connections.to_public()).to_string();
        assert!(!listed.contains("sk-secret"), "{listed}");
        let public = connections.to_public();
        assert_eq!((&public[1]["name"], &public[1]["key_set"]), (&json!("openai"), &json!(true)));
        assert_eq!(public[0]["key_set"], false);
        assert!(!format!("{:?}", connections.get("openai")).contains("sk-secret"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o077, 0);
        }

        // A fresh load has the keys; the file has the documented shape.
        let loaded = Connections::load(&path).unwrap();
        assert_eq!(loaded, connections);
        assert_eq!(loaded.get("openai").unwrap().api_key.as_deref(), Some("sk-secret"));
        assert_eq!(loaded.names().collect::<Vec<_>>(), ["local", "openai"]);

        // Editing without a key keeps it; an empty one removes it.
        let mut loaded = loaded;
        loaded.upsert(&path, edit(json!({"name": "openai", "kind": "openai", "base_url": "https://x.test/v1"})), false).unwrap();
        assert_eq!(loaded.get("openai").unwrap().api_key.as_deref(), Some("sk-secret"));
        loaded.upsert(&path, edit(json!({"name": "openai", "kind": "openai", "api_key": ""})), false).unwrap();
        assert_eq!(Connections::load(&path).unwrap().get("openai").unwrap().api_key, None);

        // Creating needs a new name, changing an existing one.
        assert!(loaded.upsert(&path, edit(json!({"name": "local", "kind": "ollama"})), true).is_err());
        assert!(loaded.upsert(&path, edit(json!({"name": "nope", "kind": "ollama"})), false).is_err());
        loaded.remove(&path, "local").unwrap();
        assert!(loaded.remove(&path, "local").is_err());
        assert_eq!(Connections::load(&path).unwrap().names().collect::<Vec<_>>(), ["openai"]);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_file_in_the_documented_format_loads_and_a_broken_one_is_an_error() {
        let path = temp("format");
        std::fs::write(
            &path,
            r#"{"connections": {
                 "openai": {"kind": "openai", "base_url": null, "api_key": "sk-x"},
                 "local":  {"kind": "ollama", "base_url": "http://gpu:11434"}}}"#,
        )
        .unwrap();
        let connections = Connections::load(&path).unwrap();
        assert_eq!(connections.get("local").unwrap().kind, Kind::Ollama);
        assert_eq!(connections.get("local").unwrap().api_key, None);
        assert_eq!(connections.get("openai").unwrap().base_url, None);
        for bad in [
            "not json",
            r#"{"connections": {"x": {"kind": "gemini"}}}"#,
            r#"{"connections": {"default": {"kind": "openai"}}}"#,
            r#"{"connections": {"A B": {"kind": "openai"}}}"#,
        ] {
            std::fs::write(&path, bad).unwrap();
            assert!(Connections::load(&path).is_err(), "{bad}");
        }
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
}
