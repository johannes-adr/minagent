<script>
  import { app, current } from "../talk.svelte.js";
  import Clock from "./Clock.svelte";
  import Orb from "./Orb.svelte";
  import Dialogs from "./Dialogs.svelte";
  import Widgets from "./Widgets.svelte";
  import SettingsOverlay from "./SettingsOverlay.svelte";

  let settingsOpen = $state(false);
  const view = $derived(app.view);
  const phase = $derived(view?.phase ?? "idle");
  const online = $derived(view?.link === "online");
  const busy = $derived(phase === "thinking" || phase === "speaking");
  const hasText = $derived(!!(view?.transcript || view?.answer));
  const widgetCount = $derived(view?.widgets?.length ?? 0);
  const wakePhrase = $derived(app.settings.model.replace(/_/g, " "));

  const buttonLabel = $derived(
    !online ? "Not connected"
    : phase === "listening" ? (view.speech ? "Done" : "Cancel")
    : busy ? "Stop"
    : "Talk",
  );
  const heading = $derived(
    phase === "listening" ? (view.speech ? "Listening" : view.listenKind === "followup" || view.listenKind === "question" ? "Your turn" : "Go ahead")
    : phase === "thinking" ? (view.tool || "Thinking")
    : phase === "speaking" ? ""
    : "",
  );
  const hint = $derived(
    !online ? ""
    : phase !== "idle" ? ""
    : view?.wake === "ready" ? `Say “${wakePhrase}” or tap`
    : view?.wake === "loading" ? "Loading wake word…"
    : "Tap to talk",
  );

  // The newest words stay in view while the answer grows.
  let textBox = $state();
  $effect(() => {
    view?.transcript;
    view?.answer;
    if (textBox) textBox.scrollTop = textBox.scrollHeight;
  });

  function tap() {
    current()?.resume();
    current()?.controller.pttTap();
  }

  /** A tap on the empty stage (the clock) talks, like the button; only while idle, so a stray touch never stops an answer. */
  function stageTap(event) {
    if (phase === "idle" && online && !event.target.closest("button")) tap();
  }
</script>

<main class="phase-{phase}" onpointerdown={() => current()?.resume()}>
  <header>
    <span class="status" class:ok={online} title={view?.link}></span>
    <span class="who">{view?.agent ?? ""}</span>
    <span class="spacer"></span>
    <button class="icon" aria-label="Settings" onclick={() => (settingsOpen = true)}>
      <svg viewBox="0 0 24 24" width="26" height="26" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="3"/><path d="M19.4 15a1.7 1.7 0 0 0 .3 1.8l.1.1a2 2 0 1 1-2.8 2.8l-.1-.1a1.7 1.7 0 0 0-1.8-.3 1.7 1.7 0 0 0-1 1.5V21a2 2 0 1 1-4 0v-.1a1.7 1.7 0 0 0-1.1-1.5 1.7 1.7 0 0 0-1.8.3l-.1.1a2 2 0 1 1-2.8-2.8l.1-.1a1.7 1.7 0 0 0 .3-1.8 1.7 1.7 0 0 0-1.5-1H3a2 2 0 1 1 0-4h.1a1.7 1.7 0 0 0 1.5-1.1 1.7 1.7 0 0 0-.3-1.8l-.1-.1a2 2 0 1 1 2.8-2.8l.1.1a1.7 1.7 0 0 0 1.8.3H9a1.7 1.7 0 0 0 1-1.5V3a2 2 0 1 1 4 0v.1a1.7 1.7 0 0 0 1 1.5 1.7 1.7 0 0 0 1.8-.3l.1-.1a2 2 0 1 1 2.8 2.8l-.1.1a1.7 1.7 0 0 0-.3 1.8V9a1.7 1.7 0 0 0 1.5 1H21a2 2 0 1 1 0 4h-.1a1.7 1.7 0 0 0-1.5 1z"/></svg>
    </button>
  </header>

  {#if view && !online}
    <div class="banner">
      <span>{view.link === "connecting" ? "Connecting…" : view.linkText || "Offline"}</span>
      {#if view.link === "offline"}<button onclick={() => current()?.socket.retry()}>Retry</button>{/if}
    </div>
  {/if}

  <!-- While busy or showing text the orb sits at the top (a fixed size per phase) and the text
       grows below it, so that nothing moves while words come in. -->
  <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
  <section class="stage" class:busy={phase !== "idle" || hasText} onclick={stageTap}>
    <div class="indicator">
      {#if phase === "idle"}
        <Clock compact={widgetCount > 0 || hasText} />
      {:else}
        <Orb {phase} level={view.level} active={view.speech} />
        {#if heading}<div class="heading">{heading}</div>{/if}
      {/if}
    </div>

    {#if hasText}
      <div class="text" bind:this={textBox}>
        {#if view.transcript}<p class="you">{view.transcript}</p>{/if}
        {#if view.answer}<p class="answer">{view.answer}</p>{/if}
      </div>
    {/if}
    {#if view?.notice}<p class="notice">{view.notice}</p>{/if}
  </section>

  <Widgets
    widgets={view?.widgets ?? []}
    offset={view?.clockOffset ?? 0}
    media={() => current()?.media}
    mediaHosts={view?.mediaHosts ?? []}
    blocked={view?.mediaBlocked ?? []}
    hold={busy}
    muted={view?.alarmMuted ?? false}
    onaction={(id, action) => current()?.controller.widgetEvent(id, action)} />

  <footer>
    <button class="mic" class:live={phase === "listening"} class:stop={busy} aria-label={buttonLabel} disabled={!online} onclick={tap}>
      {#if busy}
        <svg viewBox="0 0 24 24" width="30" height="30"><rect x="6" y="6" width="12" height="12" rx="3" fill="currentColor"/></svg>
      {:else if phase === "listening"}
        <svg viewBox="0 0 24 24" width="32" height="32" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round"><path d="M6 6l12 12M18 6L6 18"/></svg>
      {:else}
        <svg viewBox="0 0 24 24" width="32" height="32" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><rect x="9" y="3" width="6" height="11" rx="3"/><path d="M5 11a7 7 0 0 0 14 0M12 18v3"/></svg>
      {/if}
    </button>
    <div class="hint">{hint}</div>
  </footer>

  <Dialogs question={view?.question} approval={view?.approval} />
  {#if settingsOpen}<SettingsOverlay onclose={() => (settingsOpen = false)} />{/if}
</main>

<style>
  main { flex: 1; min-height: 0; display: flex; flex-direction: column; padding: 18px 28px 22px; gap: 10px; }
  header { display: flex; align-items: center; gap: 12px; min-height: 48px; color: var(--faint); font-size: 16px; letter-spacing: .04em; text-transform: uppercase; }
  .spacer { flex: 1; }
  .status { width: 8px; height: 8px; border-radius: 50%; background: var(--bad); box-shadow: 0 0 10px var(--bad); }
  .status.ok { background: var(--ok); box-shadow: 0 0 10px color-mix(in srgb, var(--ok) 60%, transparent); }
  .icon { min-height: 48px; width: 48px; padding: 0; display: grid; place-items: center; background: none; border-color: transparent; color: var(--faint); }
  .banner { align-self: center; display: flex; align-items: center; gap: 16px; padding: 6px 8px 6px 22px; border-radius: 999px; background: color-mix(in srgb, var(--warn) 12%, transparent); border: 1px solid color-mix(in srgb, var(--warn) 30%, transparent); color: var(--warn); font-size: 18px; }
  .banner button { min-height: 44px; padding: 0 20px; }
  .stage { flex: 1; min-height: 0; display: flex; flex-direction: column; align-items: center; justify-content: center; gap: 3vh; text-align: center; overflow: hidden; }
  .stage.busy { justify-content: flex-start; }
  .indicator { flex: none; max-width: 100%; display: flex; flex-direction: column; align-items: center; justify-content: center; gap: 1.5vh; }
  .stage.busy .indicator { margin-top: 2vh; }
  .phase-idle .stage.busy .indicator { margin-top: 0; }
  .heading { max-width: 100%; font-size: min(3.4vw, 3.8vh); color: var(--muted); letter-spacing: .02em; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .text { flex: 0 1 auto; min-height: 0; max-width: 1000px; width: 100%; overflow: auto; display: flex; flex-direction: column; gap: 14px; user-select: text; scrollbar-width: none; mask-image: linear-gradient(transparent, #000 24px); padding-top: 12px; }
  .text p { margin: 0; }
  .you { color: var(--muted); font-size: min(3.4vw, 3.6vh); font-style: italic; }
  .answer { font-size: min(4.6vw, 5vh); line-height: 1.32; font-weight: 400; text-wrap: pretty; }
  .notice { margin: 0; color: var(--warn); font-size: 18px; max-width: 900px; }
  footer { display: flex; flex-direction: column; align-items: center; gap: 8px; }
  .hint { color: var(--faint); font-size: 16px; min-height: 1.4em; letter-spacing: .02em; }
  .mic { width: 84px; height: 84px; min-height: 0; padding: 0; display: grid; place-items: center; border-radius: 50%; background: var(--surface); border: 1px solid var(--border); color: var(--text); backdrop-filter: blur(20px); }
  .mic.live { background: var(--text); color: var(--accent-text); box-shadow: 0 0 0 8px color-mix(in srgb, var(--accent) 25%, transparent), 0 0 40px color-mix(in srgb, var(--accent) 40%, transparent); }
  .mic.stop { background: color-mix(in srgb, var(--bad) 18%, transparent); border-color: color-mix(in srgb, var(--bad) 45%, transparent); color: var(--bad); }
</style>
