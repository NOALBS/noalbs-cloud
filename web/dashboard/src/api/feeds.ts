export const feedPath = "/workspaces/{workspace_id}/feeds";
export const feedItemPath = "/workspaces/{workspace_id}/feeds/{feed_id}";
export const feedsKey = (workspace: string) => ["workspaces", workspace, "feeds"] as const;
