import { t } from "@lingui/core/macro";
import { Trans } from "@lingui/react/macro";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { toast } from "sonner";
import { api, unwrap } from "@/api/client";
import { type Feed, feedItemPath, refreshFeeds } from "@/api/feeds";
import { obsScenesQuery, obsSourceKindsQuery, queryKeys } from "@/api/queries";
import { kindLabels, SettingsFields } from "@/components/live/source-editor";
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
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { errorMessage } from "@/lib/errors";
import {
  type FeedSourceKind,
  newFeedSettings,
  type SourceSettings,
  settingsToSave,
} from "@/lib/source-editor";

/** Creates a new OBS source on this switcher that plays the feed. */
export function AddToSceneDialog({
  workspace,
  switcher,
  feed,
  close,
}: {
  workspace: string;
  switcher: string;
  feed: Feed;
  close: () => void;
}) {
  const client = useQueryClient();
  const [scene, setScene] = useState("");
  const [name, setName] = useState(feed.name);
  const [settings, setSettings] = useState<SourceSettings>(newFeedSettings("media"));
  const scenes = useQuery(obsScenesQuery(workspace, switcher));
  const kinds = useQuery(obsSourceKindsQuery(workspace, switcher));
  const attach = useMutation({
    mutationFn: () =>
      unwrap(
        api.POST("/workspaces/{workspace_id}/switchers/{switcher_id}/feeds/{feed_id}/scene", {
          params: { path: { workspace_id: workspace, switcher_id: switcher, feed_id: feed.id } },
          body: {
            scene,
            name,
            settings: settingsToSave(settings, false),
          },
        }),
      ),
    onSuccess: () => {
      void client.invalidateQueries({ queryKey: queryKeys.obsSources(workspace, switcher) });
      toast.success(t`Feed added to OBS`);
      close();
    },
  });
  return (
    <Dialog open onOpenChange={(open) => !open && close()}>
      <DialogContent className="max-h-[90dvh] overflow-y-auto">
        <DialogHeader>
          <DialogTitle>
            <Trans>Add to scene</Trans>
          </DialogTitle>
          <DialogDescription>
            <Trans>Create a new OBS source that plays {feed.name}.</Trans>
          </DialogDescription>
        </DialogHeader>
        <form
          className="grid gap-4"
          onSubmit={(event) => {
            event.preventDefault();
            attach.mutate();
          }}
        >
          <Select
            required
            value={scene}
            onValueChange={setScene}
            disabled={!scenes.data?.scenes.length}
          >
            <SelectTrigger aria-label={t`Scene`} className="w-full">
              <SelectValue placeholder={t`Choose a scene`} />
            </SelectTrigger>
            <SelectContent>
              {scenes.data?.scenes.map((item) => (
                <SelectItem key={item.uuid ?? item.name} value={item.name}>
                  {item.name}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
          <div className="grid gap-1.5">
            <Label htmlFor="feed-source-name">
              <Trans>Source name</Trans>
            </Label>
            <Input
              id="feed-source-name"
              required
              value={name}
              onChange={(event) => setName(event.target.value)}
            />
          </div>
          <div className="grid gap-1.5">
            <Label htmlFor="feed-source-kind">
              <Trans>Source type</Trans>
            </Label>
            <Select
              value={settings.kind}
              onValueChange={(kind) => setSettings(newFeedSettings(kind as FeedSourceKind))}
            >
              <SelectTrigger id="feed-source-kind" className="w-full">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {(["media", "vlc", "irl", "smooth_media"] as const)
                  // The plugins' own are only listed when OBS has them.
                  .filter(
                    (kind) =>
                      kind === "media" || kind === "vlc" || kinds.data?.kinds.includes(kind),
                  )
                  .map((kind) => (
                    <SelectItem key={kind} value={kind}>
                      {kindLabels()[kind]}
                    </SelectItem>
                  ))}
              </SelectContent>
            </Select>
          </div>
          <SettingsFields settings={settings} onChange={setSettings} replacing={false} />
          {(attach.error || scenes.error) && (
            <p role="alert" className="text-sm text-destructive">
              {errorMessage(attach.error ?? scenes.error)}
            </p>
          )}
          <DialogFooter>
            <Button type="button" variant="outline" onClick={close}>
              <Trans>Cancel</Trans>
            </Button>
            <Button disabled={!scene || !name.trim() || attach.isPending}>
              <Trans>Add source</Trans>
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}

/** Deletes an own feed, or leaves one shared by someone else. */
export function RemoveFeedDialog({
  workspace,
  feed,
  close,
  onRemoved,
}: {
  workspace: string;
  feed: Feed;
  close: () => void;
  onRemoved: () => void;
}) {
  const leave = feed.shared_by != null;
  const client = useQueryClient();
  const remove = useMutation({
    mutationFn: () =>
      unwrap(
        api.DELETE(leave ? "/workspaces/{workspace_id}/feeds/{feed_id}/received" : feedItemPath, {
          params: { path: { workspace_id: workspace, feed_id: feed.id } },
        }),
      ),
    onSuccess: async () => {
      onRemoved();
      await refreshFeeds(client, workspace);
      close();
    },
  });
  return (
    <Dialog open onOpenChange={(open) => !open && close()}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>{leave ? t`Leave ${feed.name}?` : t`Delete ${feed.name}?`}</DialogTitle>
          <DialogDescription>
            {leave
              ? t`This removes the feed from every switcher in this workspace, along with the OBS sources that play it.`
              : t`This removes the saved feed and ends its shares. It also goes from the stream servers and OBS of the people you shared it with, but its sources stay in your own scenes.`}
          </DialogDescription>
        </DialogHeader>
        {remove.error && (
          <p role="alert" className="text-sm text-destructive">
            {errorMessage(remove.error)}
          </p>
        )}
        <DialogFooter>
          <Button variant="outline" onClick={close}>
            <Trans>Cancel</Trans>
          </Button>
          <Button variant="destructive" disabled={remove.isPending} onClick={() => remove.mutate()}>
            {leave ? t`Leave feed` : t`Delete feed`}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
