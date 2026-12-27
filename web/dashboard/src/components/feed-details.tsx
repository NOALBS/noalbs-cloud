import { t } from "@lingui/core/macro";
import { Trans } from "@lingui/react/macro";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { Ellipsis } from "lucide-react";
import { type SubmitEvent, useState } from "react";
import { toast } from "sonner";
import { api, unwrap } from "@/api/client";
import { type Feed, feedItemPath, refreshFeeds } from "@/api/feeds";
import type { StreamServer } from "@/api/types";
import { CopyField } from "@/components/copy-field";
import {
  type FeedAddress,
  FeedAddressFields,
  feedAddress,
  feedAddressBody,
  needsRegion,
} from "@/components/feed-address-fields";
import { importedAddress, ObsImport } from "@/components/feed-editor";
import { KindBadge } from "@/components/kind-badge";
import { Button } from "@/components/ui/button";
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
import { errorMessage } from "@/lib/errors";

type Path = { workspace_id: string; switcher_id: string };

/** What can be done with a feed in a dialog. The page shows it, outside the details' form. */
export type FeedAction = { kind: "scene" | "share" | "remove"; feed: Feed };

export type FeedAccess = {
  /** May change feeds. */
  manages: boolean;
  /** May add feeds to scenes. */
  controls: boolean;
};

/** An own feed as edited, before it is saved. */
export type FeedDraft = {
  name: string;
  address: FeedAddress;
  serverId: string | null;
};

export const feedDraft = (feed: Feed): FeedDraft => ({
  name: feed.name,
  address: feedAddress(feed),
  serverId: feed.stream_server_id ?? null,
});

export const sameFeed = (draft: FeedDraft, feed: Feed) =>
  JSON.stringify(draft) === JSON.stringify(feedDraft(feed));

export const validFeed = ({ name, address }: FeedDraft) =>
  !!name.trim() && !!address.url.trim() && !needsRegion(address.url);

export const saveFeed = (workspace: string, feed: Feed, draft: FeedDraft) =>
  unwrap(
    api.PUT(feedItemPath, {
      params: { path: { workspace_id: workspace, feed_id: feed.id } },
      body: {
        name: draft.name,
        ...feedAddressBody(draft.address),
        stream_server_id: draft.serverId,
      },
    }),
  );

/** An own feed's name and address, with a shortcut to take the address from OBS. */
export function FeedFields({
  feed,
  draft,
  onChange,
  path,
  nameLabel,
}: {
  feed: Feed;
  draft: FeedDraft;
  onChange: (draft: FeedDraft) => void;
  path: Path;
  nameLabel: string;
}) {
  const [importing, setImporting] = useState(false);
  // Hides the URL again when it was filled in from OBS.
  const [imports, setImports] = useState(0);
  const [importWarning, setImportWarning] = useState(false);
  const idPrefix = `feed-${feed.id}`;

  return (
    <>
      <div className="grid gap-1.5">
        <Label htmlFor={`${idPrefix}-name`}>{nameLabel}</Label>
        <Input
          id={`${idPrefix}-name`}
          value={draft.name}
          onChange={(event) => onChange({ ...draft, name: event.target.value })}
        />
      </div>
      <FeedAddressFields
        key={imports}
        idPrefix={idPrefix}
        address={draft.address}
        onChange={(address) => {
          if (address.url !== draft.address.url) setImportWarning(false);
          onChange({ ...draft, address });
        }}
        hasPassphrase={feed.has_passphrase}
        publishWarning={
          importWarning || (feed.looks_like_publish_url && draft.address.url === feed.playback_url)
        }
      />
      {importing ? (
        <ObsImport
          workspace={path.workspace_id}
          from={path.switcher_id}
          onPick={(source) => {
            const address = importedAddress(source);
            onChange({
              ...draft,
              // A saved passphrase belongs to the old address.
              address: {
                ...address,
                clearPassphrase: feed.has_passphrase && !address.passphrase,
              },
            });
            setImportWarning(source.looks_like_publish_url);
            setImports(imports + 1);
          }}
        />
      ) : (
        <Button
          type="button"
          size="sm"
          variant="outline"
          className="justify-self-start"
          onClick={() => setImporting(true)}
        >
          <Trans>Import from OBS</Trans>
        </Button>
      )}
    </>
  );
}

export function FeedActions({
  feed,
  manages,
  controls,
  onAction,
  onUnlink,
}: FeedAccess & {
  feed: Feed;
  onAction: (action: FeedAction) => void;
  /** Offered for a feed shown with its stream server. */
  onUnlink?: () => void;
}) {
  if (!controls && !manages) return null;
  return (
    <div className="flex flex-wrap items-center gap-2">
      {controls && (
        <Button
          type="button"
          size="sm"
          variant="outline"
          onClick={() => onAction({ kind: "scene", feed })}
        >
          <Trans>Add to scene</Trans>
        </Button>
      )}
      {manages && feed.shared_by == null && (
        <Button
          type="button"
          size="sm"
          variant="outline"
          onClick={() => onAction({ kind: "share", feed })}
        >
          <Trans>Share</Trans>
        </Button>
      )}
      {manages && onUnlink && (
        <DropdownMenu modal={false}>
          <DropdownMenuTrigger asChild>
            <Button
              type="button"
              variant="ghost"
              size="icon-sm"
              aria-label={t`Actions for ${feed.name}`}
            >
              <Ellipsis />
            </Button>
          </DropdownMenuTrigger>
          <DropdownMenuContent align="end">
            <DropdownMenuItem onSelect={onUnlink}>
              <Trans>Unlink stream server</Trans>
            </DropdownMenuItem>
            <DropdownMenuItem
              variant="destructive"
              onSelect={() => onAction({ kind: "remove", feed })}
            >
              <Trans>Delete feed</Trans>
            </DropdownMenuItem>
          </DropdownMenuContent>
        </DropdownMenu>
      )}
    </div>
  );
}

/** Whose feed it is and, when they may see it, its address. */
export function SharedFeed({ feed }: { feed: Feed }) {
  return (
    <>
      <p className="text-[13px] text-muted-foreground">
        <Trans>Shared by {feed.shared_by}, who manages the address and server.</Trans>
      </p>
      {feed.playback_url && <CopyField value={feed.playback_url} label={t`Playback URL`} secret />}
    </>
  );
}

const NO_SERVER = "none";

/** Details of a feed that isn't in this switcher's list of servers. */
export function FeedDetails({
  feed,
  servers,
  path,
  full,
  manages,
  controls,
  onAction,
  onLinked,
}: FeedAccess & {
  feed: Feed;
  servers: StreamServer[];
  path: Path;
  /** The plan has no room for another server. */
  full: boolean;
  onAction: (action: FeedAction) => void;
  /** It now belongs to this server. */
  onLinked: (serverId: string) => void;
}) {
  const client = useQueryClient();
  const [edited, setEdited] = useState<FeedDraft | null>(null);
  const draft = edited ?? feedDraft(feed);
  const owned = feed.shared_by == null;
  const canSave = manages && !sameFeed(draft, feed) && validFeed(draft);
  const ownServers = servers.filter((server) => server.shared_from_feed_id == null);
  const elsewhere =
    feed.stream_server_id && !ownServers.some((server) => server.id === feed.stream_server_id);

  const save = useMutation({
    mutationFn: () => saveFeed(path.workspace_id, feed, draft),
    onSuccess: async () => {
      await refreshFeeds(client, path.workspace_id);
      setEdited(null);
      toast.success(t`Saved`);
      if (ownServers.some((server) => server.id === draft.serverId))
        onLinked(draft.serverId as string);
    },
  });
  const link = useMutation({
    mutationFn: () =>
      unwrap(
        api.POST("/workspaces/{workspace_id}/switchers/{switcher_id}/stream-servers/link-feed", {
          params: { path },
          body: { feed_id: feed.id, name: feed.name },
        }),
      ),
    onSuccess: async (server) => {
      await refreshFeeds(client, path.workspace_id);
      onLinked(server.id);
    },
  });
  const error = save.error ?? link.error;

  const submit = (event: SubmitEvent) => {
    event.preventDefault();
    if (canSave && !save.isPending) save.mutate();
  };

  return (
    <form onSubmit={submit} className="flex flex-1 flex-col">
      <div className="flex min-w-0 items-center gap-2.5 border-b border-divider py-4 pe-12 ps-5 lg:px-5.5">
        <span className="truncate text-lg font-semibold">{feed.name}</span>
        <KindBadge label={owned ? feed.protocol.toUpperCase() : t`Shared feed`} />
      </div>
      <div className="grid gap-5 px-5 py-5 lg:px-5.5">
        {owned && manages && (
          <FeedFields
            feed={feed}
            draft={draft}
            onChange={setEdited}
            path={path}
            nameLabel={t`Name`}
          />
        )}
        {owned && manages && (
          <div className="grid gap-1.5">
            <Label htmlFor="feed-details-server">
              <Trans>Stream server</Trans>
            </Label>
            <Select
              value={draft.serverId ?? NO_SERVER}
              onValueChange={(value) =>
                setEdited({ ...draft, serverId: value === NO_SERVER ? null : value })
              }
            >
              <SelectTrigger id="feed-details-server" className="w-full">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value={NO_SERVER}>
                  <Trans>None</Trans>
                </SelectItem>
                {elsewhere && feed.stream_server_id && (
                  <SelectItem value={feed.stream_server_id}>{serverElsewhere(feed)}</SelectItem>
                )}
                {ownServers.map((server) => (
                  <SelectItem key={server.id} value={server.id}>
                    {server.name}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
            {!draft.serverId && (
              <p className="text-[13px] text-muted-foreground">
                <Trans>
                  NOALBS can’t tell when this feed is live, so it never switches to it. Choose a
                  server to change that.
                </Trans>
              </p>
            )}
          </div>
        )}
        {!owned && <SharedFeed feed={feed} />}
        {!owned && (
          <div className="grid justify-items-start gap-2.5">
            <p className="text-[13px] text-muted-foreground">
              {feed.switching_available
                ? t`This feed isn’t in your list of servers, so NOALBS doesn’t switch to it.`
                : t`The owner hasn’t linked a stream server to this feed, so NOALBS can’t tell when it’s live and never switches to it.`}
            </p>
            {feed.switching_available && manages && (
              <Button
                type="button"
                size="sm"
                disabled={full || link.isPending}
                onClick={() => link.mutate()}
              >
                <Trans>Add to stream servers</Trans>
              </Button>
            )}
          </div>
        )}
        <FeedActions feed={feed} manages={manages} controls={controls} onAction={onAction} />
        {error && (
          <p role="alert" className="text-sm text-destructive">
            {errorMessage(error)}
          </p>
        )}
      </div>
      {manages && (
        <div className="mt-auto flex items-center justify-between gap-3 border-t border-divider px-5 py-4 lg:px-5.5">
          <Button
            type="button"
            variant="outline"
            className="border-destructive/50 text-destructive-foreground"
            onClick={() => onAction({ kind: "remove", feed })}
          >
            {owned ? t`Delete feed` : t`Leave feed`}
          </Button>
          {owned && (
            <Button type="submit" disabled={!canSave || save.isPending}>
              {save.isPending ? t`Saving…` : t`Save feed`}
            </Button>
          )}
        </div>
      )}
    </form>
  );
}

/** Names the server on another switcher that a feed is linked to. */
export function serverElsewhere(feed: Feed): string {
  return feed.stream_server_name && feed.switcher_name
    ? t`${feed.stream_server_name} · ${feed.switcher_name}`
    : t`Linked to a stream server`;
}
