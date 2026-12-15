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
