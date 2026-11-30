import { describe, expect, it } from "vitest";
import { defaults, load, sanitize, save } from "./settings.js";

const memory = (initial = {}) => {
  const data = { ...initial };
  return { getItem: (k) => data[k] ?? null, setItem: (k, v) => (data[k] = v), data };
};

describe("settings", () => {
  it("has hey_jarvis as the default model", () => {
    expect(defaults().model).toBe("hey_jarvis");
    expect(load(memory()).token).toBe("");
  });

  it("keeps what was saved, trims the token and ignores bad values", () => {
    const storage = memory();
    expect(save({ token: "  abc ", model: "alexa", threshold: 0.7, bargeIn: false }, storage)).toBe(true);
    expect(load(storage)).toEqual({ v: 2, token: "abc", model: "alexa", threshold: 0.7, bargeIn: false });
    save({ ...load(storage), bargeIn: true }, storage);
    expect(load(storage).bargeIn).toBe(true);
    expect(sanitize({ model: "nope", threshold: "x" })).toEqual(defaults());
    expect(sanitize({ threshold: 5 }).threshold).toBe(0.95);
  });

  it("turns off barge-in saved by the old version, where it was the default", () => {
    const old = memory({ talk: JSON.stringify({ token: "abc", model: "alexa", threshold: 0.6, bargeIn: true }) });
    expect(load(old)).toEqual({ v: 2, token: "abc", model: "alexa", threshold: 0.6, bargeIn: false });
    expect(defaults().bargeIn).toBe(false);
  });

  it("survives broken or missing storage", () => {
    expect(load(memory({ talk: "{not json" }))).toEqual(defaults());
    const throwing = { getItem() { throw new Error("blocked"); }, setItem() { throw new Error("blocked"); } };
    expect(load(throwing)).toEqual(defaults());
    expect(save({ token: "x" }, throwing)).toBe(false);
  });
});
