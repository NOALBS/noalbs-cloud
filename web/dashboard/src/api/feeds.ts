import { type QueryClient, queryOptions } from "@tanstack/react-query";
import { api, unwrap } from "@/api/client";
import { queryKeys } from "@/api/queries";
import type { components } from "@/api/schema";

export type Feed = components["schemas"]["FeedDto"];
export type FeedSource = components["schemas"]["FeedSourceDto"];

export const feedPath = "/workspaces/{workspace_id}/feeds";
export const feedItemPath = "/workspaces/{workspace_id}/feeds/{feed_id}";
export const feedsKey = (workspace: string) => ["workspaces", workspace, "feeds"] as const;

export const feedsQuery = (workspace: string) =>
  queryOptions({
    queryKey: feedsKey(workspace),
    queryFn: () => unwrap(api.GET(feedPath, { params: { path: { workspace_id: workspace } } })),
  });

/**
 * Refetches everything a feed change can touch: the feeds, and each switcher's
 * stream servers and scene rules (a shared feed takes its server with it).
 */
export const refreshFeeds = (client: QueryClient, workspace: string) =>
  Promise.all([
    client.invalidateQueries({ queryKey: feedsKey(workspace), exact: true }),
    client.invalidateQueries({ queryKey: queryKeys.switchers(workspace) }),
  ]);

const feedSourcesPath = "/workspaces/{workspace_id}/switchers/{switcher_id}/feed-sources";

/** The OBS sources the switcher's feeds play in. */
export const feedSourcesQuery = (workspace: string, switcher: string) =>
  queryOptions({
    queryKey: [...queryKeys.switcher(workspace, switcher), "feed-sources"],
    queryFn: () =>
      unwrap(
        api.GET(feedSourcesPath, {
          params: { path: { workspace_id: workspace, switcher_id: switcher } },
        }),
      ),
  });

/** OBS's Media and VLC sources. Fails while OBS isn't connected. */
export const playbackSourcesQuery = (workspace: string, switcher: string) =>
  queryOptions({
    queryKey: [...queryKeys.switcher(workspace, switcher), "playback-sources"],
    queryFn: () =>
      unwrap(
        api.GET("/workspaces/{workspace_id}/switchers/{switcher_id}/playback-sources", {
          params: { path: { workspace_id: workspace, switcher_id: switcher } },
        }),
      ),
    retry: false,
    staleTime: 10_000,
  });

export const setFeedSource = (
  workspace: string,
  switcher: string,
  body: components["schemas"]["SetFeedSource"],
) =>
  unwrap(
    api.PUT(feedSourcesPath, {
      params: { path: { workspace_id: workspace, switcher_id: switcher } },
      body,
    }),
  );
