<script>
  import { app, pair } from "../talk.svelte.js";

  let token = $state("");
</script>

<form class="pairing" onsubmit={(e) => { e.preventDefault(); if (token.trim()) pair(token); }}>
  <h1>Pair this screen</h1>
  <p>Create a device on the <strong>Devices</strong> page of the admin UI and enter its token here. It is stored in this browser only.</p>
  <input bind:value={token} placeholder="Device token" autocomplete="off" autocapitalize="off" spellcheck="false" enterkeyhint="go" />
  {#if app.pairError}<p class="error">{app.pairError}</p>{/if}
  <button class="primary" type="submit" disabled={!token.trim()}>Pair</button>
</form>

<style>
  .pairing { margin: auto; width: min(640px, 100% - 48px); display: flex; flex-direction: column; gap: 22px; }
  h1 { margin: 0; font-size: 40px; font-weight: 600; }
  p { margin: 0; color: var(--muted); }
  .error { color: var(--bad); }
  button { min-height: 76px; font-size: 26px; }
</style>
