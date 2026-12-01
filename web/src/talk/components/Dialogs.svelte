<script>
  import { current } from "../talk.svelte.js";

  let { question = null, approval = null } = $props();
  const controller = () => current()?.controller ?? { decide() {}, answerQuestion() {} };
  const detail = $derived(approval ? approvalDetail(approval) : "");

  function approvalDetail(a) {
    const args = a.args && typeof a.args === "object" ? a.args : {};
    const text = args.code || args.command || args.url || a.title || "";
    return String(text).slice(0, 400);
  }
</script>

{#if approval}
  <div class="backdrop">
    <div class="dialog" role="alertdialog">
      <h2>Allow this?</h2>
      <p class="what">{approval.title || approval.name}</p>
      {#if detail && detail !== approval.title}<pre>{detail}</pre>{/if}
      <div class="buttons">
        <button class="danger" onclick={() => controller().decide(false)}>Deny</button>
        <button class="primary" onclick={() => controller().decide(true)}>Allow</button>
      </div>
    </div>
  </div>
{:else if question}
  <div class="backdrop">
    <div class="dialog" role="dialog">
      <h2>{question.text}</h2>
      <div class="options">
        {#each question.options as option}
          <button class="primary" onclick={() => controller().answerQuestion(option)}>{option}</button>
        {/each}
      </div>
      <p class="hint">You can also just answer out loud.</p>
    </div>
  </div>
{/if}

<style>
  .backdrop { position: fixed; inset: 0; background: color-mix(in srgb, var(--bg) 70%, transparent); backdrop-filter: blur(30px); display: grid; place-items: center; padding: 24px; z-index: 5; }
  .dialog { width: min(760px, 100%); max-height: 100%; overflow: auto; background: var(--surface); border: 1px solid var(--border); border-radius: 32px; box-shadow: 0 30px 80px rgba(0, 0, 0, .5); padding: 32px; display: flex; flex-direction: column; gap: 22px; }
  h2 { margin: 0; font-size: 34px; font-weight: 500; letter-spacing: -.01em; }
  .what { margin: 0; font-size: 24px; }
  pre { margin: 0; padding: 14px; background: var(--bg); border-radius: 14px; font: 16px/1.4 ui-monospace, monospace; white-space: pre-wrap; word-break: break-all; max-height: 30vh; overflow: auto; }
  .buttons, .options { display: flex; gap: 16px; flex-wrap: wrap; }
  .buttons button, .options button { flex: 1 1 200px; min-height: 84px; font-size: 28px; }
  .hint { margin: 0; color: var(--muted); font-size: 18px; }
</style>
