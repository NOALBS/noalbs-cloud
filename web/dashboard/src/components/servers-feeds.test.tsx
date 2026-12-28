import { i18n } from "@lingui/core";
import { I18nProvider } from "@lingui/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, Suspense } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, expect, it, vi } from "vitest";
import { Route } from "@/routes/_app/$workspace/s/$switcher/servers";

const { saveFeed, removeFeed, createShare, current } = vi.hoisted(() => ({
  current: { role: "admin", staff: false },
  removeFeed: vi.fn(async (_path: string, _input: unknown) => ({ response: { ok: true } })),
  saveFeed: vi.fn(async (_path: string, _input: unknown) => ({ response: { ok: true }, data: {} })),
  createShare: vi.fn(
    async (
      _input: unknown,
    ): Promise<{
      response: { ok: boolean; status?: number };
      data?: { share: { id: string }; code: string };
      error?: { error: { code: string; message: string } };
    }> => ({
      response: { ok: true },
      data: { share: { id: "new-share" }, code: "DemoShareCode123" },
    }),
  ),
}));

vi.mock("@/hooks/use-switcher", () => ({
  useSwitcher: () => ({
    workspace: { id: "workspace", url_slug: "workspace" },
    switcher: { id: "studio", name: "Studio" },
    actor: current,
    canManage: current.role === "admin",
    path: { workspace_id: "workspace", switcher_id: "studio" },
  }),
}));
vi.mock("@/hooks/use-media-query", () => ({ DESKTOP: "", useMediaQuery: () => true }));
vi.mock("@/live/use-switcher-live", () => ({
  useSwitcherLive: () => ({ status: null, history: {} }),
}));

vi.mock("@tanstack/react-router", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@tanstack/react-router")>()),
  Link: ({ to, children }: { to: string; children: React.ReactNode }) => (
    <a href={to}>{children}</a>
  ),
}));

vi.mock("@/api/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/api/client")>()),
  api: {
    POST: (path: string, input: unknown) =>
      path.endsWith("/shares") ? createShare(input) : saveFeed(path, input),
    PUT: saveFeed,
    PATCH: async () => ({ response: { ok: true } }),
    DELETE: removeFeed,
    GET: async (
      path: string,
      options: { params: { path: { stream_server_id?: string; switcher_id?: string } } },
    ) => {
      const response = { ok: true };
      if (path.endsWith("/plan"))
        return { response, data: { plan: { name: "Pro", max_stream_servers: 10 } } };
      if (path.endsWith("/obs/scenes")) return { response, data: { scenes: [] } };
      if (path.endsWith("/scene-rules")) return { response, data: [] };
      if (path.endsWith("/shares"))
        return {
          response,
          data: [
            {
              id: "old-share",
              label: "Older share",
              uses: 3,
              accepted: [
                { workspace: "Studio", name: null, accepted_at: null },
                { workspace: "Harbor", name: "Kate", accepted_at: new Date().toISOString() },
              ],
            },
            { id: "new-share", label: "Newer share", uses: 1, accepted: [] },
          ],
        };
      if (path.endsWith("/switchers"))
        return {
          response,
          data: [
            { id: "studio", name: "Studio" },
            { id: "mobile", name: "Mobile" },
          ],
        };
      if (path.endsWith("/stream-servers")) {
        return {
          response,
          data:
            options.params.path.switcher_id === "studio"
              ? [
                  ...["first", "second", "manual", "belabox"].map((id) => server(id, id)),
                  { ...server("shared-server", "Guest camera"), shared_from_feed_id: "received" },
                ]
              : [server("backup", "first")],
        };
      }
      if (path.endsWith("/feed-sources"))
        return {
          response,
          data: [
            {
              stream_server_id: "first",
              feed_id: "linked",
              source_uuid: "gone",
              source_name: "Old camera",
              problem: "missing",
            },
          ],
        };
      if (path.endsWith("/playback-sources"))
        return {
          response,
          data: [{ uuid: "camera", name: "Camera", kind: "media", plays_shared_feed: false }],
        };
      if (path.endsWith("/feeds")) {
        return {
          response,
          data: [
            {
              id: "linked",
              name: "Linked feed",
              protocol: "srt",
              playback_url: "srt://first.example:9000",
              has_passphrase: true,
              stream_server_id: "first",
              stream_server_name: "first",
              switcher_name: "Studio",
            },
            {
              id: "unlinked",
              name: "Unlinked feed",
              protocol: "rtsp",
              playback_url: "rtsp://desk.example/live",
            },
            {
              id: "elsewhere",
              name: "Mobile feed",
              protocol: "srt",
              playback_url: "srt://mobile.example:9000",
              stream_server_id: "backup",
              stream_server_name: "first",
              switcher_name: "Mobile",
            },
            {
              id: "available",
              name: "River camera",
              protocol: "srt",
              shared_by: "River workspace",
              playback_url: "srt://river.example:9000",
              switching_available: true,
            },
            {
              id: "received",
              name: "Received camera",
              protocol: "srt",
              shared_by: "Guest workspace",
              playback_url: "srt://guest.example:9000?streamid=watch",
            },
          ],
        };
      }
      if (path.endsWith("/feeds/import")) {
        return {
          response,
          data: [
            {
              name: "Camera",
              kind: "media",
              playback_url: "srt://obs.example:9000?streamid=read:camera",
              passphrase: "watch+secret",
              latency_ms: 120,
              already_saved: true,
            },
            {
              name: "Second camera",
              kind: "media",
              playback_url: "srt://obs.example:9000?streamid=read:camera",
            },
          ],
        };
      }
      const id = options.params.path.stream_server_id;
      if (id === "belabox") {
        return {
          response,
          data: {
            name: "belabox",
            stream_server_id: id,
            playback_url: "srt://<region>.srt.belabox.net:4001?streamid=watchkey",
          },
        };
      }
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

function server(id: string, name: string) {
  return {
    id,
    name,
    kind: "sls",
    priority: 0,
    enabled: true,
    stats_url: `https://${id}.example/stats`,
    overrides: { live: null, low: null, offline: null },
  };
}

let cleanup: (() => void) | undefined;
afterEach(() => {
  cleanup?.();
  current.role = "admin";
  vi.clearAllMocks();
});

function selectTrigger(label: string) {
  return document.querySelector<HTMLButtonElement>(`[role="combobox"][aria-label="${label}"]`);
}

async function select(label: string, value: string) {
  const trigger = await vi.waitFor(() => {
    const button = selectTrigger(label);
    if (!button || button.disabled) throw new Error(`Missing enabled ${label}`);
    return button;
  });
  await act(() => {
    trigger.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true }));
  });
  const option = Array.from(document.querySelectorAll('[role="option"]')).find(
    (item) => item.textContent === value,
  );
  if (!option) throw new Error(`Missing ${value}`);
  await act(() => {
    option.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
  });
}

function playbackInput() {
  return document.querySelector<HTMLInputElement>("input#feed-playback");
}

async function revealSuggestion() {
  await vi.waitFor(() => expect(document.querySelector("button#feed-playback")).not.toBeNull());
  expect(playbackInput()).toBeNull();
  act(() => document.querySelector<HTMLButtonElement>("button#feed-playback")?.click());
}

async function renderServers() {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal(
    "ResizeObserver",
    class {
      observe() {}
      unobserve() {}
      disconnect() {}
    },
  );
  const client = new QueryClient();
  const scrollIntoView = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "scrollIntoView");
  Object.defineProperty(HTMLElement.prototype, "scrollIntoView", {
    configurable: true,
    value: vi.fn(),
  });
  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  cleanup = () => {
    act(() => root.unmount());
    client.clear();
    host.remove();
    if (scrollIntoView) {
      Object.defineProperty(HTMLElement.prototype, "scrollIntoView", scrollIntoView);
    } else {
      Reflect.deleteProperty(HTMLElement.prototype, "scrollIntoView");
    }
    vi.unstubAllGlobals();
  };
  const Page = Route.options.component;
  if (!Page) throw new Error("Missing Stream servers page");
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
  return host;
}

async function button(parent: ParentNode, text: string) {
  return vi.waitFor(() => {
    const match = Array.from(parent.querySelectorAll("button")).find(
      (element) => element.textContent === text && !element.disabled,
    );
    if (!match) throw new Error(`Missing enabled ${text} button`);
    return match;
  });
}

async function press(parent: ParentNode, text: string) {
  const control = await button(parent, text);
  await act(() => control.click());
}

async function openMenu(trigger: HTMLElement) {
  await act(() =>
    trigger.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true })),
  );
  return vi.waitFor(() => {
    const menu = document.querySelector('[role="menu"]');
    if (!menu) throw new Error("Missing menu");
    return menu;
  });
}

async function chooseItem(menu: Element, text: string) {
  const item = Array.from(menu.querySelectorAll<HTMLElement>('[role="menuitem"]')).find(
    (item) => item.textContent === text,
  );
  if (!item) throw new Error(`Missing ${text} menu item`);
  await act(() => item.click());
}

async function openEditor() {
  const host = await renderServers();
  await chooseItem(await openMenu(await button(host, "Add")), "Feed without a server");
}

/** Opens a server's or feed's details from its row. */
async function openDetails(host: ParentNode, name: string) {
  const row = await vi.waitFor(() => {
    const match = Array.from(host.querySelectorAll<HTMLButtonElement>("li button")).find((item) =>
      Array.from(item.querySelectorAll("span")).some((span) => span.textContent === name),
    );
    if (!match) throw new Error(`Missing ${name}`);
    return match;
  });
  await act(() => row.click());
  return vi.waitFor(() => {
    const pane = host.querySelector('[aria-label="Feed details"], [aria-label="Server details"]');
    if (!pane?.textContent?.startsWith(name)) throw new Error(`Missing details of ${name}`);
    return pane;
  });
}

async function openShareDialog() {
  await vi.waitFor(() => expect(document.querySelector("#feed-linked-playback")).not.toBeNull());
  await press(document, "Share");
}

function type(input: HTMLInputElement | null, value: string) {
  if (!input) throw new Error("Missing input");
  act(() => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set?.call(input, value);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

it("lists feeds with their server, and the others in sections of their own", async () => {
  const host = await renderServers();
  expect(host.querySelector('header a[href="/feeds/accept"]')?.textContent).toBe(
    "Accept a shared feed",
  );
  const names = (section: string) =>
    Array.from(
      host.querySelectorAll(`section[aria-label="${section}"] li .font-semibold`),
      (item) => item.textContent,
    );
  await vi.waitFor(() =>
    expect(names("Feeds without a server")).toEqual(["Unlinked feed", "River camera"]),
  );
  expect(names("Feeds on other switchers")).toEqual(["Mobile feed"]);
  expect(names("Server order")).toEqual(["first", "second", "manual", "belabox", "Guest camera"]);
  const other = host.querySelector('section[aria-label="Feeds on other switchers"]');
  expect(other?.textContent).toContain("first · Mobile");
});

it("saves a server's feed without touching the server", async () => {
  const host = await renderServers();
  await vi.waitFor(() => expect(host.querySelector("#feed-linked-latency")).not.toBeNull());
  type(host.querySelector("#feed-linked-latency"), "300");
  await press(host, "Save server");
  // The other call is the connection test, which runs by itself.
  expect(saveFeed.mock.calls.filter(([path]) => !path.endsWith("/test"))).toEqual([
    [
      "/workspaces/{workspace_id}/feeds/{feed_id}",
      {
        params: { path: { workspace_id: "workspace", feed_id: "linked" } },
        body: {
          name: "first",
          playback_url: "srt://first.example:9000",
          passphrase: null,
          clear_passphrase: false,
          latency_ms: 300,
          stream_server_id: "first",
        },
      },
    ],
  ]);
});

it("replaces the saved passphrase when an address is imported from OBS", async () => {
  const host = await renderServers();
  await vi.waitFor(() => expect(host.querySelector("#feed-linked-playback")).not.toBeNull());
  await press(host, "Import from OBS");
  await select("OBS playback source", "Second camera — Media source");
  await press(host, "Save server");
  expect(saveFeed).toHaveBeenCalledWith(
    expect.any(String),
    expect.objectContaining({
      body: expect.objectContaining({
        name: "first",
        playback_url: "srt://obs.example:9000?streamid=read:camera",
        passphrase: null,
        clear_passphrase: true,
      }),
    }),
  );
});

it("renames the feed with its server, and says which switcher when the name is taken", async () => {
  const host = await renderServers();
  await vi.waitFor(() => expect(host.querySelector("#feed-linked-playback")).not.toBeNull());
  type(host.querySelector("#server-editor-name"), "Unlinked feed");
  await press(host, "Save server");
  expect(saveFeed).toHaveBeenCalledWith(
    "/workspaces/{workspace_id}/feeds/{feed_id}",
    expect.objectContaining({
      body: expect.objectContaining({ name: "Unlinked feed (Studio)", clear_passphrase: false }),
    }),
  );
});

it("removes a saved passphrase on save, unless it's kept after all", async () => {
  const host = await renderServers();
  await press(host, "Remove passphrase");
  await press(host, "Keep passphrase");
  expect((await button(host, "Remove passphrase")).disabled).toBe(false);
  await press(host, "Remove passphrase");
  expect(host.querySelector("#feed-linked-passphrase")?.getAttribute("placeholder")).toBe(
    "Removed when you save",
  );
  await press(host, "Save server");
  expect(saveFeed).toHaveBeenCalledWith(
    expect.any(String),
    expect.objectContaining({
      body: expect.objectContaining({ passphrase: null, clear_passphrase: true }),
    }),
  );
});

it("links a feed to a server from its details", async () => {
  const host = await renderServers();
  await openDetails(host, "Unlinked feed");
  const trigger = host.querySelector<HTMLButtonElement>("#feed-details-server");
  trigger?.setAttribute("aria-label", "Linked server");
  await select("Linked server", "second");
  await press(host, "Save feed");
  expect(saveFeed).toHaveBeenCalledWith(
    expect.any(String),
    expect.objectContaining({
      body: expect.objectContaining({ name: "Unlinked feed", stream_server_id: "second" }),
    }),
  );
});

it("adds a shared feed to the servers, and leaves it", async () => {
  const host = await renderServers();
  await openDetails(host, "River camera");
  saveFeed.mockResolvedValueOnce({ response: { ok: true }, data: { id: "second" } });
  await press(host, "Add to stream servers");
  expect(saveFeed).toHaveBeenCalledWith(
    "/workspaces/{workspace_id}/switchers/{switcher_id}/stream-servers/link-feed",
    {
      params: { path: { workspace_id: "workspace", switcher_id: "studio" } },
      body: { feed_id: "available", name: "River camera" },
    },
  );
  await openDetails(host, "Guest camera");
  await press(host, "Leave feed");
  const dialog = document.querySelector('[role="dialog"]');
  if (!dialog) throw new Error("Missing dialog");
  await press(dialog, "Leave feed");
  expect(removeFeed).toHaveBeenCalledWith("/workspaces/{workspace_id}/feeds/{feed_id}/received", {
    params: { path: { workspace_id: "workspace", feed_id: "received" } },
  });
});

it("lets operators add feeds to scenes but not change them", async () => {
  current.role = "operator";
  const host = await renderServers();
  await button(host, "Add to scene");
  const pane = await openDetails(host, "Unlinked feed");
  const labels = Array.from(pane.querySelectorAll("button"), (item) => item.textContent);
  expect(labels).toEqual(["Add to scene"]);
  expect(pane.querySelector("input")).toBeNull();
});

it("warns when sharing a feed that has no stream server", async () => {
  const host = await renderServers();
  const warning = "This feed has no stream server";
  await openShareDialog();
  expect(document.querySelector('[role="dialog"]')?.textContent).not.toContain(warning);
  await act(() =>
    document
      .querySelector('[role="dialog"]')
      ?.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true })),
  );
  const pane = await openDetails(host, "Unlinked feed");
  await press(pane, "Share");
  expect(document.querySelector('[role="dialog"]')?.textContent).toContain(warning);
});

it("keeps a received address masked until shown, and copies it while masked", async () => {
  const host = await renderServers();
  const pane = await openDetails(host, "Guest camera");
  const url = "srt://guest.example:9000?streamid=watch";
  const input = pane.querySelector<HTMLInputElement>('input[aria-label="Playback URL"]');
  expect(pane.textContent).toContain("Shared by Guest workspace");
  expect(input?.value).toBe("srt://••••••••");
  expect(pane.outerHTML).not.toContain(url);
  const writeText = vi.fn(async (_value: string) => {});
  const clipboard = Object.getOwnPropertyDescriptor(navigator, "clipboard");
  Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText } });
  try {
    await press(pane, "Copy");
    expect(writeText.mock.calls).toEqual([[url]]);
  } finally {
    if (clipboard) Object.defineProperty(navigator, "clipboard", clipboard);
    else Reflect.deleteProperty(navigator, "clipboard");
  }
  await act(() =>
    pane.querySelector<HTMLButtonElement>('button[aria-label="Show Playback URL"]')?.click(),
  );
  expect(input?.value).toBe(url);
});

it("only clears the displayed code when its own share is revoked", async () => {
  await renderServers();
  await openShareDialog();
  const create = await button(document, "Create share");
  await act(() => create.click());
  const code = "DemoShareCode123";
  const shareValue = (label: string) =>
    document.querySelector<HTMLInputElement>(`input[aria-label="${label}"]`)?.value;
  const displayedCode = () => shareValue("Share code") === code;
  const reveal = async (label: string) =>
    vi.waitFor(() => {
      const control = document.querySelector<HTMLButtonElement>(
        `button[aria-label="Show ${label}"]`,
      );
      if (!control) throw new Error(`Missing reveal control for ${label}`);
      return control;
    });
  const revealCode = await reveal("Share code");
  const revealLink = await reveal("Share link");
  const link = new URL(`/feeds/accept#code=${code}`, window.location.origin).href;
  expect(document.body.innerHTML).not.toContain(code);
  const writeText = vi.fn(async (_value: string) => {});
  const clipboard = Object.getOwnPropertyDescriptor(navigator, "clipboard");
  Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText } });
  try {
    for (const revealControl of [revealCode, revealLink]) {
      const field = revealControl.parentElement;
      if (!field) throw new Error("Missing share copy field");
      const copy = await button(field, "Copy");
      await act(() => copy.click());
    }
    expect(writeText.mock.calls).toEqual([[code], [link]]);
    expect(document.body.innerHTML).not.toContain(code);
  } finally {
    if (clipboard) Object.defineProperty(navigator, "clipboard", clipboard);
    else Reflect.deleteProperty(navigator, "clipboard");
  }
  await act(() => revealCode.click());
  await act(() => revealLink.click());
  await vi.waitFor(() => expect(displayedCode()).toBe(true));
  expect(shareValue("Share link")).toBe(link);
  expect(document.querySelector<HTMLInputElement>('input[aria-label="Share link"]')?.readOnly).toBe(
    true,
  );
  const revoke = async (label: string) => {
    const row = Array.from(document.querySelectorAll('[role="dialog"] li')).find((item) =>
      item.textContent?.includes(label),
    );
    if (!row) throw new Error(`Missing ${label}`);
    const control = await button(row, "Revoke");
    await act(() => control.click());
    await vi.waitFor(() => expect(control.disabled).toBe(false));
  };
  await revoke("Older share");
  expect(displayedCode()).toBe(true);
  await revoke("Newer share");
  expect(displayedCode()).toBe(false);
});

it("defaults new shares to one use and allows unlimited uses by clearing the field", async () => {
  await renderServers();
  await openShareDialog();
  const maxUses = document.querySelector<HTMLInputElement>("#feed-share-uses");
  const submit = document.querySelector<HTMLButtonElement>('[role="dialog"] button[type="submit"]');
  if (!maxUses || !submit) throw new Error("Missing share form");
  expect(maxUses.value).toBe("1");
  await act(() => submit.click());
  await vi.waitFor(() =>
    expect(createShare).toHaveBeenLastCalledWith(
      expect.objectContaining({ body: expect.objectContaining({ max_uses: 1 }) }),
    ),
  );
  await vi.waitFor(() => expect(submit.disabled).toBe(false));
  await act(() => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set?.call(maxUses, "");
    maxUses.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await act(() => submit.click());
  await vi.waitFor(() =>
    expect(createShare).toHaveBeenLastCalledWith(
      expect.objectContaining({ body: expect.objectContaining({ max_uses: null }) }),
    ),
  );
});

it("shows who has the feed through each share", async () => {
  await renderServers();
  await openShareDialog();
  const rows = await vi.waitFor(() => {
    const found = document.querySelectorAll('[role="dialog"] li');
    if (found.length !== 2) throw new Error("Missing shares");
    return Array.from(found, (row) => row.textContent);
  });
  expect(rows[0]).toContain("Accepted by Studio");
  expect(rows[0]).toContain("Accepted by Kate (Harbor) · now");
  expect(rows[1]).toContain("Nobody has the feed through this share anymore.");
});

it("shows the active share limit when creating a share is rejected", async () => {
  const message =
    "This feed already has 25 active shares. Revoke a share or wait for one to expire or be used up.";
  createShare.mockResolvedValueOnce({
    response: { ok: false, status: 403 },
    error: { error: { code: "feed_share_limit", message } },
  });
  await renderServers();
  await openShareDialog();
  const submit = document.querySelector<HTMLButtonElement>('[role="dialog"] button[type="submit"]');
  await act(() => submit?.click());
  await vi.waitFor(() => {
    expect(document.querySelector('[role="dialog"] [role="alert"]')?.textContent).toBe(message);
  });
});

it("offers native stream servers but not servers linked to received feeds", async () => {
  await openEditor();
  await select("Switcher", "Studio");
  const trigger = await vi.waitFor(() => {
    const button = selectTrigger("Stream server");
    if (!button || button.disabled) throw new Error("Missing enabled Stream server picker");
    return button;
  });
  await act(() => {
    trigger.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true }));
  });
  const options = Array.from(
    document.querySelectorAll('[role="option"]'),
    (item) => item.textContent,
  );
  expect(options).toContain("first");
  expect(options).not.toContain("Guest camera");
});

it("replaces untouched playback suggestions but keeps a manually entered URL", async () => {
  await openEditor();
  await select("Switcher", "Studio");
  await select("Stream server", "first");
  await revealSuggestion();
  await vi.waitFor(() => expect(playbackInput()?.value).toBe("srt://first.example:9000"));
  await select("Stream server", "second");
  await revealSuggestion();
  await vi.waitFor(() => expect(playbackInput()?.value).toBe("srt://second.example:9000"));
  await select("Stream server", "manual");
  await vi.waitFor(() => expect(playbackInput()?.value).toBe(""));

  const input = playbackInput();
  if (!input) throw new Error("Missing playback URL");
  const manual = "srt://custom.example:9000";
  act(() => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set?.call(input, manual);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await select("Stream server", "first");
  await vi.waitFor(() => expect(selectTrigger("Stream server")?.textContent).toBe("first"));
  expect(playbackInput()?.value).toBe(manual);
});

it("requires a BELABOX Cloud region before saving the suggested address", async () => {
  await openEditor();
  await select("Switcher", "Studio");
  await select("Stream server", "belabox");
  await revealSuggestion();
  const input = playbackInput();
  if (!input) throw new Error("Missing playback URL");
  expect(input.value).toBe("srt://<region>.srt.belabox.net:4001?streamid=watchkey");
  const hint =
    "Replace <region> with the location from your BELABOX Cloud ingest address (e.g. usw).";
  expect(document.body.textContent).toContain(hint);
  const save = document.querySelector<HTMLButtonElement>('[role="dialog"] button[type="submit"]');
  expect(save?.disabled).toBe(true);
  act(() => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set?.call(
      input,
      input.value.replace("<region>", "usw"),
    );
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
  expect(document.body.textContent).not.toContain(hint);
  expect(save?.disabled).toBe(false);
});

it("fills an empty name from the server without replacing a pasted playback URL", async () => {
  await openEditor();
  const input = playbackInput();
  if (!input) throw new Error("Missing playback URL");
  const manual = "srt://custom.example:9000";
  act(() => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set?.call(input, manual);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await select("Switcher", "Studio");
  await select("Stream server", "first");
  await vi.waitFor(() =>
    expect(document.querySelector<HTMLInputElement>("#feed-name")?.value).toBe("first"),
  );
  expect(playbackInput()?.value).toBe(manual);
});

it("imports an OBS source with its URL masked and transport options prefilled", async () => {
  await openEditor();
  await select("OBS import switcher", "Studio");
  await select("OBS playback source", "Camera — Media source (already saved)");
  expect(document.querySelector<HTMLInputElement>("#feed-name")?.value).toBe("Camera");
  expect(document.querySelector<HTMLInputElement>("#feed-passphrase")?.value).toBe("watch+secret");
  expect(document.querySelector<HTMLInputElement>("#feed-latency")?.value).toBe("120");
  await revealSuggestion();
  expect(playbackInput()?.value).toBe("srt://obs.example:9000?streamid=read:camera");

  await select("Switcher", "Studio");
  await select("Stream server", "first");
  await vi.waitFor(() => expect(selectTrigger("Stream server")?.textContent).toBe("first"));
  expect(document.querySelector<HTMLInputElement>("#feed-name")?.value).toBe("Camera");
  expect(playbackInput()?.value).toBe("srt://obs.example:9000?streamid=read:camera");

  await select("OBS playback source", "Second camera — Media source");
  expect(document.querySelector<HTMLInputElement>("#feed-name")?.value).toBe("Second camera");
  expect(playbackInput()).toBeNull();
  await revealSuggestion();
  expect(playbackInput()?.value).toBe("srt://obs.example:9000?streamid=read:camera");
});

it("shows the linked server and retains the link when OBS is imported afterward", async () => {
  await openEditor();
  const linkSection = Array.from(document.querySelectorAll("legend"))
    .find((legend) => legend.textContent === "Link a stream server (optional)")
    ?.closest("fieldset");
  expect(linkSection?.textContent).toContain("Selecting a server links it to this feed");
  await select("Switcher", "Studio");
  await select("Stream server", "first");
  await select("Switcher", "Mobile");
  expect(selectTrigger("Stream server")?.textContent).toBe("first · Studio");
  await select("OBS import switcher", "Studio");
  await select("OBS playback source", "Camera — Media source (already saved)");
  expect(selectTrigger("Stream server")?.textContent).toBe("first · Studio");
  await revealSuggestion();
  expect(playbackInput()?.value).toBe("srt://obs.example:9000?streamid=read:camera");

  await act(() => {
    document.querySelector<HTMLButtonElement>('[role="dialog"] button[type="submit"]')?.click();
  });
  expect(saveFeed).toHaveBeenCalledWith(
    "/workspaces/{workspace_id}/feeds",
    expect.objectContaining({
      body: expect.objectContaining({
        name: "Camera",
        playback_url: "srt://obs.example:9000?streamid=read:camera",
        stream_server_id: "first",
      }),
    }),
  );
});

it("shows which source a feed plays in, and what's wrong with it", async () => {
  const host = await renderServers();
  await vi.waitFor(() =>
    expect(host.querySelector("#feed-linked-source")?.textContent).toBe("Old camera"),
  );
  expect(host.textContent).toContain("OBS doesn’t have this source right now");
  // A shared feed without one would go live without its video.
  expect(host.textContent).toContain("Not set to play in an OBS source");
});

it("changes only the source when that's all that was picked", async () => {
  Element.prototype.scrollIntoView ??= () => {};
  Element.prototype.hasPointerCapture ??= () => false;
  const host = await renderServers();
  await vi.waitFor(() => expect(host.querySelector("#feed-linked-source")).not.toBeNull());
  const key = (element: Element | null | undefined) =>
    act(() => {
      element?.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    });
  await key(host.querySelector("#feed-linked-source"));
  const option = [...document.querySelectorAll<HTMLElement>('[role="option"]')].find(
    (item) => item.textContent === "Camera",
  );
  option?.focus();
  await key(option);
  await press(host, "Save server");
  // The connection test goes through the same mock.
  expect(saveFeed.mock.calls.filter(([path]) => !path.endsWith("/test"))).toEqual([
    [
      "/workspaces/{workspace_id}/switchers/{switcher_id}/feed-sources",
      {
        params: { path: { workspace_id: "workspace", switcher_id: "studio" } },
        body: { stream_server_id: "first", feed_id: "linked", source_uuid: "camera" },
      },
    ],
  ]);
});
