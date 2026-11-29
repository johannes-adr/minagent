<script>
  import { chat, newSession } from "../lib/chat.svelte.js";

  let open = $state(false);
  const agents = $derived(chat.agents);
  const shown = $derived(agents && (agents.available.length > 1 || agents.warnings.length > 0));

  function pick(name) {
    open = false;
    // An agent belongs to a chat: another one starts a new chat.
    if (name !== agents.current || chat.current) newSession(name);
  }
</script>

{#if shown}
  <div class="menu">
    <button class="btn trigger" class:custom={agents.current !== "default"} title="The agent of this chat" onclick={() => (open = !open)}>
      Agent: {agents.current}
    </button>
    {#if open}
      <div class="scrim" onclick={() => (open = false)} role="presentation"></div>
      <div class="popover">
        <div class="title">Talk to another agent</div>
        {#each agents.available as agent (agent.name)}
          <button class="item" class:current={agent.name === agents.current} disabled={chat.busy} onclick={() => pick(agent.name)}>
            <code>{agent.name}</code>
            <span class="desc">{agent.description}</span>
          </button>
        {/each}
        {#each agents.warnings as warning}<div class="warn">{warning}</div>{/each}
        <div class="foot">Choosing an agent starts a new chat. Agents are files in <code>agents/</code>.</div>
      </div>
    {/if}
  </div>
{/if}

<style>
  .menu { position: relative; margin-right: 8px; }
  .trigger { padding: 3px 10px; font-size: 13px; }
  .trigger.custom { border-color: var(--accent); color: var(--accent); }
  .scrim { position: fixed; inset: 0; z-index: 4; }
  .popover { position: absolute; right: 0; top: calc(100% + 6px); z-index: 5; width: min(320px, 90vw); padding: 10px 12px; display: flex; flex-direction: column; gap: 4px; background: var(--surface); border: 1px solid var(--border); border-radius: 10px; box-shadow: 0 6px 24px rgba(0,0,0,.25); }
  .title { font-weight: 600; font-size: 13px; margin-bottom: 2px; }
  .item { display: flex; flex-direction: column; align-items: flex-start; gap: 0; padding: 5px 8px; border: 1px solid transparent; border-radius: 8px; background: none; color: var(--text); text-align: left; }
  .item:hover:not(:disabled) { background: var(--code); }
  .item.current { border-color: var(--accent); }
  .item:disabled { opacity: .6; }
  .desc { color: var(--muted); font-size: 12px; }
  .warn { color: var(--warn); font-size: 12px; overflow-wrap: anywhere; }
  .foot { margin-top: 4px; padding-top: 8px; border-top: 1px solid var(--border); color: var(--muted); font-size: 12px; }
</style>
