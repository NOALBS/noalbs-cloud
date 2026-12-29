import { t } from "@lingui/core/macro";
import { Trans } from "@lingui/react/macro";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { createFileRoute, Navigate } from "@tanstack/react-router";
import { api, unwrap } from "@/api/client";
import { membersQuery, workspaceConnectedAppsQuery } from "@/api/queries";
import { ConnectedAppList } from "@/components/connected-apps";
import { Page, Section } from "@/components/page";
import { Switch } from "@/components/ui/switch";
import { useWorkspace } from "@/hooks/use-workspace";
import { errorMessage } from "@/lib/errors";
import { can } from "@/lib/permissions";

export const Route = createFileRoute("/_app/$workspace/settings/connected-apps")({
  component: ConnectedAppsRoute,
});

function ConnectedAppsRoute() {
  const { actor } = useWorkspace();
  const params = Route.useParams();
  return can(actor, "account.manage") ? (
    <ConnectedAppsSettings />
  ) : (
    <Navigate to="/$workspace/settings/general" params={params} replace />
  );
}

function ConnectedAppsSettings() {
  const { workspace, me } = useWorkspace();
  const workspaceId = workspace.id;
  const options = workspaceConnectedAppsQuery(workspaceId);
  const connections = useQuery(options);
  const members = useQuery(membersQuery(workspaceId));
  const names = new Map(
    members.data?.flatMap(({ user_id, username }) =>
      username ? [[user_id, username] as const] : [],
    ),
  );
  const queryClient = useQueryClient();
  const update = useMutation({
    mutationFn: (checked: boolean) =>
      unwrap(
        api.PATCH("/workspaces/{workspace_id}/oauth/settings", {
          params: { path: { workspace_id: workspaceId } },
          body: { apps_admins_only: checked },
        }),
      ),
    onSuccess: (settings) => {
      queryClient.setQueryData(
        options.queryKey,
        (current) => current && { ...current, ...settings },
      );
    },
  });
  return (
    <Page title={t`Connected apps`} description={t`Manage app access to this workspace.`}>
      <Section
        title={t`Only admins can connect apps`}
        description={t`When turned on, operators can’t connect apps and their existing app connections stop working.`}
        actions={
          <Switch
            aria-label={t`Only admins can connect apps`}
            checked={connections.data?.apps_admins_only ?? false}
            disabled={!connections.data || update.isPending}
            onCheckedChange={(checked) => update.mutate(checked)}
          />
        }
      >
        {update.error && (
          <p role="alert" className="px-5 pb-5 text-sm text-destructive">
            {errorMessage(update.error)}
          </p>
        )}
      </Section>
      <Section
        title={t`Workspace app connections`}
        description={t`Includes revoked connections from the last 12 months.`}
      >
        {connections.isPending && (
          <p role="status" className="px-5 pb-5 text-sm">
            <Trans>Loading connected apps…</Trans>
          </p>
        )}
        {connections.error && (
          <p role="alert" className="px-5 pb-5 text-sm text-destructive">
            {errorMessage(connections.error)}
          </p>
        )}
        {connections.data && (
          <ConnectedAppList
            grants={connections.data.grants}
            workspaceId={workspaceId}
            memberNames={names}
            viewerId={me.id}
          />
        )}
      </Section>
    </Page>
  );
}
