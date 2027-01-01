// Comptes de synchro, communs aux espaces « Contacts » et « Agenda » : un compte sert les carnets, les agendas ou les
// deux (CalDAV / CardDAV, Google, JMAP, Microsoft), ou un agenda publié (abonnement webcal). Les écritures relisent
// l'espace affiché ; une synchro terminée arrive par `contacts:changed` / `calendar:changed` (`App.tsx`).
import { create } from "zustand";
import type { SyncAccount, SyncService } from "./api";
import { t as tr } from "./i18n";
import { useMail } from "./store";
import { fail } from "./storeKit";

const backend = () => useMail.getState().backend;

/** Espace affiché relu après un changement de compte (chargé seulement s'il est ouvert). */
async function refreshSpace() {
  const module = useMail.getState().module;
  if (module === "contacts") await (await import("./contacts")).useContacts.getState().refresh();
  else if (module === "calendar") await (await import("./calendar")).useCalendar.getState().refresh();
}

/** Dialogue ouvert : ajout d'un compte, ou abonnement à un agenda publié. */
export type Adding = "account" | "webcal" | null;

interface SyncAccountsState {
  accounts: SyncAccount[];
  /** Comptes en cours de synchro (lancée d'ici). */
  syncing: string[];
  adding: Adding;
  refresh(): Promise<void>;
  setAdding(adding: Adding): void;
  /** Ajoute un compte (l'appel au moteur est fourni) et le synchronise ; rend `true` s'il a réussi. */
  add(call: () => Promise<SyncAccount>): Promise<boolean>;
  remove(id: string): Promise<void>;
  /** Synchronise ce compte (tous si `null`). */
  syncNow(id: string | null): Promise<void>;
  setService(id: string, service: SyncService, on: boolean): Promise<void>;
}

export const useSyncAccounts = create<SyncAccountsState>((set, get) => {
  /** Comptes et espace affiché relus. */
  const reload = () => Promise.all([get().refresh(), refreshSpace()]);
  return {
    accounts: [], syncing: [], adding: null,
    async refresh() {
      try { set({ accounts: await backend().syncAccounts() }); } catch (e) { fail("syncAccounts:loadFailed")(e); }
    },
    setAdding(adding) { set({ adding }); },
    async add(call) {
      try {
        const a = await call();
        useMail.getState().toast({ message: tr("syncAccounts:added", { name: a.label }), duration: 3000 });
        set({ adding: null });
        if (!a.lastSyncAt) void get().syncNow(a.id); // un abonnement est lu avant d'être ajouté
        return true;
      } catch (e) {
        fail("syncAccounts:addFailed")(e);
        return false;
      }
    },
    async remove(id) {
      try { await backend().removeSyncAccount(id); } catch (e) { fail("syncAccounts:removeFailed")(e); }
      await reload();
    },
    async syncNow(id) {
      const ids = id === null ? get().accounts.map((a) => a.id) : [id];
      set({ syncing: [...get().syncing, ...ids] });
      // Le résultat (heure ou erreur) est noté sur le compte : la relecture l'affiche et arrête l'indicateur.
      try { await backend().syncAccountsNow(id); } catch (e) { fail("syncAccounts:syncFailed")(e); }
      set({ syncing: get().syncing.filter((x) => !ids.includes(x)) });
      await reload();
    },
    async setService(id, service, on) {
      try { await backend().setSyncService(id, service, on); } catch (e) { fail("syncAccounts:syncFailed")(e); }
      await reload();
      if (on) void get().syncNow(id);
    },
  };
});
