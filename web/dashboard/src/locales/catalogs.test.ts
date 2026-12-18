import { existsSync, readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";
import { LOCALES } from "@/lib/locale";

const catalogPath = (locale: string) => resolve("src/locales", locale, "messages.po");

function poText(entry: string, field: "msgid" | "msgstr"): string | undefined {
  const lines = entry.split("\n");
  const prefix = `${field} `;
  const index = lines.findIndex((line) => line.startsWith(prefix));
  const first = lines[index];
  if (first === undefined) return;
  let text: string = JSON.parse(first.slice(prefix.length));
  for (const line of lines.slice(index + 1)) {
    if (!line.startsWith('"')) break;
    text += JSON.parse(line);
  }
  return text;
}

/** The catalog's `msgid`/`msgstr` pairs, without the header. */
function messages(locale: string): [string, string][] {
  const pairs: [string, string][] = [];
  for (const entry of readFileSync(catalogPath(locale), "utf8").split(/\n\n+/).slice(1)) {
    const id = poText(entry, "msgid");
    const text = poText(entry, "msgstr");
    if (id !== undefined && text !== undefined) pairs.push([id, text]);
  }
  return pairs;
}

/** What a message fills in or marks up: `{name}`, `{count, plural,`, `<0>`, `</0>`. */
function holes(message: string): string[] {
  const names = [...message.matchAll(/\{(\w+)[,}]/g)].map((match) => match[1] ?? "");
  const tags = message.match(/<\/?\d+\/?>/g) ?? [];
  return [...new Set(names), ...tags].sort();
}

const translated = LOCALES.filter((locale) => locale.code !== "en");

function literals(message: string): string[] {
  const commands = message.match(/!\w+/g) ?? [];
  const urls = message.match(/\b[a-z][a-z\d+.-]*:\/\/[^\s<>"'()،؛؟]*/gi) ?? [];
  return [...commands, ...urls.map((url) => url.replace(/[.,;!?]+$/, ""))];
}

describe("Catalogs", () => {
  it("are there for every language", () => {
    for (const locale of LOCALES) expect(existsSync(catalogPath(locale.code))).toBe(true);
  });

  it("hold the same messages as the source language", () => {
    const source = messages("en").map(([id]) => id);
    for (const locale of translated) {
      expect(messages(locale.code).map(([id]) => id)).toEqual(source);
    }
  });

  it("keep the placeholders and tags in every translation", () => {
    for (const locale of translated) {
      for (const [id, text] of messages(locale.code)) {
        if (text) expect([locale.code, id, holes(text)]).toEqual([locale.code, id, holes(id)]);
      }
    }
  });

  it("keeps command and URL tokens intact and has no split English words in Arabic", () => {
    for (const [id, translation] of messages("ar")) {
      expect(translation, id).not.toMatch(/ -[a-z]/);
      expect(literals(translation), id).toEqual(expect.arrayContaining(literals(id)));
    }
  });

  it("distinguishes Arabic chat roles and BELABOX connection states", () => {
    const arabic = new Map(messages("ar"));
    const groups = [
      ["Everyone", "Subscribers", "VIPs", "Moderators", "Admins"],
      ["BELABOX", "BELABOX offline", "BELABOX online"],
    ];
    for (const ids of groups) {
      const labels = ids.map((id) => arabic.get(id));
      expect(labels.every(Boolean), ids.join(", ")).toBe(true);
      expect(new Set(labels).size, ids.join(", ")).toBe(ids.length);
    }
  });
});
