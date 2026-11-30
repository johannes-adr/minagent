<script>
  // A ring that grows with the loudness of the microphone.
  let { level = 0, active = false } = $props();
  const size = $derived(Math.min(1, Math.sqrt(level) * 2.2));
</script>

<div class="ring" class:active style:--size={size}>
  <div class="core"></div>
</div>

<style>
  .ring { width: min(40vw, 36vh); aspect-ratio: 1; border-radius: 50%; display: grid; place-items: center; background: radial-gradient(circle, color-mix(in srgb, var(--accent) calc(10% + 30% * var(--size)), transparent), transparent 70%); }
  .core { width: calc(35% + 55% * var(--size)); aspect-ratio: 1; border-radius: 50%; background: var(--accent); opacity: .5; transition: width 60ms linear; }
  .active .core { opacity: 1; }
</style>
