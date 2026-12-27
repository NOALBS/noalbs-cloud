import { t } from "@lingui/core/macro";
import { Trans } from "@lingui/react/macro";
import { useQuery } from "@tanstack/react-query";
import { type FeedSource, playbackSourcesQuery } from "@/api/feeds";
import { Label } from "@/components/ui/label";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";

const NONE = "none";

function problemText(problem: string): string {
  switch (problem) {
    case "missing":
      return t`OBS doesn’t have this source right now, so the feed doesn’t play. It may be in another scene collection.`;
    case "not_playable":
      return t`This isn’t a Media or VLC source anymore. Choose another one.`;
    case "shared_feed":
      return t`This source already plays a shared feed. Choose one with your own video.`;
    case "vlc_stream_id":
    case "vlc_passphrase":
      return t`VLC can’t play this feed’s address. Choose a Media Source instead.`;
    default:
      return t`The feed can’t play in this source. Choose another one.`;
  }
}

/** Picks the streamer's Media or VLC source that a feed plays in while its server is in use. */
export function PlayInSource({
  id,
  path,
  value,
  saved,
  onChange,
  disabled = false,
}: {
  id: string;
  path: { workspace_id: string; switcher_id: string };
  /** The source's UUID in OBS. */
  value: string | null;
  saved?: FeedSource;
  onChange: (uuid: string | null) => void;
  disabled?: boolean;
}) {
  const sources = useQuery({
    ...playbackSourcesQuery(path.workspace_id, path.switcher_id),
    enabled: !disabled,
  });
  const list = sources.data ?? [];
  const problem = saved && saved.source_uuid === value ? saved.problem : null;

  return (
    <div className="grid gap-1.5">
      <Label htmlFor={id}>
        <Trans>Play in this source</Trans>
      </Label>
      <Select
        value={value ?? NONE}
        onValueChange={(next) => onChange(next === NONE ? null : next)}
        // What's saved can still be taken off without OBS.
        disabled={disabled || (!sources.data && !value)}
      >
        <SelectTrigger id={id} className="w-full" aria-describedby={`${id}-help`}>
          <SelectValue />
        </SelectTrigger>
        <SelectContent>
          <SelectItem value={NONE}>
            <Trans>None</Trans>
          </SelectItem>
          {value && !list.some((source) => source.uuid === value) && (
            <SelectItem value={value}>{saved?.source_name ?? t`Source not in OBS`}</SelectItem>
          )}
          {list.map((source) => (
            <SelectItem key={source.uuid} value={source.uuid} disabled={source.plays_shared_feed}>
              {source.plays_shared_feed ? t`${source.name} (plays a shared feed)` : source.name}
            </SelectItem>
          ))}
        </SelectContent>
      </Select>
      <p id={`${id}-help`} className="text-[13px] text-muted-foreground">
        {sources.isError
          ? t`Connect OBS to choose a source.`
          : sources.data?.length === 0
            ? t`OBS has no Media or VLC source to choose. This needs OBS 30 or newer.`
            : t`While this server is in use, NOALBS plays the feed in this OBS source, then puts back what you had.`}
      </p>
      {problem && (
        <p role="alert" className="text-[13px] text-destructive">
          {problemText(problem)}
        </p>
      )}
    </div>
  );
}
