import { i18n } from "@lingui/core";
import { I18nProvider } from "@lingui/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, Suspense } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, expect, it, vi } from "vitest";
import { Route } from "@/routes/_app/$workspace/feeds";

vi.mock("@/hooks/use-workspace", () => ({
  useWorkspace: () => ({ workspace: { id: "workspace" }, actor: { role: "admin", staff: false } }),
}));

vi.mock("@/api/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/api/client")>()),
  api: {
    GET: async (path: string, options: { params: { path: { stream_server_id?: string } } }) => {
      const response = { ok: true };
      if (path.endsWith("/switchers"))
        return { response, data: [{ id: "studio", name: "Studio" }] };
      if (path.endsWith("/stream-servers")) {
        return { response, data: ["first", "second", "manual"].map((id) => ({ id, name: id })) };
      }
      const id = options.params.path.stream_server_id;
      return {
        response,
        data: id
          ? {
              name: id,
              stream_server_id: id,
              playback_url: id === "manual" ? null : `srt://${id}.example:9000`,
            }
          : [],
      };
    },
  },
}));

let cleanup: (() => void) | undefined;
afterEach(() => cleanup?.());

function select(label: string, value: string) {
  const input = document.querySelector<HTMLSelectElement>(`select[aria-label="${label}"]`);
  if (!input) throw new Error(`Missing ${label}`);
  input.value = value;
  act(() => input.dispatchEvent(new Event("change", { bubbles: true })));
}

function playbackInput() {
  return document.querySelector<HTMLInputElement>("input#feed-playback");
}

async function revealSuggestion() {
  await vi.waitFor(() => expect(document.querySelector("button#feed-playback")).not.toBeNull());
  expect(playbackInput()).toBeNull();
  act(() => document.querySelector<HTMLButtonElement>("button#feed-playback")?.click());
}

it("replaces untouched playback suggestions but keeps a manually entered URL", async () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  const client = new QueryClient();
  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  cleanup = () => {
    act(() => root.unmount());
    client.clear();
    host.remove();
    vi.unstubAllGlobals();
  };
  const Page = Route.options.component;
  if (!Page) throw new Error("Missing Feeds component");
  await act(() =>
    root.render(
      <I18nProvider i18n={i18n}>
        <QueryClientProvider client={client}>
          <Suspense>
            <Page />
          </Suspense>
        </QueryClientProvider>
      </I18nProvider>,
    ),
  );
  const add = await vi.waitFor(() => {
    const button = Array.from(host.querySelectorAll("button")).find(
      (button) => button.textContent === "Add feed",
    );
    if (!button) throw new Error("Missing Add feed");
    return button;
  });
  await act(() => add.click());
  await vi.waitFor(() => expect(document.querySelector('option[value="studio"]')).not.toBeNull());
  select("Switcher", "studio");
  await vi.waitFor(() => expect(document.querySelector('option[value="first"]')).not.toBeNull());
  select("Stream server", "first");
  await revealSuggestion();
  await vi.waitFor(() => expect(playbackInput()?.value).toBe("srt://first.example:9000"));
  select("Stream server", "second");
  await revealSuggestion();
  await vi.waitFor(() => expect(playbackInput()?.value).toBe("srt://second.example:9000"));
  select("Stream server", "manual");
  await vi.waitFor(() => expect(playbackInput()?.value).toBe(""));

  const input = playbackInput();
  if (!input) throw new Error("Missing playback URL");
  const manual = "srt://custom.example:9000";
  act(() => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set?.call(input, manual);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
  select("Stream server", "first");
  await vi.waitFor(() =>
    expect(
      document.querySelector<HTMLSelectElement>('select[aria-label="Stream server"]')?.value,
    ).toBe("first"),
  );
  expect(playbackInput()?.value).toBe(manual);
});
