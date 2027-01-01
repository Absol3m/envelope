// Aides communes aux stores des espaces (contacts, agenda) : erreurs affichées, lectures concurrentes, écritures.
import { t as tr } from "./i18n";
import { useMail } from "./store";
import { errText } from "./utils";

/** Message d'erreur traduit (`key` attend `{{error}}`). */
export const fail = (key: string) => (e: unknown) => useMail.getState().toast({ message: tr(key, { error: errText(e) }), tone: "error", duration: 7000 });

/** La dernière demande l'emporte : `const start = lastRequest()` une fois, `const current = start()` au départ de chaque lecture, `current()` reste vrai tant qu'aucune autre n'est partie. */
export function lastRequest() {
  let seq = 0;
  return () => {
    const mine = ++seq;
    return () => mine === seq;
  };
}

/** Écriture : l'erreur est affichée sous `errorKey` ; si elle réussit, `after` (relecture) puis le résultat. */
export const writer = (after: () => unknown) => async <T>(action: () => Promise<T>, errorKey: string): Promise<T | undefined> => {
  try {
    const out = await action();
    await after();
    return out;
  } catch (e) {
    fail(errorKey)(e);
    return undefined;
  }
};
