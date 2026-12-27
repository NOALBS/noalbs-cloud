import type { QueryClient } from "@tanstack/react-query";
import { switchersQuery, workspaceBySlugQuery } from "@/api/queries";
import type { SwitcherSummary } from "@/api/types";
import { lastSwitcherId } from "@/lib/last-switcher";
import { supportGated } from "@/lib/support";

/**
 * The switcher to open in a workspace: the last used one, else the first.
 * `null` when it has none yet, `undefined` for an unknown workspace or one
 * staff can't see: the layout's loader shows what is wrong there.
 */
export async function switcherToOpen(
  queryClient: QueryClient,
  slug: string,
): Promise<SwitcherSummary | null | undefined> {
  const workspace = await queryClient
    .query({ ...workspaceBySlugQuery(slug), staleTime: "static" })
    .catch(() => null);
  if (!workspace || supportGated(workspace)) return undefined;

  const switchers = await queryClient.query({
    ...switchersQuery(workspace.id),
    staleTime: "static",
  });
  const remembered = lastSwitcherId(workspace.id);
  return switchers.find((item) => item.id === remembered) ?? switchers[0] ?? null;
}
