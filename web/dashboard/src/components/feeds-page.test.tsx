import { i18n } from "@lingui/core";
import { I18nProvider } from "@lingui/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, Suspense } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, expect, it, vi } from "vitest";
import { Route } from "@/routes/_app/$workspace/feeds";

const { saveFeed, createShare } = vi.hoisted(() => ({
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

vi.mock("@/hooks/use-workspace", () => ({
  useWorkspace: () => ({ workspace: { id: "workspace" }, actor: { role: "admin", staff: false } }),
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
    DELETE: async () => ({ response: { ok: true }, data: undefined }),
    GET: async (
      path: string,
      options: { params: { path: { stream_server_id?: string; switcher_id?: string } } },
    ) => {
      const response = { ok: true };
      if (path.endsWith("/shares"))
        return {
          response,
          data: [
            { id: "old-share", label: "Older share", uses: 0 },
            { id: "new-share", label: "Newer share", uses: 0 },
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
                  ...["first", "second", "manual", "belabox"].map((id) => ({ id, name: id })),
                  { id: "shared-server", name: "Guest camera", shared_from_feed_id: "received" },
                ]
              : [{ id: "backup", name: "first" }],
        };
      }
      if (path.endsWith("/feeds")) {
        return {
          response,
          data: [
            {
              id: "linked",
              name: "Linked feed",
              protocol: "srt",
              stream_server_id: "first",
              stream_server_name: "first",
              switcher_name: "Studio",
            },
            { id: "unlinked", name: "Unlinked feed", protocol: "srt" },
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

let cleanup: (() => void) | undefined;
afterEach(() => cleanup?.());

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

async function renderFeeds() {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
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
  if (!Page) throw new Error("Missing Feeds component");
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

async function openEditor() {
  const host = await renderFeeds();
  const add = await vi.waitFor(() => {
    const button = Array.from(host.querySelectorAll("button")).find(
      (button) => button.textContent === "Add feed",
    );
    if (!button) throw new Error("Missing Add feed");
    return button;
  });
  await act(() => add.click());
}

async function openFeedMenu(name: string) {
  const trigger = await vi.waitFor(() => {
    const button = document.querySelector<HTMLButtonElement>(
      `button[aria-label="Actions for ${name}"]`,
    );
    if (!button) throw new Error(`Missing actions for ${name}`);
    return button;
  });
  await act(() =>
    trigger.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true })),
  );
  return vi.waitFor(() => {
    const menu = document.querySelector('[role="menu"]');
    if (!menu) throw new Error("Missing feed actions menu");
    return menu;
  });
}

async function openShareDialog() {
  const menu = await openFeedMenu("Linked feed");
  const share = Array.from(menu.querySelectorAll<HTMLElement>('[role="menuitem"]')).find(
    (item) => item.textContent === "Share",
  );
  if (!share) throw new Error("Missing Share menu item");
  await act(() => share.click());
}

it("keeps page actions above separate feed cards with their own headers", async () => {
  const host = await renderFeeds();
  const accept = host.querySelector('a[href="/feeds/accept"]');
  expect(accept?.textContent).toBe("Accept a shared feed");
  const actions = accept?.parentElement;
  expect(actions?.querySelector("button")?.textContent).toBe("Add feed");
  expect(actions?.closest("header")?.querySelector("h1")?.textContent).toBe("Feeds");
  await vi.waitFor(() => {
    const card = (title: string) =>
      Array.from(host.querySelectorAll("section.bg-card")).find(
        (section) => section.querySelector("h2")?.textContent === title,
      );
    const owned = card("Your feeds");
    const shared = card("Shared with you");
    expect(owned?.querySelectorAll("li")).toHaveLength(2);
    expect(owned?.textContent).not.toContain("Received camera");
    expect(shared?.querySelectorAll("li")).toHaveLength(1);
    expect(shared?.textContent).toContain("Received camera");
  });
});

it("keeps attachment visible and puts only permitted actions in each feed menu", async () => {
  const host = await renderFeeds();
  const row = await vi.waitFor(() => {
    const item = Array.from(host.querySelectorAll("li")).find((li) =>
      li.textContent?.includes("Received camera"),
    );
    if (!item) throw new Error("Missing received feed");
    return item;
  });
  expect(row.textContent).toContain("Shared by Guest workspace");
  expect(Array.from(row.querySelectorAll("button"), (button) => button.textContent)).toContain(
    "Add to scene",
  );
  expect(row.textContent).not.toContain("Leave feed");
  expect(row.textContent).not.toContain("streamid=watch");
  const received = await openFeedMenu("Received camera");
  const items = (menu: Element) =>
    Array.from(menu.querySelectorAll('[role="menuitem"]'), (item) => item.textContent);
  expect(items(received)).toEqual(["Leave feed"]);
  await act(() =>
    received.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true })),
  );
  const owned = await openFeedMenu("Linked feed");
  expect(items(owned)).toEqual(["Share", "Edit", "Delete"]);
});

it("shows the received address beside the labels and can copy it while masked", async () => {
  const host = await renderFeeds();
  const url = "srt://guest.example:9000?streamid=watch";
  const input = await vi.waitFor(() => {
    const element = host.querySelector<HTMLInputElement>('input[aria-label="Playback URL"]');
    if (!element) throw new Error("Missing received address");
    return element;
  });
  const field = input.parentElement;
  const fieldColumn = field?.parentElement;
  const attachmentRow = fieldColumn?.parentElement;
  const row = attachmentRow?.parentElement;
  expect(field?.classList.contains("border")).toBe(true);
  expect(attachmentRow?.previousElementSibling?.textContent).toContain(
    "SRT · Shared by Guest workspace",
  );
  expect(fieldColumn?.nextElementSibling?.textContent).toContain("Add to scene");
  expect(attachmentRow?.classList.contains("order-2")).toBe(true);
  expect(attachmentRow?.classList.contains("lg:order-none")).toBe(true);
  expect(row?.querySelector('button[aria-label="Actions for Received camera"]')).not.toBeNull();
  expect(attachmentRow?.querySelector('button[aria-haspopup="menu"]')).toBeNull();
  expect(input.readOnly).toBe(true);
  expect(input.value).toBe("srt://••••••••");
  expect(field?.outerHTML).not.toContain(url);
  const copy = Array.from(field?.querySelectorAll("button") ?? []).find(
    (button) => button.textContent === "Copy",
  );
  const reveal = field?.querySelector<HTMLButtonElement>('button[aria-label="Show Playback URL"]');
  if (!copy || !reveal) throw new Error("Missing address controls");
  expect(reveal.textContent).toBe("");
  const writeText = vi.fn(async (_value: string) => {});
  const clipboard = Object.getOwnPropertyDescriptor(navigator, "clipboard");
  Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText } });
  try {
    await act(() => copy.click());
    expect(writeText.mock.calls).toEqual([[url]]);
    expect(input.value).not.toContain(url);
  } finally {
    if (clipboard) Object.defineProperty(navigator, "clipboard", clipboard);
    else Reflect.deleteProperty(navigator, "clipboard");
  }
  const sizing = [input.className, fieldColumn?.className, attachmentRow?.className];
  await act(() => reveal.click());
  expect(input.value).toBe(url);
  expect([input.className, fieldColumn?.className, attachmentRow?.className]).toEqual(sizing);
  input.setSelectionRange(url.length - 5, url.length);
  expect(input.value.slice(input.selectionStart ?? 0, input.selectionEnd ?? 0)).toBe("watch");
  await act(() => reveal.click());
  expect(input.value).toBe("srt://••••••••");
  expect(field?.outerHTML).not.toContain(url);
});

it("only clears the displayed code when its own share is revoked", async () => {
  await renderFeeds();
  const button = async (parent: ParentNode, text: string) =>
    vi.waitFor(() => {
      const match = Array.from(parent.querySelectorAll("button")).find(
        (element) => element.textContent === text && !element.disabled,
      );
      if (!match) throw new Error(`Missing enabled ${text} button`);
      return match;
    });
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
  await renderFeeds();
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

it("shows the active share limit when creating a share is rejected", async () => {
  const message =
    "This feed already has 25 active shares. Revoke a share or wait for one to expire or be used up.";
  createShare.mockResolvedValueOnce({
    response: { ok: false, status: 403 },
    error: { error: { code: "feed_share_limit", message } },
  });
  await renderFeeds();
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
  await select("OBS playback source", "Camera — Media Source (already saved)");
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

  await select("OBS playback source", "Second camera — Media Source");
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
  await vi.waitFor(() => {
    expect(document.body.textContent).toContain("Linked to first · Studio");
    expect(document.body.textContent).toContain("Video only");
  });
  await select("Switcher", "Studio");
  await select("Stream server", "first");
  await select("Switcher", "Mobile");
  expect(selectTrigger("Stream server")?.textContent).toBe("first · Studio");
  await select("OBS import switcher", "Studio");
  await select("OBS playback source", "Camera — Media Source (already saved)");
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
