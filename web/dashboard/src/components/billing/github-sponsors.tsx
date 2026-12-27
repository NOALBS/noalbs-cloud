import { t } from "@lingui/core/macro";
import { Trans } from "@lingui/react/macro";
import { AlertTriangle, ExternalLink, HeartHandshake, RefreshCw } from "lucide-react";
import type { Plan, WorkspacePlan } from "@/api/types";
import { Section } from "@/components/page";
import { Button } from "@/components/ui/button";
import { useBillingChange } from "@/hooks/use-billing";
import { describeSponsorship } from "@/lib/billing";
import { ConfirmButton } from "./confirm-button";

/** Where the plan cards send people who can pay by sponsoring. */
export const GITHUB_SPONSORS_ID = "github-sponsors";

/**
 * Paying for a plan by sponsoring us on GitHub: sponsor there, and connect the
 * GitHub account here so we know whose sponsorship it is.
 */
export function GithubSponsorsSection({
  workspaceId,
  workspacePlan,
  plans,
}: {
  workspaceId: string;
  workspacePlan: WorkspacePlan;
  plans: Plan[];
}) {
  const refresh = useBillingChange(t`Checked with GitHub`);
  const disconnect = useBillingChange(t`GitHub disconnected`);
  const github = workspacePlan.github_sponsors;
  if (!github) return null;

  const status = describeSponsorship(workspacePlan, plans);
  const connected = github.connected;
  const paysFor = plans.find((plan) => plan.code === connected?.plan_code);

  return (
    <div id={GITHUB_SPONSORS_ID} className="scroll-mt-4">
      <Section title={t`GitHub Sponsors`} description={status.warning ? undefined : status.text}>
        {status.warning && (
          <div className="mx-5 mb-4 flex items-start gap-2 rounded-xl border border-low/40 bg-low/10 px-3.5 py-2.5 text-sm">
            <AlertTriangle className="mt-0.5 size-4 shrink-0 text-low" />
            <span className="min-w-0 flex-1">{status.text}</span>
          </div>
        )}
        {workspacePlan.can_manage_billing ? (
          <div className="flex flex-wrap items-center gap-2 px-5 pb-5">
            {!connected && (
              <p className="basis-full text-sm text-muted-foreground">
                <Trans>
                  One sponsorship pays for one workspace. Connecting GitHub here moves it from
                  another workspace of yours.
                </Trans>
              </p>
            )}
            <Button asChild variant={connected?.plan_code ? "outline" : "default"}>
              <a href={github.url} target="_blank" rel="noreferrer">
                <HeartHandshake />
                {connected?.amount_cents ? t`Manage on GitHub` : t`Sponsor on GitHub`}
                <ExternalLink />
              </a>
            </Button>
            {connected ? (
              <>
                <Button
                  variant="outline"
                  disabled={refresh.isPending}
                  onClick={() => refresh.mutate({ kind: "github-refresh" })}
                >
                  <RefreshCw />
                  <Trans>Check again</Trans>
                </Button>
                <ConfirmButton
                  variant="ghost"
                  disabled={disconnect.isPending}
                  title={t`Disconnect @${connected.login}?`}
                  confirmLabel={t`Disconnect`}
                  onConfirm={() => disconnect.mutate({ kind: "github-disconnect" })}
                  description={
                    <>
                      {paysFor && (
                        <span>
                          <Trans>
                            Your sponsorship stops paying for {paysFor.name} right away.
                          </Trans>
                        </span>
                      )}
                      <span>
                        <Trans>
                          This doesn’t cancel the sponsorship: do that on GitHub if you want to stop
                          paying.
                        </Trans>
                      </span>
                    </>
                  }
                >
                  <Trans>Disconnect</Trans>
                </ConfirmButton>
              </>
            ) : (
              <Button asChild variant="outline">
                <a href={`/api/workspaces/${workspaceId}/billing/github/connect`}>
                  <Trans>Connect GitHub</Trans>
                </a>
              </Button>
            )}
          </div>
        ) : (
          <p className="px-5 pb-5 text-sm text-muted-foreground">
            <Trans>Only the workspace owner can change the plan.</Trans>
          </p>
        )}
      </Section>
    </div>
  );
}
