import { type QueryClient, queryOptions } from "@tanstack/react-query";
import { api, unwrap } from "@/api/client";
import { queryKeys } from "@/api/queries";
import type { components } from "@/api/schema";

export type Feed = components["schemas"]["FeedDto"];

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
