# `execute_javascript`

Runs a JavaScript script written by the model inside the agent process, using
[QuickJS](https://bellard.org/quickjs/) (via `rquickjs`). It is meant for workflow automation:
calling APIs and transforming data.

The tool is built by default (Cargo feature `javascript`). To opt out:

```sh
cargo build --no-default-features
```

## Idea: the sandbox is the API

There is no container and no OS sandbox. Scripts are safe because they can only use what we
give them. A fresh runtime per call has exactly these globals:

| Global | What it can do |
|---|---|
| `console.log/info/warn/error` | Output; `log`/`info` go to stdout, `warn`/`error` to stderr |
| `fetch(url, { method, headers, body, secret, form, saveTo })` | HTTP to the hosts declared in the call's `hosts` argument only; requests that change data throw unless the call has `writes: true`; `form` sends multipart/form-data (files from `work/`), `saveTo` writes a successful response body to a file in `work/` (binary-safe) |
| `fs.readText/writeText/list/exists(path)` | Files inside `work/` (a subdirectory of the harness's directory) only, never `.env*`. `readText`/`list`/`exists` also accept `skill:<name>/<path>` (files of a skill, read-only) |
| `import ... from "skill:<name>/<path>.js"` | ES modules shipped by skills, read-only (see below) |
| `schedule.call/list/cancel(...)` | Calls an exported function of a skill module later (see below); only in the web UI |
| `device.say/show/hide/list(...)` | Output on the voice device of the conversation (see below); only in the web UI |
| `runScript(path, args)` | Runs a script saved in `work/` in-process (an async function body that sees `args`); no process is started |

There is no `require`, no other `import`, no timers, and no access to processes or environment
variables. Top-level `await` works because the script runs as an ES module.

```js
const r = await fetch("https://api.github.com/repos/rust-lang/rust", { secret: "GITHUB" });
const repo = await r.json();
fs.writeText("out/stars.txt", String(repo.stargazers_count));
console.log(repo.full_name, repo.stargazers_count);
```

A script cannot start a process, but it can save another script and run it in-process, with
arguments, with `runScript(path, args)`:

```js
fs.writeText("greet.js", "console.log('hello', args.join(' ')); return args.length;");
await runScript("greet.js", ["a", "b"]); // prints "hello a b", resolves to 2
```

## Skill modules

Skills (`skills/<name>/`) may ship JavaScript ES modules that scripts import:

```js
import { listIssues } from "skill:github/scripts/github.js";
const template = fs.readText("skill:github/assets/template.md");
```

- Only `skill:<name>/<path>` specifiers work. Bare names, URLs, absolute paths and relative
  imports from the main script fail. Inside a skill module, `./x.js` and `../lib/y.js` resolve
  relative to the module and must stay in the same skill; `skill:<other>/...` may import
  another skill.
- Names are normalized to `skill:<name>/<path>`, so a module is evaluated once however it is
  imported.
- Skills are **read-only** from scripts (`fs.writeText("skill:...")` fails). The script runs
  without approval and can write `work/`, so anything it writes is untrusted, while a skill's
  `SKILL.md` goes into the system prompt. That is why skills do not live in `work/`.
- Skills cannot declare hosts or secrets; approval depends only on the call's `hosts`.
- Files are read with the same confinement as `fs` (`fs::resolve`, applied to the skills root,
  `modules::skills_root()`): no `..`, no symlinks out of the root, no `.env*`.

## `schedule` and `device`

Two generic building blocks; what is built on them (timers, alarms, reminders: the skills
`timers-alarms` and `reminders`) is skill code and unknown to the harness. They only exist in the
web UI (`host::connect`), where the voice devices live.

```js
const id = schedule.call({
  in: 600,                    // seconds from now, or:
  at: "2026-12-01T07:00",     // local time (the `timezone` setting), or an ISO time with offset, or "07:00" (next time the clock shows it)
  repeat: "weekly:mo,fr",     // optional with `at`: "daily", "weekdays", "weekly:mo,fr" (mo di mi do fr sa so or mo tu we th fr sa su)
  module: "skill:timers-alarms/scripts/timers.js", fn: "ring",
  args: { label: "Nudeln" }, // JSON only
  device: "kitchen",          // optional, default: the conversation's device, else the only one
});
schedule.list({ module });    // [{ id, due (ISO with offset), dueMs, repeat, module, fn, args, device }]
schedule.cancel(id);          // true / false
```

- Only `skill:` modules (trusted code; `work/` is not). `schedule.call` imports the module and checks that it exports `fn`.
- One JSON file per job in `schedules/` next to the settings file (`src/schedules.rs`), loaded at startup. A loop sleeps until the next job is due (it wakes when jobs are added or cancelled, and looks at the clock at least every 30 s). The job's file is removed (or, with `repeat`, moved to the next time) *before* the call, so a call that crashes the program cannot ring twice. A job that was due while the program was off fires once at startup.
- When due, a fresh runtime imports the module and calls `fn(args, { id, device, late })`; `late` is the number of seconds it is overdue. An error is logged to stderr.
- **Rights:** a job stores the rights of the call that created it (its `hosts` and whether it had `writes: true`, i.e. was approved) and runs with exactly those, never more and never asking anyone. `schedule.call` takes no rights argument; a job created by a job inherits the running job's rights. `schedule.*` and `device.*` do not count as "writing": a call that only uses them needs no approval.

```js
device.say("Die Nudeln sind fertig");  // the live voice says it (in its own words) if a session is open, else a note on the page
device.show({ id: "t1", html: '<h2>Nudeln</h2><p><time data-countdown="2026-12-01T07:00:00Z"></time></p><button data-action="stop">Stopp</button>',
  on: { stop: "stop" }, module: "skill:timers-alarms/scripts/timers.js", args: { job: id }, alarm: false });
device.hide("t1");   // true / false
device.list();       // [{ id, html, alarm, module, on }]
```

- The device is the conversation's (a talk conversation is per device) or `device: "name"` in the options; in the web chat, which has none, the only device there is (with several, the calls throw unless `device` is given).
- Widgets are plain HTML without scripts, which the page sanitizes (see `docs/talk.md`). A touch on `<button data-action="x">` calls `fn = on.x` of `module` with `(args, { id, device, action })`, with no hosts and no writes, unless a scheduled job showed the widget: then with that job's rights. `alarm: true` makes the page beep until the widget goes away.

## Files

| File | Role |
|---|---|
| `mod.rs` | The tool (args `code`, `hosts`, `timeout_seconds`, `writes`), its approval rule (`ToolPolicy`), the settings from config, and the tests |
| `runtime.rs` | Builds a fresh QuickJS runtime per call: memory limit, timeout, console capture; runs the script |
| `prelude.js` | Builds the script-facing `console`, `fetch` and `fs` from the native functions; the native functions themselves stay unreachable |
| `fetch.rs` | Checks scheme and host, injects secrets, sends the request with `reqwest` |
| `fs.rs` | Resolves paths and rejects anything outside `work/` (or the skills root for `skill:` paths) or named `.env*` |
| `modules.rs` | Resolver and loader for `skill:` ES modules; the skills root |
| `host.rs` | `schedule` and `device`: the checks, the `DeviceLink` the talk frontend implements, and `invoke_with` (a call of a skill function with given rights, for jobs and widget buttons) |

## How a call runs

1. **Approval** (`mod.rs`): `schedule` and `device` are not part of it. If every host in `hosts` is listed in `javascript.allowed_hosts`
   (or `hosts` is empty) and the call is read-only, it runs without asking. A call is
   read-only unless it says `writes: true`: `fetch` then throws for every method but
   GET/HEAD/OPTIONS. A call with `writes: true` needs approval as a whole (one approval, also
   for hosts that are not allowed), unless `javascript.allow_writes` is set and all hosts are
   allowed. The user sees the hosts and the full code. A webhook run has its own rules
   (`frontend/hook_run.rs`): its own hosts and writes mode replace the configured ones
   (`instance_approval`), it can park a writing call until the user decides, and then run
   it with `run_approved`. Every request that changed data is listed at the end of the
   call's output (`requests that changed data:`), so the transcript shows what it did.
2. **Run** (`runtime.rs`): the runtime is synchronous and runs on a blocking thread. `fetch`
   blocks until the response is complete, then returns an already-resolved promise. Without
   timers there is no event loop. When no jobs are left, the script is either done or waiting
   on a promise that can never settle; that is reported as an error instead of hanging.
3. **Output**: console output and any uncaught exception are formatted like the `execute`
   tool's output, so the model reads both the same way.

## Security rules

- **Network:**
  - Only `https://` and `http://` are allowed. Over `http://`, requests and secrets go
    unencrypted.
  - The host must be one of the call's declared `hosts`.
  - Redirects are not followed.
  - Responses are limited to 10 MB; responses saved with `saveTo` and files sent in a `form`
    to 100 MB.
  - `form` files and `saveTo` targets go through the same path confinement as `fs` (`saveTo`
    never writes to `skill:` paths). An error response (not 2xx) is returned as text instead of
    saved.
- **Secrets:**
  - Configured in `.env` as `AGENT_SECRET_<NAME>=<host> <header value>`.
  - `fetch(url, { secret: "name" })` makes the Rust side set the `Authorization` header,
    replacing any the script set itself. The script never sees the value.
  - A secret is only sent to its bound host.
- **Files:**
  - Absolute paths, `..`, and symlinks that lead outside `work/` are rejected.
  - `skill:` paths and imports are read-only and confined to the skills directory the same way.
  - So is any path component starting with `.env`.
  - `list` hides `.env*` entries.
- **Limits:**
  - 256 MB heap.
  - Timeout of 30 s by default, at most 300 s. It is enforced by an interrupt handler, so it
    also stops `while (true) {}`.
  - Each `fetch` gets only the time that remains.
  - Console output is capped at 1 MiB per stream.

## Configuration

Secrets are in `.env`, the rest in `settings.json` (or the settings page; each setting can also be set by an environment variable, which wins):

```sh
AGENT_SECRET_GITHUB=api.github.com Bearer ghp_xxx   # .env: used as fetch(url, { secret: "GITHUB" })
```

```json
{
  "timezone": "Europe/Berlin",
  "javascript": {
    "allowed_hosts": ["api.github.com", "example.com"],
    "allow_writes": false
  }
}
```

`timezone` is the zone of the local times given to `schedule.call` (default: the system's, override `AGENT_TIMEZONE`). Calls to `allowed_hosts` run without asking (override `AGENT_JS_ALLOWED_HOSTS`, comma separated); `allow_writes` lets calls with `writes: true` (POST/PUT/PATCH/DELETE) there run without asking too (`AGENT_JS_ALLOW_WRITES=1`).

## Adding a host function

1. Write the native function in Rust: a new file like `fs.rs`, or next to the existing ones.
   Put every check there, not in JavaScript.
2. Register it on the `native` object in `runtime::install`.
3. Expose it to scripts in `prelude.js`, converting arguments to plain strings or numbers.
4. Document it in the tool's prompt (`ToolPolicy::prompt` in `mod.rs`) and in the table above,
   and add a test.

## Known limitations

- **Echoed secrets:** a server that echoes request headers back in its response would let the
  script read a secret.
- **Private addresses:** hosts are checked by name only, so a hostname that resolves to a
  private IP is not blocked.
- **Sequential requests:** `Promise.all` over several `fetch` calls runs them one after
  another, because `fetch` blocks.
- **Large files:** the heap limit only covers JavaScript. A huge `fs.readText` is read into
  Rust memory first.
