<script>
  import { app, current } from "../talk.svelte.js";
  import Clock from "./Clock.svelte";
  import Level from "./Level.svelte";
  import Dialogs from "./Dialogs.svelte";
  import Widgets from "./Widgets.svelte";
  import SettingsOverlay from "./SettingsOverlay.svelte";

  let settingsOpen = $state(false);
  const view = $derived(app.view);
  const phase = $derived(view?.phase ?? "idle");
  const online = $derived(view?.link === "online");
  const wakePhrase = $derived(app.settings.model.replace(/_/g, " "));

  const buttonLabel = $derived(
    !online ? "Not connected"
    : phase === "listening" ? (view.speech ? "Done" : "Cancel")
    : phase === "thinking" || phase === "speaking" ? "Stop"
    : "Tap to talk",
  );
  const heading = $derived(
    phase === "listening" ? (view.speech ? "Listening…" : view.listenKind === "followup" || view.listenKind === "question" ? "Your turn…" : "Go ahead…")
    : phase === "thinking" ? (view.tool || "Thinking…")
    : phase === "speaking" ? "Speaking"
    : "",
  );
  const hint = $derived(
    !online ? ""
    : view?.wake === "ready" ? `Say “${wakePhrase}”`
    : view?.wake === "loading" ? "Loading wake word…"
    : "Wake word is off, use the button",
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
</script>

<main onpointerdown={() => current()?.resume()}>
  <header>
    <span class="dot" class:ok={online} title={view?.link}></span>
    <span class="who">{view?.agent ? `${view.agent}` : ""}</span>
    <span class="spacer"></span>
    <button class="gear" aria-label="Settings" onclick={() => (settingsOpen = true)}>⚙</button>
  </header>

  {#if view && !online}
    <div class="banner">
      <span>{view.link === "connecting" ? "Connecting…" : view.linkText || "Offline"}</span>
      {#if view.link === "offline"}<button onclick={() => current()?.socket.retry()}>Retry</button>{/if}
    </div>
  {/if}

  <!-- While busy or showing text the indicator sits at the top (one line of heading, a fixed size per phase) and
       the text grows below it, so that nothing moves while words come in. -->
  <section class="stage" class:busy={phase !== "idle" || !!(view?.transcript || view?.answer)}>
    <div class="indicator">
      {#if phase === "idle"}
        <Clock />
      {:else if phase === "listening"}
        <Level level={view.level} active={view.speech} />
        <div class="heading">{heading}</div>
      {:else if phase === "thinking"}
        <div class="spinner"></div>
        <div class="heading">{heading}</div>
      {:else}
        <div class="bars"><i></i><i></i><i></i><i></i><i></i></div>
        <div class="heading">{heading}</div>
      {/if}
    </div>

    {#if view?.transcript || view?.answer}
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
    hold={phase === "thinking" || phase === "speaking"}
    muted={view?.alarmMuted ?? false}
    onaction={(id, action) => current()?.controller.widgetEvent(id, action)} />

  <footer>
    <div class="hint">{hint}</div>
    <button class="talk" class:primary={phase === "idle"} class:danger={phase === "speaking" || phase === "thinking"} disabled={!online} onclick={tap}>
      {buttonLabel}
    </button>
  </footer>

  <Dialogs question={view?.question} approval={view?.approval} />
  {#if settingsOpen}<SettingsOverlay onclose={() => (settingsOpen = false)} />{/if}
</main>

<style>
  main { flex: 1; min-height: 0; display: flex; flex-direction: column; padding: 14px 24px 24px; gap: 8px; }
  header { display: flex; align-items: center; gap: 14px; min-height: 64px; color: var(--muted); }
  .spacer { flex: 1; }
  .dot { width: 16px; height: 16px; border-radius: 50%; background: var(--bad); }
  .dot.ok { background: var(--ok); }
  .gear { min-width: 64px; padding: 0; font-size: 30px; background: none; border-color: transparent; color: var(--muted); }
  .banner { display: flex; align-items: center; gap: 18px; justify-content: center; padding: 10px 18px; border-radius: 16px; background: var(--surface); color: var(--warn); }
  .banner button { min-height: 52px; }
  .stage { flex: 1; min-height: 0; display: flex; flex-direction: column; align-items: center; justify-content: center; gap: 2.5vh; text-align: center; overflow: hidden; }
  .stage.busy { justify-content: flex-start; }
  .indicator { flex: none; max-width: 100%; display: flex; flex-direction: column; align-items: center; justify-content: center; gap: 2.5vh; }
  .stage.busy .indicator { margin-top: 3vh; }
  .heading { max-width: 100%; font-size: min(7vw, 7vh); line-height: 1.3; font-weight: 500; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .text { flex: 0 1 auto; min-height: 0; max-width: 1100px; width: 100%; overflow: auto; display: flex; flex-direction: column; gap: 10px; user-select: text; }
  .text p { margin: 0; }
  .you { color: var(--muted); font-size: min(4.5vw, 4.5vh); }
  .answer { font-size: min(5.5vw, 5.5vh); line-height: 1.3; }
  .notice { margin: 0; color: var(--warn); font-size: 18px; max-width: 900px; }
  footer { display: flex; flex-direction: column; gap: 12px; }
  .hint { text-align: center; color: var(--muted); min-height: 1.4em; }
  .talk { min-height: 110px; font-size: 34px; border-radius: 28px; width: 100%; }
  .spinner { width: min(18vw, 18vh); aspect-ratio: 1; border-radius: 50%; border: 8px solid var(--raised); border-top-color: var(--accent); animation: spin 1s linear infinite; }
  .bars { display: flex; gap: 14px; align-items: center; height: min(18vw, 18vh); }
  .bars i { width: 18px; height: 30%; border-radius: 9px; background: var(--accent); animation: bar 900ms ease-in-out infinite; }
  .bars i:nth-child(2) { animation-delay: -.7s; } .bars i:nth-child(3) { animation-delay: -.5s; }
  .bars i:nth-child(4) { animation-delay: -.3s; } .bars i:nth-child(5) { animation-delay: -.1s; }
  @keyframes bar { 50% { height: 100%; } }
  @keyframes spin { to { transform: rotate(360deg); } }
</style>
