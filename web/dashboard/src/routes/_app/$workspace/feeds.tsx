import { createFileRoute, redirect } from "@tanstack/react-router";
import { switcherToOpen } from "@/lib/open-switcher";

/** Feeds are on each switcher's Stream servers page. This opens the last used
 * one, for old links and after accepting a shared feed. */
export const Route = createFileRoute("/_app/$workspace/feeds")({
  beforeLoad: async ({ context: { queryClient }, params }) => {
    const switcher = await switcherToOpen(queryClient, params.workspace);
    if (switcher === undefined) return;
    if (switcher) {
      throw redirect({
        to: "/$workspace/s/$switcher/servers",
        params: { workspace: params.workspace, switcher: switcher.id },
        replace: true,
      });
    }
    throw redirect({ to: "/$workspace/overview", params, replace: true });
  },
});
