import { plural, t } from "@lingui/core/macro";
import { useCallback, useEffect, useRef, useState } from "react";
import type { PreviewOffAir, PreviewWatcher } from "@/api/types";

/**
 * Who sees the preview while the switcher isn't streaming: a switcher setting
 * only its owner chooses (the organization's team for a client workspace),
 * since OBS can show what the streamer keeps to themselves. `managedBy` names
 * that organization. While live, everyone with access sees it.
 */
export function previewOffAirOptions(
  managedBy: string | null,
): { value: PreviewOffAir; label: string; description: string }[] {
  return [
    {
      value: "nobody",
      label: t`Nobody`,
      description: t`The preview shows only while the stream is live.`,
    },
    {
      value: "owners",
      label: managedBy ? t`Only ${managedBy}` : t`Only the owner`,
      description: managedBy
        ? t`${managedBy}’s team sees it off air too. Admins and operators see it only while live.`
        : t`The owner sees it off air too. Admins and operators see it only while live.`,
    },
    {
      value: "admins",
      label: managedBy ? t`${managedBy} and admins` : t`The owner and admins`,
      description: managedBy
        ? t`${managedBy}’s team and the workspace’s admins see it off air too. Operators see it only while live.`
        : t`The owner and admins see it off air too. Operators see it only while live.`,
    },
    {
      value: "everyone",
      label: t`Everyone in the workspace`,
      description: t`Admins and operators see it off air too.`,
    },
  ];
}

/** The names of who else is watching, leaving out the viewer (who knows). */
export function otherWatchers(watchers: PreviewWatcher[]): string[] {
  return watchers.filter((watcher) => !watcher.you).map((watcher) => watcher.name);
}

/** "Sam is watching", or "4 watching" for more; `null` when nobody else is. */
export function watchingLine(names: string[]): string | null {
  const [name] = names;
  if (name === undefined) return null;
  if (names.length === 1) return t`${name} is watching`;
  return plural(names.length, { one: "# watching", other: "# watching" });
}

/**
 * The Live page's OBS preview: stills of the scene on air, fetched at the rate
 * the viewer picks. Every frame is sent by the streamer's OBS computer, so rate,
 * size and quality trade smoothness for its upload (and the viewer's download).
 * Kept in this browser only.
 */
export interface PreviewSettings {
  /** `null`: the default for the layout (on for desktop, off on phones). */
  enabled: boolean | null;
  /** Frames per second. */
  fps: number;
  /** Width in pixels; the height follows OBS's aspect ratio. */
  width: number;
  /** JPEG quality, 1 to 100. */
  quality: number;
}

export const FPS_OPTIONS = [0.5, 1, 2, 5] as const;
export const WIDTH_OPTIONS = [320, 480, 640, 960, 1280] as const;
export const qualityOptions = () =>
  [
    { value: 30, label: t`Low` },
    { value: 60, label: t`Medium` },
    { value: 80, label: t`High` },
    { value: 95, label: t`Best` },
  ] as const;

export const DEFAULT_PREVIEW: PreviewSettings = { enabled: null, fps: 1, width: 640, quality: 60 };

const KEY = "noalbs-obs-preview";
const CHANGED = "noalbs-obs-preview-changed";

const oneOf = <T extends number>(options: readonly T[], value: unknown, fallback: T): T =>
  options.includes(value as T) ? (value as T) : fallback;

/** Reads stored settings, falling back to the defaults for anything missing or odd. */
export function parsePreview(raw: string | null): PreviewSettings {
  let value: Record<string, unknown> = {};
  try {
    const parsed: unknown = raw ? JSON.parse(raw) : {};
    if (typeof parsed === "object" && parsed !== null) value = parsed as Record<string, unknown>;
  } catch {
    // Malformed: defaults.
  }
  return {
    enabled: typeof value.enabled === "boolean" ? value.enabled : null,
    fps: oneOf(FPS_OPTIONS, value.fps, DEFAULT_PREVIEW.fps as 1),
    width: oneOf(WIDTH_OPTIONS, value.width, DEFAULT_PREVIEW.width as 640),
    quality: oneOf(
      qualityOptions().map((option) => option.value),
      value.quality,
      DEFAULT_PREVIEW.quality as 60,
    ),
  };
}

/** Whether the preview runs: the viewer's choice, else on for desktop only. */
export function previewOn(settings: PreviewSettings, desktop: boolean): boolean {
  return settings.enabled ?? desktop;
}

export function fpsLabel(fps: number): string {
  return fps < 1 ? t`1 every ${Math.round(1 / fps)} s` : `${fps} fps`;
}

/** Roughly what the preview costs at this frame size, in kbps. */
export function bandwidthKbps(frameBytes: number, fps: number): number {
  return Math.round((frameBytes * 8 * fps) / 1000);
}

export function formatBytes(bytes: number): string {
  return bytes < 1024 ? `${bytes} B` : `${Math.round(bytes / 1024)} KB`;
}

function read(): PreviewSettings {
  try {
    return parsePreview(localStorage.getItem(KEY));
  } catch {
    return DEFAULT_PREVIEW;
  }
}

export function usePreviewSettings() {
  const [settings, setSettings] = useState(read);
  const latest = useRef(settings);
  useEffect(() => {
    const receive = (next: PreviewSettings) => {
      latest.current = next;
      setSettings(next);
    };
    const changed = (event: Event) => receive((event as CustomEvent<PreviewSettings>).detail);
    const stored = (event: StorageEvent) => {
      if (event.key === KEY || event.key === null) receive(read());
    };
    window.addEventListener(CHANGED, changed);
    window.addEventListener("storage", stored);
    return () => {
      window.removeEventListener(CHANGED, changed);
      window.removeEventListener("storage", stored);
    };
  }, []);
  const update = useCallback((patch: Partial<PreviewSettings>) => {
    const next = { ...latest.current, ...patch };
    latest.current = next;
    setSettings(next);
    try {
      localStorage.setItem(KEY, JSON.stringify(next));
    } catch {
      // Storage can be unavailable (private mode); the choice then lasts this visit.
    }
    window.dispatchEvent(new CustomEvent(CHANGED, { detail: next }));
  }, []);
  return [settings, update] as const;
}
