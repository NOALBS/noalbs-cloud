import { i18n } from "@lingui/core";
import { I18nProvider } from "@lingui/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, type ComponentProps } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, expect, it, vi } from "vitest";
import { switchersQuery } from "@/api/queries";
import type { SwitcherSummary, Workspace } from "@/api/types";
import { AppShell } from "./app-shell";

vi.mock("@tanstack/react-router", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@tanstack/react-router")>()),
  Link: ({
    to,
    params,
    onClick,
    ...props
  }: ComponentProps<"a"> & {
    to: string;
    params?: Record<string, string>;
  }) => (
    <a
      {...props}
      href={to.replace(/\$(\w+)/g, (_, key) => params?.[key] ?? key)}
      onClick={(event) => {
        event.preventDefault();
        onClick?.(event);
      }}
    />
  ),
  useLocation: () => "/studio",
  useNavigate: () => vi.fn(),
  useParams: () => ({ switcher: routeSwitcher }),
}));

const workspace: Workspace = {
  id: "workspace",
  url_slug: "studio",
  name: "Studio",
  role: "operator",
  switcher_count: 0,
  plan_code: "free",
  created_at: "2026-01-01T00:00:00Z",
};

const switcher: SwitcherSummary = {
  id: "switcher",
  name: "Main",
  created_at: workspace.created_at,
  paused: false,
  revoked_channel_count: 0,
  stream_server_count: 0,
};

const feedsLink = 'a[href="/studio/feeds"]';
let routeSwitcher: string | undefined;
let cleanup: (() => void) | undefined;

afterEach(() => {
  cleanup?.();
  vi.unstubAllGlobals();
});

async function renderShell({ withSwitcher = false, support = false } = {}) {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  routeSwitcher = withSwitcher ? switcher.id : undefined;
  const current = {
    ...workspace,
    role: support ? null : workspace.role,
    switcher_count: Number(withSwitcher),
  };
  const client = new QueryClient({
    defaultOptions: { queries: { enabled: false } },
  });
  client.setQueryData(switchersQuery(current.id).queryKey, withSwitcher ? [switcher] : []);
  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  cleanup = () => {
    act(() => root.unmount());
    client.clear();
    host.remove();
  };
  await act(() =>
    root.render(
      <I18nProvider i18n={i18n}>
        <QueryClientProvider client={client}>
          <AppShell
            workspace={current}
            workspaces={[current]}
            me={{ id: "me", connections: [], staff: support }}
          >
            Dashboard
          </AppShell>
        </QueryClientProvider>
      </I18nProvider>,
    ),
  );
  return host;
}

it.each([false, true])("has no Feeds page to link to (switcher open: %s)", async (withSwitcher) => {
  const host = await renderShell({ withSwitcher });
  const tabs = host.querySelector('nav[aria-label="Primary"]');
  expect(tabs?.classList.contains("grid-cols-3")).toBe(true);
  expect(tabs?.querySelectorAll("a")).toHaveLength(3);
  await act(() =>
    host.querySelector<HTMLButtonElement>('button[aria-label="Switch workspace"]')?.click(),
  );
  const sheet = document.querySelector('[role="dialog"]');
  expect(sheet?.classList.contains("overflow-y-auto")).toBe(true);
  const workspaceLink = sheet?.querySelector<HTMLAnchorElement>('a[href="/studio"]');
  expect(workspaceLink?.textContent).toContain("Studio");
  expect(sheet?.querySelector('a[href="/studio/settings/general"]')).not.toBeNull();
  expect(document.querySelector(feedsLink)).toBeNull();
  await act(() => workspaceLink?.click());
  expect(document.querySelector('[role="dialog"]')).toBeNull();
});
