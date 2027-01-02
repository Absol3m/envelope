import { describe, expect, it } from "vitest";
import i18next from "i18next";
import "../i18n";
import { APP_PASSWORD_HELP } from "../providers";

describe("mots de passe d'application", () => {
  // La clé `appPasswords.<fournisseur>` est construite : le contrôle des clés du code (i18n.test) ne la voit pas.
  it("chaque fournisseur a sa page d'aide officielle en https et son explication", () => {
    for (const [provider, url] of Object.entries(APP_PASSWORD_HELP)) {
      expect(new URL(url!).protocol).toBe("https:");
      expect(i18next.exists(`accountForm:appPasswords.${provider}`, { lng: "en" }), provider).toBe(true);
    }
  });
});
