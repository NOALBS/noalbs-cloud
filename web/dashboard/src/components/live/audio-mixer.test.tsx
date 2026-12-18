import { i18n } from "@lingui/core";
import { I18nProvider } from "@lingui/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, vi } from "vitest";
import { obsAudioQuery } from "@/api/queries";
import type { ObsAudio } from "@/api/types";
import { AudioMixer } from "./audio-mixer";

vi.mock("@/hooks/use-document-visible", () => ({ useDocumentVisible: () => false }));

it("bounds the input lists in both mixer and customize modes without scrolling the header", () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal(
    "ResizeObserver",
    class {
      observe = vi.fn();
      unobserve = vi.fn();
    },
  );
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  const client = new QueryClient();
  const path = { workspace_id: "workspace", switcher_id: "switcher" };
  client.setQueryData<ObsAudio>(
    obsAudioQuery(path.workspace_id, path.switcher_id, "Live").queryKey,
    {
      scene: "Live",
      inputs: Array.from({ length: 20 }, (_, index) => ({
        name: `Input ${index + 1}`,
        muted: false,
        volume_db: 0,
        global: false,
      })),
    },
  );
  const expectScrollableList = (rowSelector: string) => {
    const list = host.querySelector(".max-h-96.overflow-y-auto");
    expect(list?.querySelectorAll(rowSelector)).toHaveLength(20);
    expect(list?.textContent).toContain("Input 20");
    expect(host.querySelector("h2")?.closest(".overflow-y-auto")).toBeNull();
  };
  try {
    act(() =>
      root.render(
        <I18nProvider i18n={i18n}>
          <QueryClientProvider client={client}>
            <AudioMixer path={path} scene="Live" obsConnected canControl />
          </QueryClientProvider>
        </I18nProvider>,
      ),
    );
    expectScrollableList('[role="slider"]');
    const customize = Array.from(host.querySelectorAll("button")).find((button) =>
      button.textContent?.includes("Customize"),
    );
    act(() => customize?.click());
    expectScrollableList("button[aria-pressed]");
  } finally {
    act(() => root.unmount());
    client.clear();
    host.remove();
    vi.unstubAllGlobals();
  }
});

it("lets operators switch between Program and Preview audio in Studio mode", () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal(
    "ResizeObserver",
    class {
      observe = vi.fn();
      unobserve = vi.fn();
    },
  );
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  const client = new QueryClient();
  const path = { workspace_id: "workspace", switcher_id: "switcher" };
  client.setQueryData<ObsAudio>(
    obsAudioQuery(path.workspace_id, path.switcher_id, "program-uuid").queryKey,
    {
      scene: "Main",
      inputs: [{ name: "Main Mic", muted: false, volume_db: 0, global: false }],
    },
  );
  client.setQueryData<ObsAudio>(
    obsAudioQuery(path.workspace_id, path.switcher_id, "preview-uuid", "preview-uuid").queryKey,
    {
      scene: "Starting Soon",
      inputs: [{ name: "Intro Music", muted: false, volume_db: -6, global: false }],
    },
  );
  const render = (props?: Partial<Parameters<typeof AudioMixer>[0]>) =>
    act(() =>
      root.render(
        <I18nProvider i18n={i18n}>
          <QueryClientProvider client={client}>
            <AudioMixer path={path} scene="program-uuid" obsConnected canControl {...props} />
          </QueryClientProvider>
        </I18nProvider>,
      ),
    );
  try {
    render();
    expect(host.querySelector('[aria-label="Scene audio"]')).toBeNull();
    expect(host.textContent).toContain("Main Mic");

    render({ studio: true, previewScene: null });
    const group = host.querySelector('[aria-label="Scene audio"]');
    expect(group).not.toBeNull();
    const previewButton = Array.from(group?.querySelectorAll("button") ?? []).find((button) =>
      button.textContent?.includes("Preview"),
    );
    expect(previewButton).toBeDefined();

    act(() => previewButton?.click());
    expect(host.textContent).toContain("Cue a scene in Preview to view or adjust its audio.");
    expect(host.textContent).not.toContain("Main Mic");

    render({
      studio: true,
      previewScene: { uuid: "preview-uuid", name: "Starting Soon" },
    });
    expect(host.textContent).toContain("Starting Soon");
    expect(host.textContent).toContain("Intro Music");
    expect(host.textContent).toContain(
      "Mute and volume apply to the input in OBS right away, including on scenes on air.",
    );
    expect(host.textContent).not.toContain("Main Mic");
  } finally {
    act(() => root.unmount());
    client.clear();
    host.remove();
    vi.unstubAllGlobals();
  }
});
