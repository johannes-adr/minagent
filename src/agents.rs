//! Agent profiles: `agents/<name>/AGENT.md`, a frontmatter with what the agent is and may do,
//! then its instructions. Loaded like skills (see [`crate::tools::skills`]), whose frontmatter
//! reader is reused; only the name and description are listed in the system prompt of an agent
//! that can start subagents.
//!
//! The agent [`DEFAULT`] has a profile like every other (`agents/default/AGENT.md`, created on
//! the first start, see [`ensure_default`]); without one it still exists, with the program's
//! defaults but no model. This module also composes the system prompt: the base preamble, the project's `AGENTS.md`,
//! the profile's instructions and the date.

use crate::connections::ModelRef;
use crate::harness;
use crate::hooks::{Writes, valid_name};
use crate::tools::skills::{escape, split_frontmatter, unquote};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Agent profiles directory, relative to the working directory.
pub const DIR: &str = "agents";
/// The file of a profile.
pub const FILE: &str = "AGENT.md";
/// The agent the chat, the terminal UI and ACP use unless told otherwise.
pub const DEFAULT: &str = "default";

/// The system prompt before the tools add their own sentences (see `ToolPolicy::prompt`).
const PREAMBLE: &str = "You are a helpful agent.";

/// Project instructions (https://agents.md), read from the working directory.
const AGENTS_MD: &str = "AGENTS.md";

/// What an `AGENT.md` says about an agent. Everything but name and description is optional;
/// what is left out is the program's default.
#[derive(Clone, Debug, PartialEq)]
pub struct Profile {
    pub name: String,
    pub description: String,
    /// The model, as `<connection>/<model>`. Without it the agent has no model.
    pub llm: Option<ModelRef>,
    /// The tools the agent has.
    pub tools: Option<Vec<String>>,
    /// The only skills it may use.
    pub skills: Option<Vec<String>>,
    /// Skills switched off by default (a chat can change that); the others are on. Ignored
    /// where `skills` is given.
    pub disabled_skills: Option<Vec<String>>,
    /// The hosts its scripts may reach.
    pub hosts: Option<Vec<String>>,
    /// What its scripts may do that changes data.
    pub writes: Option<Writes>,
    /// Voice settings, used by the talk page (not by chats).
    /// The live voice model, as `<connection>/<model>`.
    pub live: Option<String>,
    pub voice: Option<String>,
    pub language: Option<String>,
    /// The text after the frontmatter, trimmed.
    pub instructions: String,
    /// Path of the `AGENT.md`.
    pub location: PathBuf,
}

impl Profile {
    /// What the page lists: everything but the instructions' text.
    pub fn to_public(&self) -> rig_core::serde_json::Value {
        rig_core::serde_json::json!({
            "name": self.name,
            "description": self.description,
            "llm": self.llm.as_ref().map(ToString::to_string),
            "tools": self.tools,
            "skills": self.skills,
            "disabled_skills": self.disabled_skills,
            "hosts": self.hosts,
            "writes": self.writes.map(Writes::name),
            "live": self.live,
            "voice": self.voice,
            "language": self.language,
        })
    }
}

#[derive(Default)]
pub struct Agents {
    pub profiles: Vec<Profile>,
    /// Profiles that were skipped because they are invalid.
    pub warnings: Vec<String>,
}

impl Agents {
    pub fn get(&self, name: &str) -> Option<&Profile> {
        self.profiles.iter().find(|p| p.name == name)
    }

    /// Whether an agent of this name exists: a profile, or the implicit default.
    pub fn knows(&self, name: &str) -> bool {
        name == DEFAULT || self.get(name).is_some()
    }

    /// (name, description) of every agent, the implicit default first unless a profile
    /// replaces it.
    pub fn entries(&self) -> Vec<(String, String)> {
        let implicit = (self.get(DEFAULT).is_none())
            .then(|| (DEFAULT.to_owned(), "The standard agent.".to_owned()));
        implicit
            .into_iter()
            .chain(self.profiles.iter().map(|p| (p.name.clone(), p.description.clone())))
            .collect()
    }
}

/// The system prompt section that lists the agents a subagent can be started as.
pub fn prompt(entries: &[(String, String)]) -> String {
    let mut out = String::from(
        "# Agents\n\nThe `agent` tool can also start a subagent as one of these agents, with their \
         own instructions, tools and model: pass its name as `agent`. Without `agent` the subagent \
         is a copy of you.\n\n<available_agents>\n",
    );
    for (name, description) in entries {
        out.push_str(&format!(
            "<agent>\n<name>{}</name>\n<description>{}</description>\n</agent>\n",
            escape(name),
            escape(description)
        ));
    }
    out.push_str("</available_agents>");
    out
}

/// Finds all valid profiles in `root` (`<root>/<name>/AGENT.md`), sorted by name.
pub fn discover(root: &Path) -> Agents {
    let mut result = Agents::default();
    let Ok(entries) = fs::read_dir(root) else {
        return result;
    };
    let mut dirs: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    dirs.sort();
    for dir in dirs {
        let location = dir.join(FILE);
        let Ok(text) = fs::read_to_string(&location) else {
            continue;
        };
        let dir_name = dir.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        match parse(&text, dir_name) {
            Ok(profile) => result.profiles.push(Profile { location, ..profile }),
            Err(e) => result.warnings.push(format!("ignoring {}: {e}", location.display())),
        }
    }
    result
}

/// A frontmatter value: text, or a list (`[a, b]` or lines starting with `-`).
enum Field {
    Text(String),
    List(Vec<String>),
}

impl Field {
    fn text(&self) -> Result<&str, String> {
        match self {
            Self::Text(text) => Ok(text),
            Self::List(_) => Err("must be text, not a list".into()),
        }
    }

    /// The items of a list, or of a comma separated text (`tools: execute, use_skill`).
    fn items(&self) -> Vec<String> {
        match self {
            Self::List(items) => items.clone(),
            Self::Text(text) => text.split(',').map(|s| unquote(s.trim())).filter(|s| !s.is_empty()).collect(),
        }
    }
}

/// The top-level fields of a frontmatter. Nested values (under a key without a value that
/// are not list items) are skipped, like the skills reader does.
fn fields(frontmatter: &str) -> BTreeMap<String, Field> {
    let mut fields = BTreeMap::new();
    let mut open: Option<String> = None; // a key whose block list may follow
    for line in frontmatter.lines() {
        if line.starts_with(char::is_whitespace) || line.trim_start().starts_with('-') {
            let item = line.trim().strip_prefix('-').map(|i| unquote(i.trim()));
            if let (Some(key), Some(item)) = (&open, item) {
                if let Some(Field::List(items)) = fields.get_mut(key) {
                    items.push(item);
                }
            }
            continue;
        }
        open = None;
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let (key, value) = (key.trim().to_owned(), value.trim());
        let field = if value.is_empty() {
            open = Some(key.clone());
            Field::List(Vec::new())
        } else if let Some(inner) = value.strip_prefix('[').and_then(|v| v.strip_suffix(']')) {
            Field::Text(inner.to_owned())
        } else {
            Field::Text(unquote(value))
        };
        fields.insert(key, field);
    }
    fields
}

/// Parses and validates an `AGENT.md`; `dir_name` is the directory it is in.
pub(crate) fn parse(text: &str, dir_name: &str) -> Result<Profile, String> {
    let (frontmatter, body) = split_frontmatter(text)?;
    let fields = fields(frontmatter);
    let text_of = |key: &str| -> Result<Option<String>, String> {
        match fields.get(key) {
            None => Ok(None),
            Some(field) => field
                .text()
                .map(|t| Some(t.trim().to_owned()).filter(|t| !t.is_empty()))
                .map_err(|e| format!("`{key}` {e}")),
        }
    };
    let list_of = |key: &str| fields.get(key).map(Field::items);
    let name = text_of("name")?.ok_or("missing `name`")?;
    if !valid_name(&name) {
        return Err(format!("`name` `{name}` may only have lowercase letters, digits, - and _ (at most 40)"));
    }
    if name != dir_name {
        return Err(format!("name `{name}` does not match directory `{dir_name}`"));
    }
    let description = text_of("description")?.ok_or("missing `description`")?;
    if description.chars().count() > 1024 {
        return Err("`description` must be 1-1024 characters".into());
    }
    let llm = text_of("llm")?
        .map(|llm| ModelRef::parse(&llm).map_err(|e| format!("`llm`: {e}")))
        .transpose()?;
    if let Some(llm) = llm.as_ref().filter(|llm| llm.model.is_none()) {
        return Err(format!("`llm`: {llm} names no model: use <connection>/<model>, e.g. {llm}/gpt-5.5-mini"));
    }
    let tools = list_of("tools");
    if let Some(tools) = &tools {
        harness::validate_tools(tools).map_err(|e| format!("`tools`: {e}"))?;
    }
    let hosts = list_of("hosts").map(|hosts| {
        hosts.into_iter().map(|h| h.to_ascii_lowercase()).collect::<Vec<_>>()
    });
    if let Some(bad) = hosts.iter().flatten().find(|h| h.contains(['/', ' ', '@'])) {
        return Err(format!("`hosts`: {bad:?} is not a host name (no scheme, path or spaces)"));
    }
    let writes = text_of("writes")?
        .map(|mode| Writes::parse(&mode).map_err(|e| format!("`writes`: {e}")))
        .transpose()?;
    Ok(Profile {
        name,
        description,
        llm,
        tools,
        skills: list_of("skills"),
        disabled_skills: list_of("disabled_skills"),
        hosts,
        writes,
        live: text_of("live")?,
        voice: text_of("voice")?,
        language: text_of("language")?,
        instructions: body.trim().to_owned(),
        location: PathBuf::new(),
    })
}

/// What the profile of the default agent starts with.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DefaultProfile {
    /// `<connection>/<model>`.
    pub llm: Option<String>,
    pub tools: Option<Vec<String>>,
    pub disabled_skills: Vec<String>,
}

impl DefaultProfile {
    /// The `AGENT.md` text, with the other fields as comments.
    pub fn text(&self) -> String {
        let mut out = format!("---\nname: {DEFAULT}\ndescription: The standard agent.\n");
        match &self.llm {
            Some(llm) => out += &format!("llm: {llm}\n"),
            None => out += "# llm: openai/gpt-5.5    # <connection>/<model>; the connections are in settings.json\n",
        }
        match &self.tools {
            Some(tools) => out += &format!("tools: [{}]\n", tools.join(", ")),
            None => out += "# tools: [execute, use_skill, agent, ask_user, execute_javascript, view_image]   # default: all\n",
        }
        if self.disabled_skills.is_empty() {
            out += "# skills: [paperless]            # the only skills; or disabled_skills: [paperless] to switch some off\n";
        } else {
            out += &format!("disabled_skills: [{}]\n", self.disabled_skills.join(", "));
        }
        out + "---\n"
    }
}

/// Creates `<dir>/default/AGENT.md` unless there is one; whether it did.
pub fn ensure_default(dir: &Path, profile: &DefaultProfile) -> Result<bool, String> {
    let at = dir.join(DEFAULT).join(FILE);
    if at.exists() {
        return Ok(false);
    }
    let fail = |e: std::io::Error| format!("could not write {}: {e}", at.display());
    fs::create_dir_all(dir.join(DEFAULT)).map_err(fail)?;
    fs::write(&at, profile.text()).map_err(fail)?;
    Ok(true)
}

/// `text` with these frontmatter lines (`key: value`) added before its end; `None` if it has
/// no frontmatter.
pub fn with_fields(text: &str, fields: &[(&str, String)]) -> Option<String> {
    let mut lines: Vec<&str> = text.lines().collect();
    if lines.first().map(|l| l.trim_end()) != Some("---") {
        return None;
    }
    let end = lines.iter().skip(1).position(|l| l.trim_end() == "---")? + 1;
    let added: Vec<String> = fields.iter().map(|(key, value)| format!("{key}: {value}")).collect();
    for (i, line) in added.iter().enumerate() {
        lines.insert(end + i, line);
    }
    let mut out = lines.join("\n");
    if text.ends_with('\n') {
        out.push('\n');
    }
    Some(out)
}

/// [`PREAMBLE`] followed by the contents of `AGENTS.md` in `dir`, if there is a non-empty one.
pub fn preamble_with_agents_md(dir: &Path) -> String {
    match fs::read_to_string(dir.join(AGENTS_MD)) {
        Ok(text) if !text.trim().is_empty() => format!(
            "{PREAMBLE}\n\n# Project instructions ({AGENTS_MD})\n\nFollow these instructions \
             from the project's {AGENTS_MD}:\n\n{}",
            text.trim()
        ),
        _ => PREAMBLE.to_owned(),
    }
}

/// The system prompt of an agent, before its tools add their sentences: the base preamble, the
/// `AGENTS.md` of `dir`, the agent's own `instructions` (if it has a profile) and the date.
pub fn system_prompt(dir: &Path, instructions: Option<&str>, date: &str) -> String {
    let mut prompt = preamble_with_agents_md(dir);
    if let Some(instructions) = instructions.map(str::trim).filter(|i| !i.is_empty()) {
        prompt = format!("{prompt}\n\n{instructions}");
    }
    format!("{prompt}\n\nThe session started on {date} (UTC).")
}

/// Today's date (UTC) as `YYYY-MM-DD`, from the system clock.
pub fn today() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    date_from_unix(secs)
}

/// Civil date for a Unix timestamp (Howard Hinnant's `civil_from_days`).
fn date_from_unix(secs: u64) -> String {
    let z = (secs / 86_400) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    const FULL: &str = "---\nname: haushalt\ndescription: \"Voice assistant for lists, calendar, lights\"\n\
        llm: openai/gpt-5.5-mini\ntools: [execute, use_skill, ask_user]\nskills:\n  - paperless\n  - other\n\
        hosts: [Paperless.local]\nwrites: approve\nlive: openai/gpt-live-1.1\n\
        voice: alloy\nlanguage: de\ncolor: blue\n---\n\nYou are the household assistant.\n\nBe brief.\n";

    #[test]
    fn a_full_profile_is_parsed() {
        let profile = parse(FULL, "haushalt").unwrap();
        assert_eq!(profile.name, "haushalt");
        assert_eq!(profile.description, "Voice assistant for lists, calendar, lights");
        assert_eq!(profile.llm.as_ref().map(ToString::to_string).as_deref(), Some("openai/gpt-5.5-mini"));
        assert_eq!(profile.tools.as_deref(), Some(&["execute".to_owned(), "use_skill".into(), "ask_user".into()][..]));
        assert_eq!(profile.skills.as_deref(), Some(&["paperless".to_owned(), "other".into()][..]));
        assert_eq!(profile.hosts.as_deref(), Some(&["paperless.local".to_owned()][..]));
        assert_eq!(profile.writes, Some(Writes::Approve));
        // The voice settings are parsed and kept, though nothing uses them yet.
        assert_eq!(profile.live.as_deref(), Some("openai/gpt-live-1.1"));
        assert_eq!((profile.voice.as_deref(), profile.language.as_deref()), (Some("alloy"), Some("de")));
        assert_eq!(profile.instructions, "You are the household assistant.\n\nBe brief.");
        // Unknown fields (`color`) are ignored; the page gets no instructions.
        assert!(profile.to_public().get("instructions").is_none());
    }

    #[test]
    fn only_name_and_description_are_needed() {
        let profile = parse("---\nname: a\ndescription: d\n---\n", "a").unwrap();
        assert_eq!((profile.llm, profile.tools, profile.skills, profile.hosts, profile.writes), (None, None, None, None, None));
        assert_eq!(profile.instructions, "");
        // Claude Code's comma separated lists work too; an empty list is "none", not "all".
        let profile = parse("---\nname: a\ndescription: d\ntools: execute, use_skill\nskills: []\n---\n", "a").unwrap();
        assert_eq!(profile.tools.unwrap(), ["execute", "use_skill"]);
        assert_eq!(profile.skills.unwrap(), Vec::<String>::new());
    }

    #[test]
    fn invalid_profiles_are_errors() {
        let with = |extra: &str| format!("---\nname: a\ndescription: d\n{extra}\n---\nbody");
        assert!(parse(&with(""), "a").is_ok());
        assert!(parse(&with(""), "other").is_err()); // directory mismatch
        assert!(parse(&with("llm: openai"), "a").is_err()); // no model
        assert!(parse("no frontmatter", "a").is_err());
        assert!(parse("---\nname: a\n---\n", "a").is_err()); // no description
        assert!(parse("---\ndescription: d\n---\n", "a").is_err()); // no name
        assert!(parse("---\nname: A b\ndescription: d\n---\n", "A b").is_err());
        for bad in ["llm: nope nope", "llm: openai/", "tools: [rm]", "writes: sure", "hosts: [https://x.com/p]"] {
            assert!(parse(&with(bad), "a").is_err(), "{bad}");
        }
    }

    #[test]
    fn profiles_are_discovered_and_invalid_ones_become_warnings() {
        let dir = std::env::temp_dir().join(format!("agent_agents_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        for (name, text) in [
            ("b", "---\nname: b\ndescription: second\n---\nB"),
            ("a", "---\nname: a\ndescription: first\ntools: [use_skill]\n---\nA"),
            ("broken", "---\nname: broken\n---\n"),
            ("wrong", "---\nname: other\ndescription: d\n---\n"),
        ] {
            fs::create_dir_all(dir.join(name)).unwrap();
            fs::write(dir.join(name).join(FILE), text).unwrap();
        }
        fs::create_dir_all(dir.join("no-file")).unwrap(); // a directory without AGENT.md is ignored
        let agents = discover(&dir);
        let names: Vec<_> = agents.profiles.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["a", "b"]);
        assert_eq!(agents.warnings.len(), 2, "{:?}", agents.warnings);
        assert!(agents.warnings.iter().any(|w| w.contains("broken") && w.contains("description")));
        assert_eq!(agents.get("a").unwrap().location, dir.join("a").join(FILE));
        // The implicit default comes first; a missing directory has no profiles and no warnings.
        let entries = agents.entries();
        assert_eq!(entries.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(), ["default", "a", "b"]);
        assert!(agents.knows("default") && agents.knows("b") && !agents.knows("broken"));
        let none = discover(&dir.join("missing"));
        assert!(none.profiles.is_empty() && none.warnings.is_empty());
        // A profile may replace the default.
        fs::create_dir_all(dir.join("default")).unwrap();
        fs::write(dir.join("default").join(FILE), "---\nname: default\ndescription: mine\n---\n").unwrap();
        let entries = discover(&dir).entries();
        assert_eq!(entries.iter().filter(|(n, _)| n == "default").count(), 1);
        assert_eq!(entries.iter().find(|(n, _)| n == "default").unwrap().1, "mine");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_default_profile_is_created_once_and_parses() {
        let dir = std::env::temp_dir().join(format!("agent_default_profile_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let filled = DefaultProfile {
            llm: Some("openai/gpt-5.5".into()),
            tools: Some(vec!["use_skill".into(), "agent".into()]),
            disabled_skills: vec!["paperless".into()],
        };
        assert!(ensure_default(&dir, &filled).unwrap());
        assert!(!ensure_default(&dir, &DefaultProfile::default()).unwrap()); // never overwritten
        let profile = discover(&dir).get(DEFAULT).cloned().unwrap();
        assert_eq!(profile.llm.unwrap().to_string(), "openai/gpt-5.5");
        assert_eq!(profile.tools.unwrap(), ["use_skill", "agent"]);
        assert_eq!(profile.disabled_skills.unwrap(), ["paperless"]);
        // Without values everything is a comment, and the profile is valid.
        let bare = parse(&DefaultProfile::default().text(), DEFAULT).unwrap();
        assert_eq!((bare.llm, bare.tools, bare.skills, bare.disabled_skills), (None, None, None, None));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn fields_are_added_to_a_frontmatter() {
        let text = "---\nname: a\ndescription: d\n# llm: x/y\n---\nBody\n";
        let changed = with_fields(text, &[("llm", "openai/gpt-5.5".into())]).unwrap();
        assert_eq!(changed, "---\nname: a\ndescription: d\n# llm: x/y\nllm: openai/gpt-5.5\n---\nBody\n");
        assert_eq!(parse(&changed, "a").unwrap().llm.unwrap().to_string(), "openai/gpt-5.5");
        assert!(with_fields("no frontmatter", &[("llm", "x".into())]).is_none());
    }

    #[test]
    fn the_prompt_lists_agents_and_escapes_them() {
        let text = prompt(&[("a".into(), "Does <things> & more".into())]);
        assert!(text.contains("<name>a</name>") && text.contains("Does &lt;things&gt; &amp; more"), "{text}");
        assert!(text.contains("`agent`") && text.ends_with("</available_agents>"), "{text}");
    }

    #[test]
    fn unix_time_becomes_a_date() {
        assert_eq!(date_from_unix(0), "1970-01-01");
        assert_eq!(date_from_unix(951_782_400), "2000-02-29");
        assert_eq!(date_from_unix(1_795_000_000), "2026-11-18");
    }

    #[test]
    fn agents_md_is_appended_to_the_preamble() {
        let dir = std::env::temp_dir().join(format!("agent_agents_md_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        assert_eq!(preamble_with_agents_md(&dir), PREAMBLE); // no file

        fs::write(dir.join(AGENTS_MD), "  \n").unwrap();
        assert_eq!(preamble_with_agents_md(&dir), PREAMBLE); // blank file

        fs::write(dir.join(AGENTS_MD), "Run `cargo test`.\n").unwrap();
        let preamble = preamble_with_agents_md(&dir);
        assert!(preamble.starts_with(PREAMBLE), "{preamble}");
        assert!(preamble.ends_with("Run `cargo test`."), "{preamble}");
        let _ = fs::remove_dir_all(&dir);
    }

    /// The order is: base preamble, the project's AGENTS.md, the agent's instructions, the date.
    #[test]
    fn the_system_prompt_is_composed_in_order() {
        let dir = std::env::temp_dir().join(format!("agent_prompt_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        assert_eq!(
            system_prompt(&dir, None, "2026-11-29"),
            format!("{PREAMBLE}\n\nThe session started on 2026-11-29 (UTC).")
        );
        fs::write(dir.join(AGENTS_MD), "Run `cargo test`.").unwrap();
        let prompt = system_prompt(&dir, Some("\nYou are the household assistant.\n"), "2026-11-29");
        let at = |needle: &str| prompt.find(needle).unwrap_or_else(|| panic!("{needle} missing in {prompt}"));
        assert!(at(PREAMBLE) < at("Run `cargo test`.") && at("Run `cargo test`.") < at("household assistant"));
        assert!(at("household assistant") < at("2026-11-29"), "{prompt}");
        assert!(prompt.ends_with("The session started on 2026-11-29 (UTC)."), "{prompt}");
        // Blank instructions add nothing.
        assert_eq!(system_prompt(&dir, Some("  "), "d"), system_prompt(&dir, None, "d"));
        let _ = fs::remove_dir_all(&dir);
    }
}
