import { t } from "@lingui/core/macro";
import { Trans } from "@lingui/react/macro";
import type { Feed } from "@/api/feeds";
import type { components } from "@/api/schema";
import { SecretUrlInput } from "@/components/secret-url-input";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";

type SaveFeed = components["schemas"]["SaveFeed"];

/** Where a feed plays from, as typed. The saved passphrase is never sent back. */
export type FeedAddress = {
  url: string;
  passphrase: string;
  clearPassphrase: boolean;
  latency: string;
};

export const emptyAddress: FeedAddress = {
  url: "",
  passphrase: "",
  clearPassphrase: false,
  latency: "",
};

export const feedAddress = (feed: Feed): FeedAddress => ({
  ...emptyAddress,
  url: feed.playback_url ?? "",
  latency: feed.latency_ms?.toString() ?? "",
});

const NAME_MAX = 60;

/**
 * A server's feed goes by the server's name. Feed names are unique in a
 * workspace, unlike those of servers, so a taken one gets the switcher's too.
 */
export function feedNameOf(
  server: { name: string; switcherName: string | null },
  feeds: Feed[],
  feedId?: string,
): string {
  const name = server.name.trim();
  const taken = feeds.some(
    (feed) => feed.shared_by == null && feed.id !== feedId && feed.name === name,
  );
  return taken && server.switcherName
    ? `${name} (${server.switcherName})`.slice(0, NAME_MAX)
    : name;
}

const isSrt = (url: string) => /^srt:\/\//i.test(url.trim());

/** Suggested BELABOX Cloud addresses leave the region for the streamer to fill in. */
export const needsRegion = (url: string) => url.includes("<region>");

export const feedAddressBody = ({
  url,
  passphrase,
  clearPassphrase,
  latency,
}: FeedAddress): Omit<SaveFeed, "name" | "stream_server_id"> => ({
  playback_url: url,
  passphrase: isSrt(url) && passphrase ? passphrase : null,
  clear_passphrase: isSrt(url) && clearPassphrase,
  latency_ms: isSrt(url) && latency ? Number(latency) : null,
});

export function FeedAddressFields({
  idPrefix,
  address,
  onChange,
  hasPassphrase = false,
  publishWarning,
  startRevealed = false,
}: {
  idPrefix: string;
  address: FeedAddress;
  onChange: (address: FeedAddress) => void;
  /** A passphrase is saved, which stays unless replaced or removed. */
  hasPassphrase?: boolean;
  publishWarning: boolean;
  startRevealed?: boolean;
}) {
  return (
    <>
      <div className="grid gap-1.5">
        <Label htmlFor={`${idPrefix}-playback`}>
          <Trans>Playback URL</Trans>
        </Label>
        <SecretUrlInput
          id={`${idPrefix}-playback`}
          label={t`playback URL`}
          value={address.url}
          onChange={(url) => onChange({ ...address, url })}
          placeholder="srt://…"
          startRevealed={startRevealed}
        />
        {needsRegion(address.url) && (
          <p className="text-sm text-muted-foreground">
            <Trans>
              Replace &lt;region&gt; with the location from your BELABOX Cloud ingest address (e.g.
              usw).
            </Trans>
          </p>
        )}
        {publishWarning && (
          <p className="text-sm text-destructive">
            <Trans>This URL looks like it contains a publish key.</Trans>
          </p>
        )}
      </div>
      {isSrt(address.url) && (
        <div className="grid gap-2 sm:grid-cols-2">
          <div className="grid content-start gap-1.5">
            <Label htmlFor={`${idPrefix}-passphrase`}>
              <Trans>SRT passphrase</Trans>
            </Label>
            <Input
              id={`${idPrefix}-passphrase`}
              type="password"
              autoComplete="new-password"
              value={address.passphrase}
              onChange={(event) => onChange({ ...address, passphrase: event.target.value })}
              placeholder={
                !hasPassphrase
                  ? t`Optional`
                  : address.clearPassphrase
                    ? t`Removed when you save`
                    : t`Saved`
              }
            />
            {hasPassphrase && !address.passphrase && (
              <Button
                type="button"
                size="sm"
                variant="outline"
                className="justify-self-start"
                onClick={() => onChange({ ...address, clearPassphrase: !address.clearPassphrase })}
              >
                {address.clearPassphrase ? t`Keep passphrase` : t`Remove passphrase`}
              </Button>
            )}
          </div>
          <div className="grid content-start gap-1.5">
            <Label htmlFor={`${idPrefix}-latency`}>
              <Trans>SRT latency (ms)</Trans>
            </Label>
            <Input
              id={`${idPrefix}-latency`}
              type="number"
              min={0}
              max={65535}
              value={address.latency}
              onChange={(event) => onChange({ ...address, latency: event.target.value })}
              placeholder={t`Optional`}
            />
          </div>
        </div>
      )}
    </>
  );
}
