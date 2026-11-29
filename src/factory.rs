//! Makes the [`Setup`] of an agent from the current configuration and its profile: which
//! model, system prompt, tools, skills and script settings its conversations get. The web UI
//! asks for one whenever a conversation starts or the configuration or a profile changed; the
//! terminal UI and the ACP server resolve theirs once at startup.

use crate::agents::{self, DEFAULT, Profile};
use crate::config::Config;
use crate::connections::ModelRef;
use crate::harness::{Directory, Setup, Toolset};
#[cfg(feature = "javascript")]
use crate::hooks::Writes;
use crate::tools::skills::SkillFilter;
use rig_core::DynModel;
use rig_core::operation::Completion;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};

/// Resolves agents against the configuration, which can be replaced while the program runs.
pub struct Factory {
    config: RwLock<Arc<Config>>,
    /// The project's directory (`AGENTS.md`) and the profiles in it.
    root: PathBuf,
    agents: PathBuf,
    /// Tests give every agent this model instead of building one from the configuration.
    #[cfg(test)]
    model: Option<DynModel<Completion>>,
}

impl Factory {
    pub fn new(config: Config) -> Arc<Self> {
        Arc::new(Self {
            config: RwLock::new(Arc::new(config)),
            root: PathBuf::from("."),
            agents: PathBuf::from(agents::DIR),
            #[cfg(test)]
            model: None,
        })
    }

    /// A factory on the directory `root` (profiles in `root/agents`) whose agents all use `model`.
    #[cfg(test)]
    pub fn for_test(config: Config, model: DynModel<Completion>, root: PathBuf) -> Arc<Self> {
        Arc::new(Self {
            config: RwLock::new(Arc::new(config)),
            agents: root.join(agents::DIR),
            root,
            model: Some(model),
        })
    }

    pub fn config(&self) -> Arc<Config> {
        self.config.read().unwrap().clone()
    }

    /// Uses `config` for the agents made from now on.
    pub fn set_config(&self, config: Config) {
        *self.config.write().unwrap() = Arc::new(config);
    }

    /// The profiles that exist now, and why others were skipped.
    pub fn agents(&self) -> agents::Agents {
        agents::discover(&self.agents)
    }

    /// The agent `name` as it is configured now. The model is made even where its API key
    /// is missing, so that the web UI can start and the key can be entered on the settings
    /// page (the provider then answers with its own error).
    pub fn setup(self: &Arc<Self>, name: &str) -> Result<Setup, String> {
        self.resolve(name, false)
    }

    /// Like [`Factory::setup`], but fails without the API key (for the terminal UI and ACP).
    pub fn checked_setup(self: &Arc<Self>, name: &str) -> Result<Setup, String> {
        self.resolve(name, true)
    }

    fn resolve(self: &Arc<Self>, name: &str, check_key: bool) -> Result<Setup, String> {
        let config = self.config();
        let agents = self.agents();
        let profile = match agents.get(name) {
            Some(profile) => Some(profile),
            None if name == DEFAULT => None,
            None => return Err(unknown(name, &agents)),
        };
        let llm = profile.and_then(|p| p.llm.clone()).unwrap_or_default();
        let model = self.model(&config, &llm, check_key)?;
        let instructions = profile.map(|p| p.instructions.as_str());
        let mut tools = self.tools(&config, profile)?;
        // Without profiles there is nobody to hand a task to.
        if !agents.profiles.is_empty() {
            let factory = self.clone();
            tools = tools.with_agents(Some(Arc::new(Directory {
                entries: agents.entries(),
                resolve: Arc::new(move |name| factory.setup(name)),
            })));
        }
        Ok(Setup {
            model,
            preamble: agents::system_prompt(&self.root, instructions, &agents::today()),
            tools,
            // The configured window belongs to the configured model.
            window: if llm.is_default() { config.context_window()? } else { None },
            configured_model: llm.is_default(),
        })
    }

    fn model(&self, config: &Config, llm: &ModelRef, check_key: bool) -> Result<DynModel<Completion>, String> {
        #[cfg(test)]
        if let Some(model) = &self.model {
            return Ok(model.clone());
        }
        if check_key {
            config.model_for(llm)
        } else {
            config.model_for_unchecked(llm)
        }
    }

    /// The tools of the agent: those the configuration enables that its profile lists, its
    /// skills (the profile's list, else all but the configured ones that are switched off) and,
    /// if the profile limits hosts or writes, its own script settings.
    fn tools(&self, config: &Config, profile: Option<&Profile>) -> Result<Toolset, String> {
        let names = match (config.tools(), profile.and_then(|p| p.tools.clone())) {
            (Some(configured), Some(listed)) => Some(listed.into_iter().filter(|t| configured.contains(t)).collect()),
            (configured, listed) => configured.or(listed),
        };
        let skills = match profile.and_then(|p| p.skills.clone()) {
            Some(listed) => SkillFilter::only(listed),
            None => SkillFilter::disabled(config.disabled_skills()),
        };
        let tools = Toolset::only(names).with_skills(skills);
        #[cfg(feature = "javascript")]
        if let Some(profile) = profile.filter(|p| p.hosts.is_some() || p.writes.is_some()) {
            return Ok(tools.with_js(script_settings(config, profile)?));
        }
        Ok(tools)
    }
}

fn unknown(name: &str, agents: &agents::Agents) -> String {
    let names: Vec<String> = agents.entries().into_iter().map(|(name, _)| name).collect();
    format!("unknown agent {name:?}; available: {}", names.join(", "))
}

/// The script settings of a profile that limits hosts or writes: only those hosts (else the
/// configured ones), and for writes: `allow` runs them, `approve` (the default) asks the user,
/// `deny` refuses.
#[cfg(feature = "javascript")]
fn script_settings(config: &Config, profile: &Profile) -> Result<crate::tools::execute_javascript::Settings, String> {
    let configured = config.javascript()?;
    let writes = profile.writes;
    Ok(crate::tools::execute_javascript::Settings {
        allowed_hosts: profile.hosts.clone().unwrap_or(configured.allowed_hosts),
        allow_writes: match writes {
            Some(mode) => mode == Writes::Allow,
            None => configured.allow_writes,
        },
        ask_writes: writes != Some(Writes::Deny),
        secrets: configured.secrets,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::Session;
    use rig_core::test_utils::{MockCompletionModel, MockStreamEvent};

    /// A project directory with these profiles (`name`, `AGENT.md` text) and optional `AGENTS.md`.
    fn project(name: &str, profiles: &[(&str, &str)], agents_md: Option<&str>) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("agent_factory_{}_{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for (agent, text) in profiles {
            let at = dir.join(agents::DIR).join(agent);
            std::fs::create_dir_all(&at).unwrap();
            std::fs::write(at.join(agents::FILE), text).unwrap();
        }
        if let Some(text) = agents_md {
            std::fs::write(dir.join("AGENTS.md"), text).unwrap();
        }
        dir
    }

    fn factory(dir: &PathBuf) -> Arc<Factory> {
        let model = MockCompletionModel::from_stream_turns(Vec::<Vec<MockStreamEvent>>::new());
        let config = Config::load_from(&dir.join("config.json")).unwrap();
        Factory::for_test(config, model.into(), dir.clone())
    }

    const HAUSHALT: &str = "---\nname: haushalt\ndescription: Household\ntools: [use_skill, agent]\n\
        skills: [paperless]\n---\nYou are the household assistant.";

    #[test]
    fn the_default_agent_needs_no_profile_and_others_must_exist() {
        let dir = project("default", &[], Some("Run the tests."));
        let factory = factory(&dir);
        let setup = factory.setup("default").unwrap();
        assert!(setup.tools.listed().is_none() && setup.tools.agents().is_none());
        assert!(setup.configured_model);
        assert!(setup.preamble.contains("Run the tests."), "{}", setup.preamble);
        let err = factory.setup("nope").err().unwrap();
        assert!(err.contains("unknown agent") && err.contains("default"), "{err}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_profile_gives_its_instructions_tools_and_skills() {
        let dir = project("profile", &[("haushalt", HAUSHALT)], Some("Project rule."));
        let setup = factory(&dir).setup("haushalt").unwrap();
        let (base, rule, own) = (
            setup.preamble.find("You are a helpful agent.").unwrap(),
            setup.preamble.find("Project rule.").unwrap(),
            setup.preamble.find("household assistant").unwrap(),
        );
        assert!(base < rule && rule < own, "{}", setup.preamble);
        assert_eq!(setup.tools.names(), ["use_skill", "agent"]);
        assert!(setup.tools.skills().allows("paperless") && !setup.tools.skills().allows("other"));
        // The default agent is not changed by another agent's profile, but it can hand work to it.
        let default = factory(&dir).setup("default").unwrap();
        assert!(!default.preamble.contains("household assistant"));
        let directory = default.tools.agents().unwrap();
        assert_eq!(directory.entries.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(), ["default", "haushalt"]);
        assert!(!(directory.resolve)("haushalt").unwrap().tools.names().contains(&"execute".to_owned()));
        assert!((directory.resolve)("nope").is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_configuration_limits_the_tools_a_profile_may_list() {
        let dir = project("limits", &[("haushalt", HAUSHALT)], None);
        std::fs::write(dir.join("config.json"), r#"{"AGENT_TOOLS": "use_skill, execute"}"#).unwrap();
        let factory = factory(&dir);
        assert_eq!(factory.setup("haushalt").unwrap().tools.names(), ["use_skill"]); // not `agent`
        assert_eq!(factory.setup("default").unwrap().tools.names(), ["execute", "use_skill"]);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A factory that builds its models from the configuration, like the program's own.
    fn real_factory(dir: &PathBuf) -> Arc<Factory> {
        Arc::new(Factory {
            config: RwLock::new(Arc::new(Config::load_from(&dir.join("config.json")).unwrap())),
            root: dir.clone(),
            agents: dir.join(agents::DIR),
            model: None,
        })
    }

    #[test]
    fn a_profile_may_use_another_connection() {
        let llm = |name: &str, value: &str| format!("---\nname: {name}\ndescription: d\nllm: {value}\n---\n");
        let dir = project("llm", &[("a", &llm("a", "local/llama3")), ("b", &llm("b", "nope/x")), ("c", &llm("c", "keyless/x"))], None);
        std::fs::write(
            dir.join("connections.json"),
            r#"{"connections": {"local": {"kind": "ollama"}, "keyless": {"kind": "openai"}}}"#,
        )
        .unwrap();
        let factory = real_factory(&dir);
        // The window and the thinking levels belong to the configured model only.
        let setup = factory.setup("a").unwrap();
        assert!(!setup.configured_model && setup.window.is_none());
        assert!(factory.setup("default").unwrap().configured_model);
        let err = factory.setup("b").err().unwrap();
        assert!(err.contains("unknown connection"), "{err}");
        // A missing key is only an error where the program needs the model right away.
        assert!(factory.setup("c").is_ok());
        let err = factory.checked_setup("c").err().unwrap();
        assert!(err.contains("keyless") && err.contains("API key"), "{err}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(feature = "javascript")]
    #[test]
    fn hosts_and_writes_become_the_agents_own_script_settings() {
        let profile = |name: &str, extra: &str| format!("---\nname: {name}\ndescription: d\n{extra}\n---\n");
        let dir = project(
            "js",
            &[
                ("a", &profile("a", "hosts: [paperless.local]\nwrites: allow")),
                ("b", &profile("b", "")),
                ("c", &profile("c", "writes: deny")),
            ],
            None,
        );
        let factory = factory(&dir);
        let config = factory.config();
        let a = script_settings(&config, factory.agents().get("a").unwrap()).unwrap();
        assert_eq!((a.allowed_hosts, a.allow_writes, a.ask_writes), (vec!["paperless.local".to_owned()], true, true));
        let c = script_settings(&config, factory.agents().get("c").unwrap()).unwrap();
        assert_eq!((c.allow_writes, c.ask_writes), (false, false));
        // Without hosts or writes the configured settings apply: no own settings are made.
        assert!(factory.tools(&config, factory.agents().get("b")).is_ok());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A conversation with an agent starts from its setup and keeps its own choices when it is
    /// reconfigured.
    #[test]
    fn sessions_are_built_from_setups_and_reconfigured_in_place() {
        let dir = project("session", &[("haushalt", HAUSHALT)], None);
        let factory = factory(&dir);
        let setup = factory.setup("haushalt").unwrap();
        let mut session = Session::from_setup(setup, Arc::new(crate::frontend::Silent));
        assert_eq!(session.enabled_tools().names(), ["use_skill", "agent"]);
        session.set_tools(Some(vec!["execute".into()])); // the chat's own choice
        session.reconfigure(factory.setup("haushalt").unwrap());
        assert_eq!(session.enabled_tools().names(), ["execute"]);
        session.set_tools(None);
        assert_eq!(session.enabled_tools().names(), ["use_skill", "agent"]);
        let _ = std::fs::remove_dir_all(dir);
    }
}
