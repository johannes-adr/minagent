<script>
  // What scripts on the server show: plain HTML, sanitized, with three generic behaviours
  // (countdowns, clocks, buttons) and a looping beep while a widget has `alarm`.
  import { onMount } from "svelte";
  import { Beeper } from "../lib/beep.js";
  import { sanitize, tick } from "../lib/widgets.js";

  let { widgets = [], offset = 0, onaction = () => {} } = $props();

  let root;
  const beeper = new Beeper();
  const items = $derived(widgets.map((w) => ({ id: w.id, alarm: w.alarm, html: sanitize(w.html) })));
  const ringing = $derived(widgets.some((w) => w.alarm));

  // After every change of the widgets, then four times a second.
  $effect(() => {
    items;
    offset;
    if (root) tick(root, offset);
  });
  $effect(() => {
    if (ringing) beeper.start();
    else beeper.stop();
  });

  onMount(() => {
    const timer = setInterval(() => tick(root, offset), 250);
    const click = (event) => {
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

<div class="widgets" class:empty={!items.length} bind:this={root}>
  {#each items as widget (widget.id)}
    <div class="widget" class:ringing={widget.alarm} data-widget={widget.id}>{@html widget.html}</div>
  {/each}
</div>

<style>
  .widgets { display: flex; flex-wrap: wrap; justify-content: center; gap: 12px; max-height: 34vh; overflow: auto; }
  .widgets.empty { display: none; }
  .widget { min-width: 220px; padding: 10px 20px 14px; text-align: center; border: 1px solid var(--border); border-radius: 18px; background: var(--surface); }
  .widget.ringing { border-color: var(--warn); animation: pulse 1s ease-in-out infinite; }
  .widget :global(h1), .widget :global(h2), .widget :global(h3) { margin: 0 0 4px; font-size: 26px; font-weight: 600; }
  .widget :global(p) { margin: 0 0 8px; }
  .widget :global(ul), .widget :global(ol) { margin: 0 0 8px; padding-left: 1.2em; text-align: left; }
  .widget :global(time) { font-size: 48px; font-weight: 300; font-variant-numeric: tabular-nums; }
  .widget :global(button) { min-height: 56px; padding: 0 22px; margin: 0 5px; font-size: 22px; }
  @keyframes pulse { 50% { background: var(--raised); } }
</style>
