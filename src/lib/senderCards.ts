// Fiche de contact d'un expéditeur (photo et lien vers la fiche dans le lecteur) : une demande par adresse, gardée en
// mémoire jusqu'à la prochaine modification du carnet.
import { useEffect, useState } from "react";
import type { ContactSummary } from "./api";
import { useMail } from "./store";

const cache = new Map<string, Promise<ContactSummary | null>>();
let version = 0;
const listeners = new Set<() => void>();

/** À appeler après toute modification du carnet (fiche, photo, fusion, import). */
export function invalidateSenderCards() {
  cache.clear();
  version++;
  listeners.forEach((l) => l());
}

function lookup(address: string): Promise<ContactSummary | null> {
  const key = address.trim().toLowerCase();
  let p = cache.get(key);
  if (!p) cache.set(key, (p = useMail.getState().backend.contactByEmail(key).catch(() => null)));
  return p;
}

/** Fiche de l'adresse (`undefined` : pas encore connue, `null` : aucune). */
export function useSenderCard(address: string | null | undefined): ContactSummary | null | undefined {
  const [state, setState] = useState<{ key: string; v: number; card: ContactSummary | null } | null>(null);
  const [v, setV] = useState(version);
  useEffect(() => { const l = () => setV(version); listeners.add(l); return () => void listeners.delete(l); }, []);
  useEffect(() => {
    if (!address) return;
    let live = true;
    void lookup(address).then((card) => { if (live) setState({ key: address, v, card }); });
    return () => { live = false; };
  }, [address, v]);
  return state && state.key === address && state.v === v ? state.card : undefined;
}
