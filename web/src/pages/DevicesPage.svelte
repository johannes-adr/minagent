<script>
  import { onMount } from "svelte";
  import { go } from "../lib/route.svelte.js";
  import * as api from "../lib/devices.js";

  let info = $state(null); // {devices, agents}
  let selected = $state(null); // name of the device shown; null with `form` set: a new one
  let form = $state(null); // {name, agent} of a device being made
  let error = $state("");
  let secret = $state(null); // {name, token}: shown once
  let copied = $state(false);

  const devices = $derived(info?.devices ?? []);
  const current = $derived(devices.find((d) => d.name === selected));

  async function load() {
    try { info = await api.list(); } catch (e) { error = e.message; }
  }
  onMount(load);

  function pick(device) {
    selected = device.name; form = null; error = ""; secret = null;
  }
  function create() {
    selected = null; form = { name: "", agent: "default" }; error = ""; secret = null;
  }

  async function save() {
    error = "";
    try {
      const result = await api.create(form.name.trim(), form.agent);
      await load();
      secret = { name: result.device.name, token: result.token };
      selected = result.device.name; form = null;
    } catch (e) {
      error = e.message;
    }
  }

  async function renew() {
    if (!confirm(`Create a new token for ${selected}? The current one stops working and the device is disconnected.`)) return;
    try { secret = { name: selected, token: (await api.renewToken(selected)).token }; await load(); } catch (e) { error = e.message; }
  }

  async function remove() {
    if (!confirm(`Delete the device ${selected}?`)) return;
    try { await api.remove(selected); selected = null; secret = null; await load(); } catch (e) { error = e.message; }
  }

  async function copy(text) {
    await navigator.clipboard?.writeText(text);
    copied = true;
    setTimeout(() => (copied = false), 1200);
  }
</script>

<header>
  <button class="btn" onclick={() => go("/")}>← Chat</button>
  <h1>Devices</h1>
</header>

<div class="body">
  <aside>
    <div class="bar"><button class="btn primary" onclick={create}>+ New device</button></div>
    <ul>
      {#each devices as device (device.name)}
        <li class:current={selected === device.name}>
          <button onclick={() => pick(device)}>
            <span class="dot" class:off={!device.connected} title={device.connected ? "connected" : "not connected"}></span>
            <span class="name">{device.name}</span>
          </button>
        </li>
      {:else}
        <li class="empty">No devices yet.</li>
      {/each}
    </ul>
    <p class="help">
      A device is a microphone and speaker that talks to one agent, e.g. a Raspberry Pi with a screen. It connects to
      <code>/api/talk</code> with its own token, which opens nothing else. Its conversations run in parallel to the chat
      and are saved as sessions titled <code>talk: &lt;device&gt;</code>.
    </p>
  </aside>

  <section>
    {#if error}<div class="error">{error}</div>{/if}
    {#if secret}
      <div class="secret">
        <strong>Token for {secret.name}: copy it now, it is not shown again.</strong>
        <div class="token"><code>{secret.token}</code><button class="btn" onclick={() => copy(secret.token)}>{copied ? "Copied" : "Copy"}</button></div>
        <small>The device sends it as the first message of the connection to <code>{api.talkUrl()}</code>.</small>
      </div>
    {/if}
    {#if form}
      <div class="form">
        <label class="row">
          <span>Name</span>
          <input bind:value={form.name} placeholder="kitchen" />
        </label>
        <label class="row">
          <span>Agent</span>
          <select bind:value={form.agent}>
            {#each info?.agents ?? ["default"] as name}<option value={name}>{name}</option>{/each}
          </select>
        </label>
        <small>The agent's profile can set <code>stt</code>, <code>tts</code>, <code>voice</code> and <code>language</code>.</small>
        <div class="actions"><button class="btn primary" onclick={save}>Create device</button></div>
      </div>
    {:else if current}
      <div class="form">
        <div class="facts">
          <span>Name</span><code>{current.name}</code>
          <span>Agent</span><code>{current.agent}</code>
          <span>Created</span><span>{api.when(current.created)}</span>
          <span>State</span><span>{current.connected ? "connected" : "not connected"}</span>
        </div>
        <div class="actions">
          <button class="btn" onclick={renew}>New token</button>
          <button class="btn danger" onclick={remove}>Delete</button>
        </div>
      </div>
    {:else if !secret}
      <div class="placeholder">Select a device or create a new one.</div>
    {/if}
  </section>
</div>

<style>
  header { display: flex; align-items: center; gap: 12px; padding: 12px 20px; border-bottom: 1px solid var(--border); }
  h1 { margin: 0; font-size: 15px; font-weight: 600; }
  header .btn { white-space: nowrap; }
  .body { flex: 1; min-height: 0; display: flex; }
  aside { width: min(300px, 38vw); display: flex; flex-direction: column; border-right: 1px solid var(--border); background: var(--surface); min-height: 0; }
  .bar { padding: 10px 12px; border-bottom: 1px solid var(--border); }
  ul { list-style: none; margin: 0; padding: 4px; flex: 1; overflow-y: auto; }
  li button { width: 100%; display: flex; align-items: center; gap: 8px; padding: 6px 10px; border: 0; border-radius: 8px; background: none; color: var(--text); text-align: left; }
  li:hover button { background: var(--code); } li.current button { background: var(--user); }
  .dot { width: 8px; height: 8px; border-radius: 50%; background: var(--ok); } .dot.off { background: var(--muted); }
  .name { font-family: var(--mono); font-size: 13px; }
  .empty { color: var(--muted); padding: 8px; font-size: 13px; }
  .help { margin: 0; padding: 12px; color: var(--muted); font-size: 12px; border-top: 1px solid var(--border); }
  section { flex: 1; min-width: 0; overflow-y: auto; padding: 16px 24px 60px; }
  .placeholder { color: var(--muted); text-align: center; margin-top: 18vh; }
  .form { display: flex; flex-direction: column; gap: 14px; max-width: 720px; }
  .row { display: flex; align-items: center; gap: 12px; } .row > span { width: 150px; flex: none; color: var(--muted); font-size: 13px; }
  input, select { padding: 6px 10px; border-radius: 8px; border: 1px solid var(--border); background: var(--bg); color: var(--text); font: inherit; }
  .row input, .row select { flex: 1; min-width: 0; }
  input:focus, select:focus { outline: 0; border-color: var(--accent); }
  small { color: var(--muted); font-size: 12px; }
  .facts { display: grid; grid-template-columns: 110px 1fr; gap: 8px 12px; align-items: baseline; } .facts > span:nth-child(odd) { color: var(--muted); font-size: 13px; }
  .actions { display: flex; align-items: center; gap: 10px; margin-top: 6px; }
  .danger:hover { border-color: var(--bad); color: var(--bad); }
  .error { border: 1px solid var(--bad); color: var(--bad); border-radius: 8px; padding: 8px 12px; margin-bottom: 14px; overflow-wrap: anywhere; }
  .secret { border: 1px solid var(--warn); border-radius: 10px; padding: 12px; margin-bottom: 16px; display: flex; flex-direction: column; gap: 8px; max-width: 720px; }
  .token { display: flex; align-items: center; gap: 10px; } .token code { flex: 1; overflow-wrap: anywhere; }
  @media (max-width: 800px) { .body { flex-direction: column; } aside { width: auto; max-height: 40%; border-right: 0; border-bottom: 1px solid var(--border); } .row { flex-direction: column; align-items: stretch; gap: 4px; } }
</style>
