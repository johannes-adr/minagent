// Photos of a public iCloud shared album ("Öffentliche Website" switched on in the album's
// settings: https://www.icloud.com/sharedalbum/#B0aBcD...) through the unofficial web API the
// album's web page uses: two POST requests, no key. The image URLs expire after a few hours, so
// they are fetched when needed, never stored.
//
// Called from a script:  photos, startFrame, stopFrame.
// Called later by the harness (not by the model):  nextPhoto.

const MODULE = "skill:icloud-album/scripts/album.js";
const WIDGET = "icloud-frame";
const BASE62 = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
/** Asset URLs are asked for in batches of this many photos. */
const BATCH = 25;

/** The token of an album link (`...sharedalbum/#B0aBcD`), or the token itself. */
export function token(album) {
  const text = String(album ?? "").trim();
  const found = text.includes("#") ? text.slice(text.lastIndexOf("#") + 1) : text;
  if (!/^[A-Za-z0-9]{10,40}$/.test(found)) throw new Error(`not a public iCloud album link or token: ${JSON.stringify(text)}`);
  return found;
}

const base62 = (text) => [...text].reduce((n, c) => n * 62 + BASE62.indexOf(c), 0);

/** The host that serves the album: its number is in the token (Apple answers 330 with the right one otherwise). */
export function host(albumToken) {
  const partition = albumToken[0] === "A" ? base62(albumToken[1]) : base62(albumToken.slice(1, 3));
  return `p${String(partition).padStart(2, "0")}-sharedstreams.icloud.com`;
}

async function post(server, albumToken, path, body) {
  const response = await fetch(`https://${server}/${albumToken}/sharedstreams/${path}`, {
    method: "POST",
    headers: { "Content-Type": "text/plain" },
    body: JSON.stringify(body),
  });
  return response;
}

/** POSTs to the album's API, following Apple's one hop to another partition. */
async function api(albumToken, path, body) {
  let server = host(albumToken);
  let response = await post(server, albumToken, path, body);
  if (response.status === 330) {
    const moved = response.headers["x-apple-mme-host"];
    if (!moved) throw new Error("iCloud moved the album but did not say where");
    throw new Error(`the album is served by ${moved}, not ${server}: add ${moved} to javascript.allowed_hosts`);
  }
  if (response.status === 404) throw new Error("iCloud does not know this album: is its public website switched on?");
  if (!response.ok) throw new Error(`iCloud answered HTTP ${response.status}`);
  return response.json();
}

/** The version of a photo to show: the smallest whose longer side has at least `size` pixels, else the largest. */
function pick(derivatives, size) {
  const all = Object.values(derivatives ?? {}).map((d) => ({ ...d, width: Number(d.width), height: Number(d.height) }));
  all.sort((a, b) => a.width * a.height - b.width * b.height);
  return all.find((d) => Math.max(d.width, d.height) >= size) ?? all.at(-1);
}

/** The album's name and its photos (no videos): { name, photos: [{ id, date, caption, width, height, checksum }] }, newest first. */
async function stream(albumToken, size) {
  const data = await api(albumToken, "webstream", { streamCtag: null });
  const photos = (data.photos ?? [])
    .filter((p) => p.mediaAssetType !== "video")
    .map((p) => {
      const d = pick(p.derivatives, size);
      return { id: p.photoGuid, date: p.dateCreated, caption: p.caption ?? "", width: d?.width, height: d?.height, checksum: d?.checksum };
    })
    .filter((p) => p.checksum)
    .sort((a, b) => String(b.date).localeCompare(String(a.date)));
  return { name: data.streamName ?? "", photos };
}

/** `photos` with their `url` (https on cvws.icloud-content.com, valid for a few hours). */
async function withUrls(albumToken, photos) {
  const out = [];
  for (let i = 0; i < photos.length; i += BATCH) {
    const batch = photos.slice(i, i + BATCH);
    const data = await api(albumToken, "webasseturls", { photoGuids: batch.map((p) => p.id) });
    for (const p of batch) {
      const item = data.items?.[p.checksum];
      if (!item) continue;
      const { checksum, ...rest } = p;
      out.push({ ...rest, url: `https://${item.url_location}${item.url_path}` });
    }
  }
  return out;
}

/**
 * The photos of the public album `album` (its link or token):
 * { name, photos: [{ id, date, caption, width, height, url }] }, newest first, at most `limit`.
 * `size` is the wanted longer side of the images in pixels (default 1600; the next larger version iCloud has).
 */
export async function photos({ album, limit = 50, size = 1600 }) {
  const albumToken = token(album);
  const { name, photos: all } = await stream(albumToken, size);
  return { name, photos: await withUrls(albumToken, all.slice(0, Math.max(1, Math.min(500, limit)))) };
}

const esc = (text) => String(text ?? "").replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]);

/** How long the list of the album's photos is kept: fetching it takes iCloud several seconds. */
const LIST_TTL_MS = 60 * 60 * 1000;
/** How long a photo URL is used again (iCloud's last a few hours). */
const URL_TTL_MS = 2 * 60 * 60 * 1000;
/** At most so many photos are kept in the job (the frame picks among them). */
const MAX_LIST = 500;

const picture = (url, caption) => `<img data-src="${esc(url)}">${caption ? `<p>${esc(caption)}</p>` : ""}`;

/**
 * Shows a random photo and returns the frame's state for the next job:
 * { list: [{ id, checksum, caption }], listedAt, listFor (the album), last: { url, caption, at }, count }.
 * The list comes from `state` while it is fresh, else from iCloud.
 */
async function showRandom(albumToken, size, state = {}) {
  let { list, listedAt } = state;
  if (!list?.length || state.listFor !== albumToken || !(Date.now() - (listedAt ?? 0) < LIST_TTL_MS)) {
    const { photos: all } = await stream(albumToken, size);
    list = all.slice(0, MAX_LIST).map(({ id, checksum, caption }) => ({ id, checksum, caption }));
    listedAt = Date.now();
  }
  if (!list.length) throw new Error("the album has no photos");
  let pick = list[Math.floor(Math.random() * list.length)];
  if (list.length > 1 && state.last?.id === pick.id) pick = list[(list.indexOf(pick) + 1) % list.length];
  const [photo] = await withUrls(albumToken, [pick]);
  if (!photo) throw new Error("iCloud gave no URL for the photo");
  device.show({ id: WIDGET, html: picture(photo.url, photo.caption) });
  return { list, listedAt, listFor: albumToken, last: { id: pick.id, url: photo.url, caption: photo.caption, at: Date.now() }, count: list.length };
}

/** The album link in the file `file` (in the working directory), or "" if there is none. */
function albumIn(file) {
  try {
    return fs.exists(file) ? fs.readText(file).trim() : "";
  } catch (_) {
    return "";
  }
}

const frameJobs = () => schedule.list({ module: MODULE }).filter((j) => j.fn === "nextPhoto");

/** Plans the next change with the frame's state (one job only). */
function plan(args, state, name) {
  for (const job of frameJobs()) schedule.cancel(job.id);
  const { list, listedAt, listFor, last } = state;
  schedule.call({ in: args.every, module: MODULE, fn: "nextPhoto", args: { ...args, list, listedAt, listFor, last }, device: name });
}

/**
 * A picture frame on the voice device: a random photo of `album` now and another one every
 * `every` seconds (default 60, at least 10). Returns { photos, every }.
 * Instead of `album`, `file` names a file in the working directory that holds the album link:
 * it is read again for every photo, and the frame stops when the file is gone or empty.
 * If the frame runs already (init.js calls this on every connect) it shows its last photo again
 * at once, without asking iCloud.
 * Needs the album's host (see SKILL.md) in the call's hosts and `cvws.icloud-content.com` in
 * `talk.media_hosts`.
 */
export async function startFrame({ album, file, every = 60, size = 1600, device: name } = {}) {
  const albumToken = token(file ? albumIn(file) : album);
  every = Math.max(10, Math.round(Number(every) || 60));
  const args = file ? { file, every, size } : { album: albumToken, every, size };
  const running = frameJobs()[0];
  const last = running?.args.last;
  if (last && running.args.listFor === albumToken && Date.now() - last.at < URL_TTL_MS) {
    device.show({ id: WIDGET, html: picture(last.url, last.caption) });
    return { photos: running.args.list?.length ?? 0, every: running.args.every };
  }
  const state = await showRandom(albumToken, size, running?.args);
  plan(args, state, name);
  return { photos: state.count, every };
}

/** Stops the picture frame and removes it from the screen; whether one ran. */
export function stopFrame() {
  const jobs = frameJobs();
  for (const job of jobs) schedule.cancel(job.id);
  try {
    device.hide(WIDGET);
  } catch (_) {}
  return jobs.length > 0;
}

/** Called by the scheduler: the next photo, and the change after it. */
export async function nextPhoto(state) {
  const { file, every, size } = state;
  const album = file ? albumIn(file) : state.album;
  if (!album) return stopFrame();
  const args = file ? { file, every, size } : { album, every, size };
  // Planned first with the old state: a failure (no network) must not end the frame.
  plan(args, state);
  plan(args, await showRandom(token(album), size, state));
}
