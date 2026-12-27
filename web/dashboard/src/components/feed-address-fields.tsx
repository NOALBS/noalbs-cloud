import { t } from "@lingui/core/macro";
import { Trans } from "@lingui/react/macro";
import type { Feed } from "@/api/feeds";
import type { components } from "@/api/schema";
import { SecretUrlInput } from "@/components/secret-url-input";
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
          <div className="grid gap-1.5">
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
                hasPassphrase && !address.clearPassphrase ? t`Keep saved passphrase` : t`Optional`
              }
            />
            {hasPassphrase && !address.passphrase && (
              <label className="flex items-center gap-2 text-xs">
                <input
                  type="checkbox"
                  checked={address.clearPassphrase}
                  onChange={(event) =>
                    onChange({ ...address, clearPassphrase: event.target.checked })
                  }
                />
                <Trans>Remove saved passphrase</Trans>
              </label>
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
