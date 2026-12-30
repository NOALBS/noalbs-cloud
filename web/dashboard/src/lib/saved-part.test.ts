import { describe, expect, it } from "vitest";
import type { Scenes, Switcher, Triggers } from "@/api/types";
import { savedPart } from "./saved-part";

describe("savedPart", () => {
  const scenes: Scenes = { live: "Live", low: null };
  const triggers: Triggers = { low: 800, rtt: null };

  it("keeps a response that is already the saved part", () => {
    expect(savedPart(scenes, "scenes")).toBe(scenes);
    expect(savedPart(triggers, "triggers")).toBe(triggers);
  });

  it("takes the part out of a whole switcher", () => {
    const switcher = { scenes, triggers } as Switcher;
    expect(savedPart(switcher as unknown as Scenes, "scenes")).toBe(scenes);
    expect(savedPart(switcher as unknown as Triggers, "triggers")).toBe(triggers);
  });
});
