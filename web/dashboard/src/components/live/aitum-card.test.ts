import { i18n } from "@lingui/core";
import { I18nProvider } from "@lingui/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { AitumCard, bitrate } from "./aitum-card";

it("labels the follow switch with its destination and explains when it starts and stops", () => {
  const queryClient = new QueryClient();
  queryClient.setQueryData(["aitum-destinations", "workspace", "switcher"], {
    version: "1.0.10",
    outputs: [{ name: "YouTube", enabled: true, active: true, vertical: false }],
  });
  const host = document.createElement("div");
  host.innerHTML = renderToStaticMarkup(
    createElement(
      I18nProvider,
      { i18n },
      createElement(
        QueryClientProvider,
        { client: queryClient },
        createElement(AitumCard, {
          path: { workspace_id: "workspace", switcher_id: "switcher" },
          connected: true,
          streaming: true,
          canControl: true,
          canManage: true,
        }),
      ),
    ),
  );
  const toggle = host.querySelector('[role="switch"]');
  expect(toggle?.getAttribute("aria-label")).toBe("Follow main stream: YouTube");
  expect(host.textContent).not.toContain("Follow main stream");
  const hint = toggle?.getAttribute("aria-describedby");
  expect(host.querySelector(`[id="${hint}"]`)?.textContent).toBe(
    "Turn on to start a destination with the main stream. When the main stream stops, all active destinations stop.",
  );
});

it("lists both supported plugins when OBS does not report an Aitum version", () => {
  const queryClient = new QueryClient();
  queryClient.setQueryData(["aitum-destinations", "workspace", "switcher"], {
    version: null,
    outputs: [],
  });
  const host = document.createElement("div");
  host.innerHTML = renderToStaticMarkup(
    createElement(
      I18nProvider,
      { i18n },
      createElement(
        QueryClientProvider,
        { client: queryClient },
        createElement(AitumCard, {
          path: { workspace_id: "workspace", switcher_id: "switcher" },
          connected: true,
          streaming: false,
          canControl: true,
          canManage: true,
        }),
      ),
    ),
  );
  expect(host.textContent).toContain(
    "This OBS needs Aitum Multistream 1.0.9 or newer, or Aitum Stream Suite.",
  );
});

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
