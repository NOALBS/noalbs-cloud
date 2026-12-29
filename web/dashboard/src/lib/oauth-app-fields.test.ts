import { describe, expect, it } from "vitest";
import { oauthAppFields } from "./oauth-app-fields";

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
