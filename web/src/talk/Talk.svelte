<script>
  import { onMount } from "svelte";
  import { app, connect, unpair } from "./talk.svelte.js";
  import Pairing from "./components/Pairing.svelte";
  import Kiosk from "./components/Kiosk.svelte";
  import Mock from "./components/Mock.svelte";

  // /talk?mock shows the kiosk with made-up state, without a server (for working on the look).
  const mock = new URLSearchParams(location.search).has("mock");

  onMount(() => {
    if (!mock) connect();
  });

  // A token the server does not know sends the page back to the pairing screen.
  $effect(() => {
    if (!mock && app.view?.link === "refused") unpair(app.view.linkText || "The server did not accept this token.");
  });
</script>

{#if mock}
  <Mock />
{:else if app.settings.token}
  <Kiosk />
{:else}
  <Pairing />
{/if}
