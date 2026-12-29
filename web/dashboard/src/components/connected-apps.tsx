import { t } from "@lingui/core/macro";
import { Trans } from "@lingui/react/macro";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { api, unwrap } from "@/api/client";
import { connectedAppsQuery, workspaceConnectedAppsQuery } from "@/api/queries";
import type { components } from "@/api/schema";
import { Section } from "@/components/page";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { errorMessage } from "@/lib/errors";
import { formatDate } from "@/lib/time";

export type ConnectedAppGrant = components["schemas"]["WorkspaceOAuthGrantDto"];

export function MyConnectedApps() {
  const grants = useQuery(connectedAppsQuery);
  return (
    <Section
      title={t`Connected apps`}
      description={t`Apps you’ve allowed to access your workspaces.`}
    >
      {grants.isPending && (
        <p role="status" className="px-5 pb-5 text-sm">
          <Trans>Loading connected apps…</Trans>
        </p>
      )}
      {grants.error && (
        <p role="alert" className="px-5 pb-5 text-sm text-destructive">
          {errorMessage(grants.error)}
        </p>
      )}
      {grants.data && <ConnectedAppList grants={grants.data} />}
    </Section>
  );
}

export function ConnectedAppList({
  grants,
  workspaceId,
  memberNames,
  viewerId,
}: {
  grants: ConnectedAppGrant[];
  workspaceId?: string;
  memberNames?: Map<string, string>;
  viewerId?: string;
}) {
  const [selected, setSelected] = useState<ConnectedAppGrant>();
  const queryClient = useQueryClient();
  const revoke = useMutation({
    mutationFn: (grant: ConnectedAppGrant) => {
      const grant_id = grant.id;
      return workspaceId
        ? unwrap(
            api.DELETE("/workspaces/{workspace_id}/oauth/grants/{grant_id}", {
              params: { path: { workspace_id: workspaceId, grant_id } },
            }),
          )
        : unwrap(api.DELETE("/oauth/grants/{grant_id}", { params: { path: { grant_id } } }));
    },
    onSuccess: async (_, grant) => {
      await Promise.all([
        queryClient.invalidateQueries({
          queryKey: workspaceConnectedAppsQuery(grant.workspace_id).queryKey,
        }),
        queryClient.invalidateQueries({ queryKey: connectedAppsQuery.queryKey }),
      ]);
      setSelected(undefined);
    },
  });
  if (!grants.length)
    return (
      <p className="px-5 pb-5 text-sm text-muted-foreground">
        <Trans>No connected apps.</Trans>
      </p>
    );
  return (
    <>
      <ul>
        {grants.map((grant) => (
          <li
            key={grant.id}
            className="flex flex-wrap items-center justify-between gap-3 border-t border-divider px-5 py-4"
          >
            <div className="min-w-0 space-y-1">
              <div className="flex flex-wrap items-center gap-2">
                <h3 className="break-words text-sm font-medium">{grant.app_name}</h3>
                {grant.scopes.includes("secrets:read") && (
                  <Badge variant="outline" className="rounded border-amber-500/50 bg-amber-500/10">
                    <Trans>Can read secrets</Trans>
                  </Badge>
                )}
                {grant.revoked_at ? (
                  <Badge variant="secondary" className="rounded">
                    <Trans>Revoked</Trans>
                  </Badge>
                ) : (
                  grant.app_disabled_at && (
                    <Badge variant="secondary" className="rounded">
                      <Trans>App disabled</Trans>
                    </Badge>
                  )
                )}
              </div>
              <p className="break-words text-sm text-muted-foreground">
                {workspaceId
                  ? grant.user_id === viewerId
                    ? t`Connected by you`
                    : t`Connected by ${grant.user_name || (memberNames?.get(grant.user_id) ?? grant.user_id)}`
                  : grant.workspace_name}
              </p>
              <p className="text-xs text-muted-foreground">
                {grant.all_switchers ? t`Entire workspace` : t`Selected switchers`}
                {" · "}
                {grant.revoked_at
                  ? t`Revoked ${formatDate(grant.revoked_at)}`
                  : grant.last_used_at
                    ? t`Last used ${formatDate(grant.last_used_at)}`
                    : t`Not used yet`}
              </p>
            </div>
            {!grant.revoked_at && (
              <Button
                size="sm"
                variant="outline"
                onClick={() => {
                  revoke.reset();
                  setSelected(grant);
                }}
              >
                <Trans>Revoke access</Trans>
              </Button>
            )}
          </li>
        ))}
      </ul>
      {selected && (
        <Dialog
          open
          onOpenChange={(open) => {
            if (!open && !revoke.isPending) setSelected(undefined);
          }}
        >
          <DialogContent showCloseButton={!revoke.isPending}>
            <DialogHeader>
              <DialogTitle>
                <Trans>Revoke access for {selected.app_name}?</Trans>
              </DialogTitle>
              <DialogDescription>
                <Trans>
                  This connection will no longer let the app access {selected.workspace_name}.
                </Trans>
              </DialogDescription>
            </DialogHeader>
            {revoke.error && (
              <p role="alert" className="text-sm text-destructive">
                {errorMessage(revoke.error)}
              </p>
            )}
            <DialogFooter>
              <Button
                variant="outline"
                disabled={revoke.isPending}
                onClick={() => setSelected(undefined)}
              >
                <Trans>Cancel</Trans>
              </Button>
              <Button
                variant="destructive"
                disabled={revoke.isPending}
                onClick={() => revoke.mutate(selected)}
              >
                <Trans>Revoke access</Trans>
              </Button>
            </DialogFooter>
          </DialogContent>
        </Dialog>
      )}
    </>
  );
}
