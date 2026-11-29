//! The `agent` tool: runs a task in a subagent with its own fresh context and returns
//! only the subagent's final report. Blocking: the call waits until the subagent is done.

use crate::agents;
use crate::frontend::{Event, Frontend, Scoped};
use crate::harness::{self, Approval, Context, Toolset, INVALID_TOOL_CALL_RETRIES, ToolPolicy};
use rig_core::DynModel;
use rig_core::operation::Completion;
use rig_core::tool::{Tool, ToolContext};
use std::convert::Infallible;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// Added to the system prompt of every subagent.
const SUBAGENT_NOTE: &str = "\n\n# Subagent\n\nYou are a subagent. Complete the task autonomously and end with a concise final report of what you found or did; the report is all the caller sees. You cannot start further subagents (there is no `agent` tool for you) and you cannot ask the caller questions.";

const DESCRIPTION: &str = "Delegate a self-contained task to a subagent that works in its own fresh context and returns only its final report. The subagent has the same tools as you (`execute`, `use_skill`) but does not see this conversation; the call blocks until it is done.

By default the subagent is a copy of you. With `agent` it works as one of the agents listed in the system prompt, with that agent's instructions, model and tools (never more than yours).

Use it for large searches or exploration, reading many files or long logs, and independent sub-tasks whose details you do not need afterwards. This keeps your own context small.
Do not use it for simple lookups (run `execute` yourself) or for tasks that need the conversation's context; if you delegate such a task anyway, put everything the subagent needs into `prompt`.

Write `prompt` as a complete briefing: the goal, relevant paths, constraints, and what the final report must contain (e.g. file paths with line numbers, a short summary, yes/no answers). Only the subagent's last message comes back to you.";

#[derive(rig_core::serde::Deserialize, rig_core::schemars::JsonSchema)]
#[serde(crate = "rig_core::serde")]
#[schemars(crate = "rig_core::schemars")]
pub(crate) struct AgentArgs {
    /// Short label (3-5 words) shown in the UI, e.g. "find config loading code".
    description: String,
    /// The complete, self-contained task. The subagent does not see the conversation, so include all context it needs and say what the final report must contain.
    prompt: String,
    /// The agent to run as, one of those listed in the system prompt; omit it for a copy of yourself.
    #[serde(default)]
    agent: Option<String>,
}

/// A subagent id that is unique across restarts too, as sessions are saved with theirs.
fn new_id() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    format!("sub{millis:x}{}", COUNTER.fetch_add(1, Ordering::Relaxed))
}

/// Starts a subagent on the same model. It cannot be a `#[rig_tool]` function because it
/// needs the model; `preamble` is the system prompt the subagent starts from. Its tool
/// calls are approved and reported through the same `frontend` as the caller's.
pub(crate) struct Subagent {
    model: DynModel<Completion>,
    preamble: String,
    frontend: Arc<dyn Frontend>,
    /// The tools of the caller; the subagent gets the same ones (except `agent`).
    enabled: Toolset,
}

impl Subagent {
    pub(crate) fn new(
        model: DynModel<Completion>,
        preamble: &str,
        frontend: Arc<dyn Frontend>,
        enabled: Toolset,
    ) -> Self {
        Self {
            model,
            preamble: format!("{preamble}{SUBAGENT_NOTE}"),
            frontend,
            enabled,
        }
    }

    /// Runs `prompt` in a fresh agent (no `agent` tool, so no nesting) and returns its final text.
    /// What the subagent does is reported to the frontend under `id`. With `agent` it is that
    /// profile's agent: its model and instructions, and the tools and skills it shares with this one.
    async fn run(&self, id: &str, prompt: &str, agent: Option<&str>) -> Result<String, String> {
        let frontend: Arc<dyn Frontend> =
            Arc::new(Scoped::new(self.frontend.clone(), id.to_owned()));
        let (model, preamble, tools) = match agent {
            None => (self.model.clone(), self.preamble.clone(), self.enabled.clone()),
            Some(name) => {
                let directory = self
                    .enabled
                    .agents()
                    .ok_or("there are no other agents: start the subagent without `agent`")?;
                let setup = (directory.resolve)(name)?;
                let preamble = format!("{}{SUBAGENT_NOTE}", setup.preamble);
                (setup.model, preamble, setup.tools.within(&self.enabled))
            }
        };
        let agent = harness::subagent(model, &preamble, frontend.clone(), &tools);
        let mut stream = agent
            .prompt(prompt)
            .max_invalid_tool_call_retries(INVALID_TOOL_CALL_RETRIES)
            .stream();
        let report = harness::Report {
            frontend: &*frontend,
            context_window: None,
            partial: None,
        };
        let response = harness::run_stream(&mut stream, Some(report)).await?;
        Ok(response.output())
    }
}

/// Starting a subagent needs no approval: its own tool calls are approved one by one.
impl ToolPolicy for Subagent {
    fn prompt(_context: &Context) -> String {
        "Use `agent` to delegate self-contained tasks (large searches, reading many files) to a subagent that only reports back its result.".to_owned()
    }

    /// The sentence above, and the agents a subagent can be started as.
    fn instance_prompt(&self, context: &Context) -> String {
        let base = Self::prompt(context);
        match self.enabled.agents() {
            Some(directory) if !directory.entries.is_empty() => {
                format!("{base}\n\n{}", agents::prompt(&directory.entries))
            }
            _ => base,
        }
    }

    fn approval(args: &AgentArgs, _context: &Context) -> Approval {
        match &args.agent {
            Some(agent) => Approval::auto(format!("[subagent: {agent}] {}", args.description)),
            None => Approval::auto(format!("[subagent] {}", args.description)),
        }
    }
}

impl Tool for Subagent {
    const NAME: &'static str = "agent";
    type Args = AgentArgs;
    type Output = String;
    type Error = Infallible;

    fn description(&self) -> String {
        DESCRIPTION.to_string()
    }

    fn parameters(&self) -> rig_core::serde_json::Value {
        rig_core::schemars::schema_for!(AgentArgs).to_value()
    }

    /// Errors are returned as the tool output, so the calling agent can react to them.
    async fn call(
        &self,
        _context: &mut ToolContext,
        args: Self::Args,
    ) -> Result<String, Infallible> {
        let id = new_id();
        self.frontend.emit(Event::SubagentStarted {
            agent: id.clone(),
            description: args.description.clone(),
            prompt: args.prompt.clone(),
        });
        let result = self.run(&id, &args.prompt, args.agent.as_deref()).await;
        self.frontend.emit(Event::SubagentFinished {
            agent: id,
            failed: result.is_err(),
        });
        Ok(match result {
            Ok(text) if text.trim().is_empty() => {
                "The subagent finished without writing a report.".to_string()
            }
            Ok(text) => text,
            Err(error) => format!("The subagent failed: {error}"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frontend::Silent;
    use crate::harness::Session;
    use rig_core::test_utils::{MockCompletionModel, MockStreamEvent};

    fn turn(event: MockStreamEvent) -> Vec<MockStreamEvent> {
        vec![event, MockStreamEvent::final_response_with_total_tokens(1)]
    }

    fn tool_names(request: &rig_core::completion::CompletionRequest) -> Vec<String> {
        request.tools.iter().map(|t| t.name.to_string()).collect()
    }

    /// The main agent calls `agent`; the subagent runs on the same model in a fresh context
    /// and only its final text comes back as the tool result.
    #[tokio::test]
    async fn main_agent_gets_the_subagent_report() {
        let call = serde_args("count files", "Count the files in src.");
        let model = MockCompletionModel::from_stream_turns([
            turn(MockStreamEvent::tool_call("t1", "agent", call)),
            turn(MockStreamEvent::text("There are 7 files.")),
            turn(MockStreamEvent::text("done")),
        ]);
        let recorded = model.clone();
        let mut session = Session::new(model.into(), "BASE", Arc::new(Silent));
        session
            .prompt("how many files?".into())
            .await
            .expect("run must succeed");

        let requests = recorded.requests();
        assert_eq!(requests.len(), 3);
        // Main agent: has the `agent` tool. Subagent: no `agent`, but the other tools.
        assert!(tool_names(&requests[0]).contains(&"agent".to_string()));
        let sub_tools = tool_names(&requests[1]);
        assert!(!sub_tools.contains(&"agent".to_string()), "{sub_tools:?}");
        for name in ["execute", "use_skill"] {
            assert!(sub_tools.contains(&name.to_string()), "{sub_tools:?}");
        }
        // The subagent starts fresh: it sees its prompt, not the main conversation.
        let sub_request = format!("{:?}", requests[1].chat_history);
        assert!(
            sub_request.contains("Count the files in src."),
            "{sub_request}"
        );
        assert!(!sub_request.contains("how many files?"), "{sub_request}");
        // The report is the tool result the main agent sees in its next request.
        let main_followup = format!("{:?}", requests[2].chat_history);
        assert!(
            main_followup.contains("There are 7 files."),
            "{main_followup}"
        );
    }

    /// With `agent` the subagent works as that profile (its instructions and model), but with only the
    /// tools and skills its caller has too; the caller's system prompt lists the profiles.
    #[tokio::test]
    async fn a_subagent_can_work_as_another_agent_within_the_callers_tools() {
        let model = MockCompletionModel::from_stream_turns([
            turn(MockStreamEvent::tool_call("t1", "agent", rig_core::serde_json::json!({"description": "d", "prompt": "do it", "agent": "x"}))),
            turn(MockStreamEvent::text("x report")),
            turn(MockStreamEvent::text("done")),
        ]);
        let recorded = model.clone();
        let other = MockCompletionModel::from_stream_turns([turn(MockStreamEvent::text("x report"))]);
        let other_recorded = other.clone();
        let profile = harness::Setup {
            model: other.into(),
            preamble: "X-RULES".into(),
            tools: Toolset::only(Some(vec!["use_skill".into(), "execute".into()])),
            window: None,
            configured_model: false,
        };
        let directory = harness::Directory {
            entries: vec![("x".into(), "Does <x> things".into())],
            resolve: Arc::new(move |name| {
                if name == "x" { Ok(profile.clone()) } else { Err(format!("unknown agent {name:?}")) }
            }),
        };
        let caller = Toolset::only(Some(vec!["use_skill".into(), "agent".into()])).with_agents(Some(Arc::new(directory)));
        let setup = harness::Setup {
            model: model.into(),
            preamble: "BASE".into(),
            tools: caller,
            window: None,
            configured_model: true,
        };
        let mut session = Session::from_setup(setup, Arc::new(Silent));
        session.prompt("go".into()).await.expect("run must succeed");

        // The caller lists the agents, escaped, and its own model ran only its own two turns.
        let main = format!("{:?}", recorded.requests()[0].chat_history);
        assert!(main.contains("<name>x</name>") && main.contains("Does &lt;x&gt; things"), "{main}");
        assert_eq!(recorded.request_count(), 2);
        // The subagent ran on the other agent's model, with its instructions and the shared tools only.
        let sub = &other_recorded.requests()[0];
        assert_eq!(tool_names(sub), ["use_skill"]);
        assert!(format!("{:?}", sub.chat_history).contains("X-RULES"));
        assert!(format!("{:?}", recorded.requests()[1].chat_history).contains("x report"));
    }

    #[tokio::test]
    async fn an_unknown_agent_or_none_at_all_is_reported_to_the_caller() {
        let named = |agent: &str, directory: Option<harness::Directory>| {
            let model = MockCompletionModel::from_stream_turns(Vec::<Vec<MockStreamEvent>>::new());
            let tools = Toolset::default().with_agents(directory.map(Arc::new));
            let args = AgentArgs { description: "x".into(), prompt: "y".into(), agent: Some(agent.into()) };
            async move {
                Subagent::new(model.into(), "BASE", Arc::new(Silent), tools)
                    .call(&mut ToolContext::new(), args)
                    .await
                    .unwrap()
            }
        };
        let out = named("x", None).await;
        assert!(out.starts_with("The subagent failed:") && out.contains("without `agent`"), "{out}");
        let directory = harness::Directory { entries: vec![], resolve: Arc::new(|name| Err(format!("unknown agent {name:?}"))) };
        let out = named("nope", Some(directory)).await;
        assert!(out.contains("unknown agent \"nope\""), "{out}");
    }

    /// Runs `Subagent::call` on a model scripted with `turns` and returns the tool output.
    async fn call_with(turns: Vec<Vec<MockStreamEvent>>) -> String {
        let model = MockCompletionModel::from_stream_turns(turns);
        let args = AgentArgs {
            description: "x".into(),
            prompt: "y".into(),
            agent: None,
        };
        let mut context = ToolContext::new();
        Subagent::new(model.into(), "BASE", Arc::new(Silent), Toolset::default())
            .call(&mut context, args)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn empty_report_and_failure_become_tool_output() {
        let out = call_with(vec![turn(MockStreamEvent::text(""))]).await;
        assert_eq!(out, "The subagent finished without writing a report.");
        // No scripted turn: the subagent's model call fails.
        let out = call_with(vec![]).await;
        assert!(out.starts_with("The subagent failed:"), "{out}");
    }

    fn serde_args(description: &str, prompt: &str) -> rig_core::serde_json::Value {
        rig_core::serde_json::json!({"description": description, "prompt": prompt})
    }
}
