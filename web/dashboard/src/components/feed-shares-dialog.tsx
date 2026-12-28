import { t } from "@lingui/core/macro";
import { Trans } from "@lingui/react/macro";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { type SubmitEvent, useState } from "react";
import { api, unwrap } from "@/api/client";
import type { components } from "@/api/schema";
import { CopyField } from "@/components/copy-field";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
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
import { FEED_ACCEPT_PATH } from "@/lib/feed-share-link";
import { formatRelative } from "@/lib/time";

const sharesPath = "/workspaces/{workspace_id}/feeds/{feed_id}/shares";
const expiresAfter: Record<string, number> = { hour: 3600000, day: 86400000, week: 604800000 };

/** The person and their workspace, which are often called the same. */
function acceptedBy({ name, workspace }: components["schemas"]["FeedShareAcceptance"]): string {
  return name && name !== workspace ? `${name} (${workspace})` : workspace;
}

export function FeedSharesDialog({
  workspace,
  feed,
  close,
}: {
  workspace: string;
  feed: components["schemas"]["FeedDto"];
  close: () => void;
}) {
  const client = useQueryClient();
  const [expiry, setExpiry] = useState("day");
  const [custom, setCustom] = useState("");
  const [label, setLabel] = useState("");
  const [maxUses, setMaxUses] = useState("1");
  const [createdShare, setCreatedShare] = useState<{ id: string; code: string } | null>(null);
  const code = createdShare?.code;
  const path = { workspace_id: workspace, feed_id: feed.id };
  const queryKey = ["workspaces", workspace, "feeds", feed.id, "shares"];
  const shares = useQuery({
    queryKey,
    queryFn: () => unwrap(api.GET(sharesPath, { params: { path } })),
  });
  const create = useMutation({
    mutationFn: (body: components["schemas"]["CreateFeedShare"]) =>
      unwrap(api.POST(sharesPath, { params: { path }, body })),
    onSuccess: async (created) => {
      setCreatedShare({ id: created.share.id, code: created.code });
      await client.invalidateQueries({ queryKey });
    },
  });
  const revoke = useMutation({
    mutationFn: (share_id: string) =>
      unwrap(
        api.DELETE("/workspaces/{workspace_id}/feeds/{feed_id}/shares/{share_id}", {
          params: { path: { ...path, share_id } },
        }),
      ),
    onSuccess: async (_, shareId) => {
      setCreatedShare((current) => (current?.id === shareId ? null : current));
      await client.invalidateQueries({ queryKey });
    },
  });
  const submit = (event: SubmitEvent<HTMLFormElement>) => {
    event.preventDefault();
    const duration = expiresAfter[expiry];
    const date = expiry === "custom" ? new Date(custom) : new Date(Date.now() + (duration ?? 0));
    if (expiry !== "none" && !Number.isFinite(date.getTime())) return;
    create.mutate({
      label: label.trim() || null,
      expires_at: expiry === "none" ? null : date.toISOString(),
      max_uses: maxUses ? Number(maxUses) : null,
    });
  };
  const link = code ? new URL(`${FEED_ACCEPT_PATH}#code=${code}`, window.location.origin).href : "";
  const error = create.error ?? revoke.error ?? shares.error;

  return (
    <Dialog open onOpenChange={(open) => !open && close()}>
      <DialogContent className="max-h-[90dvh] overflow-y-auto sm:max-w-xl">
        <DialogHeader>
          <DialogTitle>
            <Trans>Share {feed.name}</Trans>
          </DialogTitle>
          <DialogDescription>
            <Trans>
              Recipients can see the playback address. Only share it with people you trust.
            </Trans>
          </DialogDescription>
        </DialogHeader>
        {!feed.stream_server_id && (
          <p className="rounded-xl border border-divider bg-sunken px-4 py-3 text-sm">
            <Trans>
              This feed has no stream server, so NOALBS can’t switch to it for the people you share
              it with. Choose a stream server for it first if you want that.
            </Trans>
          </p>
        )}
        <form className="grid gap-3" onSubmit={submit}>
          <div className="grid gap-1.5">
            <Label htmlFor="feed-share-label">
              <Trans>Label (optional)</Trans>
            </Label>
            <Input
              id="feed-share-label"
              value={label}
              maxLength={60}
              onChange={(event) => setLabel(event.target.value)}
            />
          </div>
          <div className="grid gap-1.5">
            <Label htmlFor="feed-share-expiry">
              <Trans>Expires</Trans>
            </Label>
            <Select value={expiry} onValueChange={setExpiry}>
              <SelectTrigger
                id="feed-share-expiry"
                className="w-full"
                aria-describedby="feed-share-expiry-help"
              >
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="hour">
                  <Trans>1 hour</Trans>
                </SelectItem>
                <SelectItem value="day">
                  <Trans>24 hours</Trans>
                </SelectItem>
                <SelectItem value="week">
                  <Trans>7 days</Trans>
                </SelectItem>
                <SelectItem value="custom">
                  <Trans>Custom date</Trans>
                </SelectItem>
                <SelectItem value="none">
                  <Trans>No expiry</Trans>
                </SelectItem>
              </SelectContent>
            </Select>
            <p id="feed-share-expiry-help" className="text-[13px] text-muted-foreground">
              {expiry === "none"
                ? t`Everyone who accepted the feed keeps it until you revoke the share.`
                : t`After this, the link stops working and the feed is removed for everyone who accepted it.`}
            </p>
          </div>
          {expiry === "custom" && (
            <div className="grid gap-1.5">
              <Label htmlFor="feed-share-date">
                <Trans>Expiry date and time</Trans>
              </Label>
              <Input
                id="feed-share-date"
                type="datetime-local"
                value={custom}
                required
                onChange={(event) => setCustom(event.target.value)}
              />
            </div>
          )}
          <div className="grid gap-1.5">
            <Label htmlFor="feed-share-uses">
              <Trans>Maximum uses (optional)</Trans>
            </Label>
            <Input
              id="feed-share-uses"
              type="number"
              min={1}
              max={2147483647}
              value={maxUses}
              onChange={(event) => setMaxUses(event.target.value)}
            />
          </div>
          <Button type="submit" disabled={create.isPending}>
            <Trans>Create share</Trans>
          </Button>
        </form>
        {code && (
          <div key={createdShare?.id} className="grid min-w-0 grid-cols-1 gap-2">
            <p className="text-sm text-muted-foreground">
              <Trans>Copy the code or link now. It won’t be shown again.</Trans>
            </p>
            <CopyField value={code} label={t`Share code`} secret />
            <CopyField value={link} label={t`Share link`} secret />
          </div>
        )}
        {error && (
          <p role="alert" className="text-sm text-destructive">
            {errorMessage(error)}
          </p>
        )}
        {!!shares.data?.length && (
          <ul className="divide-y divide-divider border-t border-divider">
            {shares.data.map((share) => (
              <li key={share.id} className="py-2">
                <div className="flex items-center justify-between gap-3">
                  <p className="min-w-0 font-semibold wrap-anywhere">
                    {share.label || t`Unlabelled share`}
                  </p>
                  <Button
                    size="sm"
                    className="shrink-0"
                    variant="outline"
                    disabled={revoke.isPending}
                    onClick={() => revoke.mutate(share.id)}
                  >
                    <Trans>Revoke</Trans>
                  </Button>
                </div>
                <p className="text-sm text-muted-foreground">
                  {share.expires_at ? new Date(share.expires_at).toLocaleString() : t`No expiry`}
                  {" · "}
                  {share.max_uses == null
                    ? t`${share.uses} redeemed`
                    : t`${share.uses} of ${share.max_uses} redeemed`}
                </p>
                {share.accepted.length > 0 && (
                  <div className="text-sm sm:flex sm:gap-1.5">
                    <span className="shrink-0 text-muted-foreground">
                      <Trans>Accepted by</Trans>
                    </span>
                    <ul className="min-w-0 wrap-anywhere">
                      {share.accepted.map((accepted, index) => (
                        // biome-ignore lint/suspicious/noArrayIndexKey: names can repeat
                        <li key={index}>
                          {acceptedBy(accepted)}
                          {accepted.accepted_at && (
                            <span className="whitespace-nowrap text-muted-foreground">
                              {" · "}
                              <time
                                dateTime={accepted.accepted_at}
                                title={new Date(accepted.accepted_at).toLocaleString()}
                              >
                                {formatRelative(accepted.accepted_at)}
                              </time>
                            </span>
                          )}
                        </li>
                      ))}
                    </ul>
                  </div>
                )}
                {share.uses > 0 && share.accepted.length === 0 && (
                  <p className="text-sm text-muted-foreground">
                    <Trans>Nobody has the feed through this share anymore.</Trans>
                  </p>
                )}
              </li>
            ))}
          </ul>
        )}
      </DialogContent>
    </Dialog>
  );
}
