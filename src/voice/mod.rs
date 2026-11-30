//! Voice: what `/api/talk` devices speak with. A speech-to-speech model (GPT-Live or a Realtime API
//! model, chosen by the model name, see [`live`])
//! listens and answers by itself and delegates tasks to the agent; this module chooses it
//! from the agent's profile (`live: <connection>/<model>`, `voice`, `language`) and the
//! connections.
//!
//! Audio is PCM16 mono, little-endian; [`audio`] converts and resamples it.

pub mod audio;
pub mod live;

use crate::agents::DEFAULT;
use crate::connections::{Connection, Kind, ModelRef};
use crate::factory::Factory;
use live::{Backend, LiveConfig};
use std::sync::Arc;

/// The file (in the working directory) with the Gemini API key, if `GEMINI_API_KEY` is not set.
pub const GEMINI_KEY_FILE: &str = ".geminikey";

/// Makes the live voice settings of an agent.
pub trait LiveProvider: Send + Sync {
    fn live(&self, agent: &str) -> Result<LiveConfig, String>;
}

/// The settings from the agent's profile and the connections.
pub struct Configured {
    pub factory: Arc<Factory>,
}

/// The WebSocket address of the live endpoint of `connection` for `backend`.
pub fn live_url(connection: &Connection, backend: Backend) -> Result<String, String> {
    if connection.kind != Kind::OpenAI {
        return Err(format!("a {} connection has no live voice; use an openai connection", connection.kind.name()));
    }
    let Some(base) = &connection.base_url else {
        return Ok(format!("wss://api.openai.com/v1/{}", backend.path()));
    };
    let base = base.trim_end_matches('/');
    let socket = if let Some(rest) = base.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = base.strip_prefix("http://") {
        format!("ws://{rest}")
    } else {
        return Err(format!("the base URL {base:?} must start with http:// or https://"));
    };
    Ok(format!("{socket}/{}", backend.path()))
}

impl LiveProvider for Configured {
    fn live(&self, agent: &str) -> Result<LiveConfig, String> {
        let config = self.factory.config();
        let agents = self.factory.agents();
        let profile = agents.get(agent);
        let reference = profile
            .and_then(|p| p.live.as_deref())
            .map_or(Ok(ModelRef::default()), ModelRef::parse)
            .map_err(|e| format!("agent {agent}: `live`: {e}"))?;
        let hint = |e: String| format!("{e} (set `live: <connection>/<model>` in the profile of {agent}; the agent {DEFAULT} uses the configured connection)");
        let model = reference.model.clone().unwrap_or_else(|| live::MODEL.to_owned());
        let backend = Backend::for_model(&model);
        let voice = profile.and_then(|p| p.voice.clone()).unwrap_or_else(|| backend.default_voice().to_owned());
        let language = profile.and_then(|p| p.language.clone());
        if backend == Backend::Gemini {
            // Gemini has no connection kind: the part before the `/` is only a label, the key comes from the environment.
            let key = ["GEMINI_API_KEY", "GOOGLE_API_KEY"]
                .iter()
                .find_map(|name| std::env::var(name).ok())
                .or_else(|| std::fs::read_to_string(GEMINI_KEY_FILE).ok())
                .map(|key| key.trim().to_owned())
                .filter(|key| !key.is_empty());
            let Some(key) = key else { return Err(hint(format!("put the Gemini API key in the file {GEMINI_KEY_FILE} or in GEMINI_API_KEY"))) };
            return Ok(LiveConfig {
                backend,
                url: live::GEMINI_URL.to_owned(),
                key: Some(key),
                model,
                voice,
                language,
                delegate_model: live::DELEGATE_MODEL.to_owned(),
            });
        }
        let connection = config.connection(&reference.connection)?;
        let mut url = live_url(&connection, backend).map_err(hint)?;
        if backend == Backend::Realtime {
            url = format!("{url}?model={model}");
        }
        if connection.api_key.is_none() && connection.base_url.is_none() {
            return Err(hint("the openai connection has no API key".into()));
        }
        Ok(LiveConfig { backend, url, key: connection.api_key.clone(), model, voice, language, delegate_model: live::DELEGATE_MODEL.to_owned() })
    }
}

/// Always the same settings (tests).
#[cfg(test)]
pub struct Fixed(pub LiveConfig);

#[cfg(test)]
impl LiveProvider for Fixed {
    fn live(&self, _agent: &str) -> Result<LiveConfig, String> {
        Ok(self.0.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn connection(kind: Kind, base: Option<&str>) -> Connection {
        Connection { kind, base_url: base.map(str::to_owned), api_key: Some("k".into()) }
    }

    #[test]
    fn the_live_address_follows_the_connection() {
        let live = |c: &Connection| live_url(c, Backend::Live);
        assert_eq!(live(&connection(Kind::OpenAI, None)).unwrap(), "wss://api.openai.com/v1/live/sessions");
        assert_eq!(live_url(&connection(Kind::OpenAI, None), Backend::Realtime).unwrap(), "wss://api.openai.com/v1/realtime");
        assert_eq!(live(&connection(Kind::OpenAI, Some("https://proxy.example/v1/"))).unwrap(), "wss://proxy.example/v1/live/sessions");
        assert_eq!(live_url(&connection(Kind::OpenAI, Some("https://proxy.example/v1/")), Backend::Realtime).unwrap(), "wss://proxy.example/v1/realtime");
        assert_eq!(live(&connection(Kind::OpenAI, Some("http://localhost:9/v1"))).unwrap(), "ws://localhost:9/v1/live/sessions");
        assert!(live(&connection(Kind::OpenAI, Some("localhost:9"))).unwrap_err().contains("http"));
        assert!(live(&connection(Kind::Ollama, None)).unwrap_err().contains("no live voice"));
    }
}
