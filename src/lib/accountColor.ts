import { create } from "zustand";
import { SWATCHES } from "./colors";
import { pref } from "./pref";

const KEY = "accountColors";

/** Couleurs choisies, par compte ; seules celles de la palette sont relues (valeur insérée dans un style). */
function load(): Record<string, string> {
  const raw = pref.json(KEY, {});
  if (!raw || typeof raw !== "object") return {};
  return Object.fromEntries(Object.entries(raw).filter(([, c]) => (SWATCHES as readonly unknown[]).includes(c))) as Record<string, string>;
}

interface AccountColors {
  chosen: Record<string, string>;
  setColor(accountId: string, color: string): void;
}

/** Couleur de chaque compte (pastille de la liste unifiée, sous-boîtes de la barre latérale), gardée sur cet appareil. */
export const useAccountColors = create<AccountColors>((set, get) => ({
  chosen: load(),
  setColor(accountId, color) {
    const chosen = { ...get().chosen, [accountId]: color };
    pref.set(KEY, JSON.stringify(chosen));
    set({ chosen });
  },
}));

/** Ordre des couleurs par défaut : teintes éloignées d'abord, sans le bleu de la pastille « non lu » (choisissable). */
const DEFAULT_ORDER = [1, 4, 6, 2, 7, 5, 3, 8, 0];

/** Couleur d'un compte : la sienne, sinon celle de son rang dans la liste des comptes (deux comptes, deux couleurs). */
export function accountColor(chosen: Record<string, string>, accounts: readonly { id: string }[], accountId: string): string {
  const rank = Math.max(0, accounts.findIndex((a) => a.id === accountId));
  return chosen[accountId] ?? SWATCHES[DEFAULT_ORDER[rank % DEFAULT_ORDER.length]];
}
