mod agents;
mod config;
mod connections;
mod devices;
mod envfile;
mod factory;
mod frontend;
mod harness;
mod hooks;
mod migrate;
#[cfg(feature = "javascript")]
mod schedules;
mod sessions;
mod thinking;
mod tools;
mod update;
mod voice;
mod widgets;

use factory::Factory;
use frontend::{acp, tui, web};
use harness::Session;
use std::path::Path;
use std::sync::Arc;
use tools::skills;

const EXAMPLE_ENV: &str = ".env.example";
const EXAMPLE_SETTINGS: &str = "settings.example.json";

/// Writes the generated example files into the working directory.
fn write_examples() -> std::io::Result<()> {
    std::fs::write(EXAMPLE_ENV, config::env_example())?;
    std::fs::write(EXAMPLE_SETTINGS, config::settings_example())
}

/// Takes `--agent <name>` out of `args`: the agent the first conversation talks to.
fn take_agent(args: &mut Vec<String>) -> Result<Option<String>, String> {
    let Some(at) = args.iter().position(|a| a == "--agent") else {
        return Ok(None);
    };
    if at + 1 >= args.len() {
        return Err("--agent needs the name of an agent".into());
    }
    let name = args.remove(at + 1);
    args.remove(at);
    Ok(Some(name))
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args: Vec<String> = std::env::args().collect();
    // `--version` prints the version; an update checks the downloaded program with it.
    if let [_, flag] = args.as_slice()
        && flag == "--version"
    {
        println!("agent {}", update::VERSION);
        return Ok(());
    }
    // `--env-example` (re)generates `.env.example` and `settings.example.json` from the config.
    if let [_, flag] = args.as_slice()
        && flag == "--env-example"
    {
        write_examples()?;
        println!("wrote {EXAMPLE_ENV} and {EXAMPLE_SETTINGS}");
        return Ok(());
    }
    // `--agent <name>` picks the agent of the terminal UI or the ACP server (and the web UI's first chat).
    let agent = take_agent(&mut args)?.unwrap_or_else(|| agents::DEFAULT.to_owned());
    // `--acp` serves the Agent Client Protocol on stdin/stdout instead of the terminal UI.
    let acp = matches!(args.as_slice(), [_, flag] if flag == "--acp");
    // `--web [addr]` serves the browser UI instead.
    let web_addr = match args.as_slice() {
        [_, flag] if flag == "--web" => Some(web::DEFAULT_ADDR),
        [_, flag, addr] if flag == "--web" => Some(addr.as_str()),
        _ => None,
    };

    let paths = config::Paths::from_env();
    // In ACP mode stdout belongs to the protocol, so the notes go to stderr.
    match migrate::run(&paths, Path::new(agents::DIR)) {
        Ok(summary) => summary.iter().for_each(|line| eprintln!("migration: {line}")),
        Err(err) => {
            eprintln!("migration: {err}");
            return Err(err.into());
        }
    }
    let config = config::Config::load_paths(paths)?;
    if let Err(err) = config.validate() {
        eprintln!("{err}");
        return Err(err.into());
    }
    let obsolete = config.obsolete();
    if !obsolete.is_empty() {
        eprintln!("config: ignoring {}; connections are in settings.json and the model and tools in agents/default/AGENT.md", obsolete.join(", "));
    }
    // Every agent has a profile, the default one too.
    let default_profile = agents::DefaultProfile { llm: config.suggested_llm(), ..Default::default() };
    if agents::ensure_default(Path::new(agents::DIR), &default_profile)? {
        eprintln!("created {}/{}/{}", agents::DIR, agents::DEFAULT, agents::FILE);
    }
    #[cfg(feature = "javascript")]
    tools::execute_javascript::configure(config.javascript()?);
    // Installs the built-in skills; the `use_skill` tool lists them in the system prompt.
    let skills = skills::Skills::load(Path::new(skills::DIR))?;
    for warning in &skills.warnings {
        eprintln!("skills: {warning}");
    }
    let factory = Factory::new(config.clone());
    let profiles = factory.agents();
    for warning in &profiles.warnings {
        eprintln!("agents: {warning}");
    }
    if !profiles.knows(&agent) {
        let err = format!("unknown agent {agent:?}; the profiles are in {}/<name>/{}", agents::DIR, agents::FILE);
        eprintln!("{err}");
        return Err(err.into());
    }
    let setup = match factory.checked_setup(&agent) {
        Ok(setup) => setup,
        // The web UI starts anyway: the key can be entered on its settings page.
        Err(err) if web_addr.is_some() => {
            println!("{err}\nset it on the settings page of the web UI");
            factory.setup(&agent)?
        }
        Err(err) => {
            // First start without config: create the examples so the user knows what to configure.
            let mut note = err.clone();
            if !Path::new(EXAMPLE_ENV).exists() && !Path::new(EXAMPLE_SETTINGS).exists() {
                write_examples()?;
                note += &format!("\ncreated {EXAMPLE_ENV} and {EXAMPLE_SETTINGS}; copy them to .env and settings.json, fill them in and start again (or start with --web and use its settings page)");
            }
            if acp {
                eprintln!("{note}");
            } else {
                println!("{note}");
            }
            return Err(err.into());
        }
    };

    if acp {
        acp::serve(|frontend| Session::from_setup(setup.clone(), frontend)).await?;
    } else if let Some(addr) = web_addr {
        // The slider offers the levels Ollama lists for the model; other backends tell none.
        let thinking = match factory.default_ollama() {
            Some((url, key, model)) => {
                thinking::Thinking::discover(&url, key.as_deref(), &model).await
            }
            None => None,
        };
        let (frontend, inbox) = web::Web::new(
            factory.clone(),
            sessions::Store::new(config.paths().sessions()),
            thinking,
        )?;
        frontend.use_agent(&agent, &setup);
        let session = Session::from_setup(setup, frontend.clone());
        web::run(frontend, inbox, session, addr).await?;
    } else {
        tui::run(Session::from_setup(setup, Arc::new(tui::Tui))).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|a| a.to_string()).collect()
    }

    #[test]
    fn the_agent_flag_is_taken_out_of_the_arguments() {
        let mut given = args(&["agent", "--web", "--agent", "haushalt"]);
        assert_eq!(take_agent(&mut given), Ok(Some("haushalt".to_owned())));
        assert_eq!(given, ["agent", "--web"]);
        let mut given = args(&["agent", "--agent", "a", "--acp"]);
        assert_eq!(take_agent(&mut given), Ok(Some("a".to_owned())));
        assert_eq!(given, ["agent", "--acp"]);
        let mut none = args(&["agent", "--acp"]);
        assert_eq!(take_agent(&mut none), Ok(None));
        assert_eq!(none, ["agent", "--acp"]);
        assert!(take_agent(&mut args(&["agent", "--agent"])).is_err());
    }
}
