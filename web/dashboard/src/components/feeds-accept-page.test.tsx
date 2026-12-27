import { i18n } from "@lingui/core";
import { I18nProvider } from "@lingui/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, Suspense } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, expect, it, vi } from "vitest";
import { meQuery, switchersQuery, workspacesQuery } from "@/api/queries";
import { loadFeedShareCode } from "@/lib/feed-share-link";
import { Route } from "@/routes/_app/feeds.accept";

const { navigate, post, put, toastError, toastWarning } = vi.hoisted(() => ({
  put: vi.fn(),
  toastWarning: vi.fn(),
  navigate: vi.fn(),
  post: vi.fn(),
  toastError: vi.fn(),
}));

vi.mock("@tanstack/react-router", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@tanstack/react-router")>()),
  useNavigate: () => navigate,
  Link: ({ children }: { children: React.ReactNode }) => <a href="/workspaces">{children}</a>,
}));

vi.mock("@/components/minimal-header", () => ({ MinimalHeader: () => null }));

vi.mock("sonner", () => ({
  toast: { success: vi.fn(), error: toastError, warning: toastWarning },
}));

vi.mock("@/api/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/api/client")>()),
  api: {
    POST: post,
    PUT: put,
    GET: async (path: string) => ({
      response: { ok: true },
      data: path.endsWith("/playback-sources")
        ? [
            { uuid: "camera", name: "Camera", kind: "media", plays_shared_feed: false },
            { uuid: "guest", name: "Guest", kind: "media", plays_shared_feed: true },
          ]
        : [studio],
    }),
  },
}));

const code = "DemoShareCode123";
const date = "2026-01-01T00:00:00Z";
const studio = {
  id: "studio",
  name: "Studio",
  created_at: date,
  paused: false,
  revoked_channel_count: 0,
  stream_server_count: 0,
};
const feedsDestination = { to: "/$workspace/feeds", params: { workspace: "receiver" } };
const redeemRequest = [
  "/workspaces/{workspace_id}/feeds/redeem",
  { params: { path: { workspace_id: "workspace" } }, body: { code } },
];
const serversDestination = {
  to: "/$workspace/s/$switcher/servers",
  params: { workspace: "receiver", switcher: "studio" },
};

let cleanup: (() => void) | undefined;
afterEach(() => {
  cleanup?.();
  cleanup = undefined;
  sessionStorage.clear();
  vi.resetAllMocks();
  vi.unstubAllGlobals();
});

async function renderAcceptFeed(hasSwitcher = true) {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal(
    "ResizeObserver",
    class {
      observe() {}
      unobserve() {}
      disconnect() {}
    },
  );
  i18n.loadAndActivate({ locale: "en", messages: {} });
  sessionStorage.setItem("noalbs-feed-share-code", code);
  const client = new QueryClient({ defaultOptions: { queries: { staleTime: Infinity } } });
  client.setQueryData(meQuery.queryKey, { id: "admin", connections: [], staff: false });
  client.setQueryData(workspacesQuery.queryKey, [
    {
      id: "workspace",
      name: "Receiver",
      url_slug: "receiver",
      role: "admin",
      created_at: date,
      plan_code: "free",
      switcher_count: hasSwitcher ? 1 : 0,
    },
  ]);
  client.setQueryData(switchersQuery("workspace").queryKey, hasSwitcher ? [studio] : []);
  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  cleanup = () => {
    act(() => root.unmount());
    client.clear();
    host.remove();
  };
  const Page = Route.options.component;
  if (!Page) throw new Error("Missing accept feed route component");
  await Page.preload?.();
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
  const submit = host.querySelector<HTMLButtonElement>('button[type="submit"]');
  if (!submit) throw new Error("Missing accept form controls");
  return { host, submit };
}

function mockRedemption(result: object = {}) {
  post.mockResolvedValueOnce({
    response: { ok: true },
    data: {
      id: "received",
      name: "Guest camera",
      servers: [{ switcher_id: "studio", stream_server_id: "guest-server" }],
      limit_reached: false,
      ...result,
    },
  });
}

async function chooseSource(host: HTMLElement, name: string) {
  Element.prototype.scrollIntoView ??= () => {};
  Element.prototype.hasPointerCapture ??= () => false;
  const trigger = host.querySelector<HTMLButtonElement>("#feed-share-source");
  await vi.waitFor(() => expect(trigger?.disabled).toBe(false));
  await act(() =>
    trigger?.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true })),
  );
  const option = [...document.querySelectorAll<HTMLElement>('[role="option"]')].find(
    (item) => item.textContent === name,
  );
  if (!option) throw new Error(`Missing option ${name}`);
  option.focus();
  await act(() =>
    option.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true })),
  );
}

it("accepts the feed and shows it among the stream servers", async () => {
  mockRedemption();
  const { host, submit } = await renderAcceptFeed();
  expect(host.textContent).toContain("Without a source");
  await act(() => submit.click());
  await vi.waitFor(() => expect(navigate).toHaveBeenCalledWith(serversDestination));
  expect(post.mock.calls).toEqual([redeemRequest]);
  expect(put).not.toHaveBeenCalled();
  expect(loadFeedShareCode()).toBe("");
});

it("plays the accepted feed in the chosen source", async () => {
  mockRedemption();
  put.mockResolvedValueOnce({ response: { ok: true } });
  const { host, submit } = await renderAcceptFeed();
  await chooseSource(host, "Camera");
  expect(host.textContent).not.toContain("Without a source");
  await act(() => submit.click());
  await vi.waitFor(() => expect(navigate).toHaveBeenCalledWith(serversDestination));
  expect(put.mock.calls).toEqual([
    [
      "/workspaces/{workspace_id}/switchers/{switcher_id}/feed-sources",
      {
        params: { path: { workspace_id: "workspace", switcher_id: "studio" } },
        body: { stream_server_id: "guest-server", feed_id: "received", source_uuid: "camera" },
      },
    ],
  ]);
});

it("keeps the accepted feed and explains when the source can't be set", async () => {
  mockRedemption();
  put.mockResolvedValueOnce({
    response: { ok: false, status: 404 },
    error: { error: { code: "not_found", message: "OBS doesn't have that source anymore." } },
  });
  const { host, submit } = await renderAcceptFeed();
  await chooseSource(host, "Camera");
  await act(() => submit.click());
  await vi.waitFor(() => expect(navigate).toHaveBeenCalledWith(serversDestination));
  expect(toastError).toHaveBeenCalledWith("Feed accepted, but its OBS source couldn’t be set.", {
    description: "OBS doesn't have that source anymore.",
  });
  expect(loadFeedShareCode()).toBe("");
});

it("says so when the plan has no room for another server", async () => {
  mockRedemption({ servers: [], limit_reached: true });
  const { submit } = await renderAcceptFeed();
  await act(() => submit.click());
  await vi.waitFor(() => expect(toastWarning).toHaveBeenCalled());
});

it("accepts a feed when the workspace has no switcher", async () => {
  mockRedemption({ servers: [] });
  const { host, submit } = await renderAcceptFeed(false);
  expect(host.textContent).toContain("This workspace has no switchers yet.");
  await act(() => submit.click());
  await vi.waitFor(() => expect(navigate).toHaveBeenCalledWith(feedsDestination));
  expect(post.mock.calls).toEqual([redeemRequest]);
});
