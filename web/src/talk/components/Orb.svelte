<script>
  // The voice's presence while it is busy: a glowing sphere that follows the microphone while
  // listening, breathes while thinking and pulses while speaking.
  let { phase = "listening", level = 0, active = false } = $props();
  const size = $derived(phase === "listening" ? Math.min(1, Math.sqrt(level) * 2.2) : 0);
</script>

<div class="orb {phase}" class:active style:--size={size}>
  <div class="halo"></div>
  <div class="core"></div>
</div>

<style>
  .orb { position: relative; width: min(30vw, 30vh); aspect-ratio: 1; display: grid; place-items: center; }
  .halo, .core { position: absolute; border-radius: 50%; }
  .halo { inset: -18%; background: radial-gradient(circle, color-mix(in srgb, var(--accent) 38%, transparent) 0%, transparent 62%); filter: blur(10px); transform: scale(calc(.9 + .5 * var(--size))); transition: transform 90ms linear; }
  .core {
    inset: 12%;
    background: radial-gradient(circle at 32% 28%, #eef0ff 0%, var(--accent) 34%, var(--accent-2) 72%, #5a3bd6 100%);
    box-shadow: 0 0 60px color-mix(in srgb, var(--accent) 45%, transparent), inset -12px -18px 40px rgba(20, 10, 60, .45);
    transform: scale(calc(.82 + .28 * var(--size))); transition: transform 90ms linear, opacity .3s;
  }
  .listening:not(.active) .core { opacity: .55; }
  .thinking .core { animation: breathe 2.4s ease-in-out infinite; background-size: 140% 140%; }
  .thinking .halo { animation: drift 3.2s linear infinite; background: conic-gradient(from 0deg, transparent, color-mix(in srgb, var(--accent-2) 45%, transparent), transparent 40%); filter: blur(18px); }
  .speaking .core { animation: speak .9s ease-in-out infinite; }
  .speaking .halo { animation: glow .9s ease-in-out infinite; }
  @keyframes breathe { 50% { transform: scale(.74); } }
  @keyframes drift { to { transform: rotate(360deg); } }
  @keyframes speak { 0%, 100% { transform: scale(.82); } 30% { transform: scale(.92); } 60% { transform: scale(.86); } }
  @keyframes glow { 50% { transform: scale(1.15); opacity: .8; } }
</style>
