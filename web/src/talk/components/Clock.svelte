<script>
  import { onMount } from "svelte";

  // `compact`: smaller, when widgets need the room.
  let { compact = false } = $props();
  let now = $state(new Date());
  onMount(() => {
    const timer = setInterval(() => (now = new Date()), 1000);
    return () => clearInterval(timer);
  });
  const time = $derived(now.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" }));
  const date = $derived(now.toLocaleDateString([], { weekday: "long", day: "numeric", month: "long" }));
</script>

<div class="clock" class:compact>
  <div class="time">{time}</div>
  <div class="date">{date}</div>
</div>

<style>
  .clock { text-align: center; filter: drop-shadow(0 2px 24px rgba(0, 0, 0, .35)); }
  .time { font-size: min(24vw, 34vh); font-weight: 200; line-height: .95; letter-spacing: -.04em; font-variant-numeric: tabular-nums; background: linear-gradient(180deg, #fff 30%, #a9afc4); -webkit-background-clip: text; background-clip: text; color: transparent; transition: font-size .4s; }
  .date { margin-top: 1.4vh; font-size: min(3.6vw, 4.2vh); color: var(--muted); letter-spacing: .01em; }
  .compact .time { font-size: min(15vw, 20vh); }
  .compact .date { font-size: min(2.8vw, 3.2vh); }
</style>
