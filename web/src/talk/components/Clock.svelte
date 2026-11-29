<script>
  import { onMount } from "svelte";

  let now = $state(new Date());
  onMount(() => {
    const timer = setInterval(() => (now = new Date()), 1000);
    return () => clearInterval(timer);
  });
  const time = $derived(now.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" }));
  const date = $derived(now.toLocaleDateString([], { weekday: "long", day: "numeric", month: "long" }));
</script>

<div class="clock">
  <div class="time">{time}</div>
  <div class="date">{date}</div>
</div>

<style>
  .clock { text-align: center; }
  .time { font-size: min(26vw, 36vh); font-weight: 200; line-height: 1; letter-spacing: -.02em; font-variant-numeric: tabular-nums; }
  .date { margin-top: 1vh; font-size: min(5vw, 6vh); color: var(--muted); }
</style>
