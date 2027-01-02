import type { OAuthProviderId, Provider } from "./api";
import { t } from "./i18n";

/** Étapes lues à l'affichage (langue active) : les consoles Google et Microsoft changent, les textes sont dans les fichiers de langue. */
const steps = (provider: OAuthProviderId, count: number) => Array.from({ length: count }, (_, i) => t(`providers:${provider}.steps.${i + 1}`));

export const OAUTH_INFO: Record<OAuthProviderId, { label: string; needsSecret: boolean; readonly steps: string[] }> = {
  google: {
    label: "Google",
    needsSecret: true,
    get steps() { return steps("google", 4); },
  },
  microsoft: {
    label: "Microsoft",
    needsSecret: false,
    get steps() { return steps("microsoft", 4); },
  },
};

/** Page d'aide officielle des fournisseurs à mot de passe d'application (`PasswordPolicy::App` côté moteur, qui
 *  décide ; la langue de la page suit celle du navigateur). */
export const APP_PASSWORD_HELP: Partial<Record<Provider, string>> = {
  icloud: "https://support.apple.com/102654",
  gmail: "https://support.google.com/accounts/answer/185833",
  yahoo: "https://help.yahoo.com/kb/SLN15241.html",
  fastmail: "https://www.fastmail.help/hc/en-us/articles/360058752854",
};
