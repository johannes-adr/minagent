// Copies what the /talk page needs at runtime into public/talk-assets/, so that the build
// embeds it (the onnxruntime WebAssembly runtime is bundled by Vite itself) and the kiosk loads nothing from the internet:
//   models/  openWakeWord models (npm package openwakeword-wasm-browser) and Silero VAD v5
//            (npm package @ricky0123/vad-web)
// `npm install` has downloaded the packages; this only picks the files. Run automatically
// before `npm run build` and `npm run dev`.
import { copyFileSync, existsSync, mkdirSync, rmSync, statSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const modules = join(root, "node_modules");
const out = join(root, "public", "talk-assets");

const files = [
  ["@ricky0123/vad-web/dist/silero_vad_v5.onnx", "models/silero_vad_v5.onnx"],
  ...["melspectrogram", "embedding_model", "hey_jarvis_v0.1", "alexa_v0.1", "hey_mycroft_v0.1", "hey_rhasspy_v0.1"].map((name) => [
    `openwakeword-wasm-browser/models/${name}.onnx`,
    `models/${name}.onnx`,
  ]),
];

const missing = files.filter(([from]) => !existsSync(join(modules, from)));
if (missing.length) {
  console.error(`fetch-models: files missing in node_modules:\n  ${missing.map(([from]) => from).join("\n  ")}\nRun \`npm install\` in web/ first (it downloads the packages from npm).`);
  process.exit(1);
}

rmSync(out, { recursive: true, force: true });
let total = 0;
for (const [from, to] of files) {
  mkdirSync(dirname(join(out, to)), { recursive: true });
  copyFileSync(join(modules, from), join(out, to));
  total += statSync(join(out, to)).size;
}
console.log(`fetch-models: ${files.length} files, ${(total / 1e6).toFixed(1)} MB in public/talk-assets/`);
