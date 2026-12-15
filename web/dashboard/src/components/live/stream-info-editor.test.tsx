import { i18n } from "@lingui/core";
import { I18nProvider } from "@lingui/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, type ReactNode, StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { toast } from "sonner";
import { afterEach, expect, it, vi } from "vitest";
import { streamInfoBroadcastsPath, streamInfoPresetsPath } from "@/lib/stream-info";
import { StreamInfoEditor } from "./stream-info-editor";

const { patch } = vi.hoisted(() => ({ patch: vi.fn() }));

vi.mock("@/api/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/api/client")>()),
  api: {
    GET: async (path: string, options: { params: { query?: { status: string } } }) => {
      const response = new Response();
      if (path === streamInfoBroadcastsPath) {
        const status = options.params.query?.status;
        return { response, data: { broadcasts: [{ id: `${status}-id`, title: status }] } };
      }
      if (path === streamInfoPresetsPath) return { response, data: [] };
      return {
        response,
        data: [
          {
            channel_id: "yt",
            platform: "youtube",
            display_name: "YouTube",
            configured: true,
            editing_enabled: true,
          },
        ],
      };
    },
    POST: async () => ({
      response: new Response(),
      data: [{ channel_id: "yt", categories: [{ id: "20", name: "Gaming" }] }],
    }),
  },
  apiWithTimeout: () => ({ PATCH: patch }),
}));

vi.mock("@/hooks/use-switcher", () => ({
  useSwitcher: () => ({
    path: { workspace_id: "workspace", switcher_id: "switcher" },
    workspace: { id: "workspace" },
    switcher: { id: "switcher" },
    actor: { kind: "member" },
  }),
}));

vi.mock("@/components/ui/select", async () => {
  const { createContext, useContext } = await import("react");
  const Context = createContext({ value: "", onValueChange: (_: string) => {} });
  return {
    Select: ({
      children,
      ...props
    }: {
      children: ReactNode;
      value: string;
      onValueChange: (value: string) => void;
    }) => <Context.Provider value={props}>{children}</Context.Provider>,
    SelectTrigger: () => null,
    SelectContent: ({ children }: { children: ReactNode }) => {
      const { value, onValueChange } = useContext(Context);
      return (
        <select value={value} onChange={(event) => onValueChange(event.target.value)}>
          {children}
        </select>
      );
    },
    SelectItem: ({ value, children }: { value: string; children: ReactNode }) => (
      <option value={value}>{children}</option>
    ),
    SelectValue: () => null,
  };
});

let cleanup: (() => void) | undefined;

afterEach(() => {
  cleanup?.();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

function setupEditor() {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  patch.mockReset();
  patch.mockResolvedValue({
    response: new Response(),
    data: [{ channel_id: "yt", status: "updated" }],
  });
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  cleanup = () => {
    act(() => root.unmount());
    client.clear();
    host.remove();
  };
  return { host, root, client };
}

async function openEditor() {
  const { host, root, client } = setupEditor();
  await act(async () =>
    root.render(
      <I18nProvider i18n={i18n}>
        <QueryClientProvider client={client}>
          <StreamInfoEditor onReturn={() => {}} />
        </QueryClientProvider>
      </I18nProvider>,
    ),
  );
  await act(async () => host.querySelector("button")?.click());
}

it("handles an OAuth return once while the Live page rerenders before clearing it", async () => {
  const success = vi.spyOn(toast, "success");
  const clearSearch = vi.fn();
  const { root, client } = setupEditor();
  const render = (connected?: string) =>
    act(async () =>
      root.render(
        <StrictMode>
          <I18nProvider i18n={i18n}>
            <QueryClientProvider client={client}>
              <StreamInfoEditor connected={connected} onReturn={() => clearSearch()} />
            </QueryClientProvider>
          </I18nProvider>
        </StrictMode>,
      ),
    );

  await render("kick");
  await render("kick");
  expect(success).toHaveBeenCalledTimes(1);
  expect(success).toHaveBeenCalledWith("Stream editing enabled for Kick.");
  expect(clearSearch).toHaveBeenCalledTimes(1);

  await render();
  expect(success).toHaveBeenCalledTimes(1);
  await render("kick");
  expect(success).toHaveBeenCalledTimes(2);
  expect(clearSearch).toHaveBeenCalledTimes(2);
});

function selectWithOption(value: string) {
  return document.querySelector(`option[value="${value}"]`)?.closest("select");
}

async function choose(value: string) {
  const select = await vi.waitFor(() => {
    const select = selectWithOption(value);
    if (!select) throw new Error(`Missing option ${value}`);
    return select;
  });
  await act(async () => {
    select.value = value;
    select.dispatchEvent(new Event("change", { bubbles: true }));
  });
}

async function submit() {
  const update = await vi.waitFor(() => {
    const button = [...document.querySelectorAll("button")].find((item) =>
      item.textContent?.startsWith("Update 1 destination"),
    );
    if (!button || button.disabled) throw new Error("Update button is not ready");
    return button;
  });
  await act(async () => update.click());
  await vi.waitFor(() => expect(patch).toHaveBeenCalled());
}

it("keeps a YouTube event and its list together when the destination is reselected", async () => {
  await openEditor();
  await choose("active");
  expect(document.querySelector<HTMLInputElement>('input[id$="-tags"]')?.disabled).toBe(true);
  await choose("active-id");
  const all = document.querySelector<HTMLInputElement>('input[type="checkbox"]');
  expect(all).not.toBeNull();
  await act(async () => all?.click());
  expect(selectWithOption("active")).toBeUndefined();
  await act(async () => all?.click());
  expect(selectWithOption("active")?.value).toBe("active");
  await vi.waitFor(() => expect(selectWithOption("active-id")?.value).toBe("active-id"));
  await vi.waitFor(() => expect(selectWithOption("20")?.value).toBe("20"));
  await submit();
  expect(patch).toHaveBeenCalledWith(
    expect.any(String),
    expect.objectContaining({
      body: expect.objectContaining({
        targets: [expect.objectContaining({ channel_id: "yt", broadcast_id: "active-id" })],
      }),
    }),
  );
});

it("shows successful updates even when last-used category storage is unavailable", async () => {
  const key = "stream-info-category:switcher";
  const { getItem, setItem } = Storage.prototype;
  vi.spyOn(Storage.prototype, "getItem").mockImplementation(function (this: Storage, name) {
    if (name === key) throw new DOMException("Storage denied", "SecurityError");
    return getItem.call(this, name);
  });
  const writes = vi.spyOn(Storage.prototype, "setItem").mockImplementation(function (
    this: Storage,
    name,
    value,
  ) {
    if (name === key) throw new DOMException("Storage denied", "SecurityError");
    setItem.call(this, name, value);
  });
  await openEditor();
  await vi.waitFor(() => expect(selectWithOption("20")?.value).toBe("20"));
  await submit();
  await vi.waitFor(() => expect(document.body.textContent).toContain("YouTube · YouTube: Updated"));
  expect(writes).toHaveBeenCalledWith(key, "20");
});
