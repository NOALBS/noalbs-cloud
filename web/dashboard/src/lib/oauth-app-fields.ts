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

export function validContactEmail(value: string | null | undefined): boolean {
  const email = value?.trim();
  if (!email) return true;
  const [local, domain, ...extra] = email.split("@");
  if (!local || !domain || extra.length > 0 || /[\s\p{Cc}]/u.test(email)) return false;
  const labels = domain.split(".");
  return labels.length >= 2 && labels.every(Boolean);
}

export function validRedirectUris(uris: string[]): boolean {
  return (
    uris.length > 0 &&
    uris.every((uri) => {
      if (/[\s\\#]/u.test(uri)) return false;
      const authority = /^https?:\/\/([^/?#]+)/.exec(uri)?.[1];
      if (!authority || authority.includes("@")) return false;
      try {
        const url = new URL(uri);
        return url.protocol === "https:" || /^(127\.0\.0\.1|\[::1\])(?::\d+)?$/.test(authority);
      } catch {
        return false;
      }
    })
  );
}
