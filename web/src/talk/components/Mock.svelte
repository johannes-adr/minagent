<script>
  // A page without a server for working on the look: /talk.html?mock (or ?mock=speaking).
  // It fills the state the controller would and shows the real kiosk; buttons do nothing.
  import { onMount } from "svelte";
  import { app } from "../talk.svelte.js";
  import Kiosk from "./Kiosk.svelte";

  const at = (seconds) => new Date(Date.now() + seconds * 1000).toISOString();
  const tomorrow7 = (() => {
    const d = new Date();
    d.setDate(d.getDate() + 1);
    d.setHours(7, 0, 0, 0);
    return d.toISOString();
  })();
  const widget = {
    timer: { id: "timer-1", alarm: false, html: `<h2>Nudeln</h2><p><time data-countdown="${at(8 * 60 + 32)}"></time></p><button data-action="cancel">Abbrechen</button>` },
    wecker: { id: "alarm-1", alarm: false, html: `<h2>Wecker</h2><p><time data-clock="${tomorrow7}"></time></p><button data-action="cancel">Abbrechen</button>` },
    agenda: { id: "agenda", alarm: false, html: `<h2>Demnächst</h2><ul><li><time data-clock="${at(40 * 60)}"></time><span>🔔 Cheyenne anrufen</span></li><li><time data-day="${at(26 * 3600)}"></time><span>Weihnachtsfeier Bosch</span></li><li><time data-clock="${at(44 * 3600)}"></time><span>Weihnachtskonzert Robert Bosch Jazz Orchestra</span></li></ul>` },
    ring: { id: "ring-1", alarm: true, html: `<h2>Nudeln</h2><p>Die Zeit ist um</p><button data-action="stop">Stopp</button><button data-action="snooze">5 Min.</button>` },
    photo: { id: "frame", alarm: false, html: `<img data-src="https://picsum.photos/id/1018/1600/1000">` },
    video: { id: "tagesschau-100s", alarm: false, html: `<h2>tagesschau in 100 Sekunden</h2><video data-src="https://interactive-examples.mdn.mozilla.net/media/cc0-videos/flower.mp4" data-on-ended="close"></video><button data-action="close">Schließen</button>` },
  };
  const said = "Was gibt es Neues in Bayern?";
  const answer = "In Bayern streiken heute die Lokführer, viele Regionalzüge fallen aus. Außerdem hat der Landtag den Haushalt für das nächste Jahr beschlossen.";

  const scenes = {
    idle: {},
    widgets: { widgets: [widget.timer, widget.wecker, widget.agenda] },
    photo: { widgets: [widget.photo, widget.agenda] },
    ringing: { widgets: [widget.ring, widget.wecker] },
    listening: { phase: "listening", listenKind: "wake", speech: true },
    "listening (quiet)": { phase: "listening", listenKind: "followup", speech: false },
    thinking: { phase: "thinking", tool: "Tagesschau", transcript: said },
    speaking: { phase: "speaking", transcript: said, answer, widgets: [widget.timer] },
    video: { widgets: [widget.video] },
    question: { question: { text: "Soll ich den Wecker auch für Samstag stellen?", options: ["Ja", "Nein"] } },
    offline: { link: "offline", linkText: "The server is not reachable" },
  };
  const names = Object.keys(scenes);

  function base() {
    return {
      link: "online", linkText: "", phase: "idle", listenKind: null, speech: false, level: 0,
      agent: "talk", device: "kitchen", transcript: "", answer: "", tool: "", question: null, approval: null,
      notice: "", widgets: [], clockOffset: 0, mediaHosts: ["picsum.photos", "interactive-examples.mdn.mozilla.net"],
      mediaBlocked: [], alarmMuted: true, wakeScore: 0, wake: "ready", vad: "ready", playback: "loopback",
    };
  }

  const first = new URLSearchParams(location.search).get("mock");
  let scene = $state(names.includes(first) ? first : "idle");
  let hidden = $state(false);

  $effect(() => {
    app.view = { ...base(), ...scenes[scene] };
  });

  onMount(() => {
    // The microphone level moves while listening.
    const timer = setInterval(() => {
      if (app.view?.phase === "listening" && app.view.speech) app.view = { ...app.view, level: Math.random() * 0.25 };
    }, 120);
    const key = (e) => {
      if (e.key === "h") hidden = !hidden;
      const i = names.indexOf(scene);
      if (e.key === "ArrowRight") scene = names[(i + 1) % names.length];
      if (e.key === "ArrowLeft") scene = names[(i + names.length - 1) % names.length];
    };
    addEventListener("keydown", key);
    return () => {
      clearInterval(timer);
      removeEventListener("keydown", key);
    };
  });
</script>

<Kiosk />

{#if !hidden}
  <nav class="mock" aria-label="Mock scenes">
    {#each names as name}
      <button class:on={scene === name} onclick={() => (scene = name)}>{name}</button>
    {/each}
    <span>← → · h</span>
  </nav>
{/if}

<style>
  .mock { position: fixed; left: 50%; top: 8px; transform: translateX(-50%); z-index: 50; display: flex; gap: 4px; padding: 4px; border-radius: 999px; background: rgba(0, 0, 0, .7); border: 1px solid rgba(255, 255, 255, .12); font-size: 13px; align-items: center; }
  .mock button { min-height: 28px; padding: 0 10px; border: none; background: none; border-radius: 999px; color: #aab; }
  .mock button.on { background: #fff; color: #000; }
  .mock span { color: #667; padding: 0 8px; }
</style>
