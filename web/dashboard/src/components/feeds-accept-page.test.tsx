import { i18n } from "@lingui/core";
import { I18nProvider } from "@lingui/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, Suspense } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, expect, it, vi } from "vitest";
import { meQuery, switchersQuery, workspacesQuery } from "@/api/queries";
import { loadFeedShareCode } from "@/lib/feed-share-link";
import { Route } from "@/routes/_app/feeds.accept";

const { navigate, post, toastError } = vi.hoisted(() => ({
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

vi.mock("sonner", () => ({ toast: { success: vi.fn(), error: toastError } }));

vi.mock("@/api/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/api/client")>()),
  api: {
    POST: post,
    GET: async () => ({ response: { ok: true }, data: [studio] }),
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
const linkRequest = [
  "/workspaces/{workspace_id}/switchers/{switcher_id}/stream-servers/link-feed",
  {
    params: { path: { workspace_id: "workspace", switcher_id: "studio" } },
    body: { feed_id: "received", name: "Guest camera" },
  },
];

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
  const toggle = host.querySelector<HTMLButtonElement>('button[role="switch"]');
  const submit = host.querySelector<HTMLButtonElement>('button[type="submit"]');
  if (!toggle || !submit) throw new Error("Missing accept form controls");
  return { host, toggle, submit };
}

function mockRedemption() {
  post.mockResolvedValueOnce({
    response: { ok: true },
    data: { id: "received", name: "Guest camera" },
  });
}

it("accepts the feed without creating a stream server by default", async () => {
  mockRedemption();
  const { toggle, submit } = await renderAcceptFeed();
  expect(toggle.getAttribute("aria-checked")).toBe("false");
  await act(() => submit.click());
  await vi.waitFor(() => expect(navigate).toHaveBeenCalledWith(feedsDestination));
  expect(post.mock.calls).toEqual([redeemRequest]);
  expect(loadFeedShareCode()).toBe("");
});

it("links the accepted feed to the switcher when requested", async () => {
  mockRedemption();
  post.mockResolvedValueOnce({ response: { ok: true }, data: { name: "Guest camera" } });
  const { host, toggle, submit } = await renderAcceptFeed();
  await act(() => toggle.click());
  expect(host.querySelector("#feed-share-switcher")?.textContent).toBe("Studio");
  await act(() => submit.click());
  await vi.waitFor(() =>
    expect(navigate).toHaveBeenCalledWith({
      to: "/$workspace/s/$switcher/servers",
      params: { workspace: "receiver", switcher: "studio" },
    }),
  );
  expect(post.mock.calls).toEqual([redeemRequest, linkRequest]);
});

it("keeps the accepted feed and explains when linking fails", async () => {
  mockRedemption();
  post.mockResolvedValueOnce({
    response: { ok: false, status: 404 },
    error: { error: { code: "not_found", message: "Shared feed switching is unavailable" } },
  });
  const { toggle, submit } = await renderAcceptFeed();
  await act(() => toggle.click());
  await act(() => submit.click());
  await vi.waitFor(() => expect(navigate).toHaveBeenCalledWith(feedsDestination));
  expect(post.mock.calls).toEqual([redeemRequest, linkRequest]);
  expect(toastError).toHaveBeenCalledWith(
    "Feed accepted, but the stream server couldn’t be added.",
    {
      description: "Shared feed switching is unavailable",
    },
  );
  expect(loadFeedShareCode()).toBe("");
});

it("allows feed-only acceptance when the workspace has no switcher", async () => {
  mockRedemption();
  const { host, toggle, submit } = await renderAcceptFeed(false);
  await act(() => toggle.click());
  expect(host.textContent).toContain("This workspace has no switchers yet.");
  expect(submit.disabled).toBe(true);
  await act(() => toggle.click());
  await act(() => submit.click());
  expect(post.mock.calls).toEqual([redeemRequest]);
});
