import type { components } from "@/api/schema";

type Schema = components["schemas"];
export type Destination = Schema["Capability"];
export type StreamFields = Schema["Fields"];
export type StreamTarget = Schema["Target"];
export type StreamOutcome = Schema["Outcome"];
export type StreamCategories = Schema["PresetCategories"];

export const streamInfoPath = "/workspaces/{workspace_id}/switchers/{switcher_id}/stream-info";
export const streamInfoPresetsPath = `${streamInfoPath}/presets` as const;
export const streamInfoBroadcastsPath = `${streamInfoPath}/{channel_id}/broadcasts` as const;

export function streamInfoConnectUrl(
  workspaceId: string,
  switcherId: string,
  channelId: string,
  returnTo: string,
) {
  return `/api/workspaces/${workspaceId}/switchers/${switcherId}/stream-info/${channelId}/connect?redirect=${encodeURIComponent(returnTo)}`;
}

export function parseStreamTags(value: string): string[] {
  return value
    .split(",")
    .map((tag) => tag.trim())
    .filter(Boolean);
}

export function streamTargetIssue(
  destination: Destination,
  fields: StreamFields,
  target: StreamTarget,
) {
  if (!destination.configured) return "not_configured";
  if (!destination.editing_enabled) return "needs_consent";
  const { platform } = destination;
  const { title, tags, description, twitch } = fields;
  const length = (value: string) => [...value].length;
  if (
    title != null &&
    (!title.trim() ||
      (platform === "twitch" && length(title) > 140) ||
      (platform === "youtube" && (length(title) > 100 || /[<>]/.test(title))))
  )
    return "title";
  if (tags?.length) {
    if (
      platform === "twitch" &&
      (tags.length > 10 || tags.some((tag) => length(tag) > 25 || !/^[\p{L}\p{N}]+$/u.test(tag)))
    )
      return "twitch_tags";
    if (platform === "kick" && tags.length > 10) return "kick_tags";
    if (
      platform === "youtube" &&
      (tags.some((tag) => length(tag) > 100) ||
        tags.reduce((n, tag) => n + length(tag) + (tag.includes(" ") ? 2 : 0), tags.length - 1) >
          500)
    )
      return "youtube_tags";
  }
  if (
    platform === "youtube" &&
    description != null &&
    (length(description) > 5000 || /[<>]/.test(description))
  )
    return "description";
  if (
    platform === "twitch" &&
    twitch?.broadcaster_language &&
    !/^(?:[a-z]{2}|other)$/.test(twitch.broadcaster_language)
  )
    return "language";
  if (
    title == null &&
    tags == null &&
    !target.category_id &&
    !(platform === "youtube" && description != null) &&
    !(
      platform === "twitch" &&
      (twitch?.broadcaster_language ||
        twitch?.content_classification_labels?.length ||
        twitch?.is_branded_content != null)
    )
  )
    return "no_changes";
  return undefined;
}

export function failedStreamTargets(targets: StreamTarget[], outcomes: StreamOutcome[]) {
  const failures = new Set(
    outcomes.filter((row) => row.status !== "updated").map((row) => row.channel_id),
  );
  return targets.filter((target) => failures.has(target.channel_id));
}

export function streamCategory(
  platform: Destination["platform"],
  override: string | null | undefined,
  matches: Schema["Category"][],
  lastYoutube: string | null,
  query: string,
) {
  if (override !== undefined) return override || undefined;
  if (platform === "youtube") {
    const search = query.toLowerCase();
    return (
      (search ? matches.find(({ name }) => name.toLowerCase().includes(search))?.id : undefined) ??
      matches.find(({ id }) => id === lastYoutube)?.id ??
      matches.find(({ id }) => id === "20")?.id
    );
  }
  return query ? matches[0]?.id : undefined;
}
