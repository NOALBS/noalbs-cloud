import { describe, expect, it } from "vitest";
import { bitrate } from "./aitum-card";

describe("Aitum output bitrate", () => {
  const start = {
    outputActive: true,
    outputReconnecting: false,
    outputBytes: 100_000,
    outputDuration: 1000,
  };
  const next = { ...start, outputBytes: 850_000, outputDuration: 2000 };

  it("uses differences in the same destination's output counters", () => {
    expect(bitrate(start, next)).toBe(6000);
  });

  it("does not display a bitrate after a stop, counter reset, or first sample", () => {
    expect(bitrate(undefined, next)).toBeUndefined();
    expect(bitrate(start, { ...next, outputActive: false })).toBeUndefined();
    expect(bitrate(next, start)).toBeUndefined();
  });
});
