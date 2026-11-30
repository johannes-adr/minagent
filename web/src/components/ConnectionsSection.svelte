<script>
  // The named connections (providers an agent's `llm: <connection>/<model>` can use). They are
  // saved at once and applied to the next message; keys are write-only.
  import { onMount } from "svelte";
  import { chat } from "../lib/chat.svelte.js";
  import * as api from "../lib/connections.js";

  let data = $state(null); // {connections, kinds}
  let form = $state(null); // {create, name, kind, base_url, key_var, api_key, clear, key_set}
  let error = $state("");
  let saved = $state("");

  const connections = $derived(data?.connections ?? []);

  async function load() {
    try { data = await api.list(); } catch (e) { error = e.message; }
  }
  onMount(load);

  const blank = () => ({ create: true, name: "", kind: "openai", base_url: "", key_var: "", api_key: "", clear: false, key_set: false });
  function edit(c) {
    form = { create: false, name: c.name, kind: c.kind, base_url: c.base_url ?? "", key_var: c.key_var ?? "", api_key: "", clear: false, key_set: c.key_set };
    error = ""; saved = "";
  }
  function add() { form = blank(); error = ""; saved = ""; }

  async function save() {
    error = ""; saved = "";
    const body = { create: form.create, name: form.name.trim(), kind: form.kind, base_url: form.kind === "gemini" ? "" : form.base_url.trim(), key_var: form.key_var.trim() };
    // Left empty the stored key stays; "" removes it. The key is written to .env, never to the settings.
    if (form.clear) body.api_key = "";
    else if (form.api_key.trim()) body.api_key = form.api_key.trim();
    try {
      data = await api.save(body);
      saved = `${body.name} saved`;
      form = null;
    } catch (e) { error = e.message; }
  }

  async function remove(c) {
    if (!confirm(`Delete the connection ${c.name}?`)) return;
    error = ""; saved = "";
    try { data = await api.remove(c.name); form = null; } catch (e) { error = e.message; }
  }
</script>

<section>
  <h2>Connections</h2>
  <p class="intro">
    Access to a provider, by name. An agent uses one with <code>llm: &lt;connection&gt;/&lt;model&gt;</code>, e.g.
    <code>openai/gpt-5.5-mini</code> or <code>gemini/gemini-3.5-flash</code> (<code>live: gemini/…</code> uses the key of
    a gemini connection, too). Saved at once to <code>settings.json</code>; a key is written to <code>.env</code> under
    the variable's name and never shown again.
  </p>
  {#if chat.busy}<div class="note">The agent is working: connections can be changed once it has finished.</div>{/if}
  {#if error}<div class="error">{error}</div>{/if}
  {#if saved}<div class="ok">{saved}</div>{/if}

  <ul>
    {#each connections as c (c.name)}
      <li>
        <code class="name">{c.name}</code>
        <span class="badge">{c.kind}</span>
        {#if c.base_url}<span class="url">{c.base_url}</span>{/if}
        <span class="badge" class:set={c.key_set}>{c.key_set ? "key set" : "no key"}{c.key_var ? ` · ${c.key_var}` : ""}</span>
        <span class="spacer"></span>
        <button class="link" disabled={chat.busy} onclick={() => edit(c)}>Edit</button>
        <button class="link bad" disabled={chat.busy} onclick={() => remove(c)}>Delete</button>
      </li>
    {:else}
      <li class="none">No connections yet.</li>
    {/each}
  </ul>

  {#if form}
    <form onsubmit={(e) => { e.preventDefault(); save(); }}>
      <label><span>Name</span><input bind:value={form.name} disabled={!form.create} placeholder="openai" /></label>
      <label>
        <span>Kind</span>
        <select bind:value={form.kind}>
          {#each data?.kinds ?? [] as kind}<option value={kind}>{kind}</option>{/each}
        </select>
      </label>
      {#if form.kind !== "gemini"}
        <label><span>Base URL</span><input bind:value={form.base_url} placeholder="provider default (optional)" /></label>
      {/if}
      <label><span>Key variable</span><input bind:value={form.key_var} placeholder="name in .env, e.g. OPENAI_API_KEY (optional)" /></label>
      <label>
        <span>API key</span>
        <input type="password" autocomplete="off" bind:value={form.api_key} disabled={form.clear}
          placeholder={form.key_set ? "unchanged (type to replace)" : "not set"} />
      </label>
      {#if form.key_set}
        <label class="check"><input type="checkbox" bind:checked={form.clear} /> Remove the stored key</label>
      {/if}
      <div class="actions">
        <button class="btn primary" disabled={chat.busy}>{form.create ? "Add connection" : "Save"}</button>
        <button type="button" class="btn" onclick={() => (form = null)}>Cancel</button>
      </div>
    </form>
  {:else}
    <button class="btn" disabled={chat.busy} onclick={add}>+ Add connection</button>
  {/if}
</section>

<style>
  section { margin-top: 0; }
  h2 { margin: 28px 0 0; font-size: 14px; text-transform: uppercase; letter-spacing: .05em; color: var(--muted); }
  .intro { color: var(--muted); font-size: 13px; }
  ul { list-style: none; margin: 8px 0 12px; padding: 0; }
  li { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; padding: 8px 0; border-bottom: 1px solid var(--border); }
  .none { color: var(--muted); font-size: 13px; }
  .name { font-weight: 600; }
  .url { color: var(--muted); font: 12px var(--mono); overflow-wrap: anywhere; }
  .spacer { flex: 1; }
  .badge { font-size: 11px; padding: 0 6px; border-radius: 4px; border: 1px solid var(--border); color: var(--muted); }
  .badge.set { color: var(--ok); border-color: var(--ok); }
  .link { border: 0; background: none; color: var(--muted); font-size: 12px; padding: 0 4px; text-decoration: underline; }
  .link:hover:not(:disabled) { color: var(--text); } .link.bad:hover:not(:disabled) { color: var(--bad); }
  form { display: flex; flex-direction: column; gap: 10px; max-width: 560px; margin-top: 8px; }
  label { display: flex; align-items: center; gap: 12px; } label > span { width: 96px; flex: none; color: var(--muted); font-size: 13px; }
  input, select { padding: 6px 10px; border-radius: 8px; border: 1px solid var(--border); background: var(--bg); color: var(--text); font: inherit; flex: 1; min-width: 0; }
  input:focus, select:focus { outline: 0; border-color: var(--accent); }
  .check { font-size: 13px; } .check input { flex: none; }
  .actions { display: flex; gap: 8px; }
  .note, .error, .ok { border-radius: 8px; padding: 8px 12px; margin-top: 12px; overflow-wrap: anywhere; }
  .note { border: 1px solid var(--border); color: var(--muted); font-size: 13px; }
  .error { border: 1px solid var(--bad); color: var(--bad); }
  .ok { color: var(--ok); font-size: 13px; padding: 0; }
</style>
