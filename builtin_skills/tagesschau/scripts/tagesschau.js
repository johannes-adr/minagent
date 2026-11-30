// Tagesschau: the news and "tagesschau in 100 Sekunden" from the public API of tagesschau.de
// (no key). The video plays on a voice device through the generic widget media of `device.show`
// (`<video data-src>`); nothing here is known to the harness.
//
// Called from a script:  news, latest100s, play100s.
// Called later by the harness (not by the model):  close.

const API = "https://www.tagesschau.de/api2u";
const MODULE = "skill:tagesschau/scripts/tagesschau.js";
const WIDGET = "tagesschau-100s";
/** The title of the short news show, exactly. */
const TITLE_100S = "tagesschau in 100 Sekunden";
const RESSORTS = ["inland", "ausland", "wirtschaft", "sport", "video", "investigativ", "wissen"];
/** The numbers of the `regions` parameter: the federal states, alphabetically. */
const REGIONS = [
  "baden-württemberg", "bayern", "berlin", "brandenburg", "bremen", "hamburg", "hessen", "mecklenburg-vorpommern",
  "niedersachsen", "nordrhein-westfalen", "rheinland-pfalz", "saarland", "sachsen", "sachsen-anhalt", "schleswig-holstein", "thüringen",
];
/** Stream qualities in the order we prefer them: a kiosk screen needs no more, and they start fast. */
const QUALITIES = ["h264m", "h264xl", "h264s"];
const MAX_LIMIT = 20;

const esc = (text) => String(text ?? "").replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]);

/** The JSON at `path` of the API. (Redirects are not followed, so paths are exactly the ones that answer.) */
async function get(path) {
  const response = await fetch(`${API}${path}`);
  if (!response.ok) throw new Error(`tagesschau.de answered HTTP ${response.status} for ${path}`);
  return response.json();
}

/** `region` (1-16 or the name of a federal state) as the API's number. */
function regionNumber(region) {
  const named = REGIONS.indexOf(String(region).trim().toLowerCase()) + 1;
  const number = named || Number(region);
  if (!Number.isInteger(number) || number < 1 || number > REGIONS.length) {
    throw new Error(`region must be 1-16 or one of: ${REGIONS.join(", ")}`);
  }
  return number;
}

/**
 * Current news, newest first, as `[{ title, topline, firstSentence, date, ressort, url }]`.
 * Without `ressort` (inland, ausland, wirtschaft, sport, video, investigativ, wissen) and
 * `region` (a federal state, by name or number 1-16) these are the top stories of the home page.
 * `limit` is 8 by default, at most 20.
 */
export async function news({ ressort, region, limit = 8 } = {}) {
  const query = [];
  if (ressort) {
    const name = String(ressort).trim().toLowerCase();
    if (!RESSORTS.includes(name)) throw new Error(`ressort must be one of: ${RESSORTS.join(", ")}`);
    query.push(`ressort=${name}`);
  }
  if (region) query.push(`regions=${regionNumber(region)}`);
  const data = await get(query.length ? `/news/?${query.join("&")}` : "/homepage");
  const count = Math.max(1, Math.min(MAX_LIMIT, Math.floor(Number(limit)) || 8));
  return (data.news ?? [])
    .filter((item) => item.title)
    .slice(0, count)
    .map((item) => ({
      title: item.title,
      topline: item.topline ?? "",
      firstSentence: item.firstSentence ?? "",
      date: item.date,
      ressort: item.ressort ?? "",
      url: item.shareURL ?? item.detailsweb ?? "",
    }));
}

/** The MP4 of a search result, https, in the preferred quality; `null` if it has none. */
function mp4(streams = {}) {
  for (const quality of QUALITIES) {
    const url = String(streams[quality] ?? "").replace(/^http:/, "https:");
    if (url.startsWith("https://") && url.includes(".mp4")) return url;
  }
  return null;
}

/** The newest "tagesschau in 100 Sekunden" as `{ title, date, url }` (url is an MP4). It comes several times a day. */
export async function latest100s() {
  const data = await get("/search/?searchText=100%20sekunden&pageSize=10");
  const found = (data.searchResults ?? [])
    .filter((r) => r.type === "video" && r.title === TITLE_100S && mp4(r.streams))
    .sort((a, b) => Date.parse(b.date) - Date.parse(a.date))[0];
  if (!found) throw new Error(`no "${TITLE_100S}" found on tagesschau.de`);
  return { title: found.title, date: found.date, url: mp4(found.streams) };
}

/**
 * Shows the newest "tagesschau in 100 Sekunden" as a video on the voice device (`device`: its
 * name, default the conversation's). The device's `talk.media_hosts` must list the video's host;
 * `device.show` says so if it does not. Returns `{ date, time }`, e.g. "2026-11-30T21:56:33+01:00" and "21:56".
 */
export async function play100s({ device: name } = {}) {
  const video = await latest100s();
  device.show({
    id: WIDGET,
    html: `<h2>${esc(video.title)}</h2><video data-src="${esc(video.url)}" data-on-ended="close"></video><button data-action="close">Schließen</button>`,
    module: MODULE,
    on: { close: "close" },
    ...(name ? { device: name } : {}),
  });
  return { date: video.date, time: String(video.date).slice(11, 16) };
}

/** The "Schließen" button, and the end of the video: takes the video off the screen. */
export function close(_args, { id } = {}) {
  try {
    device.hide(id ?? WIDGET);
  } catch (_) {}
}
