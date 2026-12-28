import { t } from "@lingui/core/macro";
import { Trans } from "@lingui/react/macro";
import { useMutation, useQuery, useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute, Link, useNavigate } from "@tanstack/react-router";
import { type SubmitEvent, useState } from "react";
import { toast } from "sonner";
import { api, unwrap } from "@/api/client";
import { refreshFeeds, setFeedSource } from "@/api/feeds";
import { meQuery, switchersQuery, workspacesQuery } from "@/api/queries";
import { MinimalHeader } from "@/components/minimal-header";
import { PlayInSource } from "@/components/play-in-source";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { Skeleton } from "@/components/ui/skeleton";
import { errorMessage } from "@/lib/errors";
import { clearFeedShareCode, loadFeedShareCode } from "@/lib/feed-share-link";
import { lastSwitcherId } from "@/lib/last-switcher";
import { actorOf, can, isSupport } from "@/lib/permissions";

export const Route = createFileRoute("/_app/feeds/accept")({
  loader: ({ context }) => context.queryClient.query(workspacesQuery),
  component: AcceptFeedPage,
});

function AcceptFeedPage() {
  const { data: me } = useSuspenseQuery(meQuery);
  const { data: workspaces } = useSuspenseQuery(workspacesQuery);
  const [code, setCode] = useState(loadFeedShareCode);
  const [choice, setChoice] = useState("");
  const [switcherChoice, setSwitcherChoice] = useState("");
  const [source, setSource] = useState<string | null>(null);
  const navigate = useNavigate();
  const client = useQueryClient();
  const eligible = workspaces.filter((workspace) => {
    const actor = actorOf(workspace, me);
    return !isSupport(actor) && can(actor, "switcher.manage");
  });
  const workspace = eligible.find(({ id }) => id === choice) ?? eligible[0];
  const switchers = useQuery({
    ...switchersQuery(workspace?.id ?? ""),
    enabled: Boolean(workspace),
  });
  const switcher =
    switchers.data?.find(({ id }) => id === switcherChoice) ??
    switchers.data?.find(({ id }) => id === lastSwitcherId(workspace?.id ?? "")) ??
    switchers.data?.[0];

  const accept = useMutation({
    mutationFn: async (request: {
      workspaceId: string;
      workspaceSlug: string;
      token: string;
      switcherId?: string;
      source: string | null;
    }) => {
      const { workspaceId, switcherId } = request;
      const feed = await unwrap(
        api.POST("/workspaces/{workspace_id}/feeds/redeem", {
          params: { path: { workspace_id: workspaceId } },
          body: { code: request.token },
        }),
      );
      const server = feed.servers.find((server) => server.switcher_id === switcherId);
      // The feed is accepted by now, whatever happens to the source.
      let sourceError: unknown = null;
      if (server && request.source) {
        try {
          await setFeedSource(workspaceId, server.switcher_id, {
            stream_server_id: server.stream_server_id,
            feed_id: feed.id,
            source_uuid: request.source,
          });
        } catch (error) {
          sourceError = error;
        }
      }
      return { feed, sourceError };
    },
    onSuccess: async ({ feed, sourceError }, { workspaceId, workspaceSlug, switcherId }) => {
      clearFeedShareCode();
      await refreshFeeds(client, workspaceId);
      if (sourceError) {
        toast.error(t`Feed accepted, but its OBS source couldn’t be set.`, {
          description: errorMessage(sourceError),
        });
      } else if (!switcherId) {
        toast.success(t`Feed accepted`, {
          description: t`Add a switcher to use it. The feed is on its Stream servers page.`,
        });
      } else if (feed.limit_reached) {
        toast.warning(t`Feed accepted, but not turned on everywhere`, {
          description: t`Your plan has no room for another stream server. The feed is under “Feeds without a server”.`,
        });
      } else if (feed.servers.length === 0) {
        toast.success(t`Feed accepted`, {
          description: t`Its owner hasn’t linked a stream server yet. NOALBS adds it to your stream servers once they do.`,
        });
      } else {
        toast.success(t`Added ${feed.name}`);
      }
      if (switcherId) {
        await navigate({
          to: "/$workspace/s/$switcher/servers",
          params: { workspace: workspaceSlug, switcher: switcherId },
        });
      } else {
        await navigate({ to: "/$workspace/feeds", params: { workspace: workspaceSlug } });
      }
    },
  });
  const submit = (event: SubmitEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (!workspace || !code.trim() || switchers.isPending) return;
    accept.mutate({
      workspaceId: workspace.id,
      workspaceSlug: workspace.url_slug,
      token: code.trim(),
      switcherId: switcher?.id,
      source,
    });
  };
  return (
    <div className="flex min-h-dvh flex-col">
      <MinimalHeader me={me} />
      <main className="flex flex-1 items-center justify-center px-4 py-10">
        <section className="grid w-full max-w-115 gap-4 rounded-3xl border bg-card p-6">
          <h1 className="text-lg font-semibold">
            <Trans>Accept a shared feed</Trans>
          </h1>
          {workspace ? (
            <form className="grid gap-4" onSubmit={submit}>
              <div className="grid gap-1.5">
                <Label htmlFor="feed-share-code">
                  <Trans>Share code</Trans>
                </Label>
                <Input
                  id="feed-share-code"
                  value={code}
                  autoComplete="off"
                  spellCheck={false}
                  onChange={(event) => setCode(event.target.value)}
                  disabled={accept.isPending}
                  required
                />
              </div>
              <div className="grid gap-1.5">
                <Label htmlFor="feed-share-workspace">
                  <Trans>Workspace</Trans>
                </Label>
                <Select
                  value={workspace.id}
                  onValueChange={(id) => {
                    setChoice(id);
                    setSwitcherChoice("");
                    setSource(null);
                  }}
                  disabled={accept.isPending}
                >
                  <SelectTrigger id="feed-share-workspace" className="w-full">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {eligible.map(({ id, name }) => (
                      <SelectItem key={id} value={id}>
                        {name}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </div>
              {switchers.isPending ? (
                <Skeleton className="h-9" />
              ) : switcher ? (
                <>
                  <p className="text-[13px] text-muted-foreground">
                    <Trans>
                      The feed is added at the end of your stream servers and turned on, so NOALBS
                      switches to it when nothing above it is live.
                    </Trans>
                  </p>
                  {switchers.data && switchers.data.length > 1 && (
                    <div className="grid gap-1.5">
                      <Label htmlFor="feed-share-switcher">
                        <Trans>Switcher</Trans>
                      </Label>
                      <Select
                        value={switcher.id}
                        onValueChange={(id) => {
                          setSwitcherChoice(id);
                          setSource(null);
                        }}
                        disabled={accept.isPending}
                      >
                        <SelectTrigger id="feed-share-switcher" className="w-full">
                          <SelectValue />
                        </SelectTrigger>
                        <SelectContent>
                          {switchers.data.map(({ id, name, paused }) => (
                            <SelectItem key={id} value={id}>
                              {name}
                              {paused && t` (paused)`}
                            </SelectItem>
                          ))}
                        </SelectContent>
                      </Select>
                      <p className="text-[13px] text-muted-foreground">
                        <Trans>
                          Every switcher gets the feed. Choose the source for the others on their
                          Stream servers page.
                        </Trans>
                      </p>
                    </div>
                  )}
                  <PlayInSource
                    id="feed-share-source"
                    path={{ workspace_id: workspace.id, switcher_id: switcher.id }}
                    value={source}
                    onChange={setSource}
                    disabled={accept.isPending}
                  />
                  {!source && (
                    <p className="text-[13px] text-low">
                      <Trans>
                        Without a source, NOALBS can switch to your LIVE scene while the feed isn’t
                        in it. You can choose one later.
                      </Trans>
                    </p>
                  )}
                </>
              ) : (
                <p className="text-sm text-muted-foreground">
                  {switchers.error
                    ? errorMessage(switchers.error)
                    : t`This workspace has no switchers yet.`}
                </p>
              )}
              <p className="text-[13px] text-muted-foreground">
                <Trans>
                  The person who shared the feed sees your name and the name of this workspace.
                </Trans>
              </p>
              {accept.error && (
                <p role="alert" className="text-sm text-destructive">
                  {errorMessage(accept.error)}
                </p>
              )}
              <Button
                type="submit"
                disabled={accept.isPending || !code.trim() || switchers.isPending}
              >
                <Trans>Accept feed</Trans>
              </Button>
            </form>
          ) : (
            <p className="text-sm text-muted-foreground">
              <Trans>
                You need to be an admin or owner of a workspace to accept a shared feed.
              </Trans>
            </p>
          )}
          <Button asChild variant="ghost">
            <Link to="/workspaces">{t`Go to my workspaces`}</Link>
          </Button>
        </section>
      </main>
    </div>
  );
}
