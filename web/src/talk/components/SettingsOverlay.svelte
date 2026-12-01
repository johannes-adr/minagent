<script>
  import { app, update, unpair } from "../talk.svelte.js";
  import { THRESHOLD } from "../lib/settings.js";
  import { MODELS } from "../lib/wakeword.js";

  let { onclose } = $props();
  let confirming = $state(false);
  const label = (model) => model.replace(/_/g, " ");
</script>

<div class="backdrop">
  <div class="panel">
    <header>
      <h2>Settings</h2>
      <button onclick={onclose}>Close</button>
    </header>

    <label>
      Wake word
      <select value={app.settings.model} onchange={(e) => update({ model: e.currentTarget.value })}>
        {#each MODELS as model}<option value={model}>{label(model)}</option>{/each}
      </select>
    </label>

    <label>
      Sensitivity threshold: {app.settings.threshold.toFixed(2)} <span class="muted">(lower = triggers more easily)</span>
      <input type="range" min={THRESHOLD.min} max={THRESHOLD.max} step={THRESHOLD.step} value={app.settings.threshold}
        oninput={(e) => update({ threshold: Number(e.currentTarget.value) })} />
      <meter min="0" max="1" value={app.view?.wakeScore ?? 0}></meter>
      <span class="muted">Score of the wake word model right now ({app.view?.wake ?? "off"}).</span>
    </label>

    <label class="check">
      <input type="checkbox" checked={app.settings.bargeIn} onchange={(e) => update({ bargeIn: e.currentTarget.checked })} />
      Speaking interrupts the voice <span class="muted">(needs working echo cancellation: playback "loopback" below, a speakerphone or a headset; otherwise the voice hears and interrupts itself. The wake word always interrupts.)</span>
    </label>

    <p class="muted">Device: {app.view?.device || "-"} / agent: {app.view?.agent || "-"} / voice activity: {app.view?.vad ?? "off"} / playback: {app.view?.playback || "-"}</p>

    <div class="unpair">
      {#if confirming}
        <button class="danger" onclick={() => unpair()}>Really unpair this screen</button>
        <button onclick={() => (confirming = false)}>Cancel</button>
      {:else}
        <button onclick={() => (confirming = true)}>Unpair</button>
      {/if}
    </div>
  </div>
</div>

<style>
  .backdrop { position: fixed; inset: 0; background: color-mix(in srgb, var(--bg) 85%, transparent); display: grid; place-items: center; padding: 24px; z-index: 10; }
  .panel { width: min(720px, 100%); max-height: 100%; overflow: auto; background: var(--surface); border: 1px solid var(--border); border-radius: 28px; padding: 28px; display: flex; flex-direction: column; gap: 22px; }
  header { display: flex; justify-content: space-between; align-items: center; }
  h2 { margin: 0; font-size: 30px; }
  label { display: flex; flex-direction: column; gap: 10px; }
  input[type="range"] { min-height: 56px; padding: 0; }
  meter { width: 100%; height: 14px; }
  .muted { color: var(--muted); font-size: 16px; margin: 0; }
  .unpair { display: flex; gap: 16px; }
  @media (max-height: 700px) { .panel { gap: 12px; padding: 18px; } h2 { font-size: 24px; } }
  .unpair button { flex: 1; }
</style>
