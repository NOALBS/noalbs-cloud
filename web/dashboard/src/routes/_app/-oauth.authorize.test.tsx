import { i18n } from "@lingui/core";
import { I18nProvider } from "@lingui/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, expect, it, vi } from "vitest";
import { OAuthAuthorizePage } from "./oauth.authorize";

vi.mock("@tanstack/react-router", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@tanstack/react-router")>()),
  useLocation: ({ select }: { select: (location: { searchStr: string }) => string }) =>
    select({ searchStr: normalizedSearch }),
}));

const query =
  "?client_id=client&redirect_uri=https%3A%2F%2Fexample.com&scope=workspace%3Aread" +
  "&code_challenge=challenge&code_challenge_method=S256&response_type=code";
let normalizedSearch: string;

afterEach(() => window.history.replaceState(null, "", "/"));

it("uses the browser's OAuth parameters instead of the router's normalized search", () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  const host = document.createElement("div");
  const root = createRoot(host);
  const queryClient = new QueryClient({ defaultOptions: { queries: { enabled: false } } });
  const render = () =>
    act(() =>
      root.render(
        <I18nProvider i18n={i18n}>
          <QueryClientProvider client={queryClient}>
            <OAuthAuthorizePage />
          </QueryClientProvider>
        </I18nProvider>,
      ),
    );

  try {
    normalizedSearch = `${query}&state=%7B%22a%22%3A1%7D`;
    window.history.replaceState(null, "", `/oauth/authorize${query}&state=%7B%22a%22%3A+1%7D`);
    render();
    expect(queryClient.getQueryCache().getAll()[0]?.queryKey).toMatchObject([
      "oauth",
      "consent",
      { state: '{"a": 1}' },
    ]);

    queryClient.clear();
    normalizedSearch = `${query}&state=%5B%22a%22%2C%22b%22%5D`;
    window.history.replaceState(null, "", `/oauth/authorize${query}&state=a&state=b`);
    render();
    expect(host.querySelector('[role="alert"]')).not.toBeNull();
    expect(queryClient.getQueryCache().getAll()).toHaveLength(0);
  } finally {
    act(() => root.unmount());
    vi.unstubAllGlobals();
  }
});
