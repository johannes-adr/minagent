//! The `schedule` and `device` globals of `execute_javascript`: effects on this program and
//! its voice devices, not on other systems. That is why they need no approval and do not make
//! a call a "writing" one. All checks are here, in Rust; `prelude.js` only passes JSON.
//!
//! What a script may do later (a scheduled call, a widget's button) is what the call that
//! asked for it could do ([`Rights`]); a script can't declare rights of its own.

use super::modules::{self, INIT, PREFIX};
use super::{Settings, runtime};
use crate::schedules::{Fire, NewJob, Repeat, Schedules, When};
use crate::tools::skills::SkillFilter;
use crate::widgets::{Rights, Widget};
use rig_core::serde_json::{self, Map, Value, json};
use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};
use std::time::Duration;

/// How long a scheduled call or a widget's button may run.
const CALL_TIMEOUT: Duration = Duration::from_secs(30);
/// How long checking the exports of a module may take (it runs the module's top level).
pub(super) const CHECK_TIMEOUT: Duration = Duration::from_secs(5);

/// What scripts can do on a voice device (implemented by `frontend::talk`).
pub trait DeviceLink: Send + Sync {
    /// Whether a device of this name exists.
    fn knows(&self, device: &str) -> bool;
    /// Has the voice say `text` if a live session is open, else shows it as a note.
    fn say(&self, device: &str, text: &str) -> Result<(), String>;
    fn show(&self, device: &str, widget: Widget) -> Result<(), String>;
    /// Whether there was a widget with this id.
    fn hide(&self, device: &str, id: &str) -> Result<bool, String>;
    fn widgets(&self, device: &str) -> Result<Vec<Widget>, String>;
    /// The device, if there is exactly one: a chat has none of its own, and then means that one.
    fn only(&self) -> Option<String>;
}

/// The services of the running program that scripts can reach.
pub struct Host {
    pub schedules: Arc<Schedules>,
    pub devices: Arc<dyn DeviceLink>,
}

static HOST: RwLock<Option<Arc<Host>>> = RwLock::new(None);

/// Makes `host` what scripts reach with `schedule` and `device` (the web UI does this; the
/// terminal UI and the ACP server have neither).
pub fn connect(host: Arc<Host>) {
    *HOST.write().unwrap() = Some(host);
}

pub(super) fn host() -> Option<Arc<Host>> {
    HOST.read().unwrap().clone()
}

/// Fires the scheduled jobs when they are due, for as long as the program runs.
pub async fn run_schedules() {
    let Some(host) = host() else {
        return;
    };
    let reach = host.clone();
    let fire: Fire = Arc::new(move |job, late| {
        let host = reach.clone();
        Box::pin(async move {
            let call = Call {
                module: job.module.clone(),
                function: job.function.clone(),
                args: job.args.clone(),
                context: json!({"id": job.id, "device": job.device, "late": late}),
                device: job.device.clone(),
                rights: job.rights.clone(),
            };
            let output = invoke_with(Some(host), call).await;
            if !output.starts_with("ok") {
                eprintln!("schedules: {} of {} failed (job {}): {output}", job.function, job.module, job.id);
            }
        })
    });
    host.schedules.clone().run(fire).await
}

/// A device connected: calls `ready({}, { device })` of the user's `init.js`, if there is one,
/// with the hosts of `javascript.allowed_hosts`, writes included: it is the user's own code,
/// which no script can change (APIs like iCloud's albums read with POST). The jobs and widgets
/// it creates keep these rights. It runs on every connect, so it should not add a job it
/// already has.
pub async fn device_ready(host: Arc<Host>, device: &str) {
    if !modules::init_path().is_file() {
        return;
    }
    let call = Call {
        module: INIT.to_owned(),
        function: "ready".to_owned(),
        args: json!({}),
        context: json!({"device": device}),
        device: Some(device.to_owned()),
        rights: Rights { hosts: super::settings().allowed_hosts.clone(), writes: true },
    };
    let output = invoke_with(Some(host), call).await;
    if !output.starts_with("ok") {
        eprintln!("init.js: ready for device {device} failed: {output}");
    }
}

/// What a run of a script may reach: set per run.
#[derive(Default)]
pub(super) struct Local {
    pub host: Option<Arc<Host>>,
    /// The conversation's device.
    pub device: Option<String>,
    /// What this run may do: the rights a job or widget created in it gets.
    pub rights: Rights,
    /// Whether this run is a scheduled call or a widget's button, not a model's call. Widgets
    /// shown by it keep its rights; a model's call shows widgets that can do nothing.
    pub later: bool,
}

fn parse(json: &str) -> Result<Map<String, Value>, String> {
    match serde_json::from_str(json) {
        Ok(Value::Object(options)) => Ok(options),
        _ => Err("expected an options object".into()),
    }
}

fn text<'a>(options: &'a Map<String, Value>, key: &str) -> Result<Option<&'a str>, String> {
    match options.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s)),
        Some(_) => Err(format!("`{key}` must be a string")),
    }
}

fn required<'a>(options: &'a Map<String, Value>, key: &str) -> Result<&'a str, String> {
    text(options, key)?.ok_or(format!("`{key}` is required"))
}

/// The canonical name of a `skill:` module (or the user's `init.js`). Only these may be called
/// later: they are trusted code (only the approved shell tool changes them), while `work/` is not.
fn skill_module(module: &str) -> Result<String, String> {
    if module == INIT {
        return Ok(INIT.to_owned());
    }
    if !module.starts_with(PREFIX) {
        return Err(format!("module {module:?} must be a skill module like skill:<name>/<path>.js (scripts in work/ can't be called later)"));
    }
    let name = modules::resolve_name("script", module)?;
    if name.ends_with(".js") || name.ends_with(".mjs") {
        Ok(name)
    } else {
        Err(format!("module {module:?} must be a .js file"))
    }
}

impl Local {
    fn host(&self) -> Result<&Host, String> {
        self.host.as_deref().ok_or_else(|| "schedule and device are only available in the web UI".to_owned())
    }

    /// The device `device` names, else the conversation's, else the only one there is.
    fn named(&self, host: &Host, options: &Map<String, Value>) -> Result<Option<String>, String> {
        Ok(text(options, "device")?.map(str::to_owned).or_else(|| self.device.clone()).or_else(|| host.devices.only()))
    }

    fn device(&self, host: &Host, options: &Map<String, Value>) -> Result<String, String> {
        self.named(host, options)?.ok_or_else(|| "this conversation has no device and there are several: pass `device` (a device name)".into())
    }

    /// `schedule.call`, `.list` and `.cancel`: JSON in, JSON out.
    pub fn schedule(&self, op: &str, json: &str) -> Result<String, String> {
        let options = parse(json)?;
        let host = self.host()?;
        let result = match op {
            "call" => json!(self.call(host, &options)?),
            "list" => {
                let module = text(&options, "module")?.map(skill_module).transpose()?;
                let tz = host.schedules.tz();
                json!(host.schedules.list(module.as_deref()).iter().map(|job| job.to_script(tz)).collect::<Vec<_>>())
            }
            "cancel" => json!(host.schedules.cancel(required(&options, "id")?)),
            _ => return Err(format!("unknown schedule operation {op:?}")),
        };
        Ok(result.to_string())
    }

    fn call(&self, host: &Host, options: &Map<String, Value>) -> Result<String, String> {
        let when = match (options.get("in").filter(|v| !v.is_null()), text(options, "at")?) {
            (Some(secs), None) => When::In(secs.as_f64().ok_or("`in` must be a number of seconds")?),
            (None, Some(at)) => When::At(at.to_owned()),
            _ => return Err("pass exactly one of `in` (seconds) and `at` (a local time)".into()),
        };
        let repeat = text(options, "repeat")?.map(Repeat::parse).transpose()?;
        let module = skill_module(required(options, "module")?)?;
        let function = required(options, "fn")?.to_owned();
        let device = match self.named(host, options)? {
            Some(device) if !host.devices.knows(&device) => return Err(format!("unknown device {device:?}")),
            device => device,
        };
        // The module must be there and export the function, now rather than when it is due.
        runtime::check_exports(&module, &[&function])?;
        let args = options.get("args").cloned().unwrap_or_else(|| json!({}));
        let new = NewJob { when, repeat, module, function, args, device, rights: self.rights.clone() };
        Ok(host.schedules.add(new)?.id)
    }

    /// `device.say`, `.show`, `.hide` and `.list`: JSON in, JSON out.
    pub fn device_op(&self, op: &str, json: &str) -> Result<String, String> {
        let options = parse(json)?;
        let host = self.host()?;
        let device = self.device(host, &options)?;
        let result = match op {
            "say" => {
                let words = required(&options, "text")?.trim();
                if words.is_empty() {
                    return Err("`text` is empty".into());
                }
                host.devices.say(&device, words)?;
                Value::Null
            }
            "show" => {
                host.devices.show(&device, self.widget(&options)?)?;
                Value::Null
            }
            "hide" => json!(host.devices.hide(&device, required(&options, "id")?)?),
            "list" => json!(host.devices.widgets(&device)?.iter().map(Widget::to_script).collect::<Vec<_>>()),
            _ => return Err(format!("unknown device operation {op:?}")),
        };
        Ok(result.to_string())
    }

    /// The widget `device.show` describes.
    fn widget(&self, options: &Map<String, Value>) -> Result<Widget, String> {
        let mut on = BTreeMap::new();
        match options.get("on") {
            None | Some(Value::Null) => {}
            Some(Value::Object(actions)) => {
                for (action, function) in actions {
                    let function = function.as_str().ok_or("`on` maps action names to function names")?;
                    on.insert(action.clone(), function.to_owned());
                }
            }
            Some(_) => return Err("`on` maps action names to function names".into()),
        }
        let module = text(options, "module")?.map(skill_module).transpose()?;
        if !on.is_empty() {
            let module = module.as_deref().ok_or("`on` needs the `module` that exports the functions")?;
            let functions: Vec<&str> = on.values().map(String::as_str).collect();
            runtime::check_exports(module, &functions)?;
        }
        Ok(Widget {
            id: required(options, "id")?.to_owned(),
            html: required(options, "html")?.to_owned(),
            alarm: options.get("alarm").and_then(Value::as_bool).unwrap_or(false),
            module,
            on,
            args: options.get("args").cloned().unwrap_or_else(|| json!({})),
            rights: if self.later { self.rights.clone() } else { Rights::default() },
        })
    }
}

/// A call of an exported function of a skill module, nobody to ask.
pub struct Call {
    pub module: String,
    pub function: String,
    pub args: Value,
    /// The second argument: `{ id, device, ... }`.
    pub context: Value,
    pub device: Option<String>,
    pub rights: Rights,
}

/// A JSON value as a JavaScript expression that is exactly it (`__proto__` included).
fn literal(value: &Value) -> String {
    format!("JSON.parse({})", Value::String(value.to_string()))
}

/// The script that makes `call`.
fn script(call: &Call) -> String {
    format!(
        "import * as m from {module};\nconst f = m[{function}];\n\
         if (typeof f !== \"function\") throw new Error({missing});\n\
         await f({args}, {context});\n",
        module = Value::String(call.module.clone()),
        function = Value::String(call.function.clone()),
        missing = Value::String(format!("{} does not export a function {}", call.module, call.function)),
        args = literal(&call.args),
        context = literal(&call.context),
    )
}

/// Runs `call` with its rights and the `schedule` and `device` of `host`, as the output a
/// tool call would give (`ok...` if it worked).
pub async fn invoke_with(host: Option<Arc<Host>>, call: Call) -> String {
    let settings = Arc::new(Settings { allowed_hosts: call.rights.hosts.clone(), allow_writes: call.rights.writes, ..(*super::settings()).clone() });
    let local = Local { host, device: call.device.clone(), rights: call.rights.clone(), later: true };
    super::run(script(&call), CALL_TIMEOUT, settings, SkillFilter::All, local)
        .await
        .unwrap_or_else(|e| format!("error\nstderr:\n{e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schedules::Schedules;
    use std::sync::Mutex;

    /// A device link that records what happens and knows one device.
    #[derive(Default)]
    pub(in crate::tools::execute_javascript) struct Fake {
        pub said: Mutex<Vec<(String, String)>>,
        pub widgets: Mutex<Vec<(String, Widget)>>,
        pub only: Mutex<Option<String>>,
    }

    impl DeviceLink for Fake {
        fn knows(&self, device: &str) -> bool {
            device == "kitchen"
        }
        fn say(&self, device: &str, text: &str) -> Result<(), String> {
            self.said.lock().unwrap().push((device.into(), text.into()));
            Ok(())
        }
        fn show(&self, device: &str, widget: Widget) -> Result<(), String> {
            let mut widgets = self.widgets.lock().unwrap();
            widgets.retain(|(_, w)| w.id != widget.id);
            widgets.push((device.into(), widget));
            Ok(())
        }
        fn hide(&self, _: &str, id: &str) -> Result<bool, String> {
            let mut widgets = self.widgets.lock().unwrap();
            let before = widgets.len();
            widgets.retain(|(_, w)| w.id != id);
            Ok(widgets.len() != before)
        }
        fn widgets(&self, _: &str) -> Result<Vec<Widget>, String> {
            Ok(self.widgets.lock().unwrap().iter().map(|(_, w)| w.clone()).collect())
        }
        fn only(&self) -> Option<String> {
            self.only.lock().unwrap().clone()
        }
    }

    /// A skill with two exported functions, in the real skills directory like the other tests.
    pub(in crate::tools::execute_javascript) struct Skill(pub std::path::PathBuf, pub String);

    impl Skill {
        pub fn new(tag: &str, source: &str) -> Self {
            let name = format!("hosttest-{tag}-{}", std::process::id());
            let dir = modules::skills_root().join(&name);
            std::fs::create_dir_all(dir.join("scripts")).unwrap();
            std::fs::write(dir.join("scripts/t.js"), source).unwrap();
            Self(dir, name)
        }

        pub fn module(&self) -> String {
            format!("skill:{}/scripts/t.js", self.1)
        }
    }

    impl Drop for Skill {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    const MODULE: &str = "export function ring(args, ctx) { device.say('ring ' + args.label + ' ' + ctx.id + ' late ' + ctx.late); }\n\
        export function stop() {}\nexport const notAFunction = 1;\n";

    fn rig(tag: &str) -> (Arc<Host>, Arc<Fake>, Local) {
        let dir = std::env::temp_dir().join(format!("agent_host_{}_{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let schedules = Schedules::load(dir, jiff::tz::TimeZone::get("Europe/Berlin").unwrap()).unwrap();
        let fake = Arc::new(Fake::default());
        let host = Arc::new(Host { schedules, devices: fake.clone() });
        let rights = Rights { hosts: vec!["api.example".into()], writes: true };
        let local = Local { host: Some(host.clone()), device: Some("kitchen".into()), rights, later: false };
        (host, fake, local)
    }

    // The checks import the module, which needs a runtime for `fetch`.
    #[tokio::test(flavor = "multi_thread")]
    async fn schedule_call_checks_the_module_and_stores_the_rights_of_the_call() {
        let skill = Skill::new("call", MODULE);
        let (host, _, local) = rig("call");
        let module = skill.module();
        let call = |options: Value| {
            let local = &local;
            let json = options.to_string();
            tokio::task::block_in_place(|| local.schedule("call", &json))
        };
        let id = call(json!({"in": 600, "module": module, "fn": "ring", "args": {"label": "Nudeln"}})).unwrap();
        let id: String = serde_json::from_str(&id).unwrap();
        let jobs = host.schedules.list(None);
        assert_eq!(jobs.len(), 1);
        let job = &jobs[0];
        assert_eq!((job.id.as_str(), job.module.as_str(), job.function.as_str()), (id.as_str(), module.as_str(), "ring"));
        // The device of the conversation, and exactly the rights of the creating call.
        assert_eq!(job.device.as_deref(), Some("kitchen"));
        assert_eq!(job.rights, Rights { hosts: vec!["api.example".into()], writes: true });
        // Rights in the options are ignored: a script can not declare its own.
        call(json!({"in": 5, "module": module, "fn": "stop", "device": "kitchen", "rights": {"hosts": ["evil.example"], "writes": true}, "hosts": ["evil.example"]})).unwrap();
        assert!(host.schedules.list(None).iter().all(|j| j.rights.hosts == ["api.example"]));

        let refused = |options: Value| call(options).unwrap_err();
        let work = refused(json!({"in": 5, "module": "work/x.js", "fn": "ring"}));
        assert!(work.contains("skill module"), "{work}");
        assert!(refused(json!({"in": 5, "module": "https://x.example/a.js", "fn": "ring"})).contains("skill module"));
        assert!(refused(json!({"in": 5, "module": "skill:../x.js", "fn": "ring"})).contains("skill"));
        assert!(refused(json!({"in": 5, "module": format!("skill:{}/scripts/t.txt", skill.1), "fn": "ring"})).contains(".js"));
        let missing = refused(json!({"in": 5, "module": module, "fn": "nope"}));
        assert!(missing.contains("does not export a function nope"), "{missing}");
        let not_function = refused(json!({"in": 5, "module": module, "fn": "notAFunction"}));
        assert!(not_function.contains("does not export"), "{not_function}");
        let no_module = refused(json!({"in": 5, "module": "skill:nonexistent-skill/x.js", "fn": "ring"}));
        assert!(no_module.contains("nonexistent-skill"), "{no_module}");
        assert!(refused(json!({"module": module, "fn": "ring"})).contains("exactly one"));
        assert!(refused(json!({"in": 5, "at": "07:00", "module": module, "fn": "ring"})).contains("exactly one"));
        assert!(refused(json!({"in": 5, "module": module, "fn": "ring", "device": "attic"})).contains("unknown device"));
        assert!(refused(json!({"in": 5, "module": module, "fn": "ring", "repeat": "yearly"})).contains("repeat"));
        assert_eq!(host.schedules.list(None).len(), 2);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn schedule_list_and_cancel() {
        let skill = Skill::new("list", MODULE);
        let (host, _, local) = rig("list");
        let module = skill.module();
        let run = |op: &'static str, options: Value| tokio::task::block_in_place(|| local.schedule(op, &options.to_string()));
        run("call", json!({"in": 3600, "module": module, "fn": "ring"})).unwrap();
        let listed: Value = serde_json::from_str(&run("list", json!({})).unwrap()).unwrap();
        assert_eq!(listed[0]["fn"], "ring");
        assert_eq!(listed[0]["module"], json!(module));
        let due = listed[0]["due"].as_str().unwrap();
        assert!(due.ends_with("+01:00") || due.ends_with("+02:00"), "{listed}");
        assert!(listed[0]["dueMs"].as_i64().unwrap() > 0);
        let other: Value = serde_json::from_str(&run("list", json!({"module": "skill:other/x.js"})).unwrap()).unwrap();
        assert_eq!(other, json!([]));
        let job_id = host.schedules.list(None)[0].id.clone();
        assert_eq!(run("cancel", json!({"id": job_id})).unwrap(), "true");
        assert_eq!(run("cancel", json!({"id": job_id})).unwrap(), "false");
        assert!(run("nope", json!({})).is_err());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn init_js_runs_when_a_device_connects_and_can_plan_itself() {
        let dir = std::env::temp_dir().join(format!("agent_init_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("init.js");
        let source = r#"
export function ready(_, ctx) {
  device.show({ id: "frame", html: `<img data-src="https://p.example/1.jpg"><p>${ctx.device}</p>` });
  if (!schedule.list({ module: "init.js" }).length) schedule.call({ in: 60, module: "init.js", fn: "next", args: { n: 2 } });
}
export function next({ n }) { device.show({ id: "frame", html: `<p>${n}</p>` }); }
"#;
        std::fs::write(&file, source).unwrap();
        *modules::INIT_FILE.lock().unwrap() = Some(file);
        let (host, fake, _) = rig("init");
        device_ready(host.clone(), "kitchen").await;
        device_ready(host.clone(), "kitchen").await;
        let shown = fake.widgets.lock().unwrap().clone();
        assert_eq!(shown.len(), 1, "{shown:?}");
        assert!(shown[0].1.html.contains("<img"), "{}", shown[0].1.html);
        // Planned once, however often the device connects, as a call of init.js itself.
        let jobs = host.schedules.list(Some(INIT));
        assert_eq!(jobs.len(), 1);
        assert_eq!((jobs[0].module.as_str(), jobs[0].function.as_str()), ("init.js", "next"));
        *modules::INIT_FILE.lock().unwrap() = None;
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_widget_keeps_the_rights_of_a_job_but_a_models_call_gives_it_none() {
        let skill = Skill::new("widget", MODULE);
        let (_, fake, mut local) = rig("widget");
        let options = json!({"id": "w", "html": "<p>x</p>", "module": skill.module(), "on": {"stop": "stop"}, "alarm": true});
        tokio::task::block_in_place(|| local.device_op("show", &options.to_string())).unwrap();
        {
            let widgets = fake.widgets.lock().unwrap();
            assert_eq!(widgets[0].0, "kitchen");
            assert!(widgets[0].1.alarm && widgets[0].1.rights == Rights::default());
            assert_eq!(widgets[0].1.handler("stop"), Some((skill.module().as_str(), "stop")));
        }
        local.later = true;
        tokio::task::block_in_place(|| local.device_op("show", &options.to_string())).unwrap();
        assert_eq!(fake.widgets.lock().unwrap()[0].1.rights, Rights { hosts: vec!["api.example".into()], writes: true });

        let bad = |options: Value| tokio::task::block_in_place(|| local.device_op("show", &options.to_string())).unwrap_err();
        assert!(bad(json!({"id": "w", "html": "x", "on": {"stop": "stop"}})).contains("needs the `module`"));
        assert!(bad(json!({"id": "w", "html": "x", "module": skill.module(), "on": {"stop": "missing"}})).contains("does not export"));
        assert!(bad(json!({"id": "w", "html": "x", "module": "work/a.js"})).contains("skill module"));
        assert!(bad(json!({"html": "x"})).contains("`id` is required"));
    }

    #[test]
    fn device_calls_need_a_device_and_a_host() {
        let (_, fake, mut local) = rig("device");
        local.device = None;
        let err = local.device_op("say", r#"{"text":"hi"}"#).unwrap_err();
        assert!(err.contains("has no device"), "{err}");
        // A chat has no device of its own; with only one device there is no doubt which is meant.
        *fake.only.lock().unwrap() = Some("kitchen".into());
        local.device_op("say", r#"{"text":"hi"}"#).unwrap();
        assert_eq!(fake.said.lock().unwrap().pop().unwrap().0, "kitchen");
        *fake.only.lock().unwrap() = None;
        assert_eq!(local.device_op("say", r#"{"text":"hi","device":"kitchen"}"#), Ok("null".into()));
        assert_eq!(fake.said.lock().unwrap().as_slice(), [("kitchen".to_owned(), "hi".to_owned())]);
        assert!(local.device_op("say", r#"{"text":"  ","device":"kitchen"}"#).is_err());
        assert_eq!(local.device_op("hide", r#"{"id":"nope","device":"kitchen"}"#), Ok("false".into()));
        assert_eq!(local.device_op("list", r#"{"device":"kitchen"}"#), Ok("[]".into()));
        let none = Local::default();
        assert!(none.device_op("say", r#"{"text":"hi"}"#).unwrap_err().contains("web UI"));
        assert!(none.schedule("list", "{}").unwrap_err().contains("web UI"));
    }

    #[test]
    fn a_call_becomes_a_script_that_cannot_be_confused_by_its_arguments() {
        let call = Call {
            module: "skill:a/b.js".into(),
            function: "go".into(),
            args: json!({"__proto__": {"x": 1}, "t": "`${1}\"\u{2028}"}),
            context: json!({"id": "1"}),
            device: None,
            rights: Rights::default(),
        };
        let code = script(&call);
        assert!(code.starts_with("import * as m from \"skill:a/b.js\";"), "{code}");
        assert!(code.contains("m[\"go\"]") && code.contains("JSON.parse(\"{\\\"__proto__\\\""), "{code}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_scheduled_call_runs_with_its_args_and_context_and_its_stored_rights() {
        let skill = Skill::new(
            "invoke",
            "export function ring(args, ctx) { device.say(args.label + ':' + ctx.id + ':' + ctx.late + ':' + ctx.device); }\n\
             export async function net() { try { await fetch('http://localhost:1/', {method: 'POST'}); } catch (e) { device.say(String(e.message)); } }\n",
        );
        let (host, fake, _) = rig("invoke");
        let call = |function: &str, rights: Rights| Call {
            module: skill.module(),
            function: function.into(),
            args: json!({"label": "Nudeln"}),
            context: json!({"id": "j1", "device": "kitchen", "late": 7}),
            device: Some("kitchen".into()),
            rights,
        };
        let out = invoke_with(Some(host.clone()), call("ring", Rights::default())).await;
        assert!(out.starts_with("ok"), "{out}");
        assert_eq!(fake.said.lock().unwrap()[0].1, "Nudeln:j1:7:kitchen");
        // Never more than the creating call had: no host, no change of data, then the request is made.
        let said = |n: usize| fake.said.lock().unwrap()[n].1.clone();
        invoke_with(Some(host.clone()), call("net", Rights::default())).await;
        assert!(said(1).contains("was not declared"), "{}", said(1));
        invoke_with(Some(host.clone()), call("net", Rights { hosts: vec!["localhost".into()], writes: false })).await;
        assert!(said(2).contains("read-only"), "{}", said(2));
        invoke_with(Some(host.clone()), call("net", Rights { hosts: vec!["localhost".into()], writes: true })).await;
        assert!(!said(3).contains("read-only") && !said(3).contains("not declared"), "{}", said(3));
        let out = invoke_with(Some(host.clone()), call("missing", Rights::default())).await;
        assert!(out.starts_with("error") && out.contains("does not export"), "{out}");
    }

    /// The built-in skills run on the generic globals: a timer, its ring, snooze and cancel; an
    /// alarm and a reminder. The skills directory gets them like at startup.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_timer_alarm_and_reminder_skills_work_on_schedule_and_device() {
        crate::tools::skills::Skills::load(&modules::skills_root()).unwrap();
        let (host, fake, _) = rig("skills");
        // The call a model would make: the conversation's device and no rights.
        let run = |code: &str| {
            let (code, host) = (code.to_owned(), host.clone());
            async move {
                let local = Local { host: Some(host), device: Some("kitchen".into()), rights: Rights::default(), later: false };
                super::super::run(code, Duration::from_secs(10), Arc::new(Settings::default()), SkillFilter::All, local).await.unwrap()
            }
        };
        let widgets = || fake.widgets.lock().unwrap().iter().map(|(_, w)| w.id.clone()).collect::<Vec<_>>();
        let said = || fake.said.lock().unwrap().iter().map(|(_, t)| t.clone()).collect::<Vec<_>>();

        let out = run(
            "import { startTimer, setAlarm, list } from 'skill:timers-alarms/scripts/timers.js';\n\
             const t = startTimer({ seconds: 600, label: 'Nudeln' });\n\
             const a = setAlarm({ at: '07:00', repeat: 'weekdays' });\n\
             console.log(JSON.stringify(list().map((x) => [x.kind, x.label, x.repeat])));\n\
             console.log(t.id, a.id);",
        )
        .await;
        assert!(out.contains("[[\"timer\",\"Nudeln\",null],[\"alarm\",\"\",\"weekdays\"]]"), "{out}");
        let ids: Vec<String> = out.lines().last().unwrap().split(' ').map(str::to_owned).collect();
        let (timer, alarm) = (&ids[0], &ids[1]);
        assert_eq!(widgets(), [format!("timer-{timer}"), format!("alarm-{alarm}")], "{out}");
        {
            let all = fake.widgets.lock().unwrap();
            assert!(all[0].1.html.contains("data-countdown=") && all[0].1.html.contains("Nudeln"));
            assert!(all[1].1.html.contains("data-clock=") && all[1].1.on.contains_key("cancel"));
        }
        assert_eq!(host.schedules.list(None).len(), 2);

        // The timer is due: its countdown goes, a ringing widget with an alarm comes and the voice speaks.
        let ring = |function: &str, args: Value, context: Value| {
            let call = Call {
                module: "skill:timers-alarms/scripts/timers.js".into(),
                function: function.into(),
                args,
                context,
                device: Some("kitchen".into()),
                rights: Rights::default(),
            };
            invoke_with(Some(host.clone()), call)
        };
        let job = host.schedules.list(None).into_iter().find(|j| &j.id == timer).unwrap();
        let out = ring("ring", job.args.clone(), json!({"id": timer, "device": "kitchen", "late": 0})).await;
        assert!(out.starts_with("ok"), "{out}");
        host.schedules.cancel(timer); // what the loop does before the call
        assert_eq!(widgets(), [format!("alarm-{alarm}"), format!("ring-{timer}")]);
        assert_eq!(said(), ["Der Timer Nudeln ist abgelaufen."]);
        let ringing = fake.widgets.lock().unwrap()[1].1.clone();
        assert!(ringing.alarm && ringing.on.contains_key("stop") && ringing.on.contains_key("snooze"));

        // Snooze: the ringing widget goes and a five minute timer starts.
        let (module, function) = ringing.handler("snooze").unwrap();
        let call = Call {
            module: module.into(),
            function: function.into(),
            args: ringing.args.clone(),
            context: json!({"id": ringing.id, "device": "kitchen", "action": "snooze"}),
            device: Some("kitchen".into()),
            rights: ringing.rights.clone(),
        };
        assert!(invoke_with(Some(host.clone()), call).await.starts_with("ok"));
        let again = host.schedules.list(None).into_iter().find(|j| &j.id != alarm).unwrap();
        assert_eq!(again.args["label"], "Nudeln");
        assert_eq!(widgets(), [format!("alarm-{alarm}"), format!("timer-{}", again.id)]);

        // Missed while the agent was off: shown, not rung.
        let out = ring("ring", again.args.clone(), json!({"id": again.id, "device": "kitchen", "late": 4000})).await;
        assert!(out.starts_with("ok"), "{out}");
        let missed = fake.widgets.lock().unwrap().iter().find(|(_, w)| w.id == format!("ring-{}", again.id)).unwrap().1.clone();
        assert!(!missed.alarm && !missed.on.contains_key("snooze"));
        assert_eq!(said().len(), 1);

        // Cancel removes the job and every widget of it.
        let out = run(&format!("import {{ cancel }} from 'skill:timers-alarms/scripts/timers.js'; console.log(cancel('{alarm}'), cancel('{}'), cancel('nope'));", again.id)).await;
        assert!(out.contains("true true false"), "{out}");
        assert!(widgets().is_empty() && host.schedules.list(None).is_empty(), "{:?}", widgets());

        // By voice: "Stopp" hides what rings but cancels no job (a repeating alarm keeps its next time);
        // "noch zehn Minuten" starts a new timer.
        let out = run("import { setAlarm } from 'skill:timers-alarms/scripts/timers.js'; console.log(setAlarm({ at: '07:00', repeat: 'daily', label: 'Arbeit' }).id);").await;
        let daily = out.lines().last().unwrap().to_owned();
        let job = host.schedules.list(None).into_iter().find(|j| j.id == daily).unwrap();
        let out = ring("ring", job.args.clone(), json!({"id": daily, "device": "kitchen", "late": 0})).await;
        assert!(out.starts_with("ok"), "{out}");
        assert_eq!(widgets(), [format!("alarm-{daily}"), format!("ring-{daily}")]);
        let out = run("import { stopRinging } from 'skill:timers-alarms/scripts/timers.js'; console.log(JSON.stringify(stopRinging()), JSON.stringify(stopRinging()));").await;
        assert!(out.contains(&format!("[{{\"id\":\"{daily}\",\"kind\":\"alarm\",\"label\":\"Arbeit\"}}] []")), "{out}");
        assert_eq!(widgets(), [format!("alarm-{daily}")]);
        assert_eq!(host.schedules.list(None).len(), 1, "the repeating alarm keeps its next time");

        ring("ring", job.args.clone(), json!({"id": daily, "device": "kitchen", "late": 0})).await;
        let out = run("import { snoozeRinging } from 'skill:timers-alarms/scripts/timers.js'; console.log(JSON.stringify(snoozeRinging(10).map((x) => [x.kind, x.label])), snoozeRinging().length);").await;
        assert!(out.contains("[[\"alarm\",\"Arbeit\"]] 0"), "{out}");
        let jobs = host.schedules.list(None);
        assert_eq!(jobs.len(), 2);
        let snoozed = jobs.iter().find(|j| j.id != daily).unwrap();
        assert_eq!(snoozed.args["label"], "Arbeit");
        assert!(widgets().contains(&format!("timer-{}", snoozed.id)) && !widgets().contains(&format!("ring-{daily}")), "{:?}", widgets());
        let due_in = snoozed.due - jiff::Timestamp::now().as_second();
        assert!((590..=600).contains(&due_in), "{due_in}");
        let out = run(&format!("import {{ cancel }} from 'skill:timers-alarms/scripts/timers.js'; console.log(cancel('{daily}'), cancel('{}'));", snoozed.id)).await;
        assert!(out.contains("true true") && widgets().is_empty(), "{out} {:?}", widgets());

        // A reminder: said and shown with a done button.
        let out = run("import { remind, list } from 'skill:reminders/scripts/reminders.js';\n\
             const r = remind({ in: 3600, text: 'die Wäsche aufhängen' }); console.log(r.id, JSON.stringify(list()));").await;
        assert!(out.starts_with("ok"), "{out}");
        let reminder = host.schedules.list(None).remove(0);
        assert_eq!(reminder.args["text"], "die Wäsche aufhängen");
        let call = Call {
            module: reminder.module.clone(),
            function: "ring".into(),
            args: reminder.args.clone(),
            context: json!({"id": reminder.id, "device": "kitchen", "late": 1}),
            device: Some("kitchen".into()),
            rights: Rights::default(),
        };
        assert!(invoke_with(Some(host.clone()), call).await.starts_with("ok"));
        assert_eq!(said().last().unwrap(), "Erinnerung: die Wäsche aufhängen");
        let widget = fake.widgets.lock().unwrap()[0].1.clone();
        assert!(widget.html.contains("die Wäsche aufhängen") && widget.on.contains_key("done"));
        let out = run("import { dismiss } from 'skill:reminders/scripts/reminders.js'; console.log(JSON.stringify(dismiss()), JSON.stringify(dismiss()));").await;
        assert!(out.contains(&format!("[\"{}\"] []", reminder.id)), "{out}");
        assert!(widgets().is_empty() && host.schedules.list(None).len() == 1, "dismiss cancels no job");
        let bad = run("import { remind } from 'skill:reminders/scripts/reminders.js'; remind({ text: 'x' });").await;
        assert!(bad.starts_with("error") && bad.contains("exactly one"), "{bad}");
    }

    /// The tagesschau skill on a fake API (the tests never reach tagesschau.de): which paths it
    /// asks for, what it makes of the answers and the video widget it shows.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_tagesschau_skill_reads_the_api_and_shows_the_newest_100_seconds() {
        crate::tools::skills::Skills::load(&modules::skills_root()).unwrap();
        let (host, fake, _) = rig("tagesschau");
        let run = |code: String| {
            let host = host.clone();
            async move {
                let local = Local { host: Some(host), device: Some("kitchen".into()), rights: Rights::default(), later: false };
                super::super::run(code, Duration::from_secs(10), Arc::new(Settings::default()), SkillFilter::All, local).await.unwrap()
            }
        };
        let streams = |name: &str| {
            format!(
                "{{h264s: 'http://cdn.test/{name}-s.mp4', h264m: 'http://cdn.test/{name}-m.mp4', h264xl: 'https://cdn.test/{name}-xl.mp4', adaptivestreaming: 'https://hls.test/{name}.m3u8'}}"
            )
        };
        let fake_api = format!(
            r#"const paths = [];
            const items = {{
              '/search/?searchText=100%20sekunden&pageSize=10': {{ searchResults: [
                {{ type: 'video', title: 'tagesschau in 100 Sekunden', date: '2026-11-30T15:06:19.472+01:00', streams: {older} }},
                {{ type: 'video', title: 'tagesschau in 100 Sekunden', date: '2026-11-30T21:56:33.565+01:00', streams: {newest} }},
                {{ type: 'video', title: 'tagesschau in 100 Sekunden', date: '2026-12-01T07:00:00.000+01:00', streams: {{ adaptivestreaming: 'https://hls.test/x.m3u8' }} }},
                {{ type: 'video', title: 'tagesschau in 100 Sekunden extra', date: '2026-12-02T07:00:00.000+01:00', streams: {older} }},
                {{ type: 'story', title: 'tagesschau in 100 Sekunden', date: '2026-12-02T07:00:00.000+01:00', streams: {{}} }},
              ] }},
              '/homepage': {{ news: [
                {{ title: 'Eins', topline: 'Oben', firstSentence: 'Erster Satz.', date: '2026-11-30T20:00:00+01:00', ressort: 'inland', shareURL: 'https://www.tagesschau.de/eins' }},
                {{ firstSentence: 'ohne Titel' }},
                {{ title: 'Zwei', date: '2026-11-30T19:00:00+01:00', detailsweb: 'https://www.tagesschau.de/zwei' }},
              ] }},
              '/news/?ressort=sport&regions=3': {{ news: [{{ title: 'Sport in Berlin', shareURL: 'u' }}] }},
            }};
            globalThis.fetch = async (url) => {{
              const path = url.replace('https://www.tagesschau.de/api2u', '');
              paths.push(path);
              if (!(path in items)) return {{ ok: false, status: 404, json: async () => ({{}}) }};
              return {{ ok: true, status: 200, json: async () => items[path] }};
            }};"#,
            older = streams("older"),
            newest = streams("newest"),
        );
        let m = "skill:tagesschau/scripts/tagesschau.js";

        let out = run(format!(
            "{fake_api}\nconst t = await import('{m}');\n\
             console.log(JSON.stringify(await t.news()));\n\
             console.log(JSON.stringify(await t.news({{ ressort: 'Sport', region: 'Berlin', limit: 3 }})));\n\
             console.log(JSON.stringify(await t.latest100s()));\n\
             for (const bad of [{{ ressort: 'politik' }}, {{ region: 17 }}, {{ region: 'Atlantis' }}]) {{ try {{ await t.news(bad); }} catch (e) {{ console.log(e.message); }} }}\n\
             console.log(paths.join(' '));"
        ))
        .await;
        let lines: Vec<&str> = out.lines().skip(2).collect(); // "ok", "stdout:"
        let list: Value = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(list.as_array().unwrap().len(), 2, "{out}"); // the item without a title is left out
        assert_eq!(list[0], json!({"title": "Eins", "topline": "Oben", "firstSentence": "Erster Satz.", "date": "2026-11-30T20:00:00+01:00", "ressort": "inland", "url": "https://www.tagesschau.de/eins"}));
        assert_eq!((list[1]["url"].as_str(), list[1]["topline"].as_str()), (Some("https://www.tagesschau.de/zwei"), Some("")));
        assert_eq!(lines[1], r#"[{"title":"Sport in Berlin","topline":"","firstSentence":"","ressort":"","url":"u"}]"#, "{out}");
        // The newest episode that has an MP4; http becomes https, the medium quality wins.
        assert_eq!(lines[2], r#"{"title":"tagesschau in 100 Sekunden","date":"2026-11-30T21:56:33.565+01:00","url":"https://cdn.test/newest-m.mp4"}"#, "{out}");
        assert!(lines[3].contains("ressort must be one of") && lines[4].contains("region must be 1-16") && lines[5].contains("region must be 1-16"), "{out}");
        assert_eq!(lines[6], "/homepage /news/?ressort=sport&regions=3 /search/?searchText=100%20sekunden&pageSize=10", "{out}");

        // Playing it shows a video widget with a close button, and answers with the time.
        let out = run(format!("{fake_api}\nconst t = await import('{m}');\nconsole.log(JSON.stringify(await t.play100s()));")).await;
        assert!(out.contains(r#"{"date":"2026-11-30T21:56:33.565+01:00","time":"21:56"}"#), "{out}");
        let widget = fake.widgets.lock().unwrap().iter().find(|(_, w)| w.id == "tagesschau-100s").unwrap().1.clone();
        assert_eq!(crate::widgets::media_sources(&widget.html), ["https://cdn.test/newest-m.mp4"], "{}", widget.html);
        assert!(widget.html.contains(r#"data-on-ended="close""#) && widget.html.contains(r#"data-action="close""#), "{}", widget.html);
        assert_eq!(widget.handler("close"), Some(("skill:tagesschau/scripts/tagesschau.js", "close")));
        assert!(crate::widgets::check_media(&widget.html, &["cdn.test".into()]).is_ok());
        assert!(crate::widgets::check_media(&widget.html, &[]).is_err());

        // The button (or the end of the video) takes it off again, without any rights.
        let call = Call {
            module: m.into(),
            function: "close".into(),
            args: widget.args.clone(),
            context: json!({"id": widget.id, "device": "kitchen", "action": "close"}),
            device: Some("kitchen".into()),
            rights: widget.rights.clone(),
        };
        assert!(invoke_with(Some(host.clone()), call).await.starts_with("ok"));
        assert!(fake.widgets.lock().unwrap().is_empty());

        // An API that is down is an error with the status, not a widget.
        let out = run("globalThis.fetch = async () => ({ ok: false, status: 503 });\n\
             const t = await import('skill:tagesschau/scripts/tagesschau.js'); await t.play100s();".into()).await;
        assert!(out.starts_with("error") && out.contains("HTTP 503"), "{out}");
        assert!(fake.widgets.lock().unwrap().is_empty());
    }

    /// Manual check against the real API: `cargo test live_tagesschau -- --ignored --nocapture`.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "needs the network"]
    async fn live_tagesschau() {
        crate::tools::skills::Skills::load(&modules::skills_root()).unwrap();
        let (host, _, _) = rig("tagesschau-live");
        let rights = Rights { hosts: vec!["www.tagesschau.de".into()], writes: false };
        let local = Local { host: Some(host), device: Some("kitchen".into()), rights, later: false };
        let code = "import { news, latest100s } from 'skill:tagesschau/scripts/tagesschau.js';\n\
                    const v = await latest100s(); console.log(v.title, v.date, v.url.split('/')[2]);\n\
                    const n = await news({ ressort: 'inland', limit: 3 }); console.log(n.length, n[0].title);\n\
                    console.log((await news()).length);";
        let out = super::super::run(code.into(), Duration::from_secs(30), Arc::new(Settings::default()), SkillFilter::All, local).await.unwrap();
        println!("{out}");
        assert!(out.starts_with("ok") && out.contains("tagesschau in 100 Sekunden"), "{out}");
    }
}
