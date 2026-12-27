import { i18n } from "@lingui/core";
import { I18nProvider } from "@lingui/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, Suspense } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, expect, it, vi } from "vitest";
import type { StreamServer } from "@/api/types";
import { Route } from "@/routes/_app/$workspace/s/$switcher/servers";

const { get, patch, post, put } = vi.hoisted(() => ({
  get: vi.fn<(path: string, options?: unknown) => Promise<unknown>>(),
  patch: vi.fn(async (_path: string, _options: unknown) => ({ response: { ok: true } })),
  post: vi.fn<(path: string, options: unknown) => Promise<unknown>>(),
  put: vi.fn(async (_path: string, _options: unknown) => ({ response: { ok: true } })),
}));

vi.mock("@/api/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/api/client")>()),
  api: { GET: get, PATCH: patch, POST: post, PUT: put },
}));

vi.mock("@/hooks/use-switcher", () => ({
  useSwitcher: () => ({
    workspace: { id: "workspace", url_slug: "workspace" },
    switcher: { id: "studio", name: "Studio" },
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

async function renderServers(servers: StreamServer[], connected: boolean) {
  get.mockImplementation(async (path) => {
    if (path.includes("/feeds/adopt/")) {
      return {
        response: { ok: true },
        data: {
          stream_server_id: "new-server",
          name: "New camera",
          playback_url: "srt://playback.example:5000?streamid=camera",
        },
      };
    }
    if (path.endsWith("/obs/scenes")) {
      return connected
        ? { response: { ok: true }, data: { scenes: [{ name: "Camera live", uuid: "scene" }] } }
        : { response: { ok: false, status: 503 }, error: { error: { code: "obs_offline" } } };
    }
    if (path.endsWith("/switchers")) {
      return { response: { ok: true }, data: [{ id: "studio", name: "Studio" }] };
    }
    if (path.endsWith("/stream-servers")) {
      return { response: { ok: true }, data: [...servers] };
    }
    return {
      response: { ok: true },
      data: path.endsWith("/plan") ? { plan: { max_stream_servers: 10 } } : [],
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

it.each([true, false])(
  "creates a server with the optional feed step set to %s",
  async (addFeed) => {
    const serverPath = "/workspaces/{workspace_id}/switchers/{switcher_id}/stream-servers";
    const feedPath = "/workspaces/{workspace_id}/feeds";
    const adoptPath = "/workspaces/{workspace_id}/feeds/adopt/{stream_server_id}";
    const servers: StreamServer[] = [linkedServer];
    post.mockImplementation(async (path) => {
      if (path !== serverPath) return { response: { ok: true }, data: {} };
      const created = { ...props, id: "new-server", name: "New camera" };
      servers.push(created);
      return { response: { ok: true }, data: created };
    });
    const host = await renderServers(servers, false);
    const add = await vi.waitFor(() => {
      const button = Array.from(host.querySelectorAll("button")).find(
        (button) => button.textContent === "Add",
      );
      if (!button) throw new Error("Missing Add button");
      return button;
    });
    await act(() =>
      add.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true })),
    );
    const item = await vi.waitFor(() => {
      const item = Array.from(document.querySelectorAll<HTMLElement>('[role="menuitem"]')).find(
        (item) => item.textContent === "Stream server" && !item.hasAttribute("data-disabled"),
      );
      if (!item) throw new Error("Missing enabled Stream server item");
      return item;
    });
    await act(() => item.click());
    const dialog = document.querySelector('[role="dialog"]');
    const option = dialog?.querySelector<HTMLInputElement>('input[type="checkbox"]');
    const stats = dialog?.querySelector<HTMLInputElement>("#server-stats-url");
    const saveServer = dialog?.querySelector<HTMLButtonElement>('button[type="submit"]');
    if (!option || !stats || !saveServer) throw new Error("Missing server creation controls");
    expect(option.checked).toBe(false);
    expect(option.labels?.[0]?.textContent).toBe("Add a feed after creating the server");
    await act(() => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set?.call(
        stats,
        "https://stats.example/stream",
      );
      stats.dispatchEvent(new Event("input", { bubbles: true }));
      if (addFeed) option.click();
    });
    expect(saveServer.disabled).toBe(false);
    await act(() => saveServer.click());
    await vi.waitFor(() =>
      expect(document.querySelector('[role="dialog"] h2')?.textContent).toBe(
        addFeed ? "Add feed" : undefined,
      ),
    );
    expect(post).toHaveBeenCalledTimes(1);
    expect(post).toHaveBeenCalledWith(serverPath, expect.anything());
    if (!addFeed) {
      expect(get).not.toHaveBeenCalledWith(adoptPath, expect.anything());
      return;
    }

    await vi.waitFor(() => {
      expect(document.querySelector<HTMLInputElement>("#feed-name")?.value).toBe("New camera");
      expect(document.querySelector("button#feed-playback")).not.toBeNull();
      const switcher = document.querySelector<HTMLButtonElement>(
        '[role="dialog"] [aria-label="Switcher"]',
      );
      const server = document.querySelector<HTMLButtonElement>(
        '[role="dialog"] [aria-label="Stream server"]',
      );
      expect(switcher?.textContent).toBe("Studio");
      expect(switcher?.disabled).toBe(false);
      expect(server?.textContent).toBe("New camera");
      expect(server?.disabled).toBe(false);
    });
    expect(get).toHaveBeenCalledWith(adoptPath, {
      params: { path: { workspace_id: "workspace", stream_server_id: "new-server" } },
    });
    const saveFeed = document.querySelector<HTMLButtonElement>(
      '[role="dialog"] button[type="submit"]',
    );
    expect(saveFeed?.disabled).toBe(false);
    await act(() => saveFeed?.click());
    await vi.waitFor(() => {
      expect(post).toHaveBeenCalledWith(feedPath, {
        params: { path: { workspace_id: "workspace" } },
        body: {
          name: "New camera",
          playback_url: "srt://playback.example:5000?streamid=camera",
          passphrase: null,
          clear_passphrase: false,
          latency_ms: null,
          stream_server_id: "new-server",
        },
      });
      expect(document.querySelector('[role="dialog"]')).toBeNull();
    });
    expect(post).toHaveBeenCalledTimes(2);
  },
);

it("saves the recipient's scene overrides without editing the linked connection", async () => {
  const host = await renderServers([linkedServer], true);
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
    const host = await renderServers([server], false);
    await vi.waitFor(() => {
      expect(host.textContent).toContain("Connect OBS to choose scenes for this server.");
      expect(
        host.querySelector<HTMLButtonElement>('[aria-label="Scene for LIVE override"]')?.disabled,
      ).toBe(true);
    });
  },
);
