import { t } from "@lingui/core/macro";
import { Trans } from "@lingui/react/macro";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { type SubmitEvent, useState } from "react";
import { api, unwrap } from "@/api/client";
import { feedPath, feedsKey, feedsQuery, refreshFeeds } from "@/api/feeds";
import { streamServersQuery, switchersQuery } from "@/api/queries";
import type { components } from "@/api/schema";
import {
  emptyAddress,
  type FeedAddress,
  FeedAddressFields,
  feedAddressBody,
  feedNameOf,
  needsRegion,
} from "@/components/feed-address-fields";
import { kindLabels } from "@/components/live/source-editor";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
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

type SaveFeed = components["schemas"]["SaveFeed"];
type ObsFeedDraft = components["schemas"]["ObsFeedDraft"];

export type FeedServer = {
  id: string;
  name: string;
  switcherId: string;
  switcherName: string | null;
};

function adoptServer(workspace: string, id: string) {
  return unwrap(
    api.GET("/workspaces/{workspace_id}/feeds/adopt/{stream_server_id}", {
      params: { path: { workspace_id: workspace, stream_server_id: id } },
    }),
  );
}

/** Adds a feed, optionally one for `server`. */
export function FeedEditor({
  workspace,
  server,
  close,
}: {
  workspace: string;
  server?: FeedServer;
  close: () => void;
}) {
  const suggestion = useQuery({
    queryKey: [...feedsKey(workspace), "adopt", server?.id],
    queryFn: () => adoptServer(workspace, server?.id ?? ""),
    enabled: !!server,
    retry: false,
    gcTime: 0,
    staleTime: Infinity,
  });
  const loading = !!server && suggestion.isPending;

  return (
    <Dialog open onOpenChange={(open) => !open && close()}>
      <DialogContent className="max-h-[90dvh] overflow-y-auto">
        <DialogHeader>
          <DialogTitle>
            <Trans>Add feed</Trans>
          </DialogTitle>
          <DialogDescription>
            <Trans>
              Use the address you would open in OBS to watch the feed, not the address your encoder
              publishes to.
            </Trans>
          </DialogDescription>
        </DialogHeader>
        {loading ? (
          <p role="status" className="text-sm text-muted-foreground">
            <Trans>Loading…</Trans>
          </p>
        ) : (
          <FeedForm
            workspace={workspace}
            server={server}
            suggestion={suggestion.data}
            suggestionError={suggestion.error}
            close={close}
          />
        )}
      </DialogContent>
    </Dialog>
  );
}

function FeedForm({
  workspace,
  server,
  suggestion,
  suggestionError,
  close,
}: {
  workspace: string;
  server?: FeedServer;
  suggestion?: Awaited<ReturnType<typeof adoptServer>>;
  suggestionError: Error | null;
  close: () => void;
}) {
  const client = useQueryClient();
  const [name, setName] = useState(server?.name ?? "");
  const [address, setAddress] = useState({
    ...emptyAddress,
    url: suggestion?.playback_url ?? "",
  });
  const [playback, setPlayback] = useState({
    suggestion: suggestion?.playback_url ?? "",
    source: (server ? "server" : "manual") as "manual" | "server" | "obs",
    importRevision: 0,
  });
  const [linked, setLinked] = useState<
    (Pick<FeedServer, "id" | "switcherName"> & { name: string | null }) | null
  >(server ?? null);
  const [importWarning, setImportWarning] = useState(false);
  const [switcher, setSwitcher] = useState(server?.switcherId ?? "");
  const switchers = useQuery(switchersQuery(workspace));
  const servers = useQuery({ ...streamServersQuery(workspace, switcher), enabled: !!switcher });
  const adoptableServers =
    servers.data?.filter((server) => server.shared_from_feed_id == null) ?? [];
  const adopt = useMutation({
    mutationFn: ({ id }: { id: string; switcherName: string | null }) => adoptServer(workspace, id),
    onSuccess: (draft, { switcherName }) => {
      setLinked({ id: draft.stream_server_id, name: draft.name, switcherName });
      setName((current) => (current.trim() ? current : draft.name));
      if (address.url.trim() && playback.source !== "server") return;
      const suggestion = draft.playback_url ?? "";
      setAddress((current) => ({ ...current, url: suggestion }));
      setPlayback((current) => ({ ...current, suggestion, source: "server" }));
    },
  });
  const save = useMutation({
    mutationFn: (body: SaveFeed) =>
      unwrap(api.POST(feedPath, { params: { path: { workspace_id: workspace } }, body })),
    onSuccess: async () => {
      await refreshFeeds(client, workspace);
      close();
    },
  });
  const feeds = useQuery({ ...feedsQuery(workspace), enabled: !!server });
  const submit = (event: SubmitEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (needsRegion(address.url)) return;
    save.mutate({
      // Added from a server, it goes by the server's name.
      name: server
        ? feedNameOf(
            {
              name: linked?.name ?? server.name,
              switcherName: linked?.switcherName ?? server.switcherName,
            },
            feeds.data ?? [],
          )
        : name,
      ...feedAddressBody(address),
      stream_server_id: linked?.id ?? null,
    });
  };
  const draft = adopt.data ?? suggestion;
  const linkError =
    adopt.error ?? servers.error ?? (linked?.id === server?.id && !adopt.data && suggestionError);
  return (
    <form className="grid gap-4" onSubmit={submit}>
      <ObsImport
        workspace={workspace}
        switchers={switchers.data}
        disabled={adopt.isPending}
        onPick={(draft) => {
          setName(draft.name);
          setAddress(importedAddress(draft));
          setPlayback((current) => ({
            suggestion: draft.playback_url,
            source: "obs",
            importRevision: current.importRevision + 1,
          }));
          setImportWarning(draft.looks_like_publish_url);
        }}
      />
      <fieldset className="grid gap-2 rounded-md border p-3">
        <legend className="px-1 text-sm font-medium">
          <Trans>Link a stream server (optional)</Trans>
        </legend>
        <p className="text-sm text-muted-foreground">
          <Trans>
            Selecting a server links it to this feed without changing your switching rules. If the
            playback address is empty, we’ll suggest one when available.
          </Trans>
        </p>
        <SwitcherSelect value={switcher} onChange={setSwitcher} switchers={switchers.data} />
        <Select
          disabled={!adoptableServers.length || adopt.isPending}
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
            {linked && !adoptableServers.some((server) => server.id === linked.id) && (
              <SelectItem value={linked.id}>
                {linked.name && linked.switcherName
                  ? t`${linked.name} · ${linked.switcherName}`
                  : (linked.name ?? t`Linked to a stream server`)}
              </SelectItem>
            )}
            {adoptableServers.map((server) => (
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
        {linkError && (
          <p role="alert" className="text-sm text-destructive">
            {errorMessage(linkError)}
          </p>
        )}
        {draft && linked?.id === draft.stream_server_id && playback.source === "server" && (
          <p className="text-sm text-muted-foreground">
            {draft.playback_url
              ? t`Check the suggested address and port against your provider's settings.`
              : t`This provider doesn't identify a playback address. Enter it below.`}
          </p>
        )}
      </fieldset>
      {!server && (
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
      )}
      <FeedAddressFields
        key={`${playback.importRevision}:${playback.suggestion}`}
        idPrefix="feed"
        address={address}
        onChange={(next) => {
          setAddress(next);
          if (next.url === address.url) return;
          setPlayback((current) => ({ ...current, source: "manual" }));
          setImportWarning(false);
        }}
        publishWarning={importWarning}
        startRevealed={!playback.suggestion}
      />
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
          disabled={
            save.isPending ||
            feeds.isLoading ||
            adopt.isPending ||
            !address.url.trim() ||
            needsRegion(address.url)
          }
        >
          <Trans>Save feed</Trans>
        </Button>
      </DialogFooter>
    </form>
  );
}

/** A feed's address as an OBS source has it. */
export const importedAddress = (draft: ObsFeedDraft): FeedAddress => ({
  ...emptyAddress,
  url: draft.playback_url,
  passphrase: draft.passphrase ?? "",
  latency: draft.latency_ms?.toString() ?? "",
});

/** Picks a playback source from OBS: from any of `switchers`, or only from `from`. */
export function ObsImport({
  workspace,
  from,
  switchers,
  disabled,
  onPick,
}: {
  workspace: string;
  from?: string;
  switchers?: { id: string; name: string }[] | undefined;
  disabled?: boolean;
  onPick: (draft: ObsFeedDraft) => void;
}) {
  const [switcher, setSwitcher] = useState(from ?? "");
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
      {!from && (
        <SwitcherSelect
          label={t`OBS import switcher`}
          value={switcher}
          onChange={(value) => {
            setSwitcher(value);
            setPicked("");
          }}
          switchers={switchers}
        />
      )}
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
                : `${name} — ${kindLabels()[draft.kind]}`;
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
