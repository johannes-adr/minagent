<script>
  // What scripts on the server show: plain HTML, sanitized, with three generic behaviours
  // (countdowns, clocks, buttons), a looping beep while a widget has `alarm` (until `muted`: the
  // user spoke or tapped; the widget keeps its pulsing look), and video or audio
  // from the allowed hosts (played by `media`, which waits while `hold` is set: the voice is busy).
  // A widget with a video fills almost the whole screen; images come from the same hosts. A
  // widget that is only a picture (an <img>, maybe a caption) becomes the backdrop of the screen:
  // a picture frame behind the clock.
  import { onMount } from "svelte";
  import { Beeper } from "../lib/beep.js";
  import { sanitize, tick } from "../lib/widgets.js";

  // `media` is a function: the engine (and its Media) may not exist yet when this first renders.
  let { widgets = [], offset = 0, media = () => null, mediaHosts = [], blocked = [], hold = false, muted = false, onaction = () => {} } = $props();

  let root;
  const beeper = new Beeper();
  const all = $derived(widgets.map((w) => {
    const html = sanitize(w.html, { mediaHosts });
    const picture = /^<img [^>]*>(<p>[^<]*<\/p>)?$/.exec(html.trim());
    return { id: w.id, alarm: w.alarm, html, video: html.includes("<video "), picture: picture && !w.alarm };
  }));
  const backdrop = $derived(all.findLast((w) => w.picture));
  const items = $derived(all.filter((w) => w !== backdrop));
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

{#if backdrop}
  {#key backdrop.html}<div class="backdrop" data-widget={backdrop.id}>{@html backdrop.html}</div>{/key}
{/if}

<div class="widgets" class:empty={!items.length} class:media={hasMedia} bind:this={root}>
  {#each items as widget (widget.id)}
    <div class="widget" class:ringing={widget.alarm} class:big={widget.video} data-widget={widget.id}>{@html widget.html}
      {#if blocked.includes(widget.id)}<button class="bigplay" data-play aria-label="Play">▶</button>{/if}
    </div>
  {/each}
</div>

<style>
  .widgets { display: flex; flex-wrap: wrap; justify-content: center; align-items: stretch; gap: 14px; max-height: 40vh; overflow: auto; scrollbar-width: none; padding: 4px; }
  .widgets.empty { display: none; }
  .widgets.media { max-height: 70vh; flex-wrap: nowrap; }
  .widget {
    position: relative; min-width: 230px; max-width: 100%; padding: 18px 24px 20px; text-align: center;
    border: 1px solid var(--border); border-radius: var(--radius); background: var(--surface); backdrop-filter: blur(24px);
  }
  .widget :global(h1), .widget :global(h2), .widget :global(h3) { margin: 0 0 4px; font-size: 15px; font-weight: 600; color: var(--muted); letter-spacing: .08em; text-transform: uppercase; }
  .widget :global(p) { margin: 0; font-size: 20px; }
  .widget :global(ul), .widget :global(ol) { margin: 0; padding-left: 1.2em; text-align: left; }
  .widget :global(time) { display: block; text-shadow: none; font-size: 54px; font-weight: 200; line-height: 1.1; letter-spacing: -.02em; font-variant-numeric: tabular-nums; }
  /* A list of things at a time ("Demnächst"): the time in a narrow column, then the text. */
  .widget :global(ul) { list-style: none; padding: 0; margin: 6px 0 0; display: grid; gap: 12px; min-width: 300px; }
  .widget :global(li) { display: grid; grid-template-columns: 5.2em 1fr; gap: 14px; align-items: baseline; font-size: 21px; line-height: 1.25; }
  .widget :global(li time) { display: inline; font-size: 16px; font-weight: 500; line-height: inherit; letter-spacing: .01em; color: var(--muted); text-align: right; white-space: nowrap; }
  .widget :global(li span) { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; max-width: 32ch; }
  .widget :global(button) { min-height: 46px; padding: 0 20px; margin: 8px 4px 0; font-size: 17px; }
  .widget :global(button + button) { margin-left: 4px; }

  /* The picture frame: the whole screen, darker towards the clock and the bottom. */
  .backdrop { position: fixed; inset: 0; z-index: -1; animation: fade 1.2s ease; }
  .backdrop :global(img) { width: 100%; height: 100%; object-fit: cover; }
  .backdrop::after { content: ""; position: absolute; inset: 0; background: radial-gradient(60% 45% at 50% 42%, rgba(0, 0, 0, .28), transparent), linear-gradient(rgba(0, 0, 0, .3), transparent 25%, transparent 65%, rgba(0, 0, 0, .55)); }
  .backdrop :global(p) { position: absolute; z-index: 1; left: 28px; bottom: 24px; margin: 0; font-size: 18px; color: rgba(255, 255, 255, .8); }
  @keyframes fade { from { opacity: 0; } }

  /* A picture with more around it fills its card. */
  .widget:has(:global(img)) { padding: 0; overflow: hidden; }
  .widget :global(img) { display: block; max-width: 100%; max-height: 38vh; object-fit: cover; }
  .widget:has(:global(img)) :global(p) { position: absolute; left: 0; right: 0; bottom: 0; padding: 24px 16px 12px; font-size: 16px; background: linear-gradient(transparent, rgba(0, 0, 0, .65)); }

  /* A video fills almost the whole screen. */
  .widget.big { position: fixed; inset: 2vh 2vw; z-index: 20; padding: 1.5vh 2vw; display: flex; flex-direction: column; align-items: center; gap: 10px; background: rgba(6, 7, 10, .92); }
  .widget :global(video) { display: block; width: 100%; max-height: 60vh; aspect-ratio: 16 / 9; background: #000; border-radius: 18px; }
  .widget.big :global(video) { flex: 1 1 auto; min-height: 0; max-height: none; aspect-ratio: auto; object-fit: contain; }
  .widget :global(audio) { display: block; margin: 0 auto 10px; max-width: 100%; }
  .bigplay { position: absolute; top: 50%; left: 50%; transform: translate(-50%, -50%); width: 104px; height: 104px; min-height: 0; padding: 0; margin: 0; border-radius: 50%; font-size: 40px; background: rgba(255, 255, 255, .9); color: #000; border: none; }

  /* Ringing: a warm glow that breathes. */
  .widget.ringing { border-color: color-mix(in srgb, var(--warn) 60%, transparent); animation: ring 1.6s ease-in-out infinite; }
  .widget.ringing :global(h2) { color: var(--warn); }
  .widget.ringing :global(button) { background: var(--warn); border-color: var(--warn); color: #1a1200; font-weight: 600; }
  .widget.ringing :global(button + button) { background: var(--raised); border-color: var(--border); color: var(--text); }
  @keyframes ring { 50% { box-shadow: 0 0 0 6px color-mix(in srgb, var(--warn) 18%, transparent), 0 0 60px color-mix(in srgb, var(--warn) 30%, transparent); } }
</style>
