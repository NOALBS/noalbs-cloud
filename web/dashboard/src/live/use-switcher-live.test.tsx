import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, useLayoutEffect } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, vi } from "vitest";
import type { StatsSample, SwitcherEvent } from "@/api/types";
import { initialLiveState, type LiveState } from "./reducer";
import { useSwitcherLive } from "./use-switcher-live";

const at = "2026-09-24T12:00:00Z";
const event = (id: string): SwitcherEvent => ({
  id,
  created_at: at,
  kind: "stream_started",
  data: {},
});
const sample: StatsSample = {
  at,
  servers: [{ server_id: "camera", bitrate: 6000, state: "live" }],
};
const original = { workspaceId: "original-workspace", switcherId: "original-switcher" };

function Probe({
  workspaceId,
  switcherId,
  committed,
}: typeof original & { committed: LiveState[] }) {
  const live = useSwitcherLive(workspaceId, switcherId);
  useLayoutEffect(() => {
    committed.push(live);
  }, [committed, live]);
  return null;
}

it.each([
  { workspaceId: "other-workspace", switcherId: "original-switcher" },
  { workspaceId: "original-workspace", switcherId: "other-switcher" },
])("resets the live feed when navigating to $workspaceId/$switcherId", (next) => {
  const sources: MockEventSource[] = [];
  class MockEventSource extends EventTarget {
    onerror: (() => void) | null = null;
    close = vi.fn();

    constructor(readonly url: string) {
      super();
      sources.push(this);
    }

    send(type: string, data: unknown) {
      this.dispatchEvent(new MessageEvent(type, { data: JSON.stringify(data) }));
    }
  }

  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("EventSource", MockEventSource);
  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  const queryClient = new QueryClient();
  const committed: LiveState[] = [];

  function render(ids: typeof original) {
    act(() =>
      root.render(
        <QueryClientProvider client={queryClient}>
          <Probe {...ids} committed={committed} />
        </QueryClientProvider>,
      ),
    );
  }

  try {
    render(original);
    expect(committed.at(-1)).toEqual(initialLiveState);
    const [previous] = sources;
    if (!previous) throw new Error("Missing original EventSource");
    act(() => {
      previous.send("event", event("previous"));
      previous.send("stats", sample);
      previous.send("status", null);
      previous.onerror?.();
    });
    render(original);
    expect(sources).toHaveLength(1);
    expect(committed.at(-1)).toMatchObject({
      connection: "reconnecting",
      status: null,
      events: [event("previous")],
      history: { camera: [{ at: Date.parse(at), bitrate: 6000 }] },
    });

    const commitsBeforeSwitch = committed.length;
    render(next);
    expect(committed.slice(commitsBeforeSwitch)).toEqual([initialLiveState]);
    expect(previous.close).toHaveBeenCalledOnce();
    const [, current] = sources;
    if (!current) throw new Error("Missing new EventSource");
    expect(current.url).toBe(
      `/api/workspaces/${next.workspaceId}/switchers/${next.switcherId}/live`,
    );
    act(() => {
      previous.send("event", event("late"));
      current.send("event", event("current"));
    });
    expect(committed.at(-1)?.events).toEqual([event("current")]);
  } finally {
    act(() => root.unmount());
    host.remove();
    vi.unstubAllGlobals();
  }
});
