import { t } from "@lingui/core/macro";
import { Trans } from "@lingui/react/macro";
import { useMutation, useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute, Link, useNavigate } from "@tanstack/react-router";
import { type SubmitEvent, useState } from "react";
import { api, unwrap } from "@/api/client";
import { meQuery, workspacesQuery } from "@/api/queries";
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
import { errorMessage } from "@/lib/errors";
import { clearFeedShareCode, loadFeedShareCode } from "@/lib/feed-share-link";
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
  const navigate = useNavigate();
  const client = useQueryClient();
  const eligible = workspaces.filter((workspace) => {
    const actor = actorOf(workspace, me);
    return !isSupport(actor) && can(actor, "switcher.manage");
  });
  const workspace = eligible.find(({ id }) => id === choice) ?? eligible[0];
  const accept = useMutation({
    mutationFn: ({ id, token }: { id: string; token: string }) =>
      unwrap(
        api.POST("/workspaces/{workspace_id}/feeds/redeem", {
          params: { path: { workspace_id: id } },
          body: { code: token },
        }),
      ),
    onSuccess: async () => {
      if (!workspace) return;
      clearFeedShareCode();
      await client.invalidateQueries({ queryKey: ["workspaces", workspace.id, "feeds"] });
      await navigate({ to: "/$workspace/feeds", params: { workspace: workspace.url_slug } });
    },
  });
  const submit = (event: SubmitEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (workspace && code.trim()) accept.mutate({ id: workspace.id, token: code.trim() });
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
                <Select value={workspace.id} onValueChange={setChoice} disabled={accept.isPending}>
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
              {accept.error && (
                <p role="alert" className="text-sm text-destructive">
                  {errorMessage(accept.error)}
                </p>
              )}
              <Button type="submit" disabled={accept.isPending || !code.trim()}>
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
