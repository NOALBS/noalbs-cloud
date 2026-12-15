import { t } from "@lingui/core/macro";
import { useLingui } from "@lingui/react";
import { Plural, Trans } from "@lingui/react/macro";
import {
  useInfiniteQuery,
  useMutation,
  useQueries,
  useQuery,
  useQueryClient,
} from "@tanstack/react-query";
import { ListVideo } from "lucide-react";
import {
  type Dispatch,
  type ReactNode,
  type SetStateAction,
  useEffect,
  useId,
  useRef,
  useState,
} from "react";
import { toast } from "sonner";
import { ApiRequestError, api, apiWithTimeout, unwrap } from "@/api/client";
import type { components } from "@/api/schema";
import { ConfirmButton } from "@/components/billing/confirm-button";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
  DialogTrigger,
} from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { useSwitcher } from "@/hooks/use-switcher";
import { grantErrorMessage } from "@/lib/chat";
import { errorMessage } from "@/lib/errors";
import { isSupport } from "@/lib/permissions";
import { platformLabel } from "@/lib/platforms";
import {
  type Destination,
  failedStreamTargets,
  parseStreamTags,
  type StreamCategories,
  type StreamFields,
  type StreamOutcome,
  type StreamTarget,
  streamCategory,
  streamInfoBroadcastsPath,
  streamInfoConnectUrl,
  streamInfoPath,
  streamInfoPresetsPath,
  streamTargetIssue,
} from "@/lib/stream-info";

type Preset = components["schemas"]["PresetDto"];
type Path = ReturnType<typeof useSwitcher>["path"];
type Platform = Destination["platform"];
type BroadcastSelection = { status: string; id?: string };
type BroadcastPage = components["schemas"]["BroadcastPage"];
type Metadata = components["schemas"]["Metadata"];
const defaultBroadcast: BroadcastSelection = { status: "active" };
type Draft = {
  title: string;
  tags: string;
  description: string;
  clearTags: boolean;
  clearDescription: boolean;
  twitch: NonNullable<StreamFields["twitch"]>;
};
const emptyDraft: Draft = {
  title: "",
  tags: "",
  description: "",
  clearTags: false,
  clearDescription: false,
  twitch: {},
};
const unchanged = "_unchanged";
const platforms = ["twitch", "kick", "youtube"] as const;
const twitchClassificationIds = [
  "DrugsIntoxication",
  "Gambling",
  "ProfanityVulgarity",
  "SexualThemes",
  "ViolentGraphic",
  "DebatedSocialIssuesAndPolitics",
] as const;
const writeApi = apiWithTimeout(90_000);

function categoryLabel(value: string) {
  return t`Category #${value}`;
}

function issueMessage(code: string) {
  switch (code) {
    case "updated":
      return t`Updated`;
    case "needs_consent":
      return t`Enable stream editing first.`;
    case "not_configured":
      return t`This platform isn’t set up on this server.`;
    case "not_linked":
      return t`This channel is no longer linked.`;
    case "no_broadcast":
    case "choose_broadcast":
      return t`Choose a YouTube event.`;
    case "rate_limited":
      return t`The platform is limiting requests. Try again later.`;
    case "title":
      return t`Enter a valid title (up to 140 characters on Twitch or 100 on YouTube; no < or > on YouTube).`;
    case "twitch_tags":
      return t`Twitch accepts up to 10 tags of 25 letters or numbers each.`;
    case "kick_tags":
      return t`Kick accepts up to 10 tags.`;
    case "description":
      return t`Use at most 5,000 characters and no < or > in the YouTube description.`;
    case "language":
      return t`Use a two-letter Twitch language code or “other”.`;
    case "invalid_field":
      return t`Check the fields for this channel.`;
    case "no_changes":
      return t`No changes for this channel.`;
    default:
      return t`Couldn’t update this channel. Try again.`;
  }
}

export function StreamInfoEditor({
  connected,
  grantError,
  onReturn,
}: {
  connected?: string;
  grantError?: string;
  onReturn: () => void;
}) {
  const [open, setOpen] = useState(Boolean(connected || grantError));
  const handledReturn = useRef(false);
  useEffect(() => {
    if (!connected && !grantError) {
      handledReturn.current = false;
      return;
    }
    if (handledReturn.current) return;
    handledReturn.current = true;
    const platform = platformLabel(connected ?? "");
    if (connected) toast.success(t`Stream editing enabled for ${platform}.`);
    if (grantError) {
      toast.error(
        grantError === "wrong_channel"
          ? t`Sign in as the linked broadcaster channel.`
          : grantError === "missing_refresh_token"
            ? t`The platform didn’t allow offline access. Try connecting again.`
            : grantErrorMessage(grantError),
      );
    }
    onReturn();
  }, [connected, grantError, onReturn]);
  return (
    <Dialog open={open} onOpenChange={setOpen}>
      <DialogTrigger asChild>
        <Button variant="outline" size="sm">
          <ListVideo />
          <Trans>Stream info</Trans>
        </Button>
      </DialogTrigger>
      <DialogContent className="max-h-[90dvh] overflow-y-auto sm:max-w-3xl">
        <DialogHeader>
          <DialogTitle>
            <Trans>Stream info</Trans>
          </DialogTitle>
          <DialogDescription>
            <Trans>Update the stream details on your selected channels.</Trans>
          </DialogDescription>
        </DialogHeader>
        <Editor />
      </DialogContent>
    </Dialog>
  );
}

function Editor() {
  const fieldId = useId();
  const { path, actor, workspace, switcher } = useSwitcher();
  const client = useQueryClient();
  const key = ["stream-info", path];
  const capabilities = useQuery({
    queryKey: key,
    queryFn: ({ signal }) => unwrap(api.GET(streamInfoPath, { params: { path }, signal })),
  });
  const presets = useQuery({
    queryKey: [...key, "presets"],
    queryFn: ({ signal }) => unwrap(api.GET(streamInfoPresetsPath, { params: { path }, signal })),
  });
  const [picked, setPicked] = useState<string[] | null>(null);
  const [edits, setEdits] = useState<Partial<Draft>>({});
  const [presetLoaded, setPresetLoaded] = useState(false);
  const [labelEdits, setLabelEdits] = useState<Record<string, boolean | undefined>>({});
  const [search, setSearch] = useState("");
  const [query, setQuery] = useState("");
  const [categories, setCategories] = useState<StreamCategories>({});
  const [knownCategories, setKnownCategories] = useState<Record<string, string>>({});
  const [broadcasts, setBroadcasts] = useState<Record<string, BroadcastSelection>>({});
  const [broadcastPages, setBroadcastPages] = useState<Record<string, BroadcastPage[]>>({});
  const [outcomes, setOutcomes] = useState<StreamOutcome[]>([]);
  const [attempted, setAttempted] = useState<Destination[]>([]);
  const [presetId, setPresetId] = useState("");
  const [presetName, setPresetName] = useState("");
  const storageKey = `stream-info-category:${switcher.id}`;
  const [lastYoutube, setLastYoutube] = useState(() => {
    try {
      return localStorage.getItem(storageKey);
    } catch {
      return null;
    }
  });
  const destinations = capabilities.data ?? [];
  const selected = destinations.filter(
    ({ channel_id }) => picked == null || picked.includes(channel_id),
  );
  const selectedIds = selected.map(({ channel_id }) => channel_id);
  const currentChannels = selected.filter(
    ({ platform, editing_enabled, configured }) =>
      platform !== "youtube" && editing_enabled && configured,
  );
  const currentInfo = useQueries({
    queries: currentChannels.map(({ channel_id }) => ({
      queryKey: [...key, "current", channel_id],
      queryFn: ({ signal }: { signal: AbortSignal }) =>
        unwrap(
          api.GET(`${streamInfoPath}/{channel_id}`, {
            params: { path: { ...path, channel_id } },
            signal,
          }),
        ),
    })),
  });
  const metadata = platforms.flatMap((platform) =>
    selected.flatMap((destination) => {
      const { channel_id, editing_enabled, configured } = destination;
      if (destination.platform !== platform || !configured || !editing_enabled) return [];
      let info: Metadata | undefined;
      if (platform === "youtube") {
        const selection = broadcasts[channel_id] ?? defaultBroadcast;
        const pages = broadcastPages[`${channel_id}:${selection.id ? selection.status : "active"}`];
        const events = pages?.flatMap((page) => page.broadcasts);
        const event = selection.id
          ? events?.find(({ id }) => id === selection.id)
          : events?.length === 1 && pages?.length === 1 && !pages[0]?.next_page_token
            ? events[0]
            : undefined;
        if (event) {
          info = {
            title: event.title,
            description: event.description,
            category: event.category_id ? { id: event.category_id, name: "" } : undefined,
          };
        }
      } else {
        info = currentInfo[currentChannels.indexOf(destination)]?.data;
      }
      return info ? [{ platform, info }] : [];
    }),
  );
  const currentTitle = metadata.find(({ info }) => info.title != null)?.info.title;
  const differentTitles =
    new Set(metadata.flatMap(({ info }) => (info.title == null ? [] : [info.title]))).size > 1;
  const currentTags = metadata.find(({ info }) => info.tags != null)?.info.tags;
  const currentDescription = metadata.find(({ info }) => info.description != null)?.info
    .description;
  const currentTwitch = metadata.find(({ info }) => info.twitch != null)?.info.twitch;
  const twitchMetadata = metadata.flatMap(({ info }) => (info.twitch ? [info.twitch] : []));
  const brandedValues = new Set(twitchMetadata.map(({ is_branded_content }) => is_branded_content));
  const mixedLabels = new Set(
    twitchMetadata.flatMap(({ content_classification_labels }) =>
      (content_classification_labels ?? []).flatMap(({ id }) =>
        twitchMetadata.some(
          (row) =>
            row.content_classification_labels &&
            !row.content_classification_labels.some((label) => label.id === id && label.is_enabled),
        )
          ? [id]
          : [],
      ),
    ),
  );
  const currentLabels = presetLoaded ? undefined : currentTwitch?.content_classification_labels;
  const inactiveLabels = currentLabels
    ? twitchClassificationIds
        .filter((id) => !currentLabels.some((label) => label.id === id))
        .map((id) => ({ id, is_enabled: false }))
    : [];
  const labels = [
    ...[...(currentLabels ?? []), ...inactiveLabels].filter(
      ({ id }) => !(id in labelEdits) && !mixedLabels.has(id),
    ),
    ...Object.entries(labelEdits).flatMap(([id, value]) =>
      value === undefined ? [] : [{ id, is_enabled: value }],
    ),
  ];
  const draft: Draft = {
    ...emptyDraft,
    title: currentTitle ?? "",
    tags: currentTags?.join(", ") ?? "",
    description: currentDescription ?? "",
    ...edits,
    twitch: {
      ...(presetLoaded ? {} : currentTwitch),
      ...(!presetLoaded && brandedValues.size > 1 ? { is_branded_content: undefined } : {}),
      ...edits.twitch,
      content_classification_labels: labels,
    },
  };
  const searchableIds = selected
    .filter(({ editing_enabled, configured }) => editing_enabled && configured)
    .map(({ channel_id }) => channel_id);
  const categoryResults = useQuery({
    queryKey: [...key, "categories", query, searchableIds],
    enabled:
      searchableIds.length > 0 &&
      (query !== "" || selected.some(({ platform }) => platform === "youtube")),
    queryFn: ({ signal }) =>
      unwrap(
        api.POST(`${streamInfoPath}/categories`, {
          params: { path },
          body: { query, channel_ids: searchableIds },
          signal,
        }),
      ),
  });
  const twitchSelected = selected.some(({ platform }) => platform === "twitch");
  const tagsEnabled = selected.some(({ platform }) => platform !== "youtube");
  const tags = parseStreamTags(draft.tags);
  const editedTags = parseStreamTags(edits.tags ?? "");
  const fields: StreamFields = {
    title: edits.title || undefined,
    tags: edits.clearTags ? [] : editedTags.length ? editedTags : undefined,
    description: edits.clearDescription ? "" : edits.description || undefined,
    twitch: {
      ...edits.twitch,
      content_classification_labels: labels.filter(({ id }) => id in labelEdits),
    },
  };

  const categoryOptions = (platform: Platform) => {
    const ids = new Set(
      selected
        .filter((destination) => destination.platform === platform)
        .map(({ channel_id }) => channel_id),
    );
    return [
      ...new Map(
        categoryResults.data
          ?.filter((row) => ids.has(row.channel_id))
          .flatMap((row) => row.categories.map((category) => [category.id, category] as const)),
      ).values(),
    ];
  };
  const currentCategory = (platform: Platform) =>
    metadata.find((row) => row.platform === platform && row.info.category)?.info.category;
  const mixedCategories = (platform: Platform) =>
    new Set(
      metadata.filter((row) => row.platform === platform).map(({ info }) => info.category?.id),
    ).size > 1;
  const targetCategory = (platform: Platform) => {
    if (categories[platform] !== undefined || !currentCategory(platform))
      return streamCategory(
        platform,
        categories[platform],
        categoryOptions(platform),
        lastYoutube,
        query,
      );
    if (!query) return undefined;
    const options = categoryOptions(platform);
    return platform === "youtube"
      ? options.find(({ name }) => name.toLowerCase().includes(query.toLowerCase()))?.id
      : options[0]?.id;
  };
  const categoryId = (platform: Platform) =>
    targetCategory(platform) ??
    (categories[platform] === undefined && !mixedCategories(platform)
      ? currentCategory(platform)?.id
      : undefined);
  const targetFor = (destination: Destination): StreamTarget => ({
    channel_id: destination.channel_id,
    category_id: targetCategory(destination.platform),
    broadcast_id: broadcasts[destination.channel_id]?.id,
  });
  const updates = useMutation({
    mutationFn: async ({ targets, retry }: { targets: Destination[]; retry: boolean }) => {
      const changes = {
        ...fields,
        twitch: targets.some(({ platform }) => platform === "twitch") ? fields.twitch : undefined,
      };
      const valid: StreamTarget[] = [];
      const received: StreamOutcome[] = [];
      let hasTagTarget = false;
      for (const destination of targets) {
        const target = targetFor(destination);
        const status = streamTargetIssue(destination, changes, target);
        if (status) received.push({ channel_id: target.channel_id, status });
        else {
          valid.push(target);
          hasTagTarget ||= destination.platform !== "youtube";
        }
      }
      if (valid.length) {
        const outcomes = await unwrap(
          writeApi.PATCH(streamInfoPath, {
            params: { path },
            body: {
              fields: { ...changes, tags: hasTagTarget ? changes.tags : undefined },
              targets: valid,
            },
          }),
        );
        received.push(...outcomes);
        const category = targetCategory("youtube");
        if (
          category &&
          outcomes.some(
            ({ status, channel_id }) =>
              status === "updated" &&
              targets.some(
                (target) => target.channel_id === channel_id && target.platform === "youtube",
              ),
          )
        ) {
          setLastYoutube(category);
          try {
            localStorage.setItem(storageKey, category);
          } catch {
            // The last-used category still lasts for this editing session.
          }
        }
      }
      return { received, targets, retry };
    },
    onSuccess: ({ received, targets, retry }) => {
      if (!retry) setAttempted(targets);
      setOutcomes((prior) =>
        retry
          ? prior.map(
              (row) => received.find(({ channel_id }) => channel_id === row.channel_id) ?? row,
            )
          : targets.flatMap(({ channel_id }) =>
              received.filter((row) => row.channel_id === channel_id),
            ),
      );
      if (received.some(({ status }) => status === "needs_consent"))
        void client.invalidateQueries({ queryKey: key });
    },
    onError: (error) => toast.error(errorMessage(error)),
  });
  const failedIds = new Set(
    failedStreamTargets(attempted.map(targetFor), outcomes).map(({ channel_id }) => channel_id),
  );
  const failed = selected.filter(({ channel_id }) => failedIds.has(channel_id));
  const preset = presets.data?.find(({ id }) => id === presetId);
  function loadPreset(preset: Preset) {
    const { fields, categories } = preset.values;
    setPresetLoaded(true);
    setEdits({
      title: fields.title ?? "",
      tags: fields.tags?.join(", ") ?? "",
      description: fields.description ?? "",
      clearTags: fields.tags?.length === 0,
      clearDescription: fields.description === "",
      twitch: fields.twitch ?? {},
    });
    setLabelEdits(
      Object.fromEntries(
        fields.twitch?.content_classification_labels?.map(({ id, is_enabled }) => [
          id,
          is_enabled,
        ]) ?? [],
      ),
    );
    setCategories({
      twitch: categories.twitch ?? null,
      kick: categories.kick ?? null,
      youtube: categories.youtube ?? null,
    });
  }
  const save = useMutation({
    mutationFn: async (action: "create" | "replace" | "delete") => {
      const params = { ...path, preset_id: presetId };
      if (action === "delete") {
        await unwrap(
          api.DELETE(`${streamInfoPresetsPath}/{preset_id}`, { params: { path: params } }),
        );
        return undefined;
      }
      const body = {
        name: presetName.trim(),
        values: {
          fields: {
            title: draft.title || undefined,
            tags: draft.clearTags ? [] : tags.length ? tags : undefined,
            description: draft.clearDescription ? "" : draft.description || undefined,
            twitch: draft.twitch,
          },
          categories: Object.fromEntries(
            platforms.map((platform) => [platform, categoryId(platform)]),
          ),
        },
      };
      return action === "replace"
        ? unwrap(
            api.PUT(`${streamInfoPresetsPath}/{preset_id}`, { params: { path: params }, body }),
          )
        : unwrap(api.POST(streamInfoPresetsPath, { params: { path }, body }));
    },
    onSuccess: (row) => {
      void client.invalidateQueries({ queryKey: [...key, "presets"] });
      setPresetId(row?.id ?? "");
      setPresetName(row?.name ?? "");
    },
    onError: (error) => toast.error(errorMessage(error)),
  });
  const busy = updates.isPending || save.isPending;
  const returnTo = window.location.pathname;
  return (
    <>
      {capabilities.isPending ? (
        <p role="status">
          <Trans>Loading…</Trans>
        </p>
      ) : capabilities.isError ? (
        <p role="alert">{errorMessage(capabilities.error)}</p>
      ) : !destinations.length ? (
        <p className="text-sm text-muted-foreground">
          <Trans>Link a channel in Chat before editing stream info.</Trans>
        </p>
      ) : (
        <>
          <fieldset disabled={busy} className="grid gap-2">
            <legend className="mb-2 text-sm font-semibold">
              <Trans>Destinations</Trans>
            </legend>
            <label className="flex items-center gap-2 text-sm">
              <input
                type="checkbox"
                className="accent-primary"
                checked={picked === null}
                onChange={(event) => setPicked(event.target.checked ? null : [])}
              />
              <Trans>All destinations</Trans>
            </label>
            <ul className="divide-y divide-divider rounded-lg border">
              {destinations.map((destination) => {
                const { channel_id, display_name, platform, configured, editing_enabled } =
                  destination;
                const checked = selectedIds.includes(channel_id);
                return (
                  <li
                    key={channel_id}
                    className="flex flex-wrap items-center justify-between gap-x-3 gap-y-1 px-3 py-2"
                  >
                    <label className="flex min-w-0 items-center gap-2 text-sm">
                      <input
                        type="checkbox"
                        className="accent-primary"
                        checked={checked}
                        onChange={() =>
                          setPicked(
                            checked
                              ? selectedIds.filter((id) => id !== channel_id)
                              : [...selectedIds, channel_id],
                          )
                        }
                      />
                      <span className="truncate font-medium">{display_name}</span>
                      <span className="text-muted-foreground">{platformLabel(platform)}</span>
                    </label>
                    {!configured ? (
                      <span className="text-xs text-muted-foreground">
                        {issueMessage("not_configured")}
                      </span>
                    ) : (
                      !editing_enabled &&
                      (isSupport(actor) ? (
                        <span className="text-xs text-muted-foreground">
                          <Trans>Ask the broadcaster to enable stream editing.</Trans>
                        </span>
                      ) : (
                        <Button variant="outline" size="sm" disabled={busy} asChild>
                          <a
                            href={streamInfoConnectUrl(
                              workspace.id,
                              switcher.id,
                              channel_id,
                              returnTo,
                            )}
                          >
                            <Trans>Enable stream editing</Trans>
                          </a>
                        </Button>
                      ))
                    )}
                    {checked && editing_enabled && platform === "youtube" && (
                      <div className="w-full min-w-0 pl-5">
                        <BroadcastPicker
                          path={path}
                          channel={channel_id}
                          selection={broadcasts[channel_id] ?? defaultBroadcast}
                          onPages={setBroadcastPages}
                          onChange={(selection) =>
                            setBroadcasts((current) => ({ ...current, [channel_id]: selection }))
                          }
                          disabled={busy}
                        />
                      </div>
                    )}
                    {checked && currentInfo[currentChannels.indexOf(destination)]?.isPending && (
                      <p role="status" className="text-xs text-muted-foreground">
                        <Trans>Loading…</Trans>
                      </p>
                    )}
                    {checked && currentInfo[currentChannels.indexOf(destination)]?.isError && (
                      <p role="alert" className="text-xs text-muted-foreground">
                        <Trans>Couldn’t load current stream info.</Trans>
                      </p>
                    )}
                    {checked &&
                    (Object.keys(edits).length > 0 || Object.keys(labelEdits).length > 0) ? (
                      <Validation
                        destination={destination}
                        fields={fields}
                        target={targetFor(destination)}
                      />
                    ) : null}
                  </li>
                );
              })}
            </ul>
          </fieldset>
          <fieldset disabled={busy} className="grid gap-3 border-t pt-4">
            <legend className="sr-only">
              <Trans>Stream info</Trans>
            </legend>
            <div className="grid gap-3 sm:grid-cols-2">
              <label htmlFor={`${fieldId}-title`} className="grid gap-1.5 text-sm font-medium">
                <Trans>Title</Trans>
                <Input
                  id={`${fieldId}-title`}
                  value={draft.title}
                  placeholder={t`Leave unchanged`}
                  onChange={(event) => setEdits({ ...edits, title: event.target.value })}
                />
                {differentTitles && (
                  <span className="text-xs font-normal text-muted-foreground">
                    <Trans>Selected channels have different titles.</Trans>
                  </span>
                )}
              </label>
              <label htmlFor={`${fieldId}-tags`} className="grid gap-1.5 text-sm font-medium">
                <Trans>Tags (Twitch and Kick only, comma-separated)</Trans>
                <Input
                  id={`${fieldId}-tags`}
                  value={draft.tags}
                  disabled={!tagsEnabled || draft.clearTags}
                  placeholder={t`Leave unchanged`}
                  onChange={(event) => setEdits({ ...edits, tags: event.target.value })}
                />
              </label>
            </div>
            <label className="flex items-center gap-2 text-sm">
              <input
                type="checkbox"
                className="accent-primary"
                checked={draft.clearTags}
                disabled={!tagsEnabled}
                onChange={(event) => setEdits({ ...edits, clearTags: event.target.checked })}
              />
              <Trans>Clear tags</Trans>
            </label>
            <label className="grid gap-1.5 text-sm font-medium">
              <Trans>Description (YouTube only)</Trans>
              <textarea
                className="min-h-16 rounded-md border bg-transparent px-3 py-2 text-sm focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none disabled:opacity-50"
                value={draft.description}
                disabled={draft.clearDescription}
                placeholder={t`Leave unchanged`}
                onChange={(event) => setEdits({ ...edits, description: event.target.value })}
              />
            </label>
            <label className="flex items-center gap-2 text-sm">
              <input
                type="checkbox"
                className="accent-primary"
                checked={draft.clearDescription}
                onChange={(event) => setEdits({ ...edits, clearDescription: event.target.checked })}
              />
              <Trans>Clear description</Trans>
            </label>
          </fieldset>
          <section className="grid gap-2 border-t pt-4">
            <form
              className="flex items-end gap-2"
              onSubmit={(event) => {
                event.preventDefault();
                if (search.trim() === query) void categoryResults.refetch();
                else setQuery(search.trim());
              }}
            >
              <label
                htmlFor={`${fieldId}-category`}
                className="grid flex-1 gap-1.5 text-sm font-semibold"
              >
                <Trans>Category search</Trans>
                <Input
                  id={`${fieldId}-category`}
                  value={search}
                  onChange={(event) => setSearch(event.target.value)}
                  placeholder={t`Search categories`}
                  maxLength={100}
                  disabled={busy}
                />
              </label>
              <Button
                variant="outline"
                disabled={busy || !searchableIds.length || categoryResults.isFetching}
              >
                <Trans>Search</Trans>
              </Button>
            </form>
            {categoryResults.isError && (
              <p role="alert" className="text-sm">
                {errorMessage(categoryResults.error)}
              </p>
            )}
            <div className="grid gap-2 sm:grid-cols-3">
              {platforms
                .filter((platform) =>
                  selected.some(
                    (row) => row.platform === platform && row.editing_enabled && row.configured,
                  ),
                )
                .map((platform) => {
                  const label = platformLabel(platform);
                  const options = [
                    ...new Map(
                      [
                        ...metadata.flatMap(({ platform: source, info }) =>
                          source === platform && info.category ? [info.category] : [],
                        ),
                        ...categoryOptions(platform),
                      ].map((category) => [category.id, category] as const),
                    ).values(),
                  ];
                  const value = categoryId(platform);
                  const categoryError = categoryResults.data?.find(
                    (row) =>
                      row.error &&
                      selected.some(
                        (destination) =>
                          destination.channel_id === row.channel_id &&
                          destination.platform === platform,
                      ),
                  )?.error;
                  return (
                    <div key={platform} className="grid gap-1">
                      <Picker
                        label={label}
                        value={value ?? unchanged}
                        disabled={busy}
                        onChange={(value) => {
                          if (value !== unchanged) {
                            const option = options.find(({ id }) => id === value);
                            if (option)
                              setKnownCategories({
                                ...knownCategories,
                                [`${platform}:${value}`]: option.name,
                              });
                          }
                          setCategories({
                            ...categories,
                            [platform]: value === unchanged ? null : value,
                          });
                        }}
                      >
                        <SelectItem value={unchanged}>
                          <Trans>Leave unchanged</Trans>
                        </SelectItem>
                        {value && !options.some(({ id }) => id === value) && (
                          <SelectItem value={value}>
                            {knownCategories[`${platform}:${value}`] ||
                              (currentCategory(platform)?.id === value &&
                                currentCategory(platform)?.name) ||
                              categoryLabel(value)}
                          </SelectItem>
                        )}
                        {options.map(({ id, name }) => (
                          <SelectItem key={id} value={id}>
                            {name || categoryLabel(id)}
                          </SelectItem>
                        ))}
                      </Picker>
                      {categoryError && (
                        <p role="alert" className="text-xs text-destructive-foreground">
                          {issueMessage(categoryError)}
                        </p>
                      )}
                    </div>
                  );
                })}
            </div>
          </section>
          <TwitchEditor
            fields={draft.twitch}
            disabled={busy || !twitchSelected}
            onChange={(twitch) => setEdits({ ...edits, twitch: { ...edits.twitch, ...twitch } })}
            onLabelChange={(id, value) => setLabelEdits({ ...labelEdits, [id]: value })}
          />
        </>
      )}
      <section className="grid gap-2 border-t pt-4">
        <div className="flex flex-wrap items-end gap-2">
          <Picker
            label={t`Presets`}
            value={presetId || unchanged}
            disabled={busy || !presets.data?.length}
            onChange={(id) => {
              setPresetId(id === unchanged ? "" : id);
              setPresetName(presets.data?.find((row) => row.id === id)?.name ?? "");
            }}
          >
            <SelectItem value={unchanged}>
              <Trans>Select a preset</Trans>
            </SelectItem>
            {presets.data?.map(({ id, name }) => (
              <SelectItem key={id} value={id}>
                {name}
              </SelectItem>
            ))}
          </Picker>
          <Button
            variant="outline"
            disabled={!preset || busy}
            onClick={() => preset && loadPreset(preset)}
          >
            <Trans>Load</Trans>
          </Button>
          <ConfirmButton
            variant="outline"
            disabled={!preset || busy}
            title={t`Delete preset?`}
            description={preset?.name}
            confirmLabel={t`Delete`}
            onConfirm={() => save.mutate("delete")}
          >
            <Trans>Delete</Trans>
          </ConfirmButton>
        </div>
        <div className="flex flex-wrap items-end gap-2">
          <label htmlFor={`${fieldId}-preset`} className="grid flex-1 gap-1.5 text-sm font-medium">
            <Trans>Preset name</Trans>
            <Input
              id={`${fieldId}-preset`}
              value={presetName}
              maxLength={80}
              disabled={busy}
              onChange={(event) => setPresetName(event.target.value)}
            />
          </label>
          <Button
            variant="outline"
            disabled={!presetName.trim() || busy}
            onClick={() => save.mutate("create")}
          >
            <Trans>Save preset</Trans>
          </Button>
          <Button
            variant="outline"
            disabled={!preset || !presetName.trim() || busy}
            onClick={() => save.mutate("replace")}
          >
            <Trans>Replace preset</Trans>
          </Button>
        </div>
        {presets.isError && (
          <p role="alert" className="text-sm">
            {errorMessage(presets.error)}
          </p>
        )}
      </section>
      {outcomes.length > 0 && (
        <section aria-live="polite" className="grid gap-2 border-t pt-4 text-sm">
          <h3 className="font-semibold">
            <Trans>Update results</Trans>
          </h3>
          <ul className="grid gap-1">
            {attempted.map((destination) => {
              const outcome = outcomes.find((row) => row.channel_id === destination.channel_id);
              return (
                outcome && (
                  <li key={destination.channel_id}>
                    <strong>
                      {destination.display_name} · {platformLabel(destination.platform)}
                    </strong>
                    : {issueMessage(outcome.status)}
                  </li>
                )
              );
            })}
          </ul>
        </section>
      )}
      <DialogFooter>
        {failed.length > 0 && (
          <Button
            variant="outline"
            disabled={busy || categoryResults.isFetching}
            onClick={() => updates.mutate({ targets: failed, retry: true })}
          >
            <Trans>Retry failed only</Trans>
          </Button>
        )}
        <Button
          disabled={busy || !selected.length || categoryResults.isFetching}
          onClick={() => updates.mutate({ targets: selected, retry: false })}
        >
          {updates.isPending ? (
            <Trans>Updating…</Trans>
          ) : (
            <Plural
              value={selected.length}
              one="Update # destination"
              other="Update # destinations"
            />
          )}
        </Button>
      </DialogFooter>
    </>
  );
}

function Validation({
  destination,
  fields,
  target,
}: {
  destination: Destination;
  fields: StreamFields;
  target: StreamTarget;
}) {
  const issue = streamTargetIssue(destination, fields, target);
  if (!issue || ["needs_consent", "not_configured", "no_changes"].includes(issue)) return null;
  return (
    <p role="status" className="ml-5 w-full text-xs text-destructive-foreground">
      {issueMessage(issue)}
    </p>
  );
}

function Picker({
  label,
  value,
  onChange,
  disabled,
  children,
}: {
  label: string;
  value: string;
  onChange: (value: string) => void;
  disabled?: boolean;
  children: ReactNode;
}) {
  const id = useId();
  return (
    <div className="grid min-w-0 gap-1.5 text-sm font-medium">
      <label htmlFor={id}>{label}</label>
      <Select value={value} onValueChange={onChange} disabled={disabled}>
        <SelectTrigger
          id={id}
          className="w-full min-w-0 *:data-[slot=select-value]:block *:data-[slot=select-value]:truncate"
        >
          <SelectValue />
        </SelectTrigger>
        <SelectContent>{children}</SelectContent>
      </Select>
    </div>
  );
}

function BroadcastPicker({
  path,
  channel,
  selection,
  onPages,
  onChange,
  disabled,
}: {
  path: Path;
  channel: string;
  selection: BroadcastSelection;
  onPages: Dispatch<SetStateAction<Record<string, BroadcastPage[]>>>;
  onChange: (selection: BroadcastSelection) => void;
  disabled: boolean;
}) {
  const { i18n } = useLingui();
  const { status, id } = selection;
  const events = useInfiniteQuery({
    queryKey: ["stream-info", path, "broadcasts", channel, status],
    queryFn: ({ pageParam, signal }) =>
      unwrap(
        api.GET(streamInfoBroadcastsPath, {
          params: {
            path: { ...path, channel_id: channel },
            query: { status, page_token: pageParam },
          },
          signal,
        }),
      ),
    initialPageParam: undefined as string | undefined,
    getNextPageParam: (page) => page.next_page_token ?? undefined,
  });
  const options = events.data?.pages.flatMap((page) => page.broadcasts) ?? [];
  const pages = events.data?.pages;
  useEffect(() => {
    if (!pages) return;
    const key = `${channel}:${status}`;
    onPages((current) => (current[key] === pages ? current : { ...current, [key]: pages }));
  }, [channel, status, pages, onPages]);
  return (
    <div className="grid gap-2 sm:grid-cols-2">
      <Picker
        label={t`Event list`}
        value={status}
        onChange={(status) => onChange({ status })}
        disabled={disabled}
      >
        <SelectItem value="upcoming">
          <Trans>Upcoming events</Trans>
        </SelectItem>
        <SelectItem value="active">
          <Trans>Active events</Trans>
        </SelectItem>
      </Picker>
      <Picker
        label={t`YouTube event`}
        value={id ?? unchanged}
        onChange={(value) => onChange({ status, id: value === unchanged ? undefined : value })}
        disabled={disabled}
      >
        <SelectItem value={unchanged}>
          <Trans>Use active broadcast</Trans>
        </SelectItem>
        {options.map(({ id, title, scheduled_start_time }) => {
          const timestamp = scheduled_start_time ? Date.parse(scheduled_start_time) : NaN;
          const time = Number.isFinite(timestamp)
            ? new Intl.DateTimeFormat(i18n.locale, {
                dateStyle: "medium",
                timeStyle: "short",
              }).format(timestamp)
            : "";
          return (
            <SelectItem key={id} value={id}>
              {time ? `${title} · ${time}` : title}
            </SelectItem>
          );
        })}
      </Picker>
      {events.isPending && (
        <p role="status" className="text-xs text-muted-foreground">
          <Trans>Loading…</Trans>
        </p>
      )}
      {events.isSuccess && !options.length && (
        <p className="text-xs text-muted-foreground">
          <Trans>No events in this list.</Trans>
        </p>
      )}
      {events.hasNextPage && (
        <Button
          variant="outline"
          size="sm"
          disabled={disabled || events.isFetchingNextPage}
          onClick={() => void events.fetchNextPage()}
        >
          <Trans>Load more</Trans>
        </Button>
      )}
      {events.isError && (
        <p role="alert" className="text-xs">
          {events.error instanceof ApiRequestError && events.error.code === "needs_consent"
            ? issueMessage("needs_consent")
            : errorMessage(events.error)}
        </p>
      )}
    </div>
  );
}

function TwitchEditor({
  fields,
  disabled,
  onChange,
  onLabelChange,
}: {
  fields: NonNullable<StreamFields["twitch"]>;
  disabled: boolean;
  onChange: (fields: NonNullable<StreamFields["twitch"]>) => void;
  onLabelChange: (id: string, value: boolean | undefined) => void;
}) {
  const id = useId();
  const labels = {
    DrugsIntoxication: t`Drugs or intoxication`,
    Gambling: t`Gambling`,
    ProfanityVulgarity: t`Profanity or vulgarity`,
    SexualThemes: t`Sexual themes`,
    ViolentGraphic: t`Violent or graphic content`,
    DebatedSocialIssuesAndPolitics: t`Politics or sensitive social issues`,
  };
  return (
    <fieldset
      disabled={disabled}
      className="grid gap-3 rounded-lg border px-3 py-2 disabled:opacity-60"
    >
      <legend className="px-1 text-sm font-semibold">
        <Trans>Twitch only</Trans>
      </legend>
      <div className="grid gap-2 sm:grid-cols-2">
        <label htmlFor={id} className="grid gap-1.5 text-sm font-medium">
          <Trans>Broadcast language</Trans>
          <Input
            id={id}
            value={fields.broadcaster_language ?? ""}
            placeholder={t`Leave unchanged`}
            maxLength={5}
            onChange={(event) =>
              onChange({ broadcaster_language: event.target.value || undefined })
            }
          />
        </label>
        <Picker
          label={t`Branded content`}
          value={fields.is_branded_content == null ? unchanged : String(fields.is_branded_content)}
          disabled={disabled}
          onChange={(value) =>
            onChange({
              is_branded_content: value === unchanged ? undefined : value === "true",
            })
          }
        >
          <SelectItem value={unchanged}>
            <Trans>Leave unchanged</Trans>
          </SelectItem>
          <SelectItem value="true">
            <Trans>On</Trans>
          </SelectItem>
          <SelectItem value="false">
            <Trans>Off</Trans>
          </SelectItem>
        </Picker>
      </div>
      <details>
        <summary className="cursor-pointer text-sm font-medium">
          <Trans>Content classification labels</Trans>
        </summary>
        <div className="mt-2 grid gap-2 sm:grid-cols-2">
          {twitchClassificationIds.map((id) => {
            const current = fields.content_classification_labels?.find((label) => label.id === id);
            return (
              <Picker
                key={id}
                label={labels[id]}
                value={current ? String(current.is_enabled) : unchanged}
                disabled={disabled}
                onChange={(value) =>
                  onLabelChange(id, value === unchanged ? undefined : value === "true")
                }
              >
                <SelectItem value={unchanged}>
                  <Trans>Leave unchanged</Trans>
                </SelectItem>
                <SelectItem value="true">
                  <Trans>On</Trans>
                </SelectItem>
                <SelectItem value="false">
                  <Trans>Off</Trans>
                </SelectItem>
              </Picker>
            );
          })}
        </div>
      </details>
    </fieldset>
  );
}
