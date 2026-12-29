import { t } from "@lingui/core/macro";
import { Trans } from "@lingui/react/macro";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { createFileRoute, Link } from "@tanstack/react-router";
import { type SubmitEvent, useState } from "react";
import { api, unwrap } from "@/api/client";
import { adminOAuthAppsQuery } from "@/api/queries";
import type { components } from "@/api/schema";
import { Page, Section } from "@/components/page";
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
import { Label } from "@/components/ui/label";
import { errorMessage } from "@/lib/errors";
import { formatDate } from "@/lib/time";

type App = components["schemas"]["OAuthAppDto"];

export const Route = createFileRoute("/_app/admin/oauth-apps")({ component: AdminOAuthApps });

function AdminOAuthApps() {
  const apps = useQuery(adminOAuthAppsQuery);
  const [selected, setSelected] = useState<{ app: App; trigger: HTMLButtonElement }>();
  return (
    <Page
      title={t`OAuth apps`}
      description={t`Review and moderate apps registered with NOALBS Cloud.`}
    >
      <Section title={t`Registered apps`}>
        {apps.isPending && (
          <p role="status" className="px-5 pb-5 text-sm">
            <Trans>Loading apps…</Trans>
          </p>
        )}
        {apps.error && (
          <p role="alert" className="px-5 pb-5 text-sm text-destructive">
            {errorMessage(apps.error)}
          </p>
        )}
        {apps.data?.length === 0 && (
          <p className="px-5 pb-5 text-sm text-muted-foreground">
            <Trans>No apps registered.</Trans>
          </p>
        )}
        <ul>
          {apps.data?.map((app) => (
            <li
              key={app.id}
              className="flex flex-wrap items-start justify-between gap-3 border-t border-divider px-5 py-4"
            >
              <div className="min-w-0 space-y-1">
                <div className="flex flex-wrap items-center gap-2">
                  <h3 className="break-words text-sm font-semibold">{app.name}</h3>
                  <Badge className="rounded" variant={app.disabled_at ? "secondary" : "outline"}>
                    {app.disabled_at ? t`Disabled` : t`Enabled`}
                  </Badge>
                </div>
                <p className="break-all font-mono text-xs text-muted-foreground">{app.client_id}</p>
                <p className="text-sm text-muted-foreground">
                  {app.client_type === "confidential" ? t`Confidential client` : t`Public client`}
                  {" · "}
                  <Link
                    to="/admin/users/$user"
                    params={{ user: app.owner_user_id }}
                    className="text-primary underline"
                  >
                    <Trans>App owner</Trans>
                  </Link>
                </p>
                {app.contact_email && (
                  <p className="break-all text-sm text-muted-foreground">{app.contact_email}</p>
                )}
                {app.disabled_at && (
                  <p className="break-words text-sm text-muted-foreground">
                    <Trans>Disabled {formatDate(app.disabled_at)}:</Trans> {app.disabled_reason}
                  </p>
                )}
              </div>
              <Button
                variant="outline"
                size="sm"
                onClick={(event) => setSelected({ app, trigger: event.currentTarget })}
              >
                {app.disabled_at ? t`Enable app` : t`Disable app`}
              </Button>
            </li>
          ))}
        </ul>
      </Section>
      {selected && (
        <ModerateApp
          app={selected.app}
          trigger={selected.trigger}
          close={() => setSelected(undefined)}
        />
      )}
    </Page>
  );
}

function ModerateApp({
  app,
  trigger,
  close,
}: {
  app: App;
  trigger: HTMLButtonElement;
  close: () => void;
}) {
  const queryClient = useQueryClient();
  const enable = !!app.disabled_at;
  const [reason, setReason] = useState("");
  const moderate = useMutation({
    mutationFn: () => {
      const params = { path: { app_id: app.id } };
      return enable
        ? unwrap(api.POST("/admin/oauth/apps/{app_id}/enable", { params }))
        : unwrap(
            api.POST("/admin/oauth/apps/{app_id}/disable", {
              params,
              body: { reason: reason.trim() },
            }),
          );
    },
    onSuccess: async () => {
      await queryClient.invalidateQueries({ queryKey: adminOAuthAppsQuery.queryKey });
      close();
    },
  });
  const submit = (event: SubmitEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (!moderate.isPending && (enable || reason.trim())) moderate.mutate();
  };
  return (
    <Dialog
      open
      onOpenChange={(open) => {
        if (!open && !moderate.isPending) close();
      }}
    >
      <DialogContent
        showCloseButton={!moderate.isPending}
        onCloseAutoFocus={(event) => {
          event.preventDefault();
          trigger.focus();
        }}
      >
        <DialogHeader>
          <DialogTitle>{enable ? t`Enable ${app.name}?` : t`Disable ${app.name}?`}</DialogTitle>
          <DialogDescription>
            {enable
              ? t`This app can connect again. Existing connections that haven’t been revoked may work again.`
              : t`This blocks new connections and stops existing connections from working. The developer can see the reason.`}
          </DialogDescription>
        </DialogHeader>
        <form className="space-y-4" onSubmit={submit}>
          {!enable && (
            <div className="space-y-2">
              <Label htmlFor="oauth-disable-reason">
                <Trans>Reason</Trans>
              </Label>
              <textarea
                id="oauth-disable-reason"
                required
                maxLength={500}
                rows={3}
                className="w-full rounded-md border border-input bg-background px-3 py-2 text-sm"
                value={reason}
                onChange={(event) => setReason(event.target.value)}
                disabled={moderate.isPending}
              />
            </div>
          )}
          {moderate.error && (
            <p role="alert" className="text-sm text-destructive">
              {errorMessage(moderate.error)}
            </p>
          )}
          <DialogFooter>
            <Button type="button" variant="outline" disabled={moderate.isPending} onClick={close}>
              <Trans>Cancel</Trans>
            </Button>
            <Button
              type="submit"
              variant={enable ? "default" : "destructive"}
              disabled={moderate.isPending || (!enable && !reason.trim())}
            >
              {enable ? t`Enable app` : t`Disable app`}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}
