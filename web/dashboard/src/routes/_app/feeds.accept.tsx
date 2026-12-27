import { t } from "@lingui/core/macro";
import { Trans } from "@lingui/react/macro";
import { useMutation, useQuery, useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute, Link, useNavigate } from "@tanstack/react-router";
import { type SubmitEvent, useState } from "react";
import { toast } from "sonner";
import { api, unwrap } from "@/api/client";
import { refreshFeeds } from "@/api/feeds";
import { meQuery, switchersQuery, workspacesQuery } from "@/api/queries";
import { MinimalHeader } from "@/components/minimal-header";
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
import { Switch } from "@/components/ui/switch";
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
  const [addServer, setAddServer] = useState(false);
  const [switcherChoice, setSwitcherChoice] = useState("");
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
    mutationFn: async ({
      workspaceId,
      token,
      switcherId,
    }: {
      workspaceId: string;
      workspaceSlug: string;
      token: string;
      switcherId?: string;
    }) => {
      const feed = await unwrap(
        api.POST("/workspaces/{workspace_id}/feeds/redeem", {
          params: { path: { workspace_id: workspaceId } },
          body: { code: token },
        }),
      );
      if (!switcherId) return;
      try {
        return await unwrap(
          api.POST("/workspaces/{workspace_id}/switchers/{switcher_id}/stream-servers/link-feed", {
            params: { path: { workspace_id: workspaceId, switcher_id: switcherId } },
            body: { feed_id: feed.id, name: feed.name },
          }),
        );
      } catch (error) {
        toast.error(t`Feed accepted, but the stream server couldn’t be added.`, {
          description: errorMessage(error),
        });
      }
    },
    onSuccess: async (server, { workspaceId, workspaceSlug, switcherId }) => {
      clearFeedShareCode();
      await refreshFeeds(client, workspaceId);
      if (server && switcherId) {
        toast.success(t`Added ${server.name}`);
        await navigate({
          to: "/$workspace/s/$switcher/servers",
          params: { workspace: workspaceSlug, switcher: switcherId },
        });
      } else {
        if (switchers.data?.length === 0) {
          toast.success(t`Feed accepted`, {
            description: t`Add a switcher to use it. The feed is on its Stream servers page.`,
          });
        }
        await navigate({ to: "/$workspace/feeds", params: { workspace: workspaceSlug } });
      }
    },
  });
  const submit = (event: SubmitEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (!workspace || !code.trim() || (addServer && !switcher)) return;
    accept.mutate({
      workspaceId: workspace.id,
      workspaceSlug: workspace.url_slug,
      token: code.trim(),
      switcherId: addServer ? switcher?.id : undefined,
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
              <div className="flex items-center gap-2">
                <Switch
                  id="feed-share-add-server"
                  checked={addServer}
                  onCheckedChange={setAddServer}
                  disabled={accept.isPending}
                />
                <Label htmlFor="feed-share-add-server">
                  <Trans>Also add as a stream server</Trans>
                </Label>
              </div>
              {addServer && (
                <div className="grid gap-1.5">
                  <Label htmlFor="feed-share-switcher">
                    <Trans>Switcher</Trans>
                  </Label>
                  {switcher ? (
                    <Select
                      value={switcher.id}
                      onValueChange={setSwitcherChoice}
                      disabled={accept.isPending}
                    >
                      <SelectTrigger id="feed-share-switcher" className="w-full">
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        {switchers.data?.map(({ id, name, paused }) => (
                          <SelectItem key={id} value={id}>
                            {name}
                            {paused && t` (paused)`}
                          </SelectItem>
                        ))}
                      </SelectContent>
                    </Select>
                  ) : switchers.isPending ? (
                    <Skeleton className="h-9" />
                  ) : (
                    <p className="text-sm text-muted-foreground">
                      {switchers.error
                        ? errorMessage(switchers.error)
                        : t`This workspace has no switchers yet.`}
                    </p>
                  )}
                </div>
              )}
              {accept.error && (
                <p role="alert" className="text-sm text-destructive">
                  {errorMessage(accept.error)}
                </p>
              )}
              <Button
                type="submit"
                disabled={accept.isPending || !code.trim() || (addServer && !switcher)}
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
