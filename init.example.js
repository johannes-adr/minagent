// Your own start-up script for the voice devices. Copy it to `init.js` (next to settings.json;
// scripts of the model can't change it there, and git ignores it) and adapt it.
//
// Whenever a device connects (the /talk page loads or reconnects), `ready` is called; nobody is
// asked and the model is not involved. It may use `device`, `schedule`, `fs`, `fetch` and
// `skill:` imports like a skill, with the hosts of `javascript.allowed_hosts` (writes included).
// Jobs and widgets it creates keep these rights. Errors end up in the server's log.
//
// This example sets up two things:
// - A picture frame: while the file `work/.icloudalbum` holds the link of a public iCloud album,
//   the screen shows a random photo of it, another one every minute. Needs the album's host
//   (e.g. "p108-sharedstreams.icloud.com") in javascript.allowed_hosts and
//   "cvws.icloud-content.com" in talk.media_hosts.
// - "Demnächst": the next appointments of the iCloud calendars with the coming reminders. Needs
//   the secret AGENT_SECRET_ICLOUD and its two hosts in javascript.allowed_hosts (see the skill
//   icloud-calendar). Without the secret only the reminders are shown.
import { startFrame, stopFrame } from "skill:icloud-album/scripts/album.js";
import { showAgenda } from "skill:icloud-calendar/scripts/calendar.js";
import { drawUpcoming } from "skill:reminders/scripts/reminders.js";

const ALBUM_FILE = ".icloudalbum";

export async function ready(_, { device }) {
  const problems = [];
  // What is known already goes on the screen at once (after a restart the page has nothing):
  // the reminders and the appointments of the last refresh, the last photo. Fetching anew from
  // iCloud takes seconds and comes after.
  drawUpcoming();
  try {
    if (fs.exists(ALBUM_FILE) && fs.readText(ALBUM_FILE).trim()) await startFrame({ file: ALBUM_FILE, every: 60, device });
    else stopFrame();
  } catch (error) {
    problems.push(`picture frame: ${error.message}`);
  }
  try {
    await showAgenda({ days: 2, limit: 4, device });
  } catch (error) {
    problems.push(`calendar: ${error.message}`);
  }
  if (problems.length) throw new Error(problems.join("; "));
}
