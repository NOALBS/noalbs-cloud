import { i18n } from "@lingui/core";
import { I18nProvider } from "@lingui/react";
import { renderToStaticMarkup } from "react-dom/server";
import { expect, it } from "vitest";
import type { StreamServer } from "@/api/types";
import { ServerCard } from "./server-card";

it("labels linked servers as shared feeds rather than their original connection kind", () => {
  i18n.loadAndActivate({ locale: "en", messages: {} });
  const server: StreamServer = {
    id: "server",
    name: "Guest camera",
    kind: "sls",
    priority: 0,
    enabled: true,
    overrides: {},
  };
  const render = (link?: string) =>
    renderToStaticMarkup(
      <I18nProvider i18n={i18n}>
        <ServerCard
          server={{ ...server, shared_from_feed_id: link }}
          points={[]}
          now={0}
          inUse={false}
        />
      </I18nProvider>,
    );
  expect(render()).toContain('title="Guest camera · SLS"');
  expect(render("feed")).toContain('title="Guest camera · Shared feed"');
});
