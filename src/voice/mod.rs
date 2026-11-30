//! Voice: what `/api/talk` devices speak with. A speech-to-speech model (GPT-Live or a Realtime API
//! model, chosen by the model name, see [`live`])
//! listens and answers by itself and delegates tasks to the agent; this module chooses it
//! from the agent's profile (`live: <connection>/<model>`, `voice`, `language`) and the
//! connections: `gpt-live-*` and Realtime models run on an `openai` connection, `gemini-*`
//! models on a `gemini` one (the same connection the agent's chat model can use).
//!
//! Audio is PCM16 mono, little-endian; [`audio`] converts and resamples it.

pub mod audio;
pub mod live;

use crate::connections::{Access, Kind, ModelRef};
use crate::factory::Factory;
use live::{Backend, LiveConfig};
use std::sync::Arc;

/// Makes the live voice settings of an agent.
pub trait LiveProvider: Send + Sync {
    fn live(&self, agent: &str) -> Result<LiveConfig, String>;
}

/// The settings from the agent's profile and the connections.
pub struct Configured {
    pub factory: Arc<Factory>,
}

/// The WebSocket address of the live endpoint of `access` for `backend`: Google's for a
/// Gemini connection, else OpenAI's (or the base URL's of a compatible server).
pub fn live_url(access: &Access, backend: Backend) -> Result<String, String> {
    match (backend, access.kind) {
        (Backend::Gemini, Kind::Gemini) => return Ok(live::GEMINI_URL.to_owned()),
        (Backend::Gemini, kind) => {
            return Err(format!("a Gemini model needs a gemini connection, not a {} one", kind.name()));
        }
        (_, Kind::OpenAI) => {}
        (_, Kind::Gemini) => return Err("a gemini connection has only Gemini live models (gemini-...)".into()),
        (_, kind) => {
            return Err(format!("a {} connection has no live voice; use an openai connection", kind.name()));
        }
    }
    let Some(base) = &access.base_url else {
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
        let hint = |e: String| format!("{e} (set `live: <connection>/<model>` in the profile of {agent}, e.g. `live: openai/gpt-live-1.1` or `live: gemini/gemini-3.8-live`)");
        let Some(live) = profile.and_then(|p| p.live.as_deref()) else {
            return Err(hint(format!("the agent {agent} has no live voice model")));
        };
        let reference = ModelRef::parse(live).map_err(|e| format!("agent {agent}: `live`: {e}"))?;
        let access = config.connection(&reference.connection).map_err(hint)?;
        let model = reference.model.clone().unwrap_or_else(|| {
            if access.kind == Kind::Gemini { live::GEMINI_MODEL } else { live::MODEL }.to_owned()
        });
        let backend = Backend::for_model(&model);
        let voice = profile.and_then(|p| p.voice.clone()).unwrap_or_else(|| backend.default_voice().to_owned());
        let language = profile.and_then(|p| p.language.clone());
        let mut url = live_url(&access, backend).map_err(hint)?;
        if backend == Backend::Realtime {
            url = format!("{url}?model={model}");
        }
        if access.api_key.is_none() && (access.kind == Kind::Gemini || access.base_url.is_none()) {
            return Err(hint(config.no_key(&reference.connection)));
        }
        Ok(LiveConfig { backend, url, key: access.api_key, model, voice, language, delegate_model: live::DELEGATE_MODEL.to_owned() })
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

    fn access(kind: Kind, base: Option<&str>) -> Access {
        Access { kind, base_url: base.map(str::to_owned), api_key: Some("k".into()) }
    }

    #[test]
    fn the_live_address_follows_the_connection() {
        let live = |c: &Access| live_url(c, Backend::Live);
        assert_eq!(live(&access(Kind::OpenAI, None)).unwrap(), "wss://api.openai.com/v1/live/sessions");
        assert_eq!(live_url(&access(Kind::OpenAI, None), Backend::Realtime).unwrap(), "wss://api.openai.com/v1/realtime");
        assert_eq!(live(&access(Kind::OpenAI, Some("https://proxy.example/v1/"))).unwrap(), "wss://proxy.example/v1/live/sessions");
        assert_eq!(live_url(&access(Kind::OpenAI, Some("https://proxy.example/v1/")), Backend::Realtime).unwrap(), "wss://proxy.example/v1/realtime");
        assert_eq!(live(&access(Kind::OpenAI, Some("http://localhost:9/v1"))).unwrap(), "ws://localhost:9/v1/live/sessions");
        assert!(live(&access(Kind::OpenAI, Some("localhost:9"))).unwrap_err().contains("http"));
        assert!(live(&access(Kind::Ollama, None)).unwrap_err().contains("no live voice"));
    }

    #[test]
    fn gemini_models_run_on_gemini_connections_only() {
        assert_eq!(live_url(&access(Kind::Gemini, None), Backend::Gemini).unwrap(), live::GEMINI_URL);
        assert!(live_url(&access(Kind::OpenAI, None), Backend::Gemini).unwrap_err().contains("gemini connection"));
        assert!(live_url(&access(Kind::Gemini, None), Backend::Live).unwrap_err().contains("gemini-"));
    }

    /// The agents' profiles and the connections of a project directory.
    fn provider(name: &str, profile: &str, env: &str) -> Configured {
        let dir = std::env::temp_dir().join(format!("agent_voice_{}_{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("agents/talk")).unwrap();
        std::fs::write(dir.join("agents/talk/AGENT.md"), profile).unwrap();
        std::fs::write(
            dir.join("settings.json"),
            r#"{"connections": {"openai": {"kind": "openai", "key": "OPENAI_API_KEY"}, "gemini": {"kind": "gemini", "key": "GEMINI_API_KEY"}}}"#,
        )
        .unwrap();
        std::fs::write(dir.join(".env"), env).unwrap();
        let config = crate::config::Config::load_from(&dir.join("settings.json")).unwrap();
        let model = rig_core::test_utils::MockCompletionModel::from_stream_turns(Vec::<Vec<rig_core::test_utils::MockStreamEvent>>::new());
        Configured { factory: Factory::for_test(config, model.into(), dir) }
    }

    fn talk(live: &str) -> String {
        format!("---\nname: talk\ndescription: d\nlive: {live}\nlanguage: de\n---\n")
    }

    #[test]
    fn the_profile_picks_the_connection_and_the_connection_holds_the_key() {
        let both = "OPENAI_API_KEY=sk-o\nGEMINI_API_KEY=g-k\n";
        let gemini = provider("gemini", &talk("gemini/gemini-3.8-live"), both).live("talk").unwrap();
        assert_eq!((gemini.backend, gemini.key.as_deref(), gemini.url.as_str()), (Backend::Gemini, Some("g-k"), live::GEMINI_URL));
        assert_eq!((gemini.voice.as_str(), gemini.language.as_deref()), ("Kore", Some("de")));
        let gpt = provider("gpt", &talk("openai/gpt-live-1.1"), both).live("talk").unwrap();
        assert_eq!((gpt.backend, gpt.key.as_deref()), (Backend::Live, Some("sk-o")));
        let realtime = provider("rt", &talk("openai/gpt-realtime-2.1-mini"), both).live("talk").unwrap();
        assert!(realtime.url.ends_with("/v1/realtime?model=gpt-realtime-2.1-mini"), "{}", realtime.url);
        // Without a model the connection's kind decides.
        assert_eq!(provider("g2", &talk("gemini"), both).live("talk").unwrap().model, live::GEMINI_MODEL);
        assert_eq!(provider("o2", &talk("openai"), both).live("talk").unwrap().model, live::MODEL);
    }

    #[test]
    fn live_voice_problems_say_what_to_set() {
        // The old `.geminikey` file and GOOGLE_API_KEY are gone: the connection's variable is the only key.
        let err = provider("nokey", &talk("gemini/gemini-3.8-live"), "OPENAI_API_KEY=sk-o\n").live("talk").err().unwrap();
        assert!(err.contains("GEMINI_API_KEY") && err.contains("connection gemini"), "{err}");
        let err = provider("mismatch", &talk("openai/gemini-3.8-live"), "OPENAI_API_KEY=sk-o\n").live("talk").err().unwrap();
        assert!(err.contains("gemini connection"), "{err}");
        let err = provider("unknown", &talk("nope/gpt-live-1.1"), "").live("talk").err().unwrap();
        assert!(err.contains("unknown connection"), "{err}");
        let err = provider("none", "---\nname: talk\ndescription: d\n---\n", "").live("talk").err().unwrap();
        assert!(err.contains("no live voice model") && err.contains("live: <connection>/<model>"), "{err}");
    }
}
