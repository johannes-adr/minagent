import { defineConfig } from "vite";
import { svelte } from "@sveltejs/vite-plugin-svelte";

// `npm run dev` serves the UI with hot reload and forwards /api to a running `agent --web`
// (AGENT_URL, default http://127.0.0.1:8080); the kiosk page is then at /talk.html. The
// release build is plain static files in dist/, which the Rust binary embeds and serves:
// index.html is the admin UI, talk.html the kiosk page (served at /talk, no login).
export default defineConfig({
  plugins: [svelte()],
  build: {
    rollupOptions: { input: { main: "index.html", talk: "talk.html" } },
  },
  server: {
    proxy: { "/api": { target: process.env.AGENT_URL || "http://127.0.0.1:8080", ws: true } },
  },
  test: { include: ["src/**/*.test.js"] },
});
