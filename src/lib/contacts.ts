// État de l'espace « Contacts » : carnets, groupes, liste filtrée, fiche ouverte et fiche en cours de modification.
// Toutes les écritures passent par les actions de ce store (`mutate`) : rafraîchissement, fiches des expéditeurs et
// messages d'erreur au même endroit.
import { create } from "zustand";
import { type AddressBook, type Contact, type ContactDraft, type ContactFields, type ContactLabel, type ContactSummary, type SyncAccount } from "./api";
import { DEFAULT_BOOK, emptyFields } from "./contactFields";
import { collator } from "./format";
import { t as tr } from "./i18n";
import { invalidateSenderCards } from "./senderCards";
import { useMail } from "./store";
import { errText } from "./utils";

const backend = () => useMail.getState().backend;
const toast = (message: string) => useMail.getState().toast({ message, duration: 3000 });
/** Message d'erreur traduit (`key` attend `{{error}}`). */
export const fail = (key: string) => (e: unknown) => useMail.getState().toast({ message: tr(key, { error: errText(e) }), tone: "error", duration: 7000 });

export const labelText = (l: ContactLabel) => tr(`contacts:label.${l}`);
export const photoOf = (c: { id: number; hasPhoto: boolean; updatedAt: string }) => backend().contactPhotoSrc(c);

/** Fiche à modifier, d'après une fiche enregistrée. */
export const draftOf = (c: Contact): ContactDraft => {
  const { id, bookId, memberIds, groupIds, hasPhoto: _photo, updatedAt: _at, ...fields } = c;
  return { id, bookId, memberIds, groupIds, ...fields };
};

/** Tri de la liste : ordre alphabétique de la langue, sur le nom affiché. */
export const sortContacts = (list: ContactSummary[]) => [...list].sort((a, b) => collator().compare(a.name, b.name));

/** Lettre de section : initiale sans accent, « # » pour le reste. */
export function sectionOf(name: string): string {
  const c = name.trim().normalize("NFD").replace(/\p{M}/gu, "").charAt(0).toUpperCase();
  return /\p{L}/u.test(c) ? c : "#";
}

/** Carnet où créer une fiche : celui affiché, sinon le premier modifiable. */
export const targetBook = (s: { books: AddressBook[]; bookId: number | null }) => s.bookId ?? s.books.find((b) => !b.readOnly)?.id ?? DEFAULT_BOOK;

interface ContactsState {
  books: AddressBook[];
  /** Comptes qui synchronisent des carnets. */
  accounts: SyncAccount[];
  /** Comptes en cours de synchro (lancée d'ici). */
  syncing: string[];
  /** Groupes de tous les carnets (barre latérale). */
  groups: ContactSummary[];
  /** Carnet affiché (`null` : tous). */
  bookId: number | null;
  /** Groupe affiché (`null` : tout le carnet). */
  groupId: number | null;
  query: string;
  /** Personnes de la vue, triées. */
  list: ContactSummary[];
  loading: boolean;
  selectedId: number | null;
  /** Fiche affichée : la personne ouverte, ou le groupe choisi tant qu'aucun membre n'est ouvert. */
  contact: Contact | null;
  /** Fiche ouverte en modification (nouvelle si `id` est nul). */
  editing: ContactDraft | null;
  duplicatesOpen: boolean;
  /** Dialogue d'ajout d'un compte de synchro. */
  addAccountOpen: boolean;
  /** Relit carnets, groupes et liste (après une écriture, ou à l'ouverture de l'espace). */
  refresh(): Promise<void>;
  setBook(id: number | null): void;
  setGroup(id: number | null): void;
  setQuery(q: string): void;
  select(id: number | null): Promise<void>;
  /** Nouvelle fiche (personne ou groupe), avec ce qui est déjà connu (adresse d'un expéditeur…). */
  startNew(fields?: Partial<ContactFields>): void;
  edit(): void;
  /** Modifie une fiche qui n'est pas ouverte (un groupe depuis la barre latérale). */
  editById(id: number): Promise<void>;
  cancelEdit(): void;
  save(draft: ContactDraft): Promise<void>;
  remove(ids: number[]): Promise<void>;
  setPhoto(id: number, pick: boolean): Promise<void>;
  importInto(bookId: number): Promise<void>;
  exportContacts(ids: number[], bookId: number | null, name: string): Promise<void>;
  createBook(name: string): Promise<void>;
  renameBook(id: number, name: string): Promise<void>;
  deleteBook(id: number): Promise<void>;
  /** Réunit chaque lot dans sa première fiche ; renvoie le nombre de lots fusionnés. */
  merge(sets: number[][]): Promise<number>;
  setDuplicatesOpen(open: boolean): void;
  setAddAccountOpen(open: boolean): void;
  /** Ajoute un compte (l'appel au moteur est fourni) ; rend `true` s'il a réussi. */
  addAccount(add: () => Promise<SyncAccount>): Promise<boolean>;
  removeAccount(id: string): Promise<void>;
  /** Synchronise ce compte (tous si `null`) ; la fin arrive par l'événement `contacts:changed`. */
  syncNow(id: string | null): Promise<void>;
  /** Ouvre la fiche d'une adresse, ou en crée une. */
  openFor(name: string | null, address: string): Promise<void>;
}

export const useContacts = create<ContactsState>((set, get) => {
  /** Relit la liste de la vue ; la dernière demande l'emporte (frappe rapide dans la recherche). */
  let seq = 0;
  const reloadList = async () => {
    const { bookId, groupId, query } = get();
    const mine = ++seq;
    set({ loading: true });
    try {
      const rows = await backend().listContacts(bookId, groupId, query);
      if (mine === seq) set({ list: sortContacts(rows), loading: false });
    } catch (e) {
      if (mine === seq) set({ loading: false });
      fail("contacts:loadFailed")(e);
    }
  };
  const reloadNav = async () => {
    const [books, groups, accounts] = await Promise.all([backend().addressBooks(), backend().contactGroups(), backend().syncAccounts()]);
    set({ books, groups: sortContacts(groups), accounts, syncing: [] });
  };
  /** Écriture : erreur affichée, puis (si elle a réussi) carnet relu et fiches des expéditeurs oubliées. */
  async function mutate<T>(action: () => Promise<T>, errorKey: string): Promise<T | undefined> {
    try {
      const out = await action();
      invalidateSenderCards();
      await get().refresh();
      return out;
    } catch (e) {
      fail(errorKey)(e);
      return undefined;
    }
  }
  return {
    books: [], groups: [], bookId: null, groupId: null, query: "", list: [], loading: true, selectedId: null, contact: null, editing: null, duplicatesOpen: false, accounts: [], syncing: [], addAccountOpen: false,
    async refresh() {
      await Promise.all([reloadNav().catch(fail("contacts:loadFailed")), reloadList()]);
    },
    setBook(bookId) { set({ bookId, groupId: null, selectedId: null, contact: null, editing: null }); void reloadList(); },
    setGroup(groupId) {
      const g = get().groups.find((x) => x.id === groupId);
      set({ groupId, bookId: g?.bookId ?? get().bookId, selectedId: null, contact: null, editing: null });
      void reloadList();
      if (groupId !== null) void backend().getContact(groupId).then((contact) => { if (get().groupId === groupId && get().selectedId === null) set({ contact }); }, fail("contacts:loadFailed"));
    },
    setQuery(query) { set({ query }); void reloadList(); },
    async select(id) {
      set({ selectedId: id, editing: null, contact: id === get().contact?.id ? get().contact : null });
      if (id === null) return;
      try {
        const contact = await backend().getContact(id);
        if (get().selectedId === id) set({ contact });
      } catch (e) { fail("contacts:loadFailed")(e); }
    },
    startNew(fields = {}) {
      const groupId = get().groupId;
      set({ editing: { id: null, bookId: targetBook(get()), memberIds: [], groupIds: groupId ? [groupId] : [], ...emptyFields(), ...fields } });
    },
    edit() { const c = get().contact; if (c) set({ editing: draftOf(c) }); },
    async editById(id) {
      try { set({ editing: draftOf(await backend().getContact(id)) }); } catch (e) { fail("contacts:loadFailed")(e); }
    },
    cancelEdit() { set({ editing: null }); },
    async save(draft) {
      // Un groupe enregistré s'affiche avec ses membres (la relecture qui suit l'écriture prend ce groupe).
      const contact = await mutate(async () => {
        const c = await backend().saveContact(draft);
        set(c.group ? { editing: null, contact: c, groupId: c.id, bookId: c.bookId, selectedId: null } : { editing: null, contact: c, selectedId: c.id });
        return c;
      }, "contacts:saveFailed");
      if (contact) set({ contact });
    },
    async remove(ids) {
      const s = get();
      if (s.groupId !== null && ids.includes(s.groupId)) set({ groupId: null, contact: null });
      if (s.selectedId !== null && ids.includes(s.selectedId)) set({ selectedId: null, contact: null, editing: null });
      await mutate(() => backend().deleteContacts(ids), "contacts:deleteFailed");
    },
    async setPhoto(id, pick) {
      try {
        const c = await (pick ? backend().pickContactPhoto(id) : backend().removeContactPhoto(id));
        if (!c) return;
        invalidateSenderCards();
        // La ligne de la liste suit (photo, date de modification) sans relire tout le carnet.
        set({ contact: c, list: get().list.map((r) => (r.id === c.id ? { ...r, hasPhoto: c.hasPhoto, updatedAt: c.updatedAt } : r)) });
      } catch (e) { fail("contacts:photoFailed")(e); }
    },
    async importInto(bookId) {
      const r = await mutate(() => backend().importVcards(bookId), "contacts:importFailed");
      if (r) toast(tr("contacts:imported", { count: r.added + r.updated, added: r.added, updated: r.updated }) + (r.skipped ? ` ${tr("contacts:importSkipped", { count: r.skipped })}` : ""));
    },
    async exportContacts(ids, bookId, name) {
      try {
        const n = await backend().exportVcards(ids, bookId, name);
        if (n !== null) toast(tr("contacts:exported", { count: n }));
      } catch (e) { fail("contacts:exportFailed")(e); }
    },
    async createBook(name) { await mutate(() => backend().createAddressBook(name), "contacts:saveFailed"); },
    async renameBook(id, name) { await mutate(() => backend().renameAddressBook(id, name), "contacts:saveFailed"); },
    async deleteBook(id) {
      set({ bookId: null, groupId: null, selectedId: null, contact: null, editing: null });
      await mutate(() => backend().deleteAddressBook(id), "contacts:deleteFailed");
    },
    async merge(sets) {
      let merged = 0;
      await mutate(async () => {
        for (const ids of sets) { await backend().mergeContacts(ids); merged++; }
      }, "contacts:mergeFailed");
      if (merged) toast(tr("contacts:merged", { count: merged }));
      return merged;
    },
    setDuplicatesOpen(duplicatesOpen) { set({ duplicatesOpen }); },
    setAddAccountOpen(addAccountOpen) { set({ addAccountOpen }); },
    async addAccount(add) {
      try {
        const a = await add();
        toast(tr("contacts:accountAdded", { name: a.label }));
        set({ addAccountOpen: false });
        void get().syncNow(a.id);
        return true;
      } catch (e) {
        fail("contacts:accountFailed")(e);
        return false;
      }
    },
    async removeAccount(id) {
      if (get().books.some((b) => b.syncAccountId === id && b.id === get().bookId)) set({ bookId: null, groupId: null, selectedId: null, contact: null });
      await mutate(() => backend().removeSyncAccount(id), "contacts:deleteFailed");
    },
    async syncNow(id) {
      const ids = id === null ? get().accounts.map((a) => a.id) : [id];
      set({ syncing: [...get().syncing, ...ids] });
      // Le résultat (heure ou erreur) est noté sur le compte : la relecture l'affiche et arrête l'indicateur.
      try { await backend().syncContacts(id); } catch (e) { fail("contacts:syncFailed")(e); }
      await get().refresh();
    },
    async openFor(name, address) {
      useMail.getState().setModule("contacts");
      const hit = await backend().contactByEmail(address).catch(() => null);
      if (hit) {
        set({ bookId: null, groupId: null, query: "" });
        await get().refresh();
        await get().select(hit.id);
        return;
      }
      const [given, ...rest] = (name ?? "").trim().split(/\s+/);
      get().startNew({ given: given ?? "", family: rest.join(" "), emails: [{ value: address, label: "other", pref: false }] });
    },
  };
});
