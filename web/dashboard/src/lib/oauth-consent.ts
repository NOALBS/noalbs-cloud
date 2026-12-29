import { t } from "@lingui/core/macro";
import type { components } from "@/api/schema";

export type OAuthScope = components["schemas"]["OAuthScope"];

const authorizeParams = [
  "client_id",
  "redirect_uri",
  "scope",
  "code_challenge",
  "code_challenge_method",
  "response_type",
] as const;

export function parseAuthorizeRequest(
  search: string,
): components["schemas"]["AuthorizeRequest"] | null {
  const params = new URLSearchParams(search);
  if (
    authorizeParams.some((name) => params.getAll(name).length !== 1) ||
    params.getAll("state").length > 1
  ) {
    return null;
  }
  const [client_id, redirect_uri, scope, code_challenge, code_challenge_method, response_type] =
    authorizeParams.map((name) => params.get(name) ?? "");
  if (
    !client_id ||
    !redirect_uri ||
    !scope ||
    !code_challenge ||
    code_challenge_method !== "S256" ||
    response_type !== "code"
  )
    return null;
  return {
    client_id,
    redirect_uri,
    scope,
    code_challenge,
    code_challenge_method,
    response_type,
    state: params.get("state") ?? undefined,
  };
}

export function scopeLabel(scope: OAuthScope): string {
  switch (scope) {
    case "workspace:read":
      return t`Read workspace details and settings`;
    case "switchers:read":
      return t`Read switcher status, scenes, activity, past streams and stats`;
    case "switchers:control":
      return t`Change scenes, start or stop streams and recordings, and control audio and auto-switching`;
    case "stream-info:write":
      return t`Edit stream titles, categories and presets`;
    case "devices:control":
      return t`Remotely control BELABOX and Moblin devices`;
    case "switchers:manage":
      return t`Manage triggers, scene rules, stream servers and chat settings`;
    case "secrets:read":
      return t`Read stream keys, stats URLs and raw stats`;
  }
}
