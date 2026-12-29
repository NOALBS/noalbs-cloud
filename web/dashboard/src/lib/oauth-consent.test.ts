import { describe, expect, it } from "vitest";
import { parseAuthorizeRequest, workspaceLabels } from "./oauth-consent";

const query =
  "?client_id=00123&redirect_uri=https%3A%2F%2Fexample.com%2Freturn%3Fa%3Db" +
  "&scope=workspace%3Aread+switchers%3Aread&code_challenge=challenge" +
  "&code_challenge_method=S256&response_type=code";

describe("parseAuthorizeRequest", () => {
  it("keeps OAuth parameters as strings, including opaque state", () => {
    expect(parseAuthorizeRequest(`${query}&state=%2B00123`)).toEqual({
      client_id: "00123",
      redirect_uri: "https://example.com/return?a=b",
      scope: "workspace:read switchers:read",
      code_challenge: "challenge",
      code_challenge_method: "S256",
      response_type: "code",
      state: "+00123",
    });
    expect(parseAuthorizeRequest(query)?.state).toBeUndefined();
    expect(parseAuthorizeRequest(`${query}&state=`)?.state).toBe("");
  });

  it("rejects missing client identifiers or redirect URIs and duplicate parameters", () => {
    expect(parseAuthorizeRequest("?client_id=123")).toBeNull();
    expect(parseAuthorizeRequest(`${query}&redirect_uri=https://other.example`)).toBeNull();
    expect(parseAuthorizeRequest(`${query}&state=a&state=b`)).toBeNull();
  });

  it("lets the server validate missing and unsupported authorization parameters", () => {
    expect(parseAuthorizeRequest(query.replace("S256", "plain"))?.code_challenge_method).toBe(
      "plain",
    );
    expect(parseAuthorizeRequest(query.replace("=code", "=token"))?.response_type).toBe("token");
    expect(parseAuthorizeRequest(query.replace("&code_challenge=challenge", ""))).toMatchObject({
      client_id: "00123",
      code_challenge: undefined,
    });
  });
});

it("appends slugs only when workspace names collide", () => {
  expect(
    workspaceLabels([
      { name: "Studio", slug: "studio-north" },
      { name: "Studio", slug: "studio-south" },
      { name: "Home", slug: "home-studio" },
    ]),
  ).toEqual(
    new Map([
      ["studio-north", "Studio (studio-north)"],
      ["studio-south", "Studio (studio-south)"],
      ["home-studio", "Home"],
    ]),
  );
});

it("keeps labels unique when names already look like generated labels", () => {
  const labels = workspaceLabels([
    { name: "Studio", slug: "north" },
    { name: "Studio", slug: "south" },
    { name: "Studio (north)", slug: "other" },
    { name: "Studio (north) (2)", slug: "another" },
  ]);
  expect(new Set(labels.values()).size).toBe(labels.size);
  expect(labels.get("north")).toBe("Studio (north) (3)");
  expect(labels.get("other")).toBe("Studio (north)");
});
