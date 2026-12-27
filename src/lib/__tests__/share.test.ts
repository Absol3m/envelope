import { readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { DEFAULT_EXPIRY_DAYS, EXPIRY_CHOICES, SHARE_KINDS, SHARE_NAMES, SMASH_REGIONS, linkExpires, usesApiKey } from "../share";

const rust = (file: string) => readFileSync(join(__dirname, "../../../src-tauri/src/share", file), "utf8");

describe("services de dépôt : tables du front alignées sur le moteur", () => {
  const mod = rust("mod.rs");

  it("noms, services et règles par service", () => {
    const names = Object.fromEntries([...mod.matchAll(/Kind::(\w+) => "([^"]+)",/g)].map((m) => [m[1].toLowerCase(), m[2]]));
    expect(names).toEqual(SHARE_NAMES);
    expect([...SHARE_KINDS].sort()).toEqual(Object.keys(names).sort());
    const keyed = /matches!\(self, ([^)]+)\)/.exec(mod)![1].split("|").map((k) => k.trim().replace("Kind::", "").toLowerCase());
    expect(SHARE_KINDS.filter(usesApiKey).sort()).toEqual(keyed.sort());
    const oauth = [...mod.matchAll(/Kind::(\w+) => Some\(\(OAuthProvider/g)].map((m) => m[1].toLowerCase());
    expect(SHARE_KINDS.filter((k) => !linkExpires(k)).sort()).toEqual(oauth.sort());
  });

  it("régions Smash et durées de validité", () => {
    const regions = /const REGIONS: \[&str; \d+\] = \[([^\]]+)\]/.exec(rust("smash.rs"))![1].match(/"([^"]+)"/g)!.map((r) => r.slice(1, -1));
    expect(SMASH_REGIONS).toEqual(regions);
    expect(Math.max(...EXPIRY_CHOICES)).toBe(Number(/MAX_EXPIRY_DAYS: i64 = (\d+)/.exec(mod)![1]));
    expect(DEFAULT_EXPIRY_DAYS).toBe(Number(/DEFAULT_EXPIRY_DAYS: i64 = (\d+)/.exec(mod)![1]));
    expect(EXPIRY_CHOICES).toContain(DEFAULT_EXPIRY_DAYS);
  });
});
