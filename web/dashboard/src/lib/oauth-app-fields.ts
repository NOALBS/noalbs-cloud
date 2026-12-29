import type { components } from "@/api/schema";

export function oauthAppFields(form: FormData) {
  const value = (name: string) => String(form.get(name) ?? "").trim();
  return {
    name: value("name"),
    description: value("description"),
    website_url: value("website_url") || null,
    privacy_policy_url: value("privacy_policy_url") || null,
    contact_email: value("contact_email") || null,
    redirect_uris: value("redirect_uris")
      .split(/\r?\n/)
      .map((item) => item.trim())
      .filter(Boolean),
  };
}

export function oauthAppPatch(
  fields: ReturnType<typeof oauthAppFields>,
  app: components["schemas"]["OAuthAppDto"],
): components["schemas"]["PatchOAuthApp"] {
  const patch: components["schemas"]["PatchOAuthApp"] = {};
  if (fields.name !== app.name.trim()) patch.name = fields.name;
  if (fields.description !== app.description.trim()) patch.description = fields.description;
  if (fields.website_url !== (app.website_url?.trim() || null))
    patch.website_url = fields.website_url;
  if (fields.privacy_policy_url !== (app.privacy_policy_url?.trim() || null))
    patch.privacy_policy_url = fields.privacy_policy_url;
  if (fields.contact_email !== (app.contact_email?.trim() || null))
    patch.contact_email = fields.contact_email;
  if (
    fields.redirect_uris.length !== app.redirect_uris.length ||
    fields.redirect_uris.some((uri, index) => uri !== app.redirect_uris[index]?.trim())
  )
    patch.redirect_uris = fields.redirect_uris;
  return patch;
}

export function validContactEmail(value: string): boolean {
  const email = value.trim();
  if (!email) return true;
  const [local, domain, ...extra] = email.split("@");
  if (!local || !domain || extra.length > 0 || [...email].length > 320) return false;
  if (/[\s\p{Cc}()<>,;:\\"[\]]/u.test(local) || local.split(".").some((part) => !part))
    return false;
  const labels = domain.split(".");
  return (
    domain.length <= 253 &&
    labels.length >= 2 &&
    labels.every((label) => /^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/i.test(label))
  );
}
