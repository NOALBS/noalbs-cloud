import {
  closestCenter,
  DndContext,
  type DragEndEvent,
  KeyboardSensor,
  PointerSensor,
  useSensor,
  useSensors,
} from "@dnd-kit/core";
import {
  arrayMove,
  SortableContext,
  sortableKeyboardCoordinates,
  useSortable,
  verticalListSortingStrategy,
} from "@dnd-kit/sortable";
import { t } from "@lingui/core/macro";
import { Plural, Trans } from "@lingui/react/macro";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { createFileRoute, Link } from "@tanstack/react-router";
import { ChevronDown, GripVertical, Info, Plus, Server } from "lucide-react";
import { type ReactNode, type SubmitEvent, useState } from "react";
import { toast } from "sonner";
import { api, unwrap } from "@/api/client";
import {
  type Feed,
  type FeedSource,
  feedSourcesQuery,
  feedsQuery,
  refreshFeeds,
  setFeedSource,
} from "@/api/feeds";
import {
  obsScenesQuery,
  queryKeys,
  sceneRulesQuery,
  streamServersQuery,
  workspacePlanQuery,
} from "@/api/queries";
import type { StreamServer, StreamServerKind } from "@/api/types";
import { AddFeedOption } from "@/components/add-feed-option";
import { DocsLink } from "@/components/docs-link";
import { feedNameOf } from "@/components/feed-address-fields";
import {
  type FeedAccess,
  type FeedAction,
  FeedActions,
  FeedDetails,
  type FeedDraft,
  FeedFields,
  FeedHeading,
  feedDraft,
  SharedFeed,
  sameFeed,
  saveFeed,
  serverElsewhere,
  validFeed,
} from "@/components/feed-details";
import { AddToSceneDialog, RemoveFeedDialog } from "@/components/feed-dialogs";
import { FeedEditor, type FeedServer } from "@/components/feed-editor";
import { FeedSharesDialog } from "@/components/feed-shares-dialog";
import { KindBadge } from "@/components/kind-badge";
import { PlayInSource } from "@/components/play-in-source";
import { ScenePicker } from "@/components/scene-picker";
import { SecretUrlInput } from "@/components/secret-url-input";
import {
  type DetailsForm,
  detailsForm,
  detailsInput,
  ServerDetailsFields,
  sameDetails,
} from "@/components/server-details-fields";
import { ReadOnlyNotice } from "@/components/settings";
import { SwitcherPage } from "@/components/switcher-page";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
  AlertDialogTrigger,
} from "@/components/ui/alert-dialog";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Skeleton } from "@/components/ui/skeleton";
import { Switch } from "@/components/ui/switch";
import { useCreateStreamServer } from "@/hooks/use-create-stream-server";
import { DESKTOP, useMediaQuery } from "@/hooks/use-media-query";
import { useNow } from "@/hooks/use-now";
import { useSwitcher } from "@/hooks/use-switcher";
import { errorMessage } from "@/lib/errors";
import { formatKbps } from "@/lib/live-format";
import { can, isSupport } from "@/lib/permissions";
import { SCENE_ROLES } from "@/lib/scene-roles";
import { ruleLabel, rulesWithServer } from "@/lib/scene-rules";
import { maskUrl } from "@/lib/secret-url";
import { kindInfo, streamServerKinds } from "@/lib/stream-server-kinds";
import { cn } from "@/lib/utils";
import { isStale, latest } from "@/live/reducer";
import { useSwitcherLive } from "@/live/use-switcher-live";

export const Route = createFileRoute("/_app/$workspace/s/$switcher/servers")({
  component: ServersPage,
});

type Path = { workspace_id: string; switcher_id: string };

/** What a server is doing right now, for its row. */
interface Reading {
  text: string;
  tone: "live" | "idle" | "off";
}

function ServersPage() {
  const { workspace, actor, switcher, canManage, path } = useSwitcher();
  const queryClient = useQueryClient();
  const key = queryKeys.streamServers(workspace.id, switcher.id);
  const servers = useQuery(streamServersQuery(workspace.id, switcher.id));
  const plan = useQuery({ ...workspacePlanQuery(workspace.id), enabled: canManage });
  const maxServers = plan.data?.plan.max_stream_servers;
  const full = maxServers != null && (servers.data?.length ?? 0) >= maxServers;
  const live = useSwitcherLive(workspace.id, switcher.id);
  const now = useNow();
  const desktop = useMediaQuery(DESKTOP);
  const [adding, setAdding] = useState(false);
  const [feedServer, setFeedServer] = useState<FeedServer | null>(null);
  const [addingFeed, setAddingFeed] = useState(false);
  const [action, setAction] = useState<FeedAction | null>(null);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  // On phones the editor opens as a dialog instead of the side pane.
  const [dialogOpen, setDialogOpen] = useState(false);

  // Feeds are for the workspace's own people: NOALBS support never sees them.
  const seesFeeds = !isSupport(actor);
  const access: FeedAccess = {
    manages: seesFeeds && canManage,
    controls: seesFeeds && can(actor, "switcher.control"),
  };
  const feeds = useQuery({ ...feedsQuery(workspace.id), enabled: seesFeeds });
  const feedsOf = (server: StreamServer) =>
    feeds.data?.filter((feed) => belongsTo(feed, server)) ?? [];
  const sources = useQuery({
    ...feedSourcesQuery(workspace.id, switcher.id),
    enabled: seesFeeds,
  });
  const sourcesOf = (server: StreamServer) =>
    sources.data?.filter((source) => source.stream_server_id === server.id) ?? [];
  /** Why a shared feed would put a scene on air without its video. */
  const warningOf = (server: StreamServer) => {
    if (!server.shared_from_feed_id || !server.enabled || !sources.data) return null;
    const [source] = sourcesOf(server);
    if (source) return source.problem ? t`Can’t play in ${source.source_name}` : null;
    // With a scene of its own, it's probably in there.
    return server.overrides.live ? null : t`Not set to play in an OBS source`;
  };
  // Until the servers are known, any feed could be one of theirs.
  const otherFeeds = servers.data
    ? (feeds.data?.filter((feed) => !servers.data.some((server) => belongsTo(feed, server))) ?? [])
    : [];
  const loose = otherFeeds.filter((feed) => !feed.stream_server_id);
  const elsewhere = otherFeeds.filter((feed) => feed.stream_server_id);

  const selectedFeed =
    otherFeeds.find((feed) => feed.id === selectedId) ??
    (servers.data?.length === 0 ? (loose[0] ?? elsewhere[0]) : undefined);
  const selected = selectedFeed
    ? null
    : (servers.data?.find((server) => server.id === selectedId) ?? servers.data?.[0] ?? null);
  const status = live.status && !isStale(live.status) ? live.status : null;

  const readingOf = (server: StreamServer): Reading => {
    if (!server.enabled) return { text: t`Disabled`, tone: "off" };
    // Without OBS the servers are still polled while this page is open.
    const sample = latest(live, server.id);
    if (!sample || now - sample.at > 5000) return { text: t`Waiting for OBS`, tone: "idle" };
    if (sample.bitrate === 0 && sample.state === "offline")
      return { text: t`No feed`, tone: "idle" };
    const parts = [`${formatKbps(sample.bitrate)} kbps`];
    if (sample.rtt != null) parts.push(`${Math.round(sample.rtt)} ms`);
    const inUse = server.id === status?.active_server_id;
    if (inUse) parts.push(t`in use`);
    return { text: parts.join(" · "), tone: inUse ? "live" : "idle" };
  };

  const sensors = useSensors(
    useSensor(PointerSensor, { activationConstraint: { distance: 4 } }),
    useSensor(KeyboardSensor, { coordinateGetter: sortableKeyboardCoordinates }),
  );

  const reorder = useMutation({
    mutationFn: (ids: string[]) =>
      unwrap(
        api.PUT("/workspaces/{workspace_id}/switchers/{switcher_id}/stream-servers/order", {
          params: { path },
          body: { ids },
        }),
      ),
    onMutate: async (ids) => {
      await queryClient.cancelQueries({ queryKey: key });
      const previous = queryClient.getQueryData<StreamServer[]>(key);
      queryClient.setQueryData<StreamServer[]>(key, (current) =>
        ids
          .map((id) => current?.find((server) => server.id === id))
          .filter((server): server is StreamServer => server !== undefined),
      );
      return { previous };
    },
    onError: (error, _, context) => {
      queryClient.setQueryData(key, context?.previous);
      toast.error(errorMessage(error));
    },
    onSuccess: (ordered) => queryClient.setQueryData(key, ordered),
  });

  const onDragEnd = ({ active, over }: DragEndEvent) => {
    const list = servers.data;
    if (!list || !over || active.id === over.id) return;
    const from = list.findIndex((server) => server.id === active.id);
    const to = list.findIndex((server) => server.id === over.id);
    reorder.mutate(arrayMove(list, from, to).map((server) => server.id));
  };

  const select = (id: string) => {
    setSelectedId(id);
    if (!desktop) setDialogOpen(true);
  };

  const asFeedServer = (server: StreamServer): FeedServer => ({
    id: server.id,
    name: server.name,
    switcherId: switcher.id,
    switcherName: switcher.name,
  });

  const feedRow = (feed: Feed) => (
    <FeedRow
      key={feed.id}
      feed={feed}
      selected={desktop && feed.id === selectedFeed?.id}
      onSelect={() => select(feed.id)}
    />
  );

  const editor = selectedFeed ? (
    <FeedDetails
      key={selectedFeed.id}
      feed={selectedFeed}
      servers={servers.data ?? []}
      path={path}
      full={full}
      {...access}
      onAction={setAction}
      onLinked={setSelectedId}
    />
  ) : (
    selected && (
      <ServerEditor
        key={selected.id}
        server={selected}
        path={path}
        canManage={canManage}
        feeds={feedsOf(selected)}
        sources={sources.data ? sourcesOf(selected) : undefined}
        access={access}
        feedName={(name, id) =>
          feedNameOf({ name, switcherName: switcher.name }, feeds.data ?? [], id)
        }
        onFeedAction={setAction}
        onAddFeed={
          access.manages && feeds.isSuccess
            ? () => setFeedServer(asFeedServer(selected))
            : undefined
        }
        onRemoved={() => {
          setSelectedId(null);
          setDialogOpen(false);
        }}
      />
    )
  );

  return (
    <SwitcherPage
      title={t`Stream servers`}
      description={t`Where your video comes from. NOALBS uses the first one in the list that is receiving.`}
      backToSettings
      actions={
        canManage && (
          <div className="flex flex-wrap gap-2">
            {access.manages ? (
              <>
                <Button asChild variant="outline">
                  <Link to="/feeds/accept">
                    <Trans>Accept a shared feed</Trans>
                  </Link>
                </Button>
                <DropdownMenu modal={false}>
                  <DropdownMenuTrigger asChild>
                    <Button>
                      <Plus />
                      <Trans>Add</Trans>
                      <ChevronDown />
                    </Button>
                  </DropdownMenuTrigger>
                  <DropdownMenuContent align="end">
                    <DropdownMenuItem disabled={full} onSelect={() => setAdding(true)}>
                      <Trans>Stream server</Trans>
                    </DropdownMenuItem>
                    <DropdownMenuItem onSelect={() => setAddingFeed(true)}>
                      <Trans>Feed without a server</Trans>
                    </DropdownMenuItem>
                  </DropdownMenuContent>
                </DropdownMenu>
              </>
            ) : (
              <Button onClick={() => setAdding(true)} disabled={full}>
                <Plus />
                <Trans>Add server</Trans>
              </Button>
            )}
          </div>
        )
      }
    >
      {!canManage && <ReadOnlyNotice />}
      {canManage && full && (
        <ReadOnlyNotice>
          <Trans>
            The {plan.data?.plan.name} plan allows{" "}
            <Plural value={maxServers} one="# stream server" other="# stream servers" /> per
            switcher.{" "}
            <Link
              to="/$workspace/settings/plan"
              params={{ workspace: workspace.url_slug }}
              className="font-medium text-primary hover:underline"
            >
              See plans
            </Link>
          </Trans>
        </ReadOnlyNotice>
      )}

      {servers.isPending && <Skeleton className="h-20 rounded-2xl" />}

      {servers.data?.length === 0 && (
        <div className="flex flex-col items-center gap-3 rounded-2xl border border-dashed px-6 py-10 text-center">
          <span className="flex size-11 items-center justify-center rounded-xl bg-primary-soft text-primary-soft-foreground">
            <Server className="size-5" />
          </span>
          <p className="font-semibold">
            <Trans>No stream servers yet</Trans>
          </p>
          <p className="max-w-sm text-sm text-muted-foreground">
            <Trans>
              Add the server your encoder streams to, such as BELABOX Cloud or your own MediaMTX.
              OBS plays your feed from it, and NOALBS reads its stats to pick a scene.
            </Trans>
          </p>
          <p className="max-w-sm text-sm text-muted-foreground">
            <Trans>
              Streaming from your phone straight to Twitch or Kick? Then there’s no server to read
              yet: you need one in between.
            </Trans>{" "}
            <DocsLink page="getting-started/introduction">
              <Trans>How it connects</Trans>
            </DocsLink>
          </p>
        </div>
      )}

      {feeds.error && (
        <p role="alert" className="text-sm text-destructive">
          {errorMessage(feeds.error)}
        </p>
      )}

      {servers.data && servers.data.length + otherFeeds.length > 0 && (
        <div className="grid grid-cols-1 items-start gap-4 lg:grid-cols-12">
          <div className="flex flex-col gap-6 lg:col-span-5">
            {servers.data.length > 0 && (
              <section aria-label={t`Server order`} className="flex flex-col gap-2.5">
                <DndContext
                  sensors={sensors}
                  collisionDetection={closestCenter}
                  onDragEnd={onDragEnd}
                >
                  <SortableContext
                    items={servers.data.map((server) => server.id)}
                    strategy={verticalListSortingStrategy}
                  >
                    <ol className="flex flex-col gap-2.5">
                      {servers.data.map((server, index) => (
                        <ServerRow
                          key={server.id}
                          server={server}
                          position={index + 1}
                          reading={readingOf(server)}
                          warning={warningOf(server)}
                          selected={desktop && server.id === selected?.id}
                          canManage={canManage}
                          path={path}
                          onSelect={() => select(server.id)}
                        />
                      ))}
                    </ol>
                  </SortableContext>
                </DndContext>
                <p className="flex gap-2 pt-1 text-[13px] leading-relaxed text-muted-foreground">
                  <Info className="mt-0.5 size-4 shrink-0" />
                  {servers.data.length === 1
                    ? t`Tip: add a second server as a backup uplink so NOALBS can fail over.`
                    : t`Each server can override the LIVE, LOW and BRB scenes, e.g. a different overlay for a backup uplink.`}
                </p>
              </section>
            )}
            {loose.length > 0 && (
              <FeedSection
                title={t`Feeds without a server`}
                description={t`NOALBS doesn’t switch to these on this switcher. Add them to scenes yourself.`}
              >
                {loose.map(feedRow)}
              </FeedSection>
            )}
            {elsewhere.length > 0 && (
              <FeedSection
                title={t`Feeds on other switchers`}
                description={t`These belong to a stream server on another switcher.`}
              >
                {elsewhere.map(feedRow)}
              </FeedSection>
            )}
          </div>

          {desktop && (
            <section
              aria-label={selectedFeed ? t`Feed details` : t`Server details`}
              className="flex flex-col rounded-2xl border bg-card lg:col-span-7"
            >
              {editor}
            </section>
          )}
        </div>
      )}

      {!desktop && (
        <Dialog
          open={dialogOpen && (selectedFeed ?? selected) != null}
          onOpenChange={setDialogOpen}
        >
          <DialogContent className="max-h-[90dvh] gap-0 overflow-y-auto p-0">
            <DialogHeader className="sr-only">
              <DialogTitle>{(selectedFeed ?? selected)?.name}</DialogTitle>
              <DialogDescription>
                {selectedFeed
                  ? t`Change where this feed plays from.`
                  : t`Change how NOALBS reaches this server.`}
              </DialogDescription>
            </DialogHeader>
            {editor}
          </DialogContent>
        </Dialog>
      )}

      {canManage && (
        <AddServerDialog
          open={adding}
          onOpenChange={setAdding}
          path={path}
          canAddFeed={access.manages}
          onAdded={(server, addFeed) => {
            setSelectedId(server.id);
            if (addFeed) setFeedServer(asFeedServer(server));
          }}
        />
      )}
      {(feedServer || addingFeed) && (
        <FeedEditor
          workspace={workspace.id}
          server={feedServer ?? undefined}
          close={() => {
            setFeedServer(null);
            setAddingFeed(false);
          }}
        />
      )}
      {action?.kind === "scene" && (
        <AddToSceneDialog
          workspace={workspace.id}
          switcher={switcher.id}
          feed={action.feed}
          close={() => setAction(null)}
        />
      )}
      {action?.kind === "share" && (
        <FeedSharesDialog
          workspace={workspace.id}
          feed={action.feed}
          close={() => setAction(null)}
        />
      )}
      {action?.kind === "remove" && (
        <RemoveFeedDialog
          workspace={workspace.id}
          feed={action.feed}
          close={() => setAction(null)}
          onRemoved={() => {
            setSelectedId(null);
            setDialogOpen(false);
          }}
        />
      )}
    </SwitcherPage>
  );
}

/** Whether this is the feed OBS plays from the server. */
const belongsTo = (feed: Feed, server: StreamServer) =>
  feed.shared_by == null
    ? feed.stream_server_id === server.id
    : server.shared_from_feed_id === feed.id;

function FeedSection({
  title,
  description,
  children,
}: {
  title: string;
  description: string;
  children: ReactNode;
}) {
  return (
    <section aria-label={title} className="flex flex-col gap-2.5">
      <div>
        <h2 className="text-[15px] font-semibold">{title}</h2>
        <p className="text-[13px] text-muted-foreground">{description}</p>
      </div>
      <ul className="flex flex-col gap-2.5">{children}</ul>
    </section>
  );
}

function FeedRow({
  feed,
  selected,
  onSelect,
}: {
  feed: Feed;
  selected: boolean;
  onSelect: () => void;
}) {
  return (
    <li
      className={cn(
        "rounded-2xl border bg-card",
        selected && "border-2 border-primary bg-primary-soft",
      )}
    >
      <button
        type="button"
        onClick={onSelect}
        aria-current={selected || undefined}
        className="flex w-full min-w-0 flex-col gap-1.5 px-4 py-3.5 text-start"
      >
        <span className="flex w-full items-center justify-between gap-2">
          <span className="truncate text-[15px] font-semibold">{feed.name}</span>
          <KindBadge
            label={feed.shared_by != null ? t`Shared feed` : feed.protocol.toUpperCase()}
          />
        </span>
        {(feed.shared_by != null || feed.stream_server_id) && (
          <span className="text-[13px] text-muted-foreground">
            {feed.shared_by != null ? t`Shared by ${feed.shared_by}` : serverElsewhere(feed)}
          </span>
        )}
        {feed.looks_like_publish_url && (
          <span className="text-[13px] text-destructive">
            <Trans>This URL looks like it contains a publish key.</Trans>
          </span>
        )}
      </button>
    </li>
  );
}

function ServerRow({
  server,
  position,
  reading,
  warning,
  selected,
  canManage,
  path,
  onSelect,
}: {
  server: StreamServer;
  position: number;
  reading: Reading;
  warning: string | null;
  selected: boolean;
  canManage: boolean;
  path: Path;
  onSelect: () => void;
}) {
  const {
    attributes,
    listeners,
    setNodeRef,
    setActivatorNodeRef,
    transform,
    transition,
    isDragging,
  } = useSortable({ id: server.id, disabled: !canManage });
  const toggle = useToggleServer(server, path);
  const info = kindInfo(server.kind);

  return (
    <li
      ref={setNodeRef}
      style={{
        transform: transform ? `translate3d(${transform.x}px, ${transform.y}px, 0)` : undefined,
        transition,
      }}
      className={cn(
        "flex items-stretch rounded-2xl border bg-card",
        selected && "border-2 border-primary bg-primary-soft",
        isDragging && "relative z-10 border-primary shadow-2xl",
      )}
    >
      {canManage && (
        <button
          type="button"
          ref={setActivatorNodeRef}
          {...attributes}
          {...listeners}
          aria-label={t`Move ${server.name}`}
          className="flex w-9 shrink-0 cursor-grab touch-none items-center justify-center rounded-s-2xl text-subtle-foreground hover:text-foreground active:cursor-grabbing"
        >
          <GripVertical className="size-4" />
        </button>
      )}
      <button
        type="button"
        onClick={onSelect}
        aria-current={selected || undefined}
        className={cn(
          "flex min-w-0 flex-1 flex-col gap-2 py-3.5 pe-4 text-start",
          !canManage && "ps-4",
        )}
      >
        <span className="flex items-center justify-between gap-2">
          <span className="flex min-w-0 items-center gap-2.5">
            <span className="font-mono text-xs text-muted-foreground tabular">
              {String(position).padStart(2, "0")}
            </span>
            <span className="truncate text-[15px] font-semibold">{server.name}</span>
          </span>
          <KindBadge label={server.shared_from_feed_id ? t`Shared feed` : info.label} />
        </span>
        <span
          className={cn(
            "flex items-center gap-2 text-[13px]",
            reading.tone === "live" && "text-live",
            reading.tone === "idle" && "text-muted-foreground",
            reading.tone === "off" && "text-subtle-foreground",
          )}
        >
          <span
            className={cn(
              "size-1.5 rounded-full",
              reading.tone === "live"
                ? "bg-live"
                : reading.tone === "idle"
                  ? "bg-idle"
                  : "bg-border",
            )}
          />
          <span className="font-mono tabular">{reading.text}</span>
        </span>
        {warning && <span className="text-[13px] text-low">{warning}</span>}
      </button>
      {canManage && (
        <span className="flex items-center pe-4 lg:hidden">
          <Switch
            checked={server.enabled}
            onCheckedChange={(enabled) => toggle.mutate(enabled)}
            disabled={toggle.isPending}
            aria-label={t`Use ${server.name}`}
          />
        </span>
      )}
    </li>
  );
}

function useToggleServer(server: StreamServer, path: Path) {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (enabled: boolean) =>
      unwrap(
        api.PATCH(
          "/workspaces/{workspace_id}/switchers/{switcher_id}/stream-servers/{stream_server_id}",
          {
            params: { path: { ...path, stream_server_id: server.id } },
            body: { enabled },
          },
        ),
      ),
    onSuccess: () =>
      queryClient.invalidateQueries({
        queryKey: queryKeys.streamServers(path.workspace_id, path.switcher_id),
      }),
    onError: (error) => toast.error(errorMessage(error)),
  });
}

/** One server's settings: name, stats URL with a connection test, its video feed, scene overrides. */
function ServerEditor({
  server,
  path,
  canManage,
  feeds,
  sources,
  access,
  feedName,
  onFeedAction,
  onAddFeed,
  onRemoved,
}: {
  server: StreamServer;
  path: Path;
  canManage: boolean;
  /** What OBS can play from this server. */
  feeds: Feed[];
  /** The OBS sources they play in, once loaded. */
  sources?: FeedSource[];
  access: FeedAccess;
  /** What the feed is to be called when the server is called `name`. */
  feedName: (name: string, feedId: string) => string;
  onFeedAction: (action: FeedAction) => void;
  /** Left out for people who can’t, and while the feeds are loading. */
  onAddFeed?: () => void;
  onRemoved: () => void;
}) {
  const queryClient = useQueryClient();
  const [name, setName] = useState(server.name);
  const [statsUrl, setStatsUrl] = useState(server.stats_url ?? "");
  const [overrides, setOverrides] = useState(server.overrides);
  const savedDetails = detailsForm(server.details);
  const [details, setDetails] = useState(savedDetails);
  // Edited feeds by ID; the others are as saved.
  const [drafts, setDrafts] = useState<Record<string, FeedDraft>>({});
  const changedFeeds = feeds.flatMap((feed) => {
    const draft = drafts[feed.id];
    return draft && !sameFeed(draft, feed) ? [{ feed, draft }] : [];
  });
  // Newly picked OBS sources by feed ID, `null` for none.
  const [picks, setPicks] = useState<Record<string, string | null>>({});
  const sourceOf = (feed: Feed) => sources?.find((source) => source.feed_id === feed.id);
  const changedPicks = feeds.flatMap((feed) => {
    const pick = picks[feed.id];
    return pick !== undefined && pick !== (sourceOf(feed)?.source_uuid ?? null)
      ? [{ feed, pick }]
      : [];
  });
  const linked = server.shared_from_feed_id != null;
  const detailsChanged = !linked && !sameDetails(details, savedDetails);
  const obs = useQuery(obsScenesQuery(path.workspace_id, path.switcher_id));
  const servers = useQuery(streamServersQuery(path.workspace_id, path.switcher_id));
  const rules = useQuery(sceneRulesQuery(path.workspace_id, path.switcher_id));
  const goingRules = rulesWithServer(rules.data ?? [], server.id).map((rule) =>
    ruleLabel(rule, servers.data ?? []),
  );
  const toggle = useToggleServer(server, path);
  const info = kindInfo(server.kind);
  const serverPath = { ...path, stream_server_id: server.id };
  const serverDirty =
    name !== server.name ||
    (!linked && statsUrl !== (server.stats_url ?? "")) ||
    JSON.stringify(overrides) !== JSON.stringify(server.overrides) ||
    detailsChanged;
  const canSave =
    canManage &&
    (serverDirty || changedFeeds.length > 0 || changedPicks.length > 0) &&
    !!name.trim() &&
    (linked || !!statsUrl.trim()) &&
    changedFeeds.every(({ draft }) => validFeed(draft));

  const refresh = () => refreshFeeds(queryClient, path.workspace_id);

  const update = useMutation({
    mutationFn: async () => {
      if (serverDirty) {
        await unwrap(
          api.PATCH(
            "/workspaces/{workspace_id}/switchers/{switcher_id}/stream-servers/{stream_server_id}",
            {
              params: { path: serverPath },
              body: {
                name,
                ...(linked ? {} : { stats_url: statsUrl }),
                // Only when changed, so stored secrets stay as they are.
                ...(detailsChanged ? { details: detailsInput(details) } : {}),
              },
            },
          ),
        );
      }
      if (JSON.stringify(overrides) !== JSON.stringify(server.overrides)) {
        await unwrap(
          api.PUT(
            "/workspaces/{workspace_id}/switchers/{switcher_id}/stream-servers/{stream_server_id}/overrides",
            { params: { path: serverPath }, body: overrides },
          ),
        );
      }
      for (const feed of feeds) {
        if (feed.shared_by != null || !access.manages) continue;
        const draft = drafts[feed.id] ?? feedDraft(feed);
        // Several feeds of one server keep their own names.
        const renamed =
          feeds.length === 1 && (name !== server.name || !sameFeed(draft, feed))
            ? { ...draft, name: feedName(name, feed.id) }
            : draft;
        if (!sameFeed(renamed, feed)) await saveFeed(path.workspace_id, feed, renamed);
      }
      // Sources let go of first, so another feed can take one over.
      for (const { feed, pick } of changedPicks.toSorted(
        (a, b) => Number(a.pick !== null) - Number(b.pick !== null),
      )) {
        await setFeedSource(path.workspace_id, path.switcher_id, {
          stream_server_id: server.id,
          feed_id: feed.id,
          source_uuid: pick,
        });
      }
    },
    // Part of it may be saved by the time something fails.
    onError: () => void refresh(),
    onSuccess: async () => {
      await refresh();
      setDrafts({});
      setPicks({});
      // Typed secrets are saved now; start the fields over.
      setDetails((current) => ({
        ...current,
        password: "",
        clear_password: false,
        api_key: "",
        clear_api_key: false,
      }));
      toast.success(t`Saved`);
    },
  });

  const remove = useMutation({
    mutationFn: () =>
      unwrap(
        api.DELETE(
          "/workspaces/{workspace_id}/switchers/{switcher_id}/stream-servers/{stream_server_id}",
          { params: { path: serverPath } },
        ),
      ),
    onSuccess: async () => {
      onRemoved();
      await refresh();
      toast.success(t`Removed ${server.name}`);
    },
    onError: (error) => toast.error(errorMessage(error)),
  });

  const unlink = useMutation({
    mutationFn: (feed: Feed) =>
      saveFeed(path.workspace_id, feed, { ...feedDraft(feed), serverId: null }),
    onSuccess: refresh,
    onError: (error) => toast.error(errorMessage(error)),
  });

  const submit = (event: SubmitEvent) => {
    event.preventDefault();
    if (canSave && !update.isPending) update.mutate();
  };

  const feedHelp = t`The address OBS plays from this server. Save it to add it to scenes or share it; switching works without it.`;

  return (
    <form onSubmit={submit} className="flex flex-1 flex-col">
      <div className="flex flex-wrap items-center justify-between gap-3 border-b border-divider py-4 pe-12 ps-5 lg:px-5.5">
        <span className="flex min-w-0 items-center gap-2.5">
          <span className="truncate text-lg font-semibold">{server.name}</span>
          <KindBadge label={server.shared_from_feed_id ? t`Shared feed` : info.label} />
        </span>
        {canManage && (
          <span className="flex items-center gap-2.5 text-sm font-medium">
            {server.enabled ? t`Enabled` : t`Disabled`}
            <Switch
              checked={server.enabled}
              onCheckedChange={(enabled) => toggle.mutate(enabled)}
              disabled={toggle.isPending}
              aria-label={t`Use ${server.name}`}
            />
          </span>
        )}
      </div>

      <div className="flex flex-col gap-5 px-5 py-5 lg:px-5.5">
        <div className="flex flex-col gap-2">
          <Label htmlFor="server-editor-name">
            <Trans>Name</Trans>
          </Label>
          <Input
            id="server-editor-name"
            value={name}
            onChange={(event) => setName(event.target.value)}
            maxLength={60}
            disabled={!canManage}
          />
        </div>
        {/* Managers, and NOALBS support read-only (to spot a mistyped URL). */}
        {!linked && server.stats_url !== null && (
          <div className="flex flex-col gap-2">
            <Label htmlFor="server-editor-url">
              <Trans>Stats URL</Trans>
            </Label>
            <SecretUrlInput
              id="server-editor-url"
              value={statsUrl}
              onChange={setStatsUrl}
              label={t`stats URL`}
              placeholder={info.placeholder}
              readOnly={!canManage}
            />
            {info.help && <p className="text-xs text-muted-foreground">{info.help}</p>}
          </div>
        )}

        {!linked && server.details != null && (
          <ServerDetailsFields
            kind={server.kind}
            form={details}
            onChange={setDetails}
            stored={server.details}
            idPrefix="server-editor"
            disabled={!canManage}
          />
        )}

        {canManage && !linked && (
          <ConnectionTest
            server={server}
            kind={server.kind}
            statsUrl={statsUrl}
            details={details}
            path={path}
          />
        )}

        {(feeds.length > 0 || (onAddFeed && !linked)) && (
          <section aria-label={t`Video feed`} className="flex flex-col gap-5">
            {feeds.length === 0 && (
              <FeedHeading
                title={t`Video feed (optional)`}
                description={feedHelp}
                action={
                  <Button type="button" size="sm" variant="outline" onClick={onAddFeed}>
                    <Plus />
                    <Trans>Add feed</Trans>
                  </Button>
                }
              />
            )}
            {feeds.map((feed) => {
              const title =
                feeds.length > 1 ? feed.name : linked ? t`Video feed` : t`Video feed (optional)`;
              return (
                <div key={feed.id} className="grid gap-3">
                  {feed.shared_by == null && access.manages ? (
                    <FeedFields
                      feed={feed}
                      draft={drafts[feed.id] ?? feedDraft(feed)}
                      onChange={(draft) => setDrafts({ ...drafts, [feed.id]: draft })}
                      path={path}
                      title={title}
                      description={feedHelp}
                    />
                  ) : (
                    <FeedHeading title={title} />
                  )}
                  {feed.shared_by != null && <SharedFeed feed={feed} />}
                  {sources && access.manages && (
                    <PlayInSource
                      id={`feed-${feed.id}-source`}
                      path={path}
                      value={
                        picks[feed.id] ??
                        (feed.id in picks ? null : (sourceOf(feed)?.source_uuid ?? null))
                      }
                      saved={sourceOf(feed)}
                      onChange={(uuid) => setPicks({ ...picks, [feed.id]: uuid })}
                    />
                  )}
                  <FeedActions
                    feed={feed}
                    {...access}
                    onAction={onFeedAction}
                    onUnlink={feed.shared_by == null ? () => unlink.mutate(feed) : undefined}
                  />
                </div>
              );
            })}
          </section>
        )}

        <fieldset className="flex flex-col gap-2.5">
          <legend className="text-[15px] font-semibold">
            <Trans>Scene overrides</Trans>
          </legend>
          <p className="text-[13px] text-muted-foreground">
            {obs.isSuccess
              ? t`Use different scenes while this server is the one in use.`
              : t`Connect OBS to choose scenes for this server.`}
          </p>
          <div className="grid gap-2.5 sm:grid-cols-3">
            {(["live", "low", "offline"] as const).map((role) => (
              <div key={role} className="flex flex-col gap-1.5">
                <span className="flex items-center gap-1.5 text-[13px] font-semibold">
                  <span className={cn("size-2 rounded-full", SCENE_ROLES[role].dot)} />
                  {SCENE_ROLES[role].label}
                </span>
                <ScenePicker
                  label={t`${SCENE_ROLES[role].label} override`}
                  value={overrides[role] ?? null}
                  obs={obs.data}
                  disabled={!canManage || !obs.isSuccess}
                  noneLabel={t`Use default`}
                  onChange={(uuid) => setOverrides({ ...overrides, [role]: uuid })}
                  className="sm:w-full"
                />
              </div>
            ))}
          </div>
        </fieldset>

        {update.error && <p className="text-sm text-destructive">{errorMessage(update.error)}</p>}
      </div>

      {canManage && (
        <div className="mt-auto flex items-center justify-between gap-3 border-t border-divider px-5 py-4 lg:px-5.5">
          <span className="flex flex-wrap gap-2">
            <AlertDialog>
              <AlertDialogTrigger asChild>
                <Button
                  type="button"
                  variant="outline"
                  className="border-destructive/50 text-destructive-foreground"
                >
                  <Trans>Remove server</Trans>
                </Button>
              </AlertDialogTrigger>
              <AlertDialogContent>
                <AlertDialogHeader>
                  <AlertDialogTitle>
                    <Trans>Remove {server.name}</Trans>?
                  </AlertDialogTitle>
                  <AlertDialogDescription>
                    <Trans>NOALBS stops reading this server’s stats.</Trans>
                    {feeds.length > 0 && (
                      <>
                        {" "}
                        <Trans>Its video feed moves to “Feeds without a server”.</Trans>
                      </>
                    )}
                    {goingRules.length > 0 && (
                      <>
                        {" "}
                        <Plural
                          value={goingRules.length}
                          one="The server combination it is in goes too:"
                          other="The # server combinations it is in go too:"
                        />{" "}
                        {goingRules.join(", ")}.
                      </>
                    )}
                  </AlertDialogDescription>
                </AlertDialogHeader>
                <AlertDialogFooter>
                  <AlertDialogCancel>
                    <Trans>Cancel</Trans>
                  </AlertDialogCancel>
                  <AlertDialogAction variant="destructive" onClick={() => remove.mutate()}>
                    <Trans>Remove</Trans>
                  </AlertDialogAction>
                </AlertDialogFooter>
              </AlertDialogContent>
            </AlertDialog>
            {linked && access.manages && feeds[0] && (
              <Button
                type="button"
                variant="outline"
                className="border-destructive/50 text-destructive-foreground"
                onClick={() => onFeedAction({ kind: "remove", feed: feeds[0] as Feed })}
              >
                <Trans>Leave feed</Trans>
              </Button>
            )}
          </span>
          <Button type="submit" disabled={!canSave || update.isPending}>
            {update.isPending ? t`Saving…` : t`Save server`}
          </Button>
        </div>
      )}
    </form>
  );
}

/**
 * Fetches the stats URL through the API and shows what came back. Runs on its
 * own for enabled servers; "Test" checks the URL as typed, before saving. Without
 * a `server` it tests one that isn't added yet.
 */
function ConnectionTest({
  server,
  kind,
  statsUrl,
  details,
  path,
}: {
  server?: StreamServer;
  kind: StreamServerKind;
  statsUrl: string;
  /** The kind-specific settings as typed; stored secrets fill in the rest. */
  details: DetailsForm;
  path: Path;
}) {
  const [tested, setTested] = useState({
    url: server?.stats_url ?? "",
    details: detailsInput(details),
    asked: server?.enabled ?? false,
  });
  const probe = useQuery({
    queryKey: ["stats-probe", server?.id ?? "new", kind, tested.url, tested.details],
    queryFn: () =>
      unwrap(
        api.POST("/workspaces/{workspace_id}/switchers/{switcher_id}/stream-servers/test", {
          params: { path },
          body: {
            kind,
            stats_url: tested.url,
            details: tested.details,
            stream_server_id: server?.id,
          },
        }),
      ),
    enabled: tested.asked && tested.url.trim() !== "",
    staleTime: 30_000,
    retry: false,
  });

  const test = () => {
    const now = { url: statsUrl, details: detailsInput(details), asked: true };
    if (JSON.stringify(now) === JSON.stringify(tested)) void probe.refetch();
    else setTested(now);
  };

  const result = probe.data;
  const checking = probe.isFetching;
  const ok = !checking && result?.reachable === true;
  const failed = !checking && (result?.reachable === false || probe.isError);

  let title = t`Not checked`;
  let detail =
    server?.enabled === false ? t`Server is disabled` : t`Checks the stats URL from NOALBS Cloud.`;
  if (checking) {
    title = t`Checking…`;
    detail = maskUrl(tested.url);
  } else if (probe.isError) {
    title = t`Couldn’t test`;
    detail = errorMessage(probe.error);
  } else if (result) {
    title = result.reachable ? (result.receiving ? t`Receiving` : t`Reachable`) : t`Not reachable`;
    const facts = [
      result.http_status != null && `HTTP ${result.http_status}`,
      result.elapsed_ms != null && t`in ${result.elapsed_ms} ms`,
      result.bitrate != null && t`bitrate ${formatKbps(result.bitrate)} kbps`,
      result.rtt != null && t`rtt ${Math.round(result.rtt)} ms`,
    ].filter(Boolean);
    detail = [facts.join(" · "), result.message].filter(Boolean).join(" · ");
  }

  return (
    <div
      role="status"
      aria-label={t`Connection test`}
      className={cn(
        "flex items-center justify-between gap-3 rounded-xl border px-4 py-3.5",
        ok && "border-live/25 bg-live/7",
        failed && "border-offline/35 bg-offline/7",
        !ok && !failed && "border-divider bg-sunken",
      )}
    >
      <span className="flex min-w-0 flex-col gap-1">
        <span
          className={cn(
            "flex items-center gap-2 text-sm font-semibold",
            ok ? "text-live" : failed ? "text-offline" : "text-muted-foreground",
          )}
        >
          <span
            className={cn(
              "size-2 rounded-full",
              ok ? "bg-live" : failed ? "bg-offline" : "bg-idle",
            )}
          />
          {title}
        </span>
        <span className="font-mono text-xs break-words text-muted-foreground">{detail}</span>
      </span>
      <Button
        type="button"
        variant="outline"
        size="sm"
        onClick={test}
        disabled={checking || !statsUrl.trim()}
      >
        {result || probe.isError ? t`Test again` : t`Test`}
      </Button>
    </div>
  );
}

function AddServerDialog({
  open,
  onOpenChange,
  path,
  canAddFeed,
  onAdded,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  path: Path;
  canAddFeed: boolean;
  onAdded: (server: StreamServer, addFeed: boolean) => void;
}) {
  const [kind, setKind] = useState<StreamServerKind>("belabox");
  const [name, setName] = useState("BELABOX Cloud");
  const [nameTouched, setNameTouched] = useState(false);
  const [statsUrl, setStatsUrl] = useState("");
  const [details, setDetails] = useState(detailsForm());
  const [addFeed, setAddFeed] = useState(false);
  const info = kindInfo(kind);

  const reset = () => {
    setKind("belabox");
    setName("BELABOX Cloud");
    setNameTouched(false);
    setStatsUrl("");
    setDetails(detailsForm());
    setAddFeed(false);
  };

  const create = useCreateStreamServer(path);

  const submit = (event: SubmitEvent) => {
    event.preventDefault();
    create.mutate(
      { name, kind, stats_url: statsUrl, details: detailsInput(details) },
      {
        onSuccess: (server) => {
          onAdded(server, canAddFeed && addFeed);
          onOpenChange(false);
          reset();
        },
      },
    );
  };

  return (
    <Dialog
      open={open}
      onOpenChange={(next) => {
        onOpenChange(next);
        if (!next) {
          create.reset();
          setAddFeed(false);
        }
      }}
    >
      <DialogContent className="max-h-[90dvh] overflow-y-auto sm:max-w-lg">
        <form onSubmit={submit} className="flex flex-col gap-5">
          <DialogHeader>
            <DialogTitle>
              <Trans>Add a stream server</Trans>
            </DialogTitle>
            <DialogDescription>
              <Trans>
                Pick the server your encoder streams to and OBS plays from. Not sure which one you
                have? See the{" "}
                <DocsLink page="reference/stream-server-kinds">list of servers</DocsLink>.
              </Trans>
            </DialogDescription>
          </DialogHeader>

          <fieldset className="grid grid-cols-2 gap-2 sm:grid-cols-3">
            <legend className="sr-only">
              <Trans>Server type</Trans>
            </legend>
            {streamServerKinds().map((option) => (
              <label
                key={option.kind}
                className="flex min-h-15 cursor-pointer flex-col items-center justify-center gap-0.5 rounded-xl border px-2 text-center hover:bg-surface-2 has-checked:border-2 has-checked:border-primary has-checked:bg-primary-soft has-focus-visible:ring-2 has-focus-visible:ring-ring"
              >
                <input
                  type="radio"
                  name="server-kind"
                  value={option.kind}
                  checked={kind === option.kind}
                  onChange={() => {
                    setKind(option.kind);
                    setDetails(detailsForm());
                    if (!nameTouched)
                      setName(option.kind === "belabox" ? "BELABOX Cloud" : option.label);
                  }}
                  className="sr-only"
                />
                <span className="text-sm font-semibold">{option.label}</span>
                <span className="text-[11px] text-muted-foreground">{option.blurb}</span>
              </label>
            ))}
          </fieldset>

          <div className="flex flex-col gap-2">
            <Label htmlFor="server-name">
              <Trans>Name</Trans>
            </Label>
            <Input
              id="server-name"
              value={name}
              onChange={(event) => {
                setName(event.target.value);
                setNameTouched(true);
              }}
              maxLength={60}
            />
          </div>
          <div className="flex flex-col gap-2">
            <Label htmlFor="server-stats-url">
              <Trans>Stats URL</Trans>
            </Label>
            <Input
              id="server-stats-url"
              value={statsUrl}
              onChange={(event) => setStatsUrl(event.target.value)}
              placeholder={info.placeholder}
              className="font-mono"
              spellCheck={false}
            />
            <p className="text-xs text-muted-foreground">{info.help}</p>
          </div>

          <ServerDetailsFields
            kind={kind}
            form={details}
            onChange={setDetails}
            idPrefix="new-server"
          />

          <ConnectionTest kind={kind} statsUrl={statsUrl} details={details} path={path} />

          {create.error && <p className="text-sm text-destructive">{errorMessage(create.error)}</p>}

          {canAddFeed && <AddFeedOption checked={addFeed} onChange={setAddFeed} />}

          <DialogFooter>
            <Button type="submit" disabled={!name.trim() || !statsUrl.trim() || create.isPending}>
              {create.isPending ? t`Adding…` : t`Add server`}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}
