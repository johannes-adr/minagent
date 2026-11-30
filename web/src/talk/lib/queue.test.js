import { describe, expect, it } from "vitest";
import { PlaybackQueue } from "./queue.js";

const block = (...v) => Int16Array.from(v);
const out = (n) => new Float32Array(n);

describe("PlaybackQueue", () => {
  it("is silent while empty", () => {
    const q = new PlaybackQueue(0);
    const o = out(4).fill(1);
    expect(q.read(o)).toBe("silence");
    expect(Array.from(o)).toEqual([0, 0, 0, 0]);
  });

  it("plays chunks one after the other without a gap, whatever the block size", () => {
    const q = new PlaybackQueue(0);
    q.push(block(16384, 16384, 16384));
    q.push(block(-16384, -16384));
    const a = out(2), b = out(2), c = out(2);
    expect(q.read(a)).toBe("playing");
    expect(q.read(b)).toBe("playing");
    expect(q.read(c)).toBe("drained");
    expect([...a, ...b, ...c]).toEqual([0.5, 0.5, 0.5, -0.5, -0.5, 0]);
  });

  it("waits for the prebuffer, unless the sentence was flushed", () => {
    const q = new PlaybackQueue(4);
    q.push(block(1, 2));
    expect(q.read(out(2))).toBe("silence");
    q.push(block(3, 4));
    expect(q.read(out(2))).toBe("playing");

    const short = new PlaybackQueue(100);
    short.push(block(1, 2));
    expect(short.read(out(2))).toBe("silence");
    short.flush();
    expect(short.read(out(2))).toBe("drained");
  });

  it("rebuffers after running dry", () => {
    const q = new PlaybackQueue(3);
    q.push(block(1, 2, 3));
    expect(q.read(out(3))).toBe("drained");
    q.push(block(4));
    expect(q.read(out(1))).toBe("silence");
  });

  it("clear drops everything and resets the count", () => {
    const q = new PlaybackQueue(0);
    q.push(block(1, 2, 3));
    expect(q.received).toBe(3);
    q.read(out(1));
    q.clear();
    expect(q.received).toBe(0);
    expect(q.read(out(2))).toBe("silence");
  });
});
