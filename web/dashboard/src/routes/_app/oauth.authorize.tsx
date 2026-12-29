import { t } from "@lingui/core/macro";
import { Trans } from "@lingui/react/macro";
import { useMutation, useQuery } from "@tanstack/react-query";
import { createFileRoute, useLocation } from "@tanstack/react-router";
import { TriangleAlert } from "lucide-react";
import { useEffect, useState } from "react";
import { ApiRequestError, api, unwrap } from "@/api/client";
import { oauthConsentQuery } from "@/api/queries";
import type { components } from "@/api/schema";
import { Button } from "@/components/ui/button";
import { Wordmark } from "@/components/wordmark";
import { errorMessage } from "@/lib/errors";
import {
  type OAuthScope,
  parseAuthorizeRequest,
  scopeLabel,
  workspaceLabels,
} from "@/lib/oauth-consent";

type Request = components["schemas"]["AuthorizeRequest"];
type Consent = components["schemas"]["Consent"];
type Workspace = components["schemas"]["ConsentWorkspace"];

export const Route = createFileRoute("/_app/oauth/authorize")({ component: OAuthAuthorizePage });

export function OAuthAuthorizePage() {
  const search = useLocation({ select: () => window.location.search });
  const request = parseAuthorizeRequest(search);
  return (
    <main className="mx-auto flex max-w-2xl flex-col gap-6 px-4 py-10 sm:px-6">
      <a href="/" className="self-start" aria-label="NOALBS Cloud">
        <Wordmark />
      </a>
      <section className="space-y-5 rounded-xl border bg-card p-5 sm:p-7">
        {request ? (
          <Authorization key={search} request={request} />
        ) : (
          <ConsentError message={t`This authorization link is incomplete or invalid.`} />
        )}
      </section>
    </main>
  );
}

function ConsentError({ message }: { message: string }) {
  return (
    <div role="alert" className="space-y-2">
      <h1 className="text-xl font-semibold">
        <Trans>Can’t connect this app</Trans>
      </h1>
      <p className="text-sm text-muted-foreground">{message}</p>
    </div>
  );
}

function Authorization({ request }: { request: Request }) {
  const consent = useQuery(oauthConsentQuery(request));
  const redirectUrl =
    consent.error instanceof ApiRequestError ? consent.error.redirectUrl : undefined;
  useEffect(() => {
    if (redirectUrl) window.location.assign(redirectUrl);
  }, [redirectUrl]);

  if (consent.isError && !redirectUrl)
    return <ConsentError message={errorMessage(consent.error)} />;
  if (!consent.data)
    return (
      <p role="status">
        <Trans>Checking authorization request…</Trans>
      </p>
    );
  return <ConsentForm request={request} consent={consent.data} />;
}

function unavailableReason(workspace: Workspace): string {
  return workspace.blocked_reason === "admins_only"
    ? t`Only admins can connect apps here`
    : t`Your role cannot grant any requested permissions`;
}

function ConsentForm({ request, consent }: { request: Request; consent: Consent }) {
  const { app, requested_scopes: requestedScopes, workspaces } = consent;
  const labels = workspaceLabels(workspaces);
  const blockedWorkspaces = workspaces.filter((item) => !item.can_authorize);
  const [workspaceId, setWorkspaceId] = useState("");
  const workspace = workspaces.find((item) => item.id === workspaceId && item.can_authorize);
  const [allSwitchers, setAllSwitchers] = useState(true);
  const [switcherIds, setSwitcherIds] = useState<string[]>([]);
  const [excludedScopes, setExcludedScopes] = useState<OAuthScope[]>([]);
  const selectedSwitchers =
    workspace?.switchers.filter((item) => switcherIds.includes(item.id)) ?? [];
  const grantedScopes = requestedScopes.filter(
    (scope) => workspace?.grantable_scopes.includes(scope) && !excludedScopes.includes(scope),
  );
  const decide = useMutation({
    mutationFn: (approvedWorkspace: Workspace | undefined) =>
      approvedWorkspace
        ? unwrap(
            api.POST("/oauth/authorize/approve", {
              body: {
                ...request,
                workspace_id: approvedWorkspace.id,
                all_switchers: allSwitchers,
                switcher_ids: allSwitchers ? [] : selectedSwitchers.map(({ id }) => id),
                granted_scopes: grantedScopes,
              },
            }),
          )
        : unwrap(
            api.POST("/oauth/authorize/deny", {
              body: {
                client_id: app.client_id,
                redirect_uri: consent.redirect_uri,
                state: consent.state,
              },
            }),
          ),
    onSuccess: ({ redirect_url }) => window.location.assign(redirect_url),
  });

  return (
    <>
      <header className="space-y-2">
        <h1 className="break-words text-2xl font-semibold">
          <Trans>Connect {app.name} to NOALBS Cloud</Trans>
        </h1>
        {app.unverified && (
          <p className="text-sm font-medium text-muted-foreground">
            <Trans>Unverified app</Trans>
          </p>
        )}
        {app.description && <p className="break-words text-sm">{app.description}</p>}
        <div className="flex flex-wrap gap-x-4 gap-y-1 text-sm">
          {app.website_url && (
            <a
              className="text-primary underline"
              href={app.website_url}
              target="_blank"
              rel="noreferrer"
            >
              <Trans>App website</Trans>
            </a>
          )}
          {app.privacy_policy_url && (
            <a
              className="text-primary underline"
              href={app.privacy_policy_url}
              target="_blank"
              rel="noreferrer"
            >
              <Trans>App privacy policy</Trans>
            </a>
          )}
        </div>
      </header>

      <div className="space-y-2">
        <label className="block text-sm font-medium" htmlFor="oauth-workspace">
          <Trans>Workspace</Trans>
        </label>
        <select
          id="oauth-workspace"
          className="w-full rounded-md border border-input bg-background px-3 py-2 text-sm"
          value={workspaceId}
          disabled={decide.isPending}
          onChange={(event) => {
            setWorkspaceId(event.target.value);
            setAllSwitchers(true);
            setSwitcherIds([]);
            setExcludedScopes([]);
          }}
        >
          <option value="" disabled>{t`Choose a workspace`}</option>
          {workspaces.map((item) => (
            <option key={item.id} value={item.id} disabled={!item.can_authorize}>
              {labels.get(item.slug)}
            </option>
          ))}
        </select>
        {blockedWorkspaces.length > 0 && (
          <ul className="space-y-1 text-sm text-muted-foreground">
            {blockedWorkspaces.map((item) => (
              <li key={item.id}>
                {labels.get(item.slug)} — {unavailableReason(item)}
              </li>
            ))}
          </ul>
        )}
        {!workspaces.some((item) => item.can_authorize) && (
          <p className="text-sm text-muted-foreground">
            <Trans>None of your workspaces can connect this app.</Trans>
          </p>
        )}
      </div>

      {workspace && (
        <fieldset className="space-y-2 text-sm" disabled={decide.isPending}>
          <legend className="mb-2 font-medium">
            <Trans>Switcher access</Trans>
          </legend>
          <label className="flex items-start gap-2">
            <input
              className="mt-1 accent-primary"
              type="radio"
              name="switcher-access"
              checked={allSwitchers}
              onChange={() => setAllSwitchers(true)}
            />
            <Trans>Entire workspace (includes future switchers)</Trans>
          </label>
          <label className="flex items-start gap-2">
            <input
              className="mt-1 accent-primary"
              type="radio"
              name="switcher-access"
              checked={!allSwitchers}
              disabled={!workspace.switchers.length}
              onChange={() => setAllSwitchers(false)}
            />
            <Trans>Only selected switchers</Trans>
          </label>
          {!allSwitchers &&
            workspace.switchers.map((switcher) => (
              <label className="ms-5 flex items-start gap-2" key={switcher.id}>
                <input
                  className="mt-1 accent-primary"
                  type="checkbox"
                  checked={switcherIds.includes(switcher.id)}
                  onChange={(event) => {
                    const checked = event.target.checked;
                    setSwitcherIds((ids) =>
                      checked ? [...ids, switcher.id] : ids.filter((id) => id !== switcher.id),
                    );
                  }}
                />
                {switcher.name}
              </label>
            ))}
        </fieldset>
      )}

      <fieldset className="space-y-2 text-sm" disabled={decide.isPending}>
        <legend className="mb-2 font-medium">
          <Trans>Requested permissions</Trans>
        </legend>
        {requestedScopes.map((scope) => {
          const unavailable = workspace && !workspace.grantable_scopes.includes(scope);
          return workspace ? (
            <label key={scope} className="flex items-start gap-2">
              <input
                className="mt-1 accent-primary"
                type="checkbox"
                disabled={unavailable}
                checked={grantedScopes.includes(scope)}
                onChange={(event) => {
                  const checked = event.target.checked;
                  setExcludedScopes((scopes) =>
                    checked ? scopes.filter((item) => item !== scope) : [...scopes, scope],
                  );
                }}
              />
              <span className={unavailable ? "text-muted-foreground" : undefined}>
                {scopeLabel(scope)}
                {unavailable && (
                  <>
                    {" "}
                    — <Trans>Unavailable for your role</Trans>
                  </>
                )}
              </span>
            </label>
          ) : (
            <p key={scope}>{scopeLabel(scope)}</p>
          );
        })}
      </fieldset>

      {requestedScopes.includes("secrets:read") && (
        <div className="flex gap-3 rounded-md border border-amber-500/50 bg-amber-500/10 p-3 text-sm">
          <TriangleAlert
            className="size-5 shrink-0 text-amber-700 dark:text-amber-400"
            aria-hidden="true"
          />
          <p>
            <Trans>
              This app can read your stream keys and stats URLs if you grant this permission. Only
              allow apps you trust.
            </Trans>
          </p>
        </div>
      )}
      {decide.error && (
        <p role="alert" className="text-sm text-destructive">
          {errorMessage(decide.error)}
        </p>
      )}
      <footer className="flex justify-end gap-2">
        <Button
          variant="outline"
          disabled={decide.isPending}
          onClick={() => decide.mutate(undefined)}
        >
          <Trans>Deny</Trans>
        </Button>
        <Button
          disabled={
            decide.isPending ||
            !workspace ||
            !grantedScopes.length ||
            (!allSwitchers && !selectedSwitchers.length)
          }
          onClick={() => {
            if (workspace) decide.mutate(workspace);
          }}
        >
          <Trans>Allow</Trans>
        </Button>
      </footer>
    </>
  );
}
