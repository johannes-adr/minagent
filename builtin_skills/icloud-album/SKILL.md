---
name: icloud-album
description: Shows photos of a public iCloud shared album on the voice device the user is talking to, as a picture frame that changes the photo every minute, or lists the album's photos. Use when the user wants to see photos of an iCloud album ("zeig die Fotos aus dem Album", "Bilderrahmen an", "Diashow aus", "zeig mir Fotos").
compatibility: JavaScript module for the execute_javascript tool (not Node). Needs the album's sharedstreams host (with writes, the API reads with POST); the picture needs a voice device (the /talk page) and the setting talk.media_hosts. No secrets.
---

# iCloud album

The album must have its public website switched on (Photos on the iPhone: the shared album →
people icon → "Öffentliche Website"); its link looks like `https://www.icloud.com/sharedalbum/#B0aBcD...`.
If the user gave no link and there is none in your notes, ask for it.

Every call is one `execute_javascript` call with `hosts` set to the album's host and
`writes: true`: the API only answers POST, although it only reads. The host is
`p<NN>-sharedstreams.icloud.com`; `host(token(album))` computes it, run that first if you don't
know it (no hosts needed). Never put the image host in `hosts`: the device loads the pictures,
not the script.

```js
import { host, token } from "skill:icloud-album/scripts/album.js";
console.log(host(token("https://www.icloud.com/sharedalbum/#B0aBcD...")));
```

| Call | Result |
|---|---|
| `photos({ album, limit = 50, size = 1600 })` | `{ name, photos: [{ id, date, caption, width, height, url }] }`, newest first; `url` expires after a few hours |
| `startFrame({ album, every = 60 })` | shows a random photo on the device now and another every `every` seconds; `{ photos, every }`. Calling it again while a frame runs only shows a new photo |
| `startFrame({ file: ".icloudalbum" })` | the same with the album link read from that file in the working directory, again for every photo; the frame stops when the file is gone or empty. To change the album, write the new link to the file |
| `stopFrame()` | stops the frame and removes the picture; whether one ran |
| `token(album)`, `host(token)` | the album's token and API host |

## Setup (once)

- Add the album's host (`host(token(album))`, e.g. `p108-sharedstreams.icloud.com`) to
  `javascript.allowed_hosts` and switch on `javascript.allow_writes`, or the user approves each call.
- Add `cvws.icloud-content.com` to `talk.media_hosts`, then reconnect the device (reload /talk).
  If a call throws that the media host is not allowed, tell the user exactly this.
- For a frame that starts by itself whenever the device connects, the user can use their own
  `init.js` (see `init.example.js` in the program's directory).

## Answering

After `startFrame` or `stopFrame` say one short sentence ("Die Diashow läuft."). If a call
throws, say briefly what is wrong; do not retry with guessed hosts.
