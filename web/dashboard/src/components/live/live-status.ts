import type { SwitcherStatus } from "@/api/types";
import type { Point } from "@/live/reducer";
import { isStale } from "@/live/reducer";

export function streamState(status: SwitcherStatus | null | undefined, now = Date.now()) {
  if (
    !status?.obs_connected ||
    !status.browser_source ||
    !Number.isFinite(Date.parse(status.updated_at)) ||
    isStale(status, now)
  )
    return "unknown";
  return status.streaming ? "live" : "idle";
}

export function hasBitrateReading(sample: Point | undefined, now: number): sample is Point {
  if (
    !sample ||
    !Number.isFinite(sample.at) ||
    now - sample.at > 45_000 ||
    !Number.isFinite(sample.bitrate)
  )
    return false;
  const noReading =
    sample.state === "offline" && sample.bitrate === 0 && !Number.isFinite(sample.rtt);
  return !noReading;
}
