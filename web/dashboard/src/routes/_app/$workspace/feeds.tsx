import { t } from "@lingui/core/macro";
import { Trans } from "@lingui/react/macro";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { createFileRoute, Link } from "@tanstack/react-router";
import { Ellipsis, Plus } from "lucide-react";
import { useState } from "react";
import { toast } from "sonner";
import { api, unwrap } from "@/api/client";
import { feedItemPath, feedPath, feedsKey } from "@/api/feeds";
import { obsScenesQuery, queryKeys, switchersQuery } from "@/api/queries";
import type { components } from "@/api/schema";
import { CopyField } from "@/components/copy-field";
import { FeedEditor, SwitcherSelect } from "@/components/feed-editor";
import { FeedSharesDialog } from "@/components/feed-shares-dialog";
import { Page, Section } from "@/components/page";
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

export const Route = createFileRoute("/_app/$workspace/feeds")({ component: FeedsPage });

type Feed = components["schemas"]["FeedDto"];
type Mode =
  { kind: "edit"; feed?: Feed } | { kind: "attach" | "delete" | "share" | "leave"; feed: Feed };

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
          <li key={feed.id} className="flex flex-wrap items-start gap-3 px-5 py-3 lg:items-center">
            <div className="min-w-0 flex-1 wrap-anywhere">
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
            {(sharedAddress || controls) && (
              <div className="order-2 flex min-w-0 basis-full flex-wrap items-center gap-2 lg:order-none lg:basis-auto lg:flex-nowrap">
                {sharedAddress && (
                  <div className="min-w-0 grow-10 basis-44 lg:w-80 lg:grow-0 lg:basis-auto">
                    <CopyField value={sharedAddress} label={t`Playback URL`} secret />
                  </div>
                )}
                {controls && (
                  <Button
                    className="grow lg:ms-auto lg:grow-0"
                    size="sm"
                    variant="outline"
                    onClick={() => onAction({ kind: "attach", feed })}
                  >
                    <Trans>Add to scene</Trans>
                  </Button>
                )}
              </div>
            )}
            {manages && (
              <DropdownMenu modal={false}>
                <DropdownMenuTrigger asChild>
                  <Button variant="ghost" size="icon-sm" aria-label={t`Actions for ${feed.name}`}>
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
          </li>
        );
      })}
    </ul>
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
