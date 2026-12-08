import { i18n } from "@lingui/core";
import { I18nProvider } from "@lingui/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, Suspense } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, expect, it, vi } from "vitest";
import type { StreamServer } from "@/api/types";
import { Route } from "@/routes/_app/$workspace/s/$switcher/servers";

const { get, patch, put } = vi.hoisted(() => ({
  get: vi.fn<(path: string) => Promise<unknown>>(),
  patch: vi.fn(async (_path: string, _options: unknown) => ({ response: { ok: true } })),
  put: vi.fn(async (_path: string, _options: unknown) => ({ response: { ok: true } })),
}));

vi.mock("@/api/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/api/client")>()),
  api: { GET: get, PATCH: patch, PUT: put },
}));

vi.mock("@/hooks/use-switcher", () => ({
  useSwitcher: () => ({
    workspace: { id: "workspace", url_slug: "workspace" },
    switcher: { id: "studio" },
    actor: { role: "admin", staff: false },
    canManage: true,
    path: { workspace_id: "workspace", switcher_id: "studio" },
  }),
}));
vi.mock("@/hooks/use-media-query", () => ({ DESKTOP: "", useMediaQuery: () => true }));
vi.mock("@/live/use-switcher-live", () => ({
  useSwitcherLive: () => ({ status: null }),
}));
vi.mock("@tanstack/react-router", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@tanstack/react-router")>()),
  Link: ({ children }: { children: React.ReactNode }) => <span>{children}</span>,
}));

const props = {
  id: "server",
  name: "Camera",
  kind: "sls",
  priority: 0,
  enabled: false,
  overrides: { live: null, low: null, offline: null },
} satisfies StreamServer;

const linkedServer = {
  ...props,
  shared_from_feed_id: "received-feed",
  stats_url: null,
  details: null,
} satisfies StreamServer;

let cleanup: (() => void) | undefined;
afterEach(() => {
  cleanup?.();
  cleanup = undefined;
  vi.clearAllMocks();
  vi.unstubAllGlobals();
});

async function renderServers(server: StreamServer, connected: boolean) {
  get.mockImplementation(async (path) => {
    if (path.endsWith("/obs/scenes")) {
      return connected
        ? { response: { ok: true }, data: { scenes: [{ name: "Camera live", uuid: "scene" }] } }
        : { response: { ok: false, status: 503 }, error: { error: { code: "obs_offline" } } };
    }
    return {
      response: { ok: true },
      data: path.endsWith("/stream-servers")
        ? [server]
        : path.endsWith("/plan")
          ? { plan: { max_stream_servers: 10 } }
          : [],
    };
  });
  i18n.loadAndActivate({ locale: "en", messages: {} });
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal(
    "ResizeObserver",
    class {
      observe() {}
      unobserve() {}
      disconnect() {}
    },
  );
  const scrollIntoView = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "scrollIntoView");
  Object.defineProperty(HTMLElement.prototype, "scrollIntoView", {
    configurable: true,
    value: vi.fn(),
  });
  const queryClient = new QueryClient();
  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  cleanup = () => {
    act(() => root.unmount());
    queryClient.clear();
    host.remove();
    if (scrollIntoView) {
      Object.defineProperty(HTMLElement.prototype, "scrollIntoView", scrollIntoView);
    } else {
      Reflect.deleteProperty(HTMLElement.prototype, "scrollIntoView");
    }
  };
  const Page = Route.options.component;
  if (!Page) throw new Error("Missing Stream servers page");
  await Page.preload?.();
  await act(() =>
    root.render(
      <I18nProvider i18n={i18n}>
        <QueryClientProvider client={queryClient}>
          <Suspense>
            <Page />
          </Suspense>
        </QueryClientProvider>
      </I18nProvider>,
    ),
  );
  return host;
}

it("saves the recipient's scene overrides without editing the linked connection", async () => {
  const host = await renderServers(linkedServer, true);
  const picker = await vi.waitFor(() => {
    const button = host.querySelector<HTMLButtonElement>('[aria-label="Scene for LIVE override"]');
    if (!button || button.disabled) throw new Error("Missing enabled LIVE scene picker");
    return button;
  });
  await act(() => {
    picker.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true }));
  });
  const option = Array.from(document.querySelectorAll('[role="option"]')).find(
    (item) => item.textContent === "Camera live",
  );
  if (!option) throw new Error("Missing recipient OBS scene");
  await act(() => {
    option.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
  });
  expect(host.querySelector("#server-editor-url")).toBeNull();
  const save = host.querySelector<HTMLButtonElement>('button[type="submit"]');
  expect(save?.disabled).toBe(false);
  await act(() => save?.click());
  await vi.waitFor(() => {
    expect(patch).toHaveBeenCalledWith(
      expect.any(String),
      expect.objectContaining({
        body: { name: "Camera" },
      }),
    );
    expect(put).toHaveBeenCalledWith(
      "/workspaces/{workspace_id}/switchers/{switcher_id}/stream-servers/{stream_server_id}/overrides",
      {
        params: {
          path: { workspace_id: "workspace", switcher_id: "studio", stream_server_id: "server" },
        },
        body: { live: "scene", low: null, offline: null },
      },
    );
  });
});

it.each([linkedServer, { ...props, stats_url: "https://stats.example" }])(
  "disables the scene picker without OBS: $shared_from_feed_id",
  async (server) => {
    const host = await renderServers(server, false);
    await vi.waitFor(() => {
      expect(host.textContent).toContain("Connect OBS to choose scenes for this server.");
      expect(
        host.querySelector<HTMLButtonElement>('[aria-label="Scene for LIVE override"]')?.disabled,
      ).toBe(true);
    });
  },
);
