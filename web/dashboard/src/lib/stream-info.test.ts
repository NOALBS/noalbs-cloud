import { describe, expect, it } from "vitest";
import {
  type Destination,
  failedStreamTargets,
  parseStreamTags,
  streamCategory,
  streamTargetIssue,
} from "./stream-info";

const twitch: Destination = {
  channel_id: "twitch",
  platform: "twitch",
  display_name: "Studio",
  configured: true,
  editing_enabled: true,
};

describe("stream info", () => {
  it("validates the same edit separately for each provider", () => {
    const fields = { tags: parseStreamTags("Cozy games, RPG, ") };
    expect(streamTargetIssue(twitch, fields, { channel_id: "twitch" })).toBe("twitch_tags");
    const youtube = { ...twitch, platform: "youtube" as const };
    const target = { channel_id: "youtube" };
    expect(streamTargetIssue(youtube, fields, target)).toBe("no_changes");
    expect(streamTargetIssue(youtube, { ...fields, title: "New title" }, target)).toBeUndefined();
    expect(streamTargetIssue(youtube, { tags: [] }, target)).toBe("no_changes");
    expect(streamTargetIssue(twitch, { tags: [] }, { channel_id: "twitch" })).toBeUndefined();
  });

  it("uses current category matches without overwriting explicit choices", () => {
    const options = [
      { id: "14", name: "Pets" },
      { id: "20", name: "Gaming" },
    ];
    expect(streamCategory("twitch", undefined, options, null, "pets")).toBe("14");
    expect(streamCategory("youtube", undefined, options, "20", "PET")).toBe("14");
    expect(streamCategory("youtube", undefined, options, null, "unmatched")).toBe("20");
    expect(streamCategory("youtube", undefined, options, "14", "unmatched")).toBe("14");
    expect(streamCategory("youtube", undefined, options, "14", "")).toBe("14");
    expect(streamCategory("youtube", null, options, "14", "")).toBeUndefined();
    expect(streamCategory("youtube", "29", options, "14", "pets")).toBe("29");
  });

  it("uses characters rather than UTF-8 bytes for a YouTube description", () => {
    const youtube: Destination = { ...twitch, platform: "youtube" };
    const target = { channel_id: youtube.channel_id };
    expect(streamTargetIssue(youtube, { description: "界".repeat(5000) }, target)).toBeUndefined();
    expect(streamTargetIssue(youtube, { description: "界".repeat(5001) }, target)).toBe(
      "description",
    );
  });

  it("retries only targets with a failed result", () => {
    expect(
      failedStreamTargets(
        [{ channel_id: "yes" }, { channel_id: "no" }, { channel_id: "not-sent" }],
        [
          { channel_id: "yes", status: "updated" },
          { channel_id: "no", status: "rate_limited" },
        ],
      ),
    ).toEqual([{ channel_id: "no" }]);
  });
});
