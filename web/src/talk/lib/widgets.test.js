import { describe, expect, it } from "vitest";
import { clockText, countdownText, dayText, mediaAllowed, parseTime, sanitize, tick } from "./widgets.js";

describe("sanitize", () => {
  it("keeps the simple markup of a widget", () => {
    const html = '<h2>Nudeln</h2><p><time data-countdown="2026-12-01T07:00:00.000Z"></time></p><button data-action="stop">Stopp</button>';
    expect(sanitize(html)).toBe(html);
    expect(sanitize('<ul><li><strong>a</strong> <em>b</em><br>c</li></ul><span>x</span><div>y</div>')).toBe(
      "<ul><li><strong>a</strong> <em>b</em><br>c</li></ul><span>x</span><div>y</div>",
    );
    expect(sanitize('<time data-clock="1764576000000" datetime="2026-12-01T07:00:00+01:00"></time>')).toBe(
      '<time data-clock="1764576000000" datetime="2026-12-01T07:00:00+01:00"></time>',
    );
  });

  it("drops scripts, styles, handlers, links and unknown tags", () => {
    expect(sanitize("<p>a</p><script>alert(1)</script><p>b</p>")).toBe("<p>a</p><p>b</p>");
    expect(sanitize("<style>p{color:red}</style>x")).toBe("x");
    expect(sanitize('<p onclick="x()" style="color:red" class="c" id="i">a</p>')).toBe("<p>a</p>");
    expect(sanitize('<button onclick="x()" data-action="go" formaction="//evil">a</button>')).toBe('<button data-action="go">a</button>');
    expect(sanitize('<a href="javascript:alert(1)">link</a><img src=x onerror=alert(1)><iframe src="//x"></iframe>')).toBe("link");
    expect(sanitize("<SCRIPT>alert(1)</SCRIPT >z<ScRiPt src=x></ScRiPt>")).toBe("z");
    expect(sanitize("<svg><script>x</script></svg>ok")).toBe("ok");
    expect(sanitize("a<!-- <script>x</script> -->b")).toBe("ab");
  });

  it("only lets harmless attribute values through", () => {
    expect(sanitize('<time data-countdown="javascript:alert(1)"></time>')).toBe("<time></time>");
    expect(sanitize('<time data-countdown="x&quot;onload=y"></time>')).toBe("<time></time>");
    expect(sanitize('<button data-action="a b">x</button>')).toBe("<button>x</button>");
    expect(sanitize("<button data-action='stop'>x</button>")).toBe('<button data-action="stop">x</button>');
    // An attribute that belongs to another tag does not stay.
    expect(sanitize('<p data-action="stop" data-countdown="1">x</p>')).toBe("<p>x</p>");
  });

  it("always gives balanced, escaped output", () => {
    expect(sanitize("<div><p>open")).toBe("<div><p>open</p></div>");
    expect(sanitize("a</p></div>b")).toBe("ab");
    expect(sanitize("<div><span>a</div>b")).toBe("<div><span>a</span></div>b");
    expect(sanitize("1 < 2 > 0")).toBe("1 &lt; 2 &gt; 0");
    expect(sanitize('<p>"quoted" &amp; fine</p>')).toBe('<p>"quoted" &amp; fine</p>');
    expect(sanitize("<<p>x</p>")).toBe("&lt;<p>x</p>");
    expect(sanitize(null)).toBe("");
  });
});

describe("media", () => {
  const hosts = ["cdn.example"];
  const video = (src, extra = "") => `<video data-src="${src}"${extra}></video>`;

  it("keeps video and audio only for https URLs on an allowed host", () => {
    const ok = video("https://cdn.example/a/b.mp4?x=1", ' data-on-ended="close"');
    expect(sanitize(ok, { mediaHosts: hosts })).toBe(ok);
    expect(sanitize('<audio data-src="https://CDN.example:8443/a.mp3"></audio>', { mediaHosts: hosts })).toBe('<audio data-src="https://CDN.example:8443/a.mp3"></audio>');
    expect(sanitize(`<h2>x</h2>${ok}<button data-action="close">Zu</button>`, { mediaHosts: hosts })).toBe(`<h2>x</h2>${ok}<button data-action="close">Zu</button>`);
  });

  it("drops media on other hosts, other schemes, without a source or without any allowed host", () => {
    for (const src of ["https://evil.example/a.mp4", "http://cdn.example/a.mp4", "//cdn.example/a.mp4", "javascript:alert(1)", "https://cdn.example@evil.example/a.mp4", "https://evil.example\\@cdn.example/", "https://cdn.example.evil.example/a.mp4", "data:video/mp4;base64,AAAA", "cdn.example/a.mp4"]) {
      expect(sanitize(`<p>a</p>${video(src)}<p>b</p>`, { mediaHosts: hosts }), src).toBe("<p>a</p><p>b</p>");
    }
    expect(sanitize("<video></video>x", { mediaHosts: hosts })).toBe("x");
    expect(sanitize(video("https://cdn.example/a.mp4"))).toBe("");
    expect(sanitize(video("https://cdn.example/a.mp4"), { mediaHosts: [] })).toBe("");
    // The content of a dropped tag goes with the tag's markup, not its text.
    expect(sanitize('<video data-src="https://evil.example/a.mp4"><source src="https://evil.example/b.mp4">sorry</video>', { mediaHosts: hosts })).toBe("sorry");
  });

  it("turns an image from an allowed host into <img src>, and drops any other", () => {
    expect(sanitize('<p>a</p><img data-src="https://cdn.example/p/1.jpg" src="https://evil.example/x.png" onerror="x()" alt="y"><p>b</p>', { mediaHosts: hosts }))
      .toBe('<p>a</p><img src="https://cdn.example/p/1.jpg" alt=""><p>b</p>');
    expect(sanitize('<img data-src="https://cdn.example/1.jpg"/></img>', { mediaHosts: hosts })).toBe('<img src="https://cdn.example/1.jpg" alt="">');
    for (const src of ["https://evil.example/1.jpg", "http://cdn.example/1.jpg", "data:image/png;base64,AAAA", "javascript:alert(1)"]) {
      expect(sanitize(`<img data-src="${src}">x`, { mediaHosts: hosts }), src).toBe("x");
    }
    expect(sanitize('<img src="https://cdn.example/1.jpg">x', { mediaHosts: hosts })).toBe("x");
  });

  it("allows nothing else on media: no src, controls, poster or handlers", () => {
    const html = '<video src="https://cdn.example/a.mp4" data-src="https://cdn.example/a.mp4" autoplay controls poster="https://evil.example/p.png" onerror="x()" data-on-ended="a b"></video>';
    expect(sanitize(html, { mediaHosts: hosts })).toBe('<video data-src="https://cdn.example/a.mp4"></video>');
    // data-src and data-on-ended mean nothing on other tags.
    expect(sanitize('<p data-src="https://cdn.example/a.mp4" data-on-ended="x">t</p>', { mediaHosts: hosts })).toBe("<p>t</p>");
  });

  it("checks hosts the way the server does", () => {
    expect(mediaAllowed("https://cdn.example/x", hosts)).toBe(true);
    expect(mediaAllowed("https://cdn.example", [])).toBe(false);
    expect(mediaAllowed("https://user:pw@cdn.example/x", hosts)).toBe(false);
    expect(mediaAllowed("https://cdn.example/x y", hosts)).toBe(false);
  });
});

describe("times", () => {
  it("reads ISO times and epoch milliseconds", () => {
    expect(parseTime("2026-12-01T07:00:00Z")).toBe(Date.UTC(2026, 11, 1, 7));
    expect(parseTime("1764576000000")).toBe(1764576000000);
    expect(parseTime("1764576000")).toBe(1764576000000);
    expect(parseTime("soon")).toBeNull();
    expect(parseTime("")).toBeNull();
  });

  it("counts down as mm:ss and h:mm:ss, and stops at zero", () => {
    expect(countdownText(10_000, 0)).toBe("00:10");
    expect(countdownText(600_000, 0)).toBe("10:00");
    expect(countdownText(3_725_000, 0)).toBe("1:02:05");
    expect(countdownText(1_001, 0)).toBe("00:02"); // rounds up: it is not over until it is
    expect(countdownText(0, 5_000)).toBe("00:00");
  });

  it("shows a clock time, with the weekday when it is not today", () => {
    const now = new Date(2026, 11, 1, 6, 0).getTime();
    expect(clockText(new Date(2026, 11, 1, 7, 5).getTime(), now, "en")).toBe("07:05");
    expect(clockText(new Date(2026, 11, 2, 7, 5).getTime(), now, "en")).toBe("Wed 07:05");
    const day = (d) => dayText(new Date(2026, 11, d).getTime(), now, "de");
    expect([day(1), day(2), day(4), day(20)]).toEqual(["Heute", "Morgen", "Freitag", "20. Dez."]);
  });

  it("writes the texts into the elements of a widget, corrected by the server's clock", () => {
    const element = (attribute, value) => ({
      text: "",
      getAttribute: (name) => (name === attribute ? value : null),
      set textContent(t) { this.text = t; },
    });
    const countdown = element("data-countdown", "1764576010000");
    const clock = element("data-clock", String(new Date(2026, 11, 1, 7, 0).getTime()));
    const root = {
      querySelectorAll: (selector) => (selector === "time[data-countdown]" ? [countdown] : selector === "time[data-clock]" ? [clock] : []),
    };
    // The page's clock is 4 s behind the server's.
    tick(root, 4000, 1764576000000 - 4000);
    expect(countdown.text).toBe("00:10");
    expect(clock.text).toMatch(/^(\w+ )?07:00$/);
  });
});
