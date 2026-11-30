<script>
  // What scripts on the server show: plain HTML, sanitized, with three generic behaviours
  // (countdowns, clocks, buttons), a looping beep while a widget has `alarm` (until `muted`: the
  // user spoke or tapped; the widget keeps its pulsing look), and video or audio
  // from the allowed hosts (played by `media`, which waits while `hold` is set: the voice is busy).
  import { onMount } from "svelte";
  import { Beeper } from "../lib/beep.js";
  import { sanitize, tick } from "../lib/widgets.js";

  // `media` is a function: the engine (and its Media) may not exist yet when this first renders.
  let { widgets = [], offset = 0, media = () => null, mediaHosts = [], blocked = [], hold = false, muted = false, onaction = () => {} } = $props();

  let root;
  const beeper = new Beeper();
  const items = $derived(widgets.map((w) => ({ id: w.id, alarm: w.alarm, html: sanitize(w.html, { mediaHosts }) })));
  const hasMedia = $derived(items.some((w) => w.html.includes(" data-src=")));
  const ringing = $derived(widgets.some((w) => w.alarm));

  // After every change of the widgets, then four times a second.
  $effect(() => {
    items;
    offset;
    if (root) tick(root, offset);
  });
  $effect(() => {
    items;
    hold;
    if (root) media()?.sync(root, hold);
  });
  $effect(() => {
    if (ringing && !muted) beeper.start();
    else beeper.stop();
  });

  onMount(() => {
    const timer = setInterval(() => tick(root, offset), 250);
    const click = (event) => {
      const play = event.target.closest?.("button[data-play]");
      if (play) return media()?.play(play.closest("[data-widget]")?.dataset.widget);
      const video = event.target.closest?.("video");
      if (video) return media()?.toggle(video);
      const button = event.target.closest?.("button[data-action]");
      const widget = button?.closest("[data-widget]");
      if (widget) onaction(widget.dataset.widget, button.dataset.action);
    };
    root.addEventListener("click", click);
    return () => {
      clearInterval(timer);
      root.removeEventListener("click", click);
      beeper.close();
    };
  });
</script>

<div class="widgets" class:empty={!items.length} class:media={hasMedia} bind:this={root}>
  {#each items as widget (widget.id)}
    <div class="widget" class:ringing={widget.alarm} data-widget={widget.id}>{@html widget.html}
      {#if blocked.includes(widget.id)}<button class="bigplay" data-play aria-label="Play">▶</button>{/if}
    </div>
  {/each}
</div>

<style>
  .widgets { display: flex; flex-wrap: wrap; justify-content: center; gap: 12px; max-height: 34vh; overflow: auto; }
  .widgets.empty { display: none; }
  .widgets.media { max-height: 70vh; flex-wrap: nowrap; }
  .widget { min-width: 220px; padding: 10px 20px 14px; text-align: center; border: 1px solid var(--border); border-radius: 18px; background: var(--surface); }
  .widget { position: relative; }
  .widget :global(video) { display: block; margin: 0 auto 10px; width: 100%; max-width: calc(60vh * 16 / 9); max-height: 60vh; aspect-ratio: 16 / 9; background: #000; border-radius: 12px; }
  .widget :global(audio) { display: block; margin: 0 auto 10px; max-width: 100%; }
  .bigplay { position: absolute; top: 50%; left: 50%; transform: translate(-50%, -50%); width: 96px; height: 96px; min-height: 0; padding: 0; margin: 0; border-radius: 50%; font-size: 44px; }
  .widget.ringing { border-color: var(--warn); animation: pulse 1s ease-in-out infinite; }
  .widget :global(h1), .widget :global(h2), .widget :global(h3) { margin: 0 0 4px; font-size: 26px; font-weight: 600; }
  .widget :global(p) { margin: 0 0 8px; }
  .widget :global(ul), .widget :global(ol) { margin: 0 0 8px; padding-left: 1.2em; text-align: left; }
  .widget :global(time) { font-size: 48px; font-weight: 300; font-variant-numeric: tabular-nums; }
  .widget :global(button) { min-height: 56px; padding: 0 22px; margin: 0 5px; font-size: 22px; }
  @keyframes pulse { 50% { background: var(--raised); } }
</style>
