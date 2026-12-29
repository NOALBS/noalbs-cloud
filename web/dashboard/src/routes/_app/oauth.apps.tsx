import { t } from "@lingui/core/macro";
import { Trans } from "@lingui/react/macro";
import { useMutation, useQuery, useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute } from "@tanstack/react-router";
import { Plus } from "lucide-react";
import { type SubmitEvent, useState } from "react";
import { api, unwrap } from "@/api/client";
import { developerAppsQuery, meQuery } from "@/api/queries";
import type { components } from "@/api/schema";
import { CopyField } from "@/components/copy-field";
import { DocsLink } from "@/components/docs-link";
import { HomeShell } from "@/components/home-shell";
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
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { errorMessage } from "@/lib/errors";
import {
  oauthAppFields,
  oauthAppPatch,
  validContactEmail,
  validRedirectUris,
} from "@/lib/oauth-app-fields";

type App = components["schemas"]["OAuthAppDto"];
type ClientType = App["client_type"];
type Action = { kind: "edit" | "rotate" | "delete"; app: App } | { kind: "create" };

export const Route = createFileRoute("/_app/oauth/apps")({ component: DeveloperApps });

function DeveloperApps() {
  const { data: me } = useSuspenseQuery(meQuery);
  const apps = useQuery(developerAppsQuery);
  const [action, setAction] = useState<Action>();
  const [secret, setSecret] = useState<string>();
  const saved = (value?: string | null) => {
    setAction(undefined);
    if (value) setSecret(value);
  };

  return (
    <HomeShell me={me}>
      <Page
        title={t`Developer apps`}
        description={t`Register and manage apps that connect to NOALBS Cloud.`}
        actions={
          <>
            <DocsLink page="developers/overview" className="text-sm">
              <Trans>Developer docs</Trans>
            </DocsLink>
            <Button onClick={() => setAction({ kind: "create" })}>
              <Plus />
              <Trans>Create app</Trans>
            </Button>
          </>
        }
      >
        {apps.isPending && (
          <p role="status">
            <Trans>Loading apps…</Trans>
          </p>
        )}
        {apps.error && (
          <p role="alert" className="text-destructive">
            {errorMessage(apps.error)}
          </p>
        )}
        {apps.data?.length === 0 && (
          <Section title={t`No apps yet`} description={t`Create an app to get a client ID.`} />
        )}
        {apps.data?.map((app) => (
          <Section
            key={app.id}
            title={app.name}
            description={app.client_type === "public" ? t`Public client` : t`Confidential client`}
          >
            <div className="flex flex-col gap-3 px-5 pb-5">
              {app.disabled_at && (
                <p className="text-sm text-destructive">
                  <Trans>Disabled by NOALBS</Trans>
                  {app.disabled_reason && `: ${app.disabled_reason}`}
                </p>
              )}
              <div className="max-w-lg space-y-1">
                <p className="text-sm font-medium">
                  <Trans>Client ID</Trans>
                </p>
                <CopyField value={app.client_id} label={t`Client ID`} />
              </div>
              <div className="flex flex-wrap gap-2">
                <Button
                  variant="outline"
                  size="sm"
                  onClick={() => setAction({ kind: "edit", app })}
                >
                  <Trans>Edit app</Trans>
                </Button>
                {app.client_type === "confidential" && (
                  <Button
                    variant="outline"
                    size="sm"
                    onClick={() => setAction({ kind: "rotate", app })}
                  >
                    <Trans>Rotate secret</Trans>
                  </Button>
                )}
                <Button
                  variant="ghost"
                  size="sm"
                  onClick={() => setAction({ kind: "delete", app })}
                >
                  <Trans>Delete app</Trans>
                </Button>
              </div>
            </div>
          </Section>
        ))}
        {(action?.kind === "create" || action?.kind === "edit") && (
          <AppEditor
            app={action.kind === "edit" ? action.app : undefined}
            close={() => setAction(undefined)}
            saved={saved}
          />
        )}
        {(action?.kind === "rotate" || action?.kind === "delete") && (
          <ConfirmAppAction
            app={action.app}
            kind={action.kind}
            close={() => setAction(undefined)}
            saved={saved}
          />
        )}
        {secret && (
          <Dialog
            open
            onOpenChange={(open) => {
              if (!open) setSecret(undefined);
            }}
          >
            <DialogContent>
              <DialogHeader>
                <DialogTitle>
                  <Trans>Client secret</Trans>
                </DialogTitle>
                <DialogDescription>
                  <Trans>Copy this secret now. It won’t be shown again.</Trans>
                </DialogDescription>
              </DialogHeader>
              <CopyField value={secret} label={t`client secret`} secret />
              <DialogFooter>
                <Button onClick={() => setSecret(undefined)}>
                  <Trans>Done</Trans>
                </Button>
              </DialogFooter>
            </DialogContent>
          </Dialog>
        )}
      </Page>
    </HomeShell>
  );
}

function AppEditor({
  app,
  close,
  saved,
}: {
  app?: App;
  close: () => void;
  saved: (secret?: string | null) => void;
}) {
  const queryClient = useQueryClient();
  const [clientType, setClientType] = useState<ClientType>(app?.client_type ?? "public");
  const save = useMutation({
    mutationFn: async (form: FormData) => {
      const fields = oauthAppFields(form);
      const patch = app ? oauthAppPatch(fields, app) : undefined;
      const changed = patch ?? fields;
      if (!validContactEmail(changed.contact_email))
        throw new Error(t`Enter a valid contact email`);
      if (changed.redirect_uris && !validRedirectUris(changed.redirect_uris))
        throw new Error(t`Use valid HTTPS or HTTP loopback redirect URIs without fragments.`);
      if (app && patch) {
        if (Object.keys(patch).length > 0)
          await unwrap(
            api.PATCH("/oauth/apps/{app_id}", {
              params: { path: { app_id: app.id } },
              body: patch,
            }),
          );
        return undefined;
      }
      // Keep the one-time value out of the mutation cache.
      const created = await unwrap(
        api.POST("/oauth/apps", {
          body: {
            ...fields,
            client_type: clientType,
            developer_terms_accepted: form.has("developer_terms"),
          },
        }),
      );
      saved(created.client_secret);
    },
    onSuccess: () => {
      void queryClient.invalidateQueries({ queryKey: developerAppsQuery.queryKey });
      if (app) saved();
    },
  });
  const submit = (event: SubmitEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (!save.isPending) save.mutate(new FormData(event.currentTarget));
  };
  return (
    <Dialog
      open
      onOpenChange={(open) => {
        if (!open && !save.isPending) close();
      }}
    >
      <DialogContent
        className="max-h-[calc(100dvh-2rem)] overflow-y-auto"
        showCloseButton={!save.isPending}
      >
        <DialogHeader>
          <DialogTitle>{app ? t`Edit app` : t`Create app`}</DialogTitle>
          <DialogDescription>
            <Trans>Set the details users see when they connect your app.</Trans>
          </DialogDescription>
        </DialogHeader>
        <form onSubmit={submit}>
          <fieldset className="space-y-4" disabled={save.isPending}>
            <div className="space-y-1.5">
              <Label htmlFor="app-name">
                <Trans>App name</Trans>
              </Label>
              <Input id="app-name" name="name" required maxLength={100} defaultValue={app?.name} />
            </div>
            <div className="space-y-1.5">
              <Label htmlFor="app-description">
                <Trans>Description (optional)</Trans>
              </Label>
              <Input
                id="app-description"
                name="description"
                maxLength={500}
                defaultValue={app?.description}
              />
            </div>
            <div className="space-y-1.5">
              <Label htmlFor="app-website">
                <Trans>Website (optional)</Trans>
              </Label>
              <Input
                id="app-website"
                name="website_url"
                type="url"
                placeholder="https://"
                maxLength={500}
                defaultValue={app?.website_url ?? ""}
              />
            </div>
            <div className="space-y-1.5">
              <Label htmlFor="app-privacy">
                <Trans>Privacy policy URL (optional)</Trans>
              </Label>
              <Input
                id="app-privacy"
                name="privacy_policy_url"
                type="url"
                placeholder="https://"
                maxLength={500}
                defaultValue={app?.privacy_policy_url ?? ""}
              />
            </div>
            <div className="space-y-1.5">
              <Label htmlFor="app-contact">
                <Trans>Contact email (optional)</Trans>
              </Label>
              <Input
                id="app-contact"
                name="contact_email"
                type="text"
                inputMode="email"
                maxLength={320}
                defaultValue={app?.contact_email ?? ""}
              />
            </div>
            <div className="space-y-1.5">
              <Label htmlFor="app-client-type">
                <Trans>Client type</Trans>
              </Label>
              <select
                id="app-client-type"
                className="w-full rounded-md border border-input bg-background px-3 py-2 text-sm"
                disabled={!!app}
                value={clientType}
                onChange={(event) =>
                  setClientType(event.target.value === "confidential" ? "confidential" : "public")
                }
              >
                <option value="public">{t`Public (browser, desktop or CLI)`}</option>
                <option value="confidential">{t`Confidential (server with a client secret)`}</option>
              </select>
              {app && (
                <p className="text-xs text-muted-foreground">
                  <Trans>Client type cannot be changed after registration.</Trans>
                </p>
              )}
            </div>
            <div className="space-y-1.5">
              <Label htmlFor="app-redirects">
                <Trans>Redirect URIs</Trans>
              </Label>
              <textarea
                id="app-redirects"
                name="redirect_uris"
                required
                rows={2}
                className="w-full rounded-md border border-input bg-background px-3 py-2 font-mono text-sm"
                defaultValue={app?.redirect_uris.join("\n")}
                aria-describedby="app-redirects-help"
              />
              <p id="app-redirects-help" className="text-xs text-muted-foreground">
                <Trans>
                  One redirect URI per line. Use HTTPS, or HTTP with 127.0.0.1 or [::1] on any port.
                  Do not include fragments.
                </Trans>
              </p>
            </div>
            {!app && (
              <div className="flex items-start gap-2 text-sm">
                <input
                  type="checkbox"
                  name="developer_terms"
                  id="developer-terms"
                  required
                  className="mt-1 accent-primary"
                />
                <label htmlFor="developer-terms">
                  <Trans>
                    I agree to the{" "}
                    <a
                      className="text-primary underline"
                      href="/developer-terms"
                      target="_blank"
                      rel="noreferrer"
                    >
                      developer terms
                    </a>
                    .
                  </Trans>
                </label>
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
              <Button type="submit">{app ? t`Save changes` : t`Create app`}</Button>
            </DialogFooter>
          </fieldset>
        </form>
      </DialogContent>
    </Dialog>
  );
}

function ConfirmAppAction({
  app,
  kind,
  close,
  saved,
}: {
  app: App;
  kind: "rotate" | "delete";
  close: () => void;
  saved: (secret?: string | null) => void;
}) {
  const queryClient = useQueryClient();
  const rotate = kind === "rotate";
  const confirm = useMutation({
    mutationFn: async () => {
      const params = { path: { app_id: app.id } };
      if (rotate) {
        const result = await unwrap(api.POST("/oauth/apps/{app_id}/rotate-secret", { params }));
        saved(result.client_secret);
      } else {
        await unwrap(api.DELETE("/oauth/apps/{app_id}", { params }));
      }
    },
    onSuccess: () => {
      void queryClient.invalidateQueries({ queryKey: developerAppsQuery.queryKey });
      if (!rotate) saved();
    },
  });
  return (
    <Dialog
      open
      onOpenChange={(open) => {
        if (!open && !confirm.isPending) close();
      }}
    >
      <DialogContent showCloseButton={!confirm.isPending}>
        <DialogHeader>
          <DialogTitle>
            {rotate ? t`Rotate secret for ${app.name}?` : t`Delete ${app.name}?`}
          </DialogTitle>
          <DialogDescription>
            {rotate
              ? t`The old secret will stop working immediately.`
              : t`This permanently removes the app and disconnects everyone who uses it.`}
          </DialogDescription>
        </DialogHeader>
        {confirm.error && (
          <p role="alert" className="text-sm text-destructive">
            {errorMessage(confirm.error)}
          </p>
        )}
        <DialogFooter>
          <Button variant="outline" onClick={close} disabled={confirm.isPending}>
            <Trans>Cancel</Trans>
          </Button>
          <Button
            variant={rotate ? "default" : "destructive"}
            disabled={confirm.isPending}
            onClick={() => confirm.mutate()}
          >
            {rotate ? t`Rotate secret` : t`Delete app`}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
