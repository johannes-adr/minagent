---
name: tagesschau
description: Reads the news from tagesschau.de (headlines by topic or federal state) and plays the video "tagesschau in 100 Sekunden" on the voice device the user is talking to. Use when the user asks what is in the news ("Was gibt es Neues?", "Nachrichten", "Sport-Nachrichten", "was ist in Bayern passiert") or wants to watch or hear the Tagesschau ("spiel die Tagesschau", "Tagesschau in 100 Sekunden").
compatibility: JavaScript module for the execute_javascript tool (not Node). Needs the host www.tagesschau.de; the video needs a voice device (the /talk page) and the setting talk.media_hosts. No secrets.
---

# Tagesschau

Everything is one `execute_javascript` call with exactly `hosts: ["www.tagesschau.de"]`. It only
reads (no `writes`). The public API needs no key. Never add the video host to `hosts`: the script
does not fetch the video, the device plays it, and an extra host makes the call wait for approval.

```js
import { news } from "skill:tagesschau/scripts/tagesschau.js";
console.log(JSON.stringify(await news({ ressort: "inland", limit: 5 })));
```

| Call | Result |
|---|---|
| `news({ ressort?, region?, limit = 8 })` | `[{ title, topline, firstSentence, date, ressort, url }]`, newest first. Without `ressort` and `region`: the top stories of the home page |
| `latest100s()` | `{ title, date, url }` of the newest "tagesschau in 100 Sekunden" (`url` is an MP4) |
| `play100s({ device? })` | shows that video on the voice device and returns `{ date, time }` (`time` is `"21:56"`) |

- `ressort`: `inland`, `ausland`, `wirtschaft`, `sport`, `video`, `investigativ`, `wissen`.
  "Politik" is `inland` (Germany) or `ausland` (the world); with no topic named, leave it out.
- `region`: a federal state by name ("Bayern", "Nordrhein-Westfalen") or number 1-16 (alphabetical:
  1 Baden-Württemberg ... 16 Thüringen). It can be combined with `ressort`.
- `limit` is at most 20; five to eight items are plenty.

## Setup (once)

- Add `www.tagesschau.de` to `javascript.allowed_hosts` (settings page). Without it the user is
  asked to approve every call.
- For the video, add the host of the video files, `tagesschau-progressive.ard-mcdn.de`, to
  `talk.media_hosts` (settings page; `AGENT_TALK_MEDIA_HOSTS`), then reconnect the device (reload
  the /talk page). If `play100s` throws that the media host is not allowed, tell the user exactly
  this; do not try other ways to show the video.

## Answering

**News:** call `news`, then **summarize in two to four short spoken sentences**: the most
important items, in plain language, no list, no URLs, no times. Use `topline` and
`firstSentence` as sources, never invent details. If the user wants more about one item, read
its `firstSentence`; the articles themselves are not part of this skill.

**Video:** call `play100s()` and say **one short sentence** ("Hier ist die Tagesschau in 100
Sekunden von 21:56."), using `time`. Nothing else: the video is the answer. It starts when you
have finished speaking. While it plays the device does not listen for speech; the wake word
pauses it, a tap on the picture pauses or resumes it, and "Schließen" (or the end of the video)
removes it. If the user only wants to hear the news, use `news` instead.

If a call throws, tell the user briefly what is wrong ("Die Tagesschau ist gerade nicht
erreichbar") and do not retry with guessed values.
