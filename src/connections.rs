//! Connections: named access to an LLM provider, the `connections` of `settings.json`. A
//! connection has a kind, an optional base URL and the NAME of the environment variable that
//! holds its API key (in `.env`): the settings never contain a key.
//!
//! Models are referred to as `<connection>/<model>` (see [`ModelRef`]). The page never gets a
//! key: the public form only says whether the variable has a value.

use crate::hooks::valid_name;
use rig_core::serde_json::{Map, Value, json};
use std::collections::BTreeMap;

/// Google's OpenAI-compatible endpoint, which a [`Kind::Gemini`] connection talks to for chat.
pub const GEMINI_BASE_URL: &str = "https://generativelanguage.googleapis.com/v1beta/openai";

/// The kind of provider a connection talks to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    /// OpenAI, or any server with an OpenAI-compatible API (with a base URL).
    OpenAI,
    Anthropic,
    Ollama,
    /// Google Gemini: chat through its OpenAI-compatible endpoint (the address is implied) and
    /// the live voice (`live: <connection>/gemini-...`).
    Gemini,
}

impl Kind {
    pub const ALL: [Kind; 4] = [Kind::OpenAI, Kind::Anthropic, Kind::Ollama, Kind::Gemini];

    pub fn name(self) -> &'static str {
        match self {
            Self::OpenAI => "openai",
            Self::Anthropic => "anthropic",
            Self::Ollama => "ollama",
            Self::Gemini => "gemini",
        }
    }

    pub fn parse(name: &str) -> Result<Self, String> {
        Self::ALL
            .into_iter()
            .find(|kind| kind.name() == name)
            .ok_or_else(|| format!("unknown kind {name:?}; use openai, anthropic, ollama or gemini"))
    }

    /// Whether requests need an API key (Ollama's is optional).
    pub fn needs_key(self) -> bool {
        self != Self::Ollama
    }

    /// The variable a connection of this kind keeps its key in unless told otherwise.
    pub fn key_var(self) -> &'static str {
        match self {
            Self::OpenAI => "OPENAI_API_KEY",
            Self::Anthropic => "ANTHROPIC_API_KEY",
            Self::Ollama => "OLLAMA_API_KEY",
            Self::Gemini => "GEMINI_API_KEY",
        }
    }
}

/// Whether `name` can be an environment variable that holds a key.
pub fn valid_var(name: &str) -> bool {
    name.len() <= 64
        && name.starts_with(|c: char| c.is_ascii_uppercase())
        && name.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
}

/// A connection as the settings file has it.
#[derive(Clone, Debug, PartialEq)]
pub struct Connection {
    pub kind: Kind,
    /// The API's address; `None` uses the provider's default (always for Gemini).
    pub base_url: Option<String>,
    /// The name of the environment variable with the API key.
    pub key: Option<String>,
}

/// A connection with its key looked up, to talk to the provider.
#[derive(Clone, PartialEq)]
pub struct Access {
    pub kind: Kind,
    pub base_url: Option<String>,
    pub api_key: Option<String>,
}

// Not derived: the key must not end up in a log.
impl std::fmt::Debug for Access {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Access")
            .field("kind", &self.kind)
            .field("base_url", &self.base_url)
            .field("key_set", &self.api_key.is_some())
            .finish()
    }
}

impl Connection {
    fn to_json(&self) -> Value {
        let mut map = Map::new();
        map.insert("kind".into(), json!(self.kind.name()));
        if let Some(url) = &self.base_url {
            map.insert("base_url".into(), json!(url));
        }
        if let Some(key) = &self.key {
            map.insert("key".into(), json!(key));
        }
        Value::Object(map)
    }

    fn from_json(value: &Value) -> Result<Self, String> {
        let text = |key: &str| {
            value[key].as_str().map(str::trim).filter(|v| !v.is_empty()).map(str::to_owned)
        };
        if value.get("api_key").is_some() {
            return Err("keys belong in .env: use `\"key\": \"<VARIABLE>\"` with the variable's name".into());
        }
        let kind = Kind::parse(value["kind"].as_str().unwrap_or_default())?;
        let (base_url, key) = (text("base_url"), text("key"));
        if kind == Kind::Gemini && base_url.is_some() {
            return Err("a gemini connection has a fixed address: leave out base_url".into());
        }
        if key.as_deref().is_some_and(|k| !valid_var(k)) {
            return Err("`key` is the NAME of an environment variable (e.g. OPENAI_API_KEY), not the key itself".into());
        }
        Ok(Self { kind, base_url, key })
    }
}

/// What an edit does to a connection's key.
#[derive(Clone, Debug, PartialEq)]
pub enum Key {
    /// The stored key (and variable) stay.
    Keep,
    /// Drops the key: the connection no longer refers to a variable, and its line in `.env` goes.
    Clear,
    /// Stores the value in `.env`.
    Set(String),
}

/// The checked fields of an edit as the page sends them.
#[derive(Debug, PartialEq)]
pub struct Edit {
    pub name: String,
    pub kind: Kind,
    pub base_url: Option<String>,
    /// The variable the key lives in; without it the connection's own, else the kind's default.
    pub key_var: Option<String>,
    pub key: Key,
}

impl Edit {
    /// `{"name", "kind", "base_url", "key_var", "api_key"}`; an absent or `null` key stays as
    /// it is, an empty one removes it.
    pub fn parse(body: &Value) -> Result<Self, String> {
        let name = body["name"].as_str().unwrap_or_default().trim().to_owned();
        if !valid_name(&name) {
            return Err("the name may have lowercase letters, digits, - and _ (at most 40)".into());
        }
        let kind = Kind::parse(body["kind"].as_str().unwrap_or_default())?;
        let base_url = match body["base_url"].as_str().map(str::trim) {
            None | Some("") => None,
            Some(_) if kind == Kind::Gemini => return Err("a gemini connection has a fixed address".into()),
            Some(url) => match reqwest::Url::parse(url) {
                Ok(parsed) if matches!(parsed.scheme(), "http" | "https") && parsed.host().is_some() => {
                    Some(url.to_owned())
                }
                _ => return Err("the base URL must be a http(s) URL".into()),
            },
        };
        let key_var = match body["key_var"].as_str().map(str::trim) {
            None | Some("") => None,
            Some(var) if valid_var(var) => Some(var.to_owned()),
            Some(_) => return Err("the key variable may have capital letters, digits and _ (e.g. OPENAI_API_KEY)".into()),
        };
        let key = match &body["api_key"] {
            Value::Null => Key::Keep,
            Value::String(key) if key.trim().is_empty() => Key::Clear,
            Value::String(key) => Key::Set(key.trim().to_owned()),
            _ => return Err("api_key must be text".into()),
        };
        Ok(Self { name, kind, base_url, key_var, key })
    }
}

/// All named connections.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Connections {
    pub map: BTreeMap<String, Connection>,
}

impl Connections {
    /// Reads the `connections` object of the settings file; `None` means no connections.
    pub fn from_json(value: Option<&Value>) -> Result<Self, String> {
        let mut map = BTreeMap::new();
        for (name, entry) in value.and_then(Value::as_object).unwrap_or(&Map::new()) {
            if !valid_name(name) {
                return Err(format!("connections: {name:?} is not a valid connection name"));
            }
            let connection = Connection::from_json(entry).map_err(|e| format!("connections: {name}: {e}"))?;
            map.insert(name.clone(), connection);
        }
        Ok(Self { map })
    }

    pub fn to_json(&self) -> Value {
        Value::Object(self.map.iter().map(|(name, c)| (name.clone(), c.to_json())).collect())
    }

    pub fn get(&self, name: &str) -> Option<&Connection> {
        self.map.get(name)
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.map.keys().map(String::as_str)
    }

    /// The first connection of `kind` (by name), if any.
    pub fn first_of(&self, kind: Kind) -> Option<&str> {
        self.map.iter().find(|(_, c)| c.kind == kind).map(|(name, _)| name.as_str())
    }

    /// A model for a new default agent: the first connection (OpenAI's first) with its default model.
    pub fn suggested_llm(&self) -> Option<String> {
        let name = [Kind::OpenAI, Kind::Anthropic, Kind::Gemini, Kind::Ollama]
            .into_iter()
            .find_map(|kind| self.first_of(kind))?;
        let kind = self.map.get(name)?.kind;
        Some(format!("{name}/{}", crate::config::default_model(kind)))
    }

    /// Whether another connection than `name` keeps its key in `var`.
    pub fn var_used_by_other(&self, var: &str, name: &str) -> bool {
        self.map.iter().any(|(n, c)| n != name && c.key.as_deref() == Some(var))
    }
}

/// A model on a connection: `<connection>/<model>`, e.g. `openai/gpt-5.5-mini`. Without a
/// model the connection's default is used (only the live voice and the migration allow that).
#[derive(Clone, Debug, PartialEq)]
pub struct ModelRef {
    pub connection: String,
    pub model: Option<String>,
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
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit(body: Value) -> Edit {
        Edit::parse(&body).unwrap()
    }

    #[test]
    fn model_references_are_parsed() {
        let parse = |text: &str| ModelRef::parse(text).unwrap();
        let openai = parse("openai/gpt-5.5-mini");
        assert_eq!((openai.connection.as_str(), openai.model.as_deref()), ("openai", Some("gpt-5.5-mini")));
        assert_eq!(openai.to_string(), "openai/gpt-5.5-mini");
        // Only the first slash separates; the model may have more.
        assert_eq!(parse("router/openai/gpt-4o").model.as_deref(), Some("openai/gpt-4o"));
        assert_eq!(parse("local"), ModelRef { connection: "local".into(), model: None });
        for bad in ["Has Space/m", "openai/", "/m", "a b", ""] {
            assert!(ModelRef::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn edits_are_checked() {
        let ok = edit(json!({"name": "local", "kind": "ollama", "base_url": " http://gpu:11434 "}));
        assert_eq!(
            ok,
            Edit { name: "local".into(), kind: Kind::Ollama, base_url: Some("http://gpu:11434".into()), key_var: None, key: Key::Keep }
        );
        assert_eq!(edit(json!({"name": "a", "kind": "openai", "api_key": "  "})).key, Key::Clear);
        assert_eq!(edit(json!({"name": "a", "kind": "openai", "api_key": " sk "})).key, Key::Set("sk".into()));
        assert_eq!(edit(json!({"name": "a", "kind": "openai", "base_url": ""})).base_url, None);
        assert_eq!(edit(json!({"name": "a", "kind": "gemini", "key_var": "G_KEY"})).key_var.as_deref(), Some("G_KEY"));
        for bad in [
            json!({"name": "A b", "kind": "openai"}),
            json!({"name": "a", "kind": "mistral"}),
            json!({"name": "a", "kind": "gemini", "base_url": "https://x.test"}),
            json!({"name": "a", "kind": "openai", "base_url": "ftp://x"}),
            json!({"name": "a", "kind": "openai", "base_url": "not a url"}),
            json!({"name": "a", "kind": "openai", "api_key": 5}),
            json!({"name": "a", "kind": "openai", "key_var": "sk-lowercase"}),
        ] {
            assert!(Edit::parse(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn connections_round_trip_through_the_settings_json() {
        let json = json!({
            "openai": {"kind": "openai", "key": "OPENAI_API_KEY"},
            "gemini": {"kind": "gemini", "key": "GEMINI_API_KEY"},
            "local": {"kind": "ollama", "base_url": "http://gpu:11434"}});
        let connections = Connections::from_json(Some(&json)).unwrap();
        assert_eq!(connections.names().collect::<Vec<_>>(), ["gemini", "local", "openai"]);
        assert_eq!(connections.get("gemini").unwrap().kind, Kind::Gemini);
        assert_eq!(connections.get("local").unwrap().key, None);
        assert_eq!(connections.first_of(Kind::OpenAI), Some("openai"));
        assert!(connections.var_used_by_other("OPENAI_API_KEY", "gemini"));
        assert!(!connections.var_used_by_other("OPENAI_API_KEY", "openai"));
        assert_eq!(connections.to_json(), json);
        assert_eq!(Connections::from_json(None).unwrap(), Connections::default());
    }

    #[test]
    fn a_connection_never_holds_a_key_itself() {
        for bad in [
            json!({"x": {"kind": "openai", "key": "sk-proj-abc123"}}), // a key instead of a variable name
            json!({"x": {"kind": "openai", "api_key": "sk-x", "key": "sk-x"}}),
            json!({"x": {"kind": "gemini", "base_url": "https://x.test"}}),
            json!({"x": {"kind": "bogus"}}),
            json!({"A B": {"kind": "openai"}}),
        ] {
            assert!(Connections::from_json(Some(&bad)).is_err(), "{bad}");
        }
        let access = Access { kind: Kind::OpenAI, base_url: None, api_key: Some("sk-secret".into()) };
        assert!(!format!("{access:?}").contains("sk-secret"));
    }
}
