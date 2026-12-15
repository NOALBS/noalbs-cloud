import { i18n } from "@lingui/core";
import { I18nProvider } from "@lingui/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, type ReactNode, StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { toast } from "sonner";
import { afterEach, expect, it, vi } from "vitest";
import { streamInfoBroadcastsPath, streamInfoPath, streamInfoPresetsPath } from "@/lib/stream-info";
import { StreamInfoEditor } from "./stream-info-editor";

const { patch, get, post } = vi.hoisted(() => ({ patch: vi.fn(), get: vi.fn(), post: vi.fn() }));

vi.mock("@/api/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/api/client")>()),
  api: {
    GET: async (
      path: string,
      options: { params: { path: { channel_id?: string }; query?: { status: string } } },
    ) => {
      const response = new Response();
      const override = get(path, options.params.path.channel_id);
      if (override !== undefined) return override;
      if (path === streamInfoBroadcastsPath) {
        const status = options.params.query?.status;
        return {
          response,
          data: {
            broadcasts: [
              {
                id: `${status}-id`,
                title: status,
                description: `${status} description`,
                category_id: status === "upcoming" ? "24" : undefined,
              },
            ],
          },
        };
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
    POST: async (path: string, options: unknown) =>
      path === streamInfoPresetsPath
        ? post(path, options)
        : {
            response: new Response(),
            data: [{ channel_id: "yt", categories: [{ id: "20", name: "Gaming" }] }],
          },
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
        <select
          value={value}
          onChange={(event) => {
            if (value !== event.target.value) onValueChange(event.target.value);
          }}
        >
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
  get.mockReset();
  post.mockReset();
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

async function submit(count = 1) {
  const update = await vi.waitFor(() => {
    const button = [...document.querySelectorAll("button")].find((item) =>
      item.textContent?.startsWith(`Update ${count} destination`),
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

function field(name: string) {
  return document.querySelector<HTMLInputElement>(`input[id$="-${name}"]`);
}

function channel(id: string, platform: string, editing_enabled = true) {
  return { channel_id: id, platform, display_name: id, configured: true, editing_enabled };
}

function result(data: unknown) {
  return { response: new Response(), data };
}

it("prefills selected channels by platform, without requesting YouTube current info", async () => {
  get.mockImplementation((path, id) => {
    if (path === streamInfoPath)
      return result([
        channel("kick", "kick"),
        channel("tw", "twitch"),
        channel("yt", "youtube"),
        channel("locked", "kick", false),
      ]);
    if (path === `${streamInfoPath}/{channel_id}`)
      return result(
        id === "tw"
          ? {
              title: "Twitch title",
              tags: ["TwitchTag"],
              category: { id: "123", name: "Twitch game" },
              twitch: { broadcaster_language: "en" },
            }
          : { title: "Kick title", tags: ["KickTag"], category: { id: "456", name: "Kick game" } },
      );
  });
  await openEditor();
  await vi.waitFor(() => expect(field("title")?.value).toBe("Twitch title"));
  expect(field("tags")?.value).toBe("TwitchTag");
  expect(document.querySelector("textarea")?.value).toBe("active description");
  expect(
    document.querySelector<HTMLInputElement>('input[placeholder="Leave unchanged"][maxlength="5"]')
      ?.value,
  ).toBe("en");
  expect(selectWithOption("123")?.value).toBe("123");
  expect(selectWithOption("456")?.value).toBe("456");
  expect(document.body.textContent).toContain("Selected channels have different titles.");
  expect(document.body.textContent).toContain("Enable stream editing");
  expect(
    get.mock.calls
      .filter(([path]) => path === `${streamInfoPath}/{channel_id}`)
      .map(([, id]) => id)
      .sort(),
  ).toEqual(["kick", "tw"]);
  expect(get.mock.calls.filter(([path]) => path === streamInfoBroadcastsPath)).toEqual([
    [streamInfoBroadcastsPath, "yt"],
  ]);
});

it("updates untouched YouTube fields from the picked event, but only submits the edited title", async () => {
  await openEditor();
  await vi.waitFor(() => expect(field("title")?.value).toBe("active"));
  await act(async () => {
    const title = field("title");
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set?.call(
      title,
      "Edited title",
    );
    title?.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await choose("upcoming");
  await choose("upcoming-id");
  await vi.waitFor(() => expect(selectWithOption("24")?.value).toBe("24"));
  expect(field("title")?.value).toBe("Edited title");
  expect(document.querySelector("textarea")?.value).toBe("upcoming description");
  await submit();
  expect(patch).toHaveBeenCalledWith(
    expect.any(String),
    expect.objectContaining({
      body: {
        fields: { title: "Edited title" },
        targets: [{ channel_id: "yt", broadcast_id: "upcoming-id", category_id: undefined }],
      },
    }),
  );
});

it("does not fill omitted preset fields when current info arrives later", async () => {
  let resolve: (value: ReturnType<typeof result>) => void = () => {};
  const pending = new Promise<ReturnType<typeof result>>((done) => {
    resolve = done;
  });
  get.mockImplementation((path) => {
    if (path === streamInfoPath) return result([channel("tw", "twitch")]);
    if (path === `${streamInfoPath}/{channel_id}`) return pending;
    if (path === streamInfoPresetsPath)
      return result([
        {
          id: "preset",
          name: "Preset",
          values: { fields: { title: "Preset title" }, categories: {} },
        },
      ]);
  });
  await openEditor();
  await choose("preset");
  const load = [...document.querySelectorAll("button")].find(
    (button) => button.textContent === "Load",
  );
  await act(async () => load?.click());
  expect(field("title")?.value).toBe("Preset title");
  await act(async () => resolve(result({ title: "Current title", tags: ["CurrentTag"] })));
  await vi.waitFor(() => expect(document.body.textContent).not.toContain("Loading…"));
  expect(field("title")?.value).toBe("Preset title");
  expect(field("tags")?.value).toBe("");
});

it("unchecking clear tags doesn't turn prefilled tags into an edit", async () => {
  get.mockImplementation((path) => {
    if (path === streamInfoPath) return result([channel("tw", "twitch")]);
    if (path === `${streamInfoPath}/{channel_id}`)
      return result({ title: "Current title", tags: ["CurrentTag"] });
  });
  await openEditor();
  await vi.waitFor(() => expect(field("tags")?.value).toBe("CurrentTag"));
  const clear = [...document.querySelectorAll("label")]
    .find((label) => label.textContent === "Clear tags")
    ?.querySelector("input");
  expect(clear).toBeTruthy();
  await act(async () => clear?.click());
  await act(async () => clear?.click());
  await act(async () => {
    const title = field("title");
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set?.call(
      title,
      "New title",
    );
    title?.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await submit();
  expect(patch.mock.calls[0]?.[1].body.fields.tags).toBeUndefined();
});

it("allows the first Twitch channel's values to be explicitly applied when channels differ", async () => {
  get.mockImplementation((path, id) => {
    if (path === streamInfoPath)
      return result([channel("first", "twitch"), channel("second", "twitch")]);
    if (path === `${streamInfoPath}/{channel_id}`) {
      const first = id === "first";
      return result({
        category: { id: first ? "100" : "200", name: id },
        twitch: {
          is_branded_content: first,
          content_classification_labels: first ? [{ id: "Gambling", is_enabled: true }] : [],
        },
      });
    }
  });
  await openEditor();
  await vi.waitFor(() => expect(selectWithOption("100")?.value).toBe("_unchanged"));
  for (const label of ["Branded content", "Gambling"]) {
    const select = [...document.querySelectorAll("label")]
      .find((item) => item.textContent === label)
      ?.parentElement?.querySelector("select");
    expect(select?.value).toBe("_unchanged");
    await act(async () => {
      if (!select) throw new Error(`Missing ${label}`);
      select.value = "true";
      select.dispatchEvent(new Event("change", { bubbles: true }));
    });
  }
  await choose("100");
  await submit(2);
  const call = patch.mock.calls[0];
  if (!call) throw new Error("Missing update request");
  const { fields, targets } = call[1].body;
  expect(fields.twitch).toEqual({
    is_branded_content: true,
    content_classification_labels: [{ id: "Gambling", is_enabled: true }],
  });
  expect(targets.map(({ category_id }: { category_id: string }) => category_id)).toEqual([
    "100",
    "100",
  ]);
});

it("saves Twitch classifications shown as Off in a preset", async () => {
  get.mockImplementation((path) => {
    if (path === streamInfoPath) return result([channel("tw", "twitch")]);
    if (path === `${streamInfoPath}/{channel_id}`)
      return result({
        twitch: { content_classification_labels: [{ id: "Gambling", is_enabled: true }] },
      });
  });
  post.mockResolvedValue(result({ id: "preset", name: "Preset" }));
  await openEditor();
  await vi.waitFor(() => expect(document.body.textContent).not.toContain("Loading…"));
  await act(async () => {
    const name = field("preset");
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set?.call(name, "Preset");
    name?.dispatchEvent(new Event("input", { bubbles: true }));
  });
  const save = [...document.querySelectorAll("button")].find(
    (button) => button.textContent === "Save preset",
  );
  await act(async () => save?.click());
  await vi.waitFor(() => expect(post).toHaveBeenCalled());
  expect(post.mock.calls[0]?.[1].body.values.fields.twitch.content_classification_labels).toEqual(
    expect.arrayContaining([
      { id: "Gambling", is_enabled: true },
      { id: "SexualThemes", is_enabled: false },
    ]),
  );
});
