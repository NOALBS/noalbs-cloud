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
