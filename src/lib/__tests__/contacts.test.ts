// @vitest-environment jsdom
import { describe, expect, it } from "vitest";
import { sectionOf, sortContacts } from "../contacts";
import { birthday } from "../format";
import { setLanguage } from "../i18n";
import { emptyFields } from "../contactFields";
import { cardDisplayName, demoContacts } from "../mockContacts";
import type { ContactSummary } from "../api";

const row = (id: number, name: string): ContactSummary => ({ id, bookId: 1, group: false, name, email: null, org: null, hasPhoto: false, updatedAt: "" });

describe("carnet de contacts", () => {
  it("trie selon la langue et range par initiale sans accent", async () => {
    await setLanguage("fr");
    const sorted = sortContacts([row(1, "zoé"), row(2, "Élodie"), row(3, "Fabien"), row(4, "eric")]).map((r) => r.name);
    expect(sorted).toEqual(["Élodie", "eric", "Fabien", "zoé"]);
    expect(sectionOf("Élodie")).toBe("E");
    expect(sectionOf("42 rue")).toBe("#");
    expect(sectionOf("")).toBe("#");
  });

  it("formate un anniversaire avec ou sans l'année", async () => {
    await setLanguage("fr");
    expect(birthday("1980-05-04")).toBe("4 mai 1980");
    expect(birthday("--12-24")).toBe("24 décembre");
    expect(birthday("n'importe quoi")).toBe("n'importe quoi");
  });

  it("compose le nom affiché comme le moteur", () => {
    const f = emptyFields();
    expect(cardDisplayName({ ...f, given: "Ada", family: "Lovelace" })).toBe("Ada Lovelace");
    expect(cardDisplayName({ ...f, org: "ACME" })).toBe("ACME");
    expect(cardDisplayName({ ...f, emails: [{ value: "a@b.c", label: "other", pref: false }] })).toBe("a@b.c");
  });

  it("démo : doublons trouvés puis fusionnés, groupes repris", async () => {
    const dups = await demoContacts.duplicateContacts();
    const julie = dups.find((g) => g.every((c) => c.name === "Julie Moreau"));
    expect(julie).toHaveLength(2);
    const [keep, other] = julie!;
    const merged = await demoContacts.mergeContacts([keep.id, other.id]);
    expect(merged.emails.map((e) => e.value)).toEqual(expect.arrayContaining(["julie.moreau@atelier-nord.fr", "julie.m@example.com"]));
    expect(merged.birthday).toBe("--04-18");
    await expect(demoContacts.getContact(other.id)).rejects.toThrow();
    expect(merged.groupIds.length).toBeGreaterThan(0); // la fiche gardée était dans l'équipe
  });
});
