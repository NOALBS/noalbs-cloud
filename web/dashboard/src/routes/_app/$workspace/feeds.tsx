import { t } from "@lingui/core/macro";
import { Trans } from "@lingui/react/macro";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { createFileRoute, Link } from "@tanstack/react-router";
import { Ellipsis, Plus } from "lucide-react";
import { type SubmitEvent, useState } from "react";
import { toast } from "sonner";
import { api, unwrap } from "@/api/client";
import { obsScenesQuery, queryKeys, streamServersQuery, switchersQuery } from "@/api/queries";
import type { components } from "@/api/schema";
import { CopyField } from "@/components/copy-field";
import { FeedSharesDialog } from "@/components/feed-shares-dialog";
import { Page, Section } from "@/components/page";
import { SecretUrlInput } from "@/components/secret-url-input";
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
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { useWorkspace } from "@/hooks/use-workspace";
import { errorMessage } from "@/lib/errors";
import { can, isSupport } from "@/lib/permissions";
import { cn } from "@/lib/utils";

export const Route = createFileRoute("/_app/$workspace/feeds")({ component: FeedsPage });

type Feed = components["schemas"]["FeedDto"];
type SaveFeed = components["schemas"]["SaveFeed"];
type ObsFeedDraft = components["schemas"]["ObsFeedDraft"];
type Mode =
  | { kind: "edit"; feed?: Feed }
  | { kind: "attach" | "delete" | "share" | "leave"; feed: Feed };

const feedPath = "/workspaces/{workspace_id}/feeds";
const feedItemPath = "/workspaces/{workspace_id}/feeds/{feed_id}";
const feedsKey = (workspace: string) => ["workspaces", workspace, "feeds"] as const;

function FeedsPage() {
  const { workspace, actor } = useWorkspace();
  const manages = !isSupport(actor) && can(actor, "switcher.manage");
  const controls = !isSupport(actor) && can(actor, "switcher.control");
  const apiPath = { workspace_id: workspace.id };
  const [mode, setMode] = useState<Mode | null>(null);
  const query = useQuery({
    queryKey: feedsKey(workspace.id),
    queryFn: () => unwrap(api.GET(feedPath, { params: { path: apiPath } })),
    enabled: !isSupport(actor) && can(actor, "switcher.view"),
  });
  const close = () => setMode(null);
  const owned = query.data?.filter((feed) => feed.shared_by == null) ?? [];
  const received = query.data?.filter((feed) => feed.shared_by != null) ?? [];
  return (
    <Page
      title={t`Feeds`}
      description={t`Save playback addresses and add them to scenes in OBS.`}
      actions={
        manages && (
          <div className="flex flex-wrap gap-2">
            <Button asChild size="sm" variant="outline">
              <Link to="/feeds/accept">
                <Trans>Accept a shared feed</Trans>
              </Link>
            </Button>
            <Button size="sm" onClick={() => setMode({ kind: "edit" })}>
              <Plus />
              <Trans>Add feed</Trans>
            </Button>
          </div>
        )
      }
    >
      {isSupport(actor) ? (
        <p className="text-sm text-muted-foreground">
          <Trans>Only workspace members can access feeds.</Trans>
        </p>
      ) : (
        <>
          {query.isLoading && (
            <p className="text-sm">
              <Trans>Loading feeds…</Trans>
            </p>
          )}
          {query.error && (
            <p role="alert" className="text-sm text-destructive">
              {errorMessage(query.error)}
            </p>
          )}
          {query.data && (
            <>
              <Section title={t`Your feeds`}>
                {owned.length ? (
                  <FeedList
                    feeds={owned}
                    manages={manages}
                    controls={controls}
                    onAction={setMode}
                  />
                ) : (
                  <p className="px-5 pb-5 text-sm text-muted-foreground">
                    <Trans>
                      No feeds yet. Add a playback URL or start from a stream server in this
                      workspace.
                    </Trans>
                  </p>
                )}
              </Section>
              {received.length > 0 && (
                <Section title={t`Shared with you`}>
                  <FeedList
                    feeds={received}
                    manages={manages}
                    controls={controls}
                    onAction={setMode}
                  />
                </Section>
              )}
            </>
          )}
        </>
      )}
      {mode?.kind === "edit" && (
        <FeedEditor workspace={workspace.id} feed={mode.feed} close={close} />
      )}
      {mode?.kind === "attach" && (
        <AttachDialog workspace={workspace.id} feed={mode.feed} close={close} />
      )}
      {(mode?.kind === "delete" || mode?.kind === "leave") && (
        <DeleteDialog
          workspace={workspace.id}
          feed={mode.feed}
          close={close}
          leave={mode.kind === "leave"}
        />
      )}
      {mode?.kind === "share" && (
        <FeedSharesDialog workspace={workspace.id} feed={mode.feed} close={close} />
      )}
    </Page>
  );
}

function FeedList({
  feeds,
  manages,
  controls,
  onAction,
}: {
  feeds: Feed[];
  manages: boolean;
  controls: boolean;
  onAction: (mode: Mode) => void;
}) {
  return (
    <ul className="divide-y divide-divider border-t border-divider">
      {feeds.map((feed) => {
        const sharedAddress = feed.shared_by != null ? feed.playback_url : null;
        return (
          <li key={feed.id} className="flex flex-wrap items-center justify-between gap-3 px-5 py-3">
            <div
              className={cn(
                "min-w-0 max-w-full wrap-anywhere",
                sharedAddress && "flex-1 basis-full sm:basis-32",
              )}
            >
              <p className="font-semibold">{feed.name}</p>
              <p className="text-sm text-muted-foreground">
                {feed.protocol.toUpperCase()}
                {" · "}
                {feed.shared_by != null
                  ? t`Shared by ${feed.shared_by}`
                  : !feed.stream_server_id
                    ? t`Video only`
                    : feed.stream_server_name && feed.switcher_name
                      ? t`Linked to ${feed.stream_server_name} · ${feed.switcher_name}`
                      : t`Linked to a stream server`}
              </p>
              {feed.looks_like_publish_url && (
                <p className="text-sm text-destructive">
                  <Trans>This URL looks like it contains a publish key.</Trans>
                </p>
              )}
            </div>
            {sharedAddress && (
              <div className="w-full min-w-0 sm:w-64 sm:max-w-md sm:has-[[data-revealed]]:grow">
                <CopyField value={sharedAddress} label={t`Playback URL`} secret />
              </div>
            )}
            {(controls || manages) && (
              <div className="ml-auto flex items-center gap-2">
                {controls && (
                  <Button
                    size="sm"
                    variant="outline"
                    onClick={() => onAction({ kind: "attach", feed })}
                  >
                    <Trans>Add to scene</Trans>
                  </Button>
                )}
                {manages && (
                  <DropdownMenu modal={false}>
                    <DropdownMenuTrigger asChild>
                      <Button
                        variant="ghost"
                        size="icon-sm"
                        aria-label={t`Actions for ${feed.name}`}
                      >
                        <Ellipsis />
                      </Button>
                    </DropdownMenuTrigger>
                    <DropdownMenuContent align="end">
                      {feed.shared_by != null ? (
                        <DropdownMenuItem
                          variant="destructive"
                          onSelect={() => onAction({ kind: "leave", feed })}
                        >
                          <Trans>Leave feed</Trans>
                        </DropdownMenuItem>
                      ) : (
                        <>
                          <DropdownMenuItem onSelect={() => onAction({ kind: "share", feed })}>
                            <Trans>Share</Trans>
                          </DropdownMenuItem>
                          <DropdownMenuItem onSelect={() => onAction({ kind: "edit", feed })}>
                            <Trans>Edit</Trans>
                          </DropdownMenuItem>
                          <DropdownMenuItem
                            variant="destructive"
                            onSelect={() => onAction({ kind: "delete", feed })}
                          >
                            <Trans>Delete</Trans>
                          </DropdownMenuItem>
                        </>
                      )}
                    </DropdownMenuContent>
                  </DropdownMenu>
                )}
              </div>
            )}
          </li>
        );
      })}
    </ul>
  );
}

function FeedEditor({
  workspace,
  feed,
  close,
}: {
  workspace: string;
  feed?: Feed;
  close: () => void;
}) {
  const client = useQueryClient();
  const [name, setName] = useState(feed?.name ?? "");
  const [playback, setPlayback] = useState({
    url: feed?.playback_url ?? "",
    suggestion: "",
    source: "manual" as "manual" | "server" | "obs",
    importRevision: 0,
  });
  const { url } = playback;
  const needsBelaboxRegion = url.includes("<region>");
  const [passphrase, setPassphrase] = useState("");
  const [clear, setClear] = useState(false);
  const [latency, setLatency] = useState(feed?.latency_ms?.toString() ?? "");
  const [linked, setLinked] = useState(
    feed?.stream_server_id
      ? {
          id: feed.stream_server_id,
          name: feed.stream_server_name ?? null,
          switcherName: feed.switcher_name ?? null,
        }
      : null,
  );
  const [importWarning, setImportWarning] = useState(false);
  const [switcher, setSwitcher] = useState("");
  const isSrt = /^srt:\/\//i.test(url.trim());
  const switchers = useQuery(switchersQuery(workspace));
  const servers = useQuery({ ...streamServersQuery(workspace, switcher), enabled: !!switcher });
  const adopt = useMutation({
    mutationFn: ({ id }: { id: string; switcherName: string | null }) =>
      unwrap(
        api.GET("/workspaces/{workspace_id}/feeds/adopt/{stream_server_id}", {
          params: { path: { workspace_id: workspace, stream_server_id: id } },
        }),
      ),
    onSuccess: (draft, { switcherName }) => {
      setLinked({ id: draft.stream_server_id, name: draft.name, switcherName });
      setName((current) => (current.trim() ? current : draft.name));
      setPlayback((current) => {
        if (current.url.trim() && current.source !== "server") {
          return current;
        }
        const suggestion = draft.playback_url ?? "";
        return { ...current, url: suggestion, suggestion, source: "server" };
      });
    },
  });
  const save = useMutation({
    mutationFn: (body: SaveFeed) =>
      feed
        ? unwrap(
            api.PUT(feedItemPath, {
              params: { path: { workspace_id: workspace, feed_id: feed.id } },
              body,
            }),
          )
        : unwrap(api.POST(feedPath, { params: { path: { workspace_id: workspace } }, body })),
    onSuccess: async () => {
      await client.invalidateQueries({ queryKey: feedsKey(workspace) });
      close();
    },
  });
  const submit = (event: SubmitEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (needsBelaboxRegion) return;
    save.mutate({
      name,
      playback_url: url,
      passphrase: isSrt && passphrase ? passphrase : null,
      clear_passphrase: isSrt && clear,
      latency_ms: isSrt && latency ? Number(latency) : null,
      stream_server_id: linked?.id ?? null,
    });
  };
  return (
    <Dialog open onOpenChange={(open) => !open && close()}>
      <DialogContent className="max-h-[90dvh] overflow-y-auto">
        <DialogHeader>
          <DialogTitle>{feed ? t`Edit feed` : t`Add feed`}</DialogTitle>
          <DialogDescription>
            <Trans>
              Use the address you would open in OBS to watch the feed, not the address your encoder
              publishes to.
            </Trans>
          </DialogDescription>
        </DialogHeader>
        <form className="grid gap-4" onSubmit={submit}>
          {!feed && (
            <ObsImport
              workspace={workspace}
              switchers={switchers.data}
              disabled={adopt.isPending}
              onPick={(draft) => {
                setName(draft.name);
                setPlayback((current) => ({
                  url: draft.playback_url,
                  suggestion: draft.playback_url,
                  source: "obs",
                  importRevision: current.importRevision + 1,
                }));
                setPassphrase(draft.passphrase ?? "");
                setLatency(draft.latency_ms?.toString() ?? "");
                setImportWarning(draft.looks_like_publish_url);
              }}
            />
          )}
          <fieldset className="grid gap-2 rounded-md border p-3">
            <legend className="px-1 text-sm font-medium">
              <Trans>Link a stream server (optional)</Trans>
            </legend>
            <p className="text-sm text-muted-foreground">
              <Trans>
                Selecting a server links it to this feed without changing your switching rules. If
                the playback address is empty, we’ll suggest one when available.
              </Trans>
            </p>
            <SwitcherSelect value={switcher} onChange={setSwitcher} switchers={switchers.data} />
            <Select
              disabled={!servers.data?.length || adopt.isPending}
              value={linked?.id ?? ""}
              onValueChange={(value) => {
                if (!value) return;
                adopt.mutate({
                  id: value,
                  switcherName: switchers.data?.find(({ id }) => id === switcher)?.name ?? null,
                });
              }}
            >
              <SelectTrigger aria-label={t`Stream server`} className="w-full">
                <SelectValue placeholder={t`Choose a stream server`} />
              </SelectTrigger>
              <SelectContent>
                {linked && !servers.data?.some((server) => server.id === linked.id) && (
                  <SelectItem value={linked.id}>
                    {linked.name && linked.switcherName
                      ? t`${linked.name} · ${linked.switcherName}`
                      : (linked.name ?? t`Linked to a stream server`)}
                  </SelectItem>
                )}
                {servers.data?.map((server) => (
                  <SelectItem key={server.id} value={server.id}>
                    {server.name}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
            {linked && (
              <Button
                type="button"
                variant="ghost"
                size="sm"
                className="justify-self-start"
                onClick={() => setLinked(null)}
              >
                <Trans>Unlink stream server</Trans>
              </Button>
            )}
            {(adopt.error || servers.error) && (
              <p role="alert" className="text-sm text-destructive">
                {errorMessage(adopt.error ?? servers.error)}
              </p>
            )}
            {adopt.data &&
              linked?.id === adopt.data.stream_server_id &&
              playback.source === "server" && (
                <p className="text-sm text-muted-foreground">
                  {adopt.data.playback_url
                    ? t`Check the suggested address and port against your provider's settings.`
                    : t`This provider doesn't identify a playback address. Enter it below.`}
                </p>
              )}
          </fieldset>
          <div className="grid gap-1.5">
            <Label htmlFor="feed-name">
              <Trans>Name</Trans>
            </Label>
            <Input
              id="feed-name"
              required
              value={name}
              onChange={(event) => setName(event.target.value)}
            />
          </div>
          <div className="grid gap-1.5">
            <Label htmlFor="feed-playback">
              <Trans>Playback URL</Trans>
            </Label>
            <SecretUrlInput
              key={`${playback.importRevision}:${playback.suggestion}`}
              id="feed-playback"
              label={t`playback URL`}
              value={url}
              onChange={(url) => {
                setPlayback((current) => ({ ...current, url, source: "manual" }));
                setImportWarning(false);
              }}
              placeholder="srt://…"
              startRevealed={!feed && !playback.suggestion}
            />
            {needsBelaboxRegion && (
              <p className="text-sm text-muted-foreground">
                <Trans>
                  Replace &lt;region&gt; with the location from your BELABOX Cloud ingest address
                  (e.g. usw).
                </Trans>
              </p>
            )}
            {(importWarning || (feed?.looks_like_publish_url && feed.playback_url === url)) && (
              <p className="text-sm text-destructive">
                <Trans>This URL looks like it contains a publish key.</Trans>
              </p>
            )}
          </div>
          {isSrt && (
            <div className="grid gap-2 sm:grid-cols-2">
              <div className="grid gap-1.5">
                <Label htmlFor="feed-passphrase">
                  <Trans>SRT passphrase</Trans>
                </Label>
                <Input
                  id="feed-passphrase"
                  type="password"
                  autoComplete="new-password"
                  value={passphrase}
                  onChange={(event) => setPassphrase(event.target.value)}
                  placeholder={
                    feed?.has_passphrase && !clear ? t`Keep saved passphrase` : t`Optional`
                  }
                />
                {feed?.has_passphrase && !passphrase && (
                  <label className="flex items-center gap-2 text-xs">
                    <input
                      type="checkbox"
                      checked={clear}
                      onChange={(event) => setClear(event.target.checked)}
                    />
                    <Trans>Remove saved passphrase</Trans>
                  </label>
                )}
              </div>
              <div className="grid content-start gap-1.5">
                <Label htmlFor="feed-latency">
                  <Trans>SRT latency (ms)</Trans>
                </Label>
                <Input
                  id="feed-latency"
                  type="number"
                  min={0}
                  max={65535}
                  value={latency}
                  onChange={(event) => setLatency(event.target.value)}
                  placeholder={t`Optional`}
                />
              </div>
            </div>
          )}
          {save.error && (
            <p role="alert" className="text-sm text-destructive">
              {errorMessage(save.error)}
            </p>
          )}
          <DialogFooter>
            <Button type="button" variant="outline" onClick={close}>
              <Trans>Cancel</Trans>
            </Button>
            <Button
              type="submit"
              disabled={save.isPending || adopt.isPending || !url.trim() || needsBelaboxRegion}
            >
              <Trans>Save feed</Trans>
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}

function ObsImport({
  workspace,
  switchers,
  disabled,
  onPick,
}: {
  workspace: string;
  switchers: { id: string; name: string }[] | undefined;
  disabled: boolean;
  onPick: (draft: ObsFeedDraft) => void;
}) {
  const [switcher, setSwitcher] = useState("");
  const [picked, setPicked] = useState("");
  const sources = useQuery({
    queryKey: ["workspaces", workspace, "feeds", "obs-import", switcher],
    queryFn: ({ signal }) =>
      unwrap(
        api.GET("/workspaces/{workspace_id}/switchers/{switcher_id}/feeds/import", {
          params: { path: { workspace_id: workspace, switcher_id: switcher } },
          signal,
        }),
      ),
    enabled: !!switcher,
    gcTime: 0,
    staleTime: Infinity,
    retry: false,
  });

  return (
    <fieldset className="grid gap-2 rounded-md border p-3">
      <legend className="px-1 text-sm font-medium">
        <Trans>Import from OBS</Trans>
      </legend>
      <SwitcherSelect
        label={t`OBS import switcher`}
        value={switcher}
        onChange={(value) => {
          setSwitcher(value);
          setPicked("");
        }}
        switchers={switchers}
      />
      <Select
        disabled={disabled || !sources.data?.length}
        value={picked}
        onValueChange={(value) => {
          const draft = sources.data?.[Number(value)];
          if (!draft) return;
          setPicked(value);
          onPick(draft);
        }}
      >
        <SelectTrigger aria-label={t`OBS playback source`} className="w-full">
          <SelectValue placeholder={t`Choose an OBS playback source`} />
        </SelectTrigger>
        <SelectContent>
          {sources.data?.map((draft, index) => {
            const name = draft.name;
            const position = draft.playlist_position ?? 1;
            const label =
              draft.kind === "vlc"
                ? t`${name} — VLC playlist item ${position}`
                : t`${name} — Media Source`;
            return (
              <SelectItem key={`${name}-${position ?? "media"}`} value={String(index)}>
                {draft.already_saved ? t`${label} (already saved)` : label}
              </SelectItem>
            );
          })}
        </SelectContent>
      </Select>
      {switcher && sources.isPending && (
        <p className="text-sm text-muted-foreground">
          <Trans>Reading playback sources from OBS…</Trans>
        </p>
      )}
      {sources.data?.length === 0 && (
        <p className="text-sm text-muted-foreground">
          <Trans>No network playback sources found in OBS.</Trans>
        </p>
      )}
      {sources.error && (
        <div className="grid gap-2">
          <p role="alert" className="text-sm text-destructive">
            {errorMessage(sources.error)}
          </p>
          <Button
            type="button"
            size="sm"
            variant="outline"
            className="justify-self-start"
            disabled={sources.isFetching}
            onClick={() => void sources.refetch()}
          >
            <Trans>Try again</Trans>
          </Button>
        </div>
      )}
    </fieldset>
  );
}

function SwitcherSelect({
  label,
  value,
  onChange,
  switchers,
}: {
  label?: string;
  value: string;
  onChange: (value: string) => void;
  switchers: { id: string; name: string }[] | undefined;
}) {
  return (
    <Select value={value} onValueChange={onChange} disabled={!switchers?.length}>
      <SelectTrigger aria-label={label ?? t`Switcher`} className="w-full">
        <SelectValue placeholder={t`Choose a switcher`} />
      </SelectTrigger>
      <SelectContent>
        {switchers?.map((switcher) => (
          <SelectItem key={switcher.id} value={switcher.id}>
            {switcher.name}
          </SelectItem>
        ))}
      </SelectContent>
    </Select>
  );
}

function AttachDialog({
  workspace,
  feed,
  close,
}: {
  workspace: string;
  feed: Feed;
  close: () => void;
}) {
  const client = useQueryClient();
  const [switcher, setSwitcher] = useState("");
  const [scene, setScene] = useState("");
  const [name, setName] = useState(feed.name);
  const [vlc, setVlc] = useState(false);
  const [buffering, setBuffering] = useState(2);
  const [reconnect, setReconnect] = useState(2);
  const [cache, setCache] = useState(400);
  const [hwDecode, setHwDecode] = useState(false);
  const switchers = useQuery(switchersQuery(workspace));
  const scenes = useQuery({ ...obsScenesQuery(workspace, switcher), enabled: !!switcher });
  const attach = useMutation({
    mutationFn: () =>
      unwrap(
        api.POST("/workspaces/{workspace_id}/switchers/{switcher_id}/feeds/{feed_id}/scene", {
          params: { path: { workspace_id: workspace, switcher_id: switcher, feed_id: feed.id } },
          body: {
            scene,
            name,
            vlc,
            buffering_mb: buffering,
            reconnect_delay_sec: reconnect,
            hw_decode: hwDecode,
            network_caching_ms: cache,
          },
        }),
      ),
    onSuccess: () => {
      void client.invalidateQueries({ queryKey: queryKeys.obsSources(workspace, switcher) });
      toast.success(t`Feed added to OBS`);
      close();
    },
  });
  return (
    <Dialog open onOpenChange={(open) => !open && close()}>
      <DialogContent className="max-h-[90dvh] overflow-y-auto">
        <DialogHeader>
          <DialogTitle>
            <Trans>Add to scene</Trans>
          </DialogTitle>
          <DialogDescription>
            <Trans>Create a new OBS source that plays {feed.name}.</Trans>
          </DialogDescription>
        </DialogHeader>
        <form
          className="grid gap-4"
          onSubmit={(event) => {
            event.preventDefault();
            attach.mutate();
          }}
        >
          <SwitcherSelect
            value={switcher}
            onChange={(value) => {
              setSwitcher(value);
              setScene("");
            }}
            switchers={switchers.data}
          />
          <Select
            required
            value={scene}
            onValueChange={setScene}
            disabled={!scenes.data?.scenes.length}
          >
            <SelectTrigger aria-label={t`Scene`} className="w-full">
              <SelectValue placeholder={t`Choose a scene`} />
            </SelectTrigger>
            <SelectContent>
              {scenes.data?.scenes.map((item) => (
                <SelectItem key={item.uuid ?? item.name} value={item.name}>
                  {item.name}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
          <div className="grid gap-1.5">
            <Label htmlFor="feed-source-name">
              <Trans>Source name</Trans>
            </Label>
            <Input
              id="feed-source-name"
              required
              value={name}
              onChange={(event) => setName(event.target.value)}
            />
          </div>
          <div className="grid gap-1.5">
            <Label htmlFor="feed-source-kind">
              <Trans>Source type</Trans>
            </Label>
            <Select
              value={vlc ? "vlc" : "media"}
              onValueChange={(value) => setVlc(value === "vlc")}
            >
              <SelectTrigger id="feed-source-kind" className="w-full">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="media">
                  <Trans>Media Source</Trans>
                </SelectItem>
                <SelectItem value="vlc">
                  <Trans>VLC Video Source</Trans>
                </SelectItem>
              </SelectContent>
            </Select>
          </div>
          {vlc ? (
            <div className="grid gap-1.5">
              <Label htmlFor="feed-cache">
                <Trans>Network caching (ms)</Trans>
              </Label>
              <Input
                id="feed-cache"
                type="number"
                required
                min={100}
                max={60000}
                value={cache}
                onChange={(event) => setCache(event.target.valueAsNumber)}
              />
            </div>
          ) : (
            <>
              <div className="grid grid-cols-2 gap-2">
                <div className="grid gap-1.5">
                  <Label htmlFor="feed-buffer">
                    <Trans>Buffering (MB)</Trans>
                  </Label>
                  <Input
                    id="feed-buffer"
                    type="number"
                    required
                    min={0}
                    max={16}
                    value={buffering}
                    onChange={(event) => setBuffering(event.target.valueAsNumber)}
                  />
                </div>
                <div className="grid gap-1.5">
                  <Label htmlFor="feed-reconnect">
                    <Trans>Reconnect delay (s)</Trans>
                  </Label>
                  <Input
                    id="feed-reconnect"
                    type="number"
                    required
                    min={1}
                    max={60}
                    value={reconnect}
                    onChange={(event) => setReconnect(event.target.valueAsNumber)}
                  />
                </div>
              </div>
              <label className="flex items-center gap-2 text-sm">
                <input
                  type="checkbox"
                  checked={hwDecode}
                  onChange={(event) => setHwDecode(event.target.checked)}
                />
                <Trans>Use hardware decoding</Trans>
              </label>
            </>
          )}
          {(attach.error || scenes.error || switchers.error) && (
            <p role="alert" className="text-sm text-destructive">
              {errorMessage(attach.error ?? scenes.error ?? switchers.error)}
            </p>
          )}
          <DialogFooter>
            <Button type="button" variant="outline" onClick={close}>
              <Trans>Cancel</Trans>
            </Button>
            <Button disabled={!scene || !name.trim() || attach.isPending}>
              <Trans>Add source</Trans>
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}

function DeleteDialog({
  workspace,
  feed,
  close,
  leave,
}: {
  workspace: string;
  feed: Feed;
  close: () => void;
  leave: boolean;
}) {
  const client = useQueryClient();
  const remove = useMutation({
    mutationFn: () =>
      unwrap(
        api.DELETE(leave ? "/workspaces/{workspace_id}/feeds/{feed_id}/received" : feedItemPath, {
          params: { path: { workspace_id: workspace, feed_id: feed.id } },
        }),
      ),
    onSuccess: async () => {
      await client.invalidateQueries({ queryKey: feedsKey(workspace) });
      close();
    },
  });
  return (
    <Dialog open onOpenChange={(open) => !open && close()}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>{leave ? t`Leave ${feed.name}?` : t`Delete ${feed.name}?`}</DialogTitle>
          <DialogDescription>
            {leave
              ? t`This removes the received feed and queues removal of matching OBS sources in this workspace.`
              : t`This removes the saved feed and revokes its shares. Matching sources are removed from recipients’ OBS, but stay in your own scenes.`}
          </DialogDescription>
        </DialogHeader>
        {remove.error && (
          <p role="alert" className="text-sm text-destructive">
            {errorMessage(remove.error)}
          </p>
        )}
        <DialogFooter>
          <Button variant="outline" onClick={close}>
            <Trans>Cancel</Trans>
          </Button>
          <Button variant="destructive" disabled={remove.isPending} onClick={() => remove.mutate()}>
            {leave ? t`Leave feed` : t`Delete feed`}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
