<script>
  import { chat, loadSessions, setThinking } from "../lib/chat.svelte.js";
  import { go } from "../lib/route.svelte.js";
  import { logout } from "../lib/auth.svelte.js";
  import AgentMenu from "./AgentMenu.svelte";
  import ToolsMenu from "./ToolsMenu.svelte";
  import SkillsMenu from "./SkillsMenu.svelte";
  import { update, loadVersion, install } from "../lib/update.svelte.js";
  import { onMount } from "svelte";

  onMount(loadVersion);

  function updateNow() {
    if (confirm(`Install v${update.latest} and restart the agent? Open chats are kept; you have to log in again.`)) install();
  }

  // While dragging only the label follows; the level is sent on release. Each level sent
  // while dragging came back from the server and moved the slider under the finger.
  let dragging = $state(false);
  let dragIndex = $state(0);

  const levels = $derived(chat.thinking?.levels ?? []);
  const index = $derived(Math.max(0, levels.indexOf(chat.thinking?.current)));
  const shown = $derived(dragging ? dragIndex : index);
  const label = $derived.by(() => {
    if (!chat.thinking) return "";
    if (dragging) return levels[dragIndex];
    const { current, default: fallback } = chat.thinking;
    return current + (current === fallback ? " (default)" : "");
  });

  const context = $derived(chat.context);
  const percent = $derived(context?.percent ?? null);
  const contextTitle = $derived(
    !context ? "" : context.window
      ? `${context.tokens.toLocaleString()} of ${context.window.toLocaleString()} tokens of the context window in use`
      : `${context.tokens.toLocaleString()} tokens in the context (window size unknown: set context_window in the settings)`,
  );

  async function release(e) {
    await setThinking(levels[e.target.value]);
    dragging = false;
  }
</script>

<header>
  <button class="btn sessions" onclick={() => { loadSessions(); chat.drawer = true; }}>☰ Sessions</button>
  <h1>agent</h1>
  {#if update.version}
    <span class="version" title={update.blocker ?? ""}>v{update.version}</span>
    {#if update.working}
      <span class="version">updating…</span>
    {:else if update.can}
      <button class="btn update" onclick={updateNow} title="Install v{update.latest} and restart">Update to v{update.latest}</button>
    {:else if update.latest}
      <span class="version new" title={update.blocker ?? ""}>v{update.latest} is available</span>
    {/if}
    {#if update.error}<span class="version err" title={update.error}>update failed</span>{/if}
  {/if}
  <span class="spacer"></span>
  {#if chat.thinking}
    <div class="thinking" title="How much the model thinks before it answers">
      <span>Thinking</span>
      <input
        type="range" min="0" max={levels.length - 1} step="1" value={shown}
        oninput={(e) => { dragging = true; dragIndex = +e.target.value; }}
        onchange={release}
      />
      <span class="level">{label}</span>
    </div>
  {/if}
  {#if context}
    <div class="context" class:nowindow={percent == null} class:warn={percent >= 80 && percent < 95} class:full={percent >= 95} title={contextTitle}>
      <span class="meter"><span style:width="{Math.min(percent ?? 0, 100)}%"></span></span>
      <span>{context.text}</span>
    </div>
  {/if}
  <AgentMenu />
  <ToolsMenu />
  <SkillsMenu />
  <button class="btn settings" title="Files: skills and working directory" onclick={() => go("/files")}>🗂</button>
  <button class="btn settings approvals" title="Approvals: writes of webhook runs waiting for you" onclick={() => go("/approvals")}>
    Approvals{#if chat.approvals.length}<span class="badge">{chat.approvals.length}</span>{/if}
  </button>
  <button class="btn settings" title="Webhooks" onclick={() => go("/hooks")}>⚡</button>
  <button class="btn settings" title="Voice devices" onclick={() => go("/devices")}>🎙</button>
  <button class="btn settings" title="Settings" onclick={() => go("/settings")}>⚙</button>
  <button class="btn settings" title="Log out" onclick={logout}>⎋</button>
  <div class="state" class:busy={chat.busy} class:offline={chat.offline}>
    <span class="dot"></span><span>{chat.stateText}</span>
  </div>
</header>

<style>
  header { display: flex; align-items: center; gap: 10px; padding: 12px 20px; border-bottom: 1px solid var(--border); }
  .sessions { padding: 4px 10px; font-size: 13px; }
  .settings { padding: 3px 9px; font-size: 14px; }
  .approvals { font-size: 13px; display: flex; align-items: center; gap: 6px; }
  .badge { min-width: 18px; padding: 0 5px; border-radius: 9px; background: var(--warn); color: var(--bg); font-size: 11px; font-weight: 600; text-align: center; }
  h1 { margin: 0; font-size: 15px; font-weight: 600; }
  .spacer { flex: 1; }
  .version { color: var(--muted); font-size: 12px; white-space: nowrap; }
  .version.new { color: var(--warn); }
  .version.err { color: var(--bad); }
  .update { padding: 2px 10px; font-size: 12px; }
  .context { display: flex; align-items: center; gap: 8px; margin-right: 8px; color: var(--muted); font-size: 13px; font-variant-numeric: tabular-nums; white-space: nowrap; }
  .meter { width: 64px; height: 6px; border-radius: 3px; background: var(--border); overflow: hidden; }
  .meter > span { display: block; height: 100%; background: var(--muted); transition: width .3s; }
  .nowindow .meter { display: none; }
  .warn { color: var(--warn); } .warn .meter > span { background: var(--warn); }
  .full { color: var(--bad); } .full .meter > span { background: var(--bad); }
  .thinking { display: flex; align-items: center; gap: 8px; margin-right: 8px; color: var(--muted); font-size: 13px; white-space: nowrap; }
  .thinking input { width: 96px; accent-color: var(--accent); }
  .level { min-width: 4.5em; }
  @media (max-width: 480px) { .thinking input { width: 64px; } .meter { display: none; } }
  .state { display: flex; align-items: center; gap: 8px; color: var(--muted); font-size: 13px; }
  .dot { width: 8px; height: 8px; border-radius: 50%; background: var(--ok); }
  .busy .dot { background: var(--accent); animation: pulse 1.1s ease-in-out infinite; }
  .offline .dot { background: var(--bad); }
</style>
