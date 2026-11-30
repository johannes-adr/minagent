# agent

LLM agent harness with a terminal UI, a browser UI and an [ACP](https://agentclientprotocol.com) server.

## Install

Latest release (macOS arm64 or Linux x86_64) into the current directory:

```sh
p=$([ "$(uname)" = Darwin ] && echo macos-arm64 || echo linux-x86_64)
t=$(curl -fsSL https://api.github.com/repos/johannes-adr/minagent/releases/latest | sed -n 's/.*"tag_name": *"\([^"]*\)".*/\1/p')
curl -fsSL "https://github.com/johannes-adr/minagent/releases/download/$t/agent-$t-$p.tar.gz" | tar -xz
```

[`install.sh`](install.sh) does the same and verifies the checksum. Then start the browser UI:

```sh
./agent --web        # http://localhost:8080 (another address: ./agent --web 0.0.0.0:9000)
```

Open the URL, choose a password, and add a connection (provider and API key) on the settings page (⚙); then set the model of the default agent in `agents/default/AGENT.md` (Files page): `llm: <connection>/<model>`. Without arguments `./agent` starts the terminal UI, `./agent --acp` the ACP server (stdio). `./agent --version` prints the version.

## Run in a container

```sh
cp .env.example .env                          # in your workspace: the API keys
cp settings.example.json settings.json        # the connections and settings (or use the settings page)
/path/to/agent/agent.sh --web # browser UI (or no argument: terminal UI, --acp: ACP over stdio)
```

[`agent.sh`](agent.sh) rebuilds the image when its sources changed and runs it with the current directory as workspace, the only host directory the container sees (podman if installed, else docker; `AGENT_RUNTIME=docker` overrides; `AGENT_WEB_PORT=9000` changes the port, which is published on `127.0.0.1` only). As an ACP client's agent command, e.g. Zed `settings.json`: `"agent_servers": {"agent": {"command": "/path/to/agent/agent.sh", "args": ["--acp"]}}`. Without the script: `docker build -t agent .`, then `docker run --rm -it -v "$PWD:$PWD" -w "$PWD" agent` (the TUI needs `-t`, ACP must not have it).

- The workspace is mounted under its host path, so the client's `cwd` exists in the container.
- Secrets come from `.env` or the environment, settings from `settings.json`; single settings can be overridden by variables (see [Configuration](#configuration)), e.g. `AGENT_TIMEZONE=Europe/Berlin`.
- Ollama on the host: a connection with `"base_url": "http://host.docker.internal:11434"` (podman: `host.containers.internal`).
- Commands in the container can read `.env` and `settings.json`: use keys with minimal scope.

If the working directory has an [`AGENTS.md`](https://agents.md), it is added to the system prompt on startup.

## Browser UI

The agent can run commands, so the API needs a login: one user, one password, chosen on first visit (only an Argon2id hash is stored, in `data/auth.json`; delete the file to set a new one). Whoever reaches the page first sets it, so do that before exposing the port. A restart logs you out.

- **Chat:** streams markdown, shows each tool call as a card with all arguments and output, asks for approval where the terminal would ask `y/N`. Subagents get their own tab. ☰ lists saved sessions (`data/sessions/<id>.json`). The header's Agent menu starts a chat with another [agent](#agents). The header shows how full the context is (`context_window` gives the size for models the catalog does not know; for Ollama the context length the daemon really uses).
- **Settings (⚙):** the [connections](#connections) and every setting of `settings.example.json`, saved to `settings.json` and applied to the next message; keys and `AGENT_SECRET_<NAME>` tokens are written to `.env` and never sent back to the page. A setting an environment variable overrides is shown read-only. Tools and Skills menus switch tools and skills off for the current chat.
- **Files (🗂):** edit `skills/`, the agent profiles in `agents/` and the working directory `work/` (nothing else is reachable).
- **Devices (🎙):** voice devices (see [Voice devices](#voice-devices)): create one for an agent, copy its token once, renew or delete it.
- **Webhooks (⚡):** an outside service starts the agent with `POST /hooks/<name>`; runs work in parallel to the chat (at most `max_parallel`, default 4, conversations at a time); writes wait for your approval on the Approvals page. Built-in workflows (`builtin_workflows/`, e.g. for Paperless) are listed there. See [docs/webhooks.md](docs/webhooks.md).
- **Updates:** the header shows the version. When a newer release exists, an Update button downloads it for this system, checks its SHA-256 sum, replaces the program and restarts it with the same arguments, environment and working directory (you log in again; sessions stay). Refused while webhook runs are queued or working, in a container (pull the new image), on other systems and for builds from source (`0.1.0`). The sum comes from the same release as the file: it guards against a broken download, not a hijacked release.

The page is a [Svelte](https://svelte.dev) app in [`web/`](web/), built by Vite into `web/dist` and embedded in the binary. `cargo build` needs `npm install && npm run build` in `web/` first, or it serves a placeholder (`agent.sh` and the Dockerfile do this). The build also bundles the wake word and VAD models and the onnxruntime WebAssembly for the [`/talk` page](docs/talk.md), about 23 MB. `npm run dev` in `web/` gives hot reload against a running `agent --web`.

## Agents

An agent is a profile in `agents/<name>/AGENT.md`: frontmatter, then its instructions (edit them on the files page). The agent `default` is the one the chat, the terminal UI and ACP use; like every other agent it has a profile, `agents/default/AGENT.md`, created on the first start (from the migrated settings, or with a connection's model if there is one). The system prompt is the base prompt, the project's `AGENTS.md`, the agent's instructions and the date.

```yaml
---
name: haushalt                # lowercase letters, digits, - and _; = the directory name
description: Shopping lists, calendar, lights   # shown in the agent menu and to other agents
llm: openai/gpt-5.5-mini      # <connection>/<model>; an agent without it has no model
tools: [use_skill, ask_user]  # optional; default: all tools
skills: [paperless]           # optional allowlist; default: all
disabled_skills: [paperless]  # optional, instead of skills: these are off by default (a chat can switch them on)
hosts: [paperless.local]      # optional: the only hosts its execute_javascript scripts may reach
writes: approve               # optional: deny | approve | allow, for scripts that change data
live: openai/gpt-live-1.1     # voice settings for devices (see Voice devices)
voice: marin
language: de
---
You are the household assistant. …
```

- **Chats:** the web UI's Agent menu starts a chat with an agent; the session file stores it (older sessions use `default`). The Tools and Skills menus can still change a single chat. The terminal UI and the ACP server use `default`, or `--agent <name>`. A profile that is invalid is skipped with a warning (on start, and in the agent menu); the rest keeps working.
- **Subagents:** the `agent` tool takes an optional `agent`; the system prompt lists the agents with their descriptions. The subagent gets that agent's model and instructions, but only tools and skills its caller has too.
- **Webhooks:** a hook can name an agent; the hook's tools, skills and hosts can only narrow the agent's (see [docs/webhooks.md](docs/webhooks.md)).
- `context_window` and the thinking levels belong to the default agent's model.
- `hosts` and `writes` make scripts of that agent run only against those hosts: a call to another host is refused, a call with `writes: true` is asked of you (`approve`, the default), runs (`allow`) or is refused (`deny`).

## Configuration

Each thing is in one place:

| What | Where |
| --- | --- |
| **Secrets**: API keys, `AGENT_SECRET_<NAME>` tokens | `.env` (or the process environment) only; see `.env.example` |
| **Settings** and the **connections** | `settings.json` (the settings page edits it); see `settings.example.json`. `AGENT_SETTINGS` names another file |
| **Per-agent settings**: model, tools, skills, hosts, voice | the agent's `agents/<name>/AGENT.md`, the default agent's too |
| **State** the program writes: `devices.json`, `hooks.json`, `auth.json`, `schedules/`, `sessions/` | `data/` next to `settings.json` (`AGENT_DATA` names another directory); not settings, nobody edits them by hand |

`.env` is read next to `settings.json`. Both files are written with mode 0600 and git-ignored, as is `data/`. `settings.json`:

```json
{
  "connections": {
    "openai": {"kind": "openai", "key": "OPENAI_API_KEY"},
    "gemini": {"kind": "gemini", "key": "GEMINI_API_KEY"},
    "local":  {"kind": "ollama", "base_url": "http://host:11434"}
  },
  "context_window": null,
  "max_parallel": 4,
  "timezone": "Europe/Berlin",
  "talk": {"idle_minutes": 10, "media_hosts": ["tagesschau-progressive.ard-mcdn.de"]},
  "javascript": {"allowed_hosts": ["paperless.local"], "allow_writes": false}
}
```

A setting can be overridden by an environment variable (useful in Docker); the variable wins over the file, and the settings page then shows the setting read-only:

| Setting | Variable | Meaning |
| --- | --- | --- |
| `context_window` | `AGENT_CONTEXT_WINDOW` | tokens, for the default agent's model when the catalog does not know it (Ollama: `num_ctx`) |
| `max_parallel` | `AGENT_MAX_PARALLEL` | conversations working at once (default 4) |
| `timezone` | `AGENT_TIMEZONE` | IANA name for scheduled jobs and the voice agent's clock (default: the system's) |
| `talk.idle_minutes` | `AGENT_TALK_IDLE_MINUTES` | how long a spoken conversation continues (default 5) |
| `talk.media_hosts` | `AGENT_TALK_MEDIA_HOSTS` | comma separated hosts a widget may play video or audio from on a voice device (default none) |
| `javascript.allowed_hosts` | `AGENT_JS_ALLOWED_HOSTS` | comma separated hosts scripts may reach without asking |
| `javascript.allow_writes` | `AGENT_JS_ALLOW_WRITES` | `1`: writes to those hosts need no approval |

`--env-example` regenerates `.env.example` and `settings.example.json` from the program's one table of settings (`SETTINGS` in `src/config.rs`).

### Connections

A connection is access to a provider, by name: a kind, an optional base URL and the **name** of the variable in `.env` that holds its API key; the settings never contain a key. Kinds: `openai` (also for OpenAI-compatible servers with a `base_url`), `anthropic`, `ollama` (no key needed) and `gemini`. A `gemini` connection needs no base URL: chat goes through Google's OpenAI-compatible endpoint, and `live: gemini/<model>` (voice) uses the same key. There is no implicit connection: a model is always `<connection>/<model>` (`openai/gpt-5.5-mini`, `gemini/gemini-3.5-flash`), in an agent's `llm`.

On the settings page you enter the key with the connection; it is written to `.env` under the variable's name (the kind's usual one, e.g. `OPENAI_API_KEY`, or the one you give; `AGENT_KEY_<NAME>` if the usual one is taken by another connection) and is never shown again. A key you add to `.env` yourself works the same: name it in the connection.

### Migration

On startup, while `settings.json` does not exist but old files do, the program migrates once and prints what it did (`migration: ...`):

- `config.json`, the settings in `.env` (`LLM_BACKEND`, `LLM_MODEL`, `*_BASE_URL`, `AGENT_TIMEZONE`, ...) and `connections.json` become `settings.json`. The implicit default connection (`LLM_BACKEND`, `*_API_KEY`) becomes a named connection (`openai`, or `openai-default` if that name is taken), and `agents/default/AGENT.md` gets `llm: <connection>/<model>`, `tools` (from `AGENT_TOOLS`) and `disabled_skills` (from `AGENT_DISABLED_SKILLS`). Other profiles without `llm`, `tools` or skills get the same values, so they behave as before.
- Keys (from `connections.json`, `config.json`, `.geminikey`) are appended to `.env` under `OPENAI_API_KEY` etc. (`AGENT_KEY_<CONNECTION>` where that holds a different key); an identical variable is reused. `.env` is only appended to; the moved settings are commented out, a copy is kept as `.env.old`. Gemini connections that were `kind: openai` with Google's address become `kind: gemini`.
- `config.json`, `connections.json` and `.geminikey` are renamed to `*.old` (never deleted); `devices.json`, `hooks.json`, `auth.json`, `schedules/` and `sessions/` move into `data/`.
- Variables of the process environment (not `.env`) are not migrated: `LLM_BACKEND`, `LLM_MODEL`, `*_BASE_URL`, `AGENT_TOOLS` and `AGENT_DISABLED_SKILLS` are no longer read; the program warns when it sees them. Check `live:` of agents: a Gemini model needs a `gemini` connection (`live: gemini/gemini-3.8-live`).

## Voice devices

A device (a Raspberry Pi with a microphone, speaker and screen, say) talks to one agent through the WebSocket `GET /api/talk`. Create it on the Devices page: the token is shown once and opens `/api/talk` only, never the rest of the API. The device sends it in its first message (`{"type":"hello","token":"...","sample_rate":16000}`), then PCM16 mono audio per utterance (`start`, binary frames, `end`) and gets the transcript, the answer as text and as spoken PCM, tool cards, questions and approvals; the protocol is in [docs/voice-plan.md](docs/voice-plan.md). The voice is GPT-Live, a speech-to-speech model: it listens and talks by itself and hands everything that needs facts, tools or your data to the agent (one function, `ask_agent`), then says the agent's answer in its own words. Small talk never reaches the agent.

- Three voice backends, chosen by the model name in `live:`: `openai/gpt-live-1.1` (GPT-Live), `openai/gpt-realtime-2.1-mini` or any other `gpt-realtime-*` (Realtime API) and `gemini/<model>` (Gemini Live; the connection must be of kind `gemini`, its key is used, and the voice is a Gemini voice such as `Kore`).
- The voice comes from the agent's profile: `live` (`<connection>/<model>`), `voice` and `language`; `live` is required (an `openai` connection with an API key, a base URL is used as `wss://…/live/sessions`, or a `gemini` one). Without a model the default is `gpt-live-1.1` (voice `marin`) or `gemini-3.8-live` (voice `Kore`). The live session opens with the first utterance of a connection and is closed after 10 s without an utterance; it is billed while it is open.
- A device has a conversation of its own, in parallel to the chat and the webhook runs; it continues for `talk.idle_minutes` (default 5) after the last answer and is saved as a session titled `talk: <device>`.
- Speaking while the agent works stops its task. Approvals appear as events for a touch dialog, never decided by voice.
- Scripts can show widgets on the page (plain sanitized HTML: countdowns, clocks, buttons, an alarm beep) and call skill functions later (`schedule`); the built-in skills `timers-alarms` and `reminders` use them for timers, alarm clocks (Wecker) and reminders. Add them to the agent's `skills:`; local times use `timezone`. Details: [docs/talk.md](docs/talk.md).
- The page for a device is `/talk`, a full-screen kiosk page for a Raspberry Pi with a touchscreen: wake word and voice activity detection run in the browser, no login (it asks for the device token once). Setup, Chromium kiosk flags, HTTPS and hardware: [docs/talk.md](docs/talk.md). Any other WebSocket client works too.

## Skills

Skills ([Agent Skills](https://agentskills.io/specification) format) live in `skills/<name>/`. Only names and descriptions go into the system prompt; the `use_skill` tool loads a skill's `SKILL.md`, and with `file` a further document it names. Built-in skills are embedded from [`builtin_skills/`](builtin_skills) and reinstalled on every start (edit them there, not in `skills/`):

- `creating-skills`: how to write a skill.
- `timers-alarms` and `reminders`: timers, alarm clocks and reminders on a voice device (see Voice devices). They are skill code on top of the generic `schedule` and `device` globals of `execute_javascript`; the harness knows nothing about timers.
- `paperless`: works with a [Paperless-ngx](https://docs.paperless-ngx.com) archive through a JavaScript client. Setup: `AGENT_SECRET_PAPERLESS=<host> Token <api token>` in `.env` (host without scheme and port); the host in `javascript.allowed_hosts` skips approvals for reading. `references/consume.md` is the workflow for the built-in `paperless-consume` webhook: the agent proposes title, correspondent, type, tags, date and fields as a table and writes them in one call that you approve. Your title scheme and tag rules go into `work/paperless-conventions.md`.

## Tools

- `execute` runs shell commands (asks first unless the agent runs in a container, `AGENT_ISOLATED=1`).
- `execute_javascript` runs scripts in a sandbox (`fetch` to declared hosts, `work/` files, skill modules); calls that change data need `writes: true` and one approval; `schedule` (call a skill function later) and `device` (output on a voice device) change only the agent itself and need none. Details: [src/tools/execute_javascript/README.md](src/tools/execute_javascript/README.md). Opt out: `cargo build --no-default-features`.
- `view_image` shows a PNG, JPEG, GIF or WebP file to the model (needs a vision model; with Ollama e.g. `llama3.2-vision`).
- `use_skill`, `agent` (subagents) and `ask_user`.
