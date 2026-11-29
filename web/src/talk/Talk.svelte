<script>
  import { onMount } from "svelte";
  import { app, connect, unpair } from "./talk.svelte.js";
  import Pairing from "./components/Pairing.svelte";
  import Kiosk from "./components/Kiosk.svelte";

  onMount(connect);

  // A token the server does not know sends the page back to the pairing screen.
  $effect(() => {
    if (app.view?.link === "refused") unpair(app.view.linkText || "The server did not accept this token.");
  });
</script>

{#if app.settings.token}
  <Kiosk />
{:else}
  <Pairing />
{/if}
