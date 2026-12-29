import { i18n } from "@lingui/core";
import { I18nProvider } from "@lingui/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, vi } from "vitest";
import { type ConnectedAppGrant, ConnectedAppList } from "./connected-apps";

it("marks secret access and offers revoke only for active grants", () => {
  const active: ConnectedAppGrant = {
    id: "active",
    app_id: "app",
    app_name: "Studio Companion",
    user_id: "user",
    workspace_id: "workspace",
    workspace_name: "Studio North",
    scopes: ["secrets:read"],
    all_switchers: true,
    switcher_ids: [],
    created_at: "2026-12-29T00:00:00Z",
  };
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  try {
    act(() =>
      root.render(
        <I18nProvider i18n={i18n}>
          <QueryClientProvider client={new QueryClient()}>
            <ConnectedAppList
              workspaceId="workspace"
              viewerId="user"
              grants={[
                active,
                {
                  ...active,
                  id: "old",
                  app_name: "Old app",
                  user_id: "org-member-id",
                  user_name: "Org teammate",
                  scopes: [],
                  revoked_at: "2026-12-29T00:00:00Z",
                },
              ]}
            />
          </QueryClientProvider>
        </I18nProvider>,
      ),
    );
    const [live, history] = host.querySelectorAll("li");
    if (!live || !history) throw new Error("Expected an active and a revoked grant");
    expect(live.textContent).toContain("Can read secrets");
    expect(live.querySelector("button")?.textContent).toBe("Revoke access");
    expect(history.textContent).toContain("Revoked");
    expect(history.textContent).toContain("Connected by Org teammate");
    expect(history.querySelector("button")).toBeNull();
  } finally {
    act(() => root.unmount());
    host.remove();
    vi.unstubAllGlobals();
  }
});
