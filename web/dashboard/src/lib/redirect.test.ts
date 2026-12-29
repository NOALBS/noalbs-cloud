import { describe, expect, it } from "vitest";
import { safeRedirect } from "./redirect";

describe("safeRedirect", () => {
  it("returns to OAuth consent with the original query intact", () => {
    const target =
      "/oauth/authorize?redirect_uri=https%3A%2F%2Fexample.com&scope=workspace%3Aread+switchers%3Aread&state=%2B";
    expect(safeRedirect(target)).toBe(target);
  });
  it("keeps dashboard paths", () => {
    expect(safeRedirect("/nomad-live/s/abc/live?x=1")).toBe("/nomad-live/s/abc/live?x=1");
    expect(safeRedirect("/admin/users")).toBe("/admin/users");
    expect(safeRedirect("/apiary")).toBe("/apiary");
  });

  it("never sends you back into a sign-in or off the app", () => {
    expect(safeRedirect("/api/auth/twitch?redirect=%2F")).toBe("/");
    expect(safeRedirect("/API/auth/kick")).toBe("/");
    expect(safeRedirect("/login?redirect=/x")).toBe("/");
    expect(safeRedirect("/source/#token")).toBe("/");
    expect(safeRedirect("/privacy")).toBe("/");
    expect(safeRedirect("/terms")).toBe("/");
    expect(safeRedirect("/licenses")).toBe("/");
    expect(safeRedirect("/whats-new#2026-11-02-x")).toBe("/");
    expect(safeRedirect("/landing.html")).toBe("/");
    expect(safeRedirect("/developer-terms")).toBe("/");
  });

  it("stays on this site", () => {
    expect(safeRedirect(undefined)).toBe("/");
    expect(safeRedirect("https://evil.example")).toBe("/");
    expect(safeRedirect("//evil.example")).toBe("/");
    expect(safeRedirect("/\\evil.example")).toBe("/");
    expect(safeRedirect("/\t/evil.example")).toBe("/");
    expect(safeRedirect("/\t\\evil.example")).toBe("/");
    expect(safeRedirect("/\n/evil.example")).toBe("/");
    expect(safeRedirect("/\r/evil.example")).toBe("/");
    expect(safeRedirect("/ /evil.example")).toBe("/");
    expect(safeRedirect("/a\\..\\\\evil.example")).toBe("/");
  });
});
