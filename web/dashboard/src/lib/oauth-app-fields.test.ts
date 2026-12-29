import { describe, expect, it } from "vitest";
import {
  oauthAppFields,
  oauthAppPatch,
  validContactEmail,
  validRedirectUris,
} from "./oauth-app-fields";

describe("oauthAppFields", () => {
  it("sends null to clear optional metadata and keeps each redirect URI intact", () => {
    const form = new FormData();
    form.set("name", " Studio ");
    form.set("website_url", " ");
    form.set("contact_email", " dev@example.com ");
    form.set(
      "redirect_uris",
      "https://example.com/return?a=1&b=2\r\n\r\n http://127.0.0.1/callback ",
    );
    expect(oauthAppFields(form)).toEqual({
      name: "Studio",
      description: "",
      website_url: null,
      privacy_policy_url: null,
      contact_email: "dev@example.com",
      redirect_uris: ["https://example.com/return?a=1&b=2", "http://127.0.0.1/callback"],
    });
  });
});

describe("validRedirectUris", () => {
  it("accepts HTTPS and both loopback literals with or without a port", () => {
    expect(
      validRedirectUris([
        "https://example.com/callback",
        "http://127.0.0.1/callback",
        "http://127.0.0.1:49152/callback",
        "http://[::1]/callback",
        "http://[::1]:49152/callback?continue=1",
      ]),
    ).toBe(true);
  });

  it.each([
    "http://localhost:49152/callback",
    "http://example.com/callback",
    "http://[::2]/callback",
    "http://127.1/callback",
    "http://[::1]:99999/callback",
    "http://[::1]/callback#",
    "https://user@example.com/callback",
  ])("rejects invalid redirect URI %s", (uri) => {
    expect(validRedirectUris(["https://example.com/callback", uri])).toBe(false);
  });
});

describe("oauthAppPatch", () => {
  const app = {
    id: "app",
    client_id: "client",
    client_type: "public",
    name: "Studio",
    description: "Studio tools",
    contact_email: "dev@example.com",
    redirect_uris: ["https://example.com/return", "http://127.0.0.1/callback"],
    created_at: "",
    updated_at: "",
    developer_terms_accepted_at: "",
    owner_user_id: "owner",
  } as const;

  it("omits untouched fields from a stale form, including redirects", () => {
    const original = { ...app, redirect_uris: [...app.redirect_uris] };
    const form = new FormData();
    form.set("name", app.name);
    form.set("description", app.description);
    form.set("contact_email", app.contact_email);
    form.set("redirect_uris", app.redirect_uris.join("\r\n"));
    expect(oauthAppPatch(oauthAppFields(form), original)).toEqual({});

    form.set("name", " New name ");
    form.set("contact_email", "");
    expect(oauthAppPatch(oauthAppFields(form), original)).toEqual({
      name: "New name",
      contact_email: null,
    });

    form.set("redirect_uris", [...app.redirect_uris].reverse().join("\n"));
    expect(oauthAppPatch(oauthAppFields(form), original).redirect_uris).toEqual(
      [...app.redirect_uris].reverse(),
    );
  });

  it("validates only a changed contact address in an edit", () => {
    const original = { ...app, redirect_uris: [...app.redirect_uris], contact_email: "dev@local" };
    const form = new FormData();
    form.set("name", "Renamed");
    form.set("description", app.description);
    form.set("redirect_uris", app.redirect_uris.join("\n"));
    form.set("contact_email", original.contact_email);
    const patch = () => oauthAppPatch(oauthAppFields(form), original);
    expect(patch()).toEqual({ name: "Renamed" });
    expect(validContactEmail(patch().contact_email)).toBe(true);

    form.set("contact_email", "other@local");
    expect(validContactEmail(patch().contact_email)).toBe(false);
    form.set("contact_email", "developer@bücher.de");
    expect(validContactEmail(patch().contact_email)).toBe(true);
  });
});

describe("validContactEmail", () => {
  it.each(["", "  ", " josé+noalbs@example.com ", "dev@example.co.uk", "developer@bücher.de"])(
    "accepts optional or valid addresses: %j",
    (email) => expect(validContactEmail(email)).toBe(true),
  );

  it.each([
    "dev",
    "@example.com",
    "dev@@example.com",
    "dev@example",
    "dev@example..com",
    "dev@example.com.",
    "de v@example.com",
  ])("rejects malformed addresses: %j", (email) => expect(validContactEmail(email)).toBe(false));
});
