// Carnet de contacts de la boîte de démonstration : mêmes règles que le moteur (`src-tauri/src/address_book`), en
// mémoire. Les noms et adresses reprennent les correspondants de la démo ; les textes viennent de `demo.json › contacts`.
import type { AddressBook, Backend, Contact, ContactDraft, ContactFields, ContactSummary, GroupSuggestion, Labeled, SyncAccount, SyncKind } from "./api";
import { DEFAULT_BOOK, emptyFields } from "./contactFields";
import { t } from "./i18n";

const c = (key: string) => t(`demo:contacts.${key}`);
const delay = <V>(v: V, ms = 80) => new Promise<V>((r) => setTimeout(() => r(v), ms));

const BOOKS: AddressBook[] = [{ id: DEFAULT_BOOK, syncAccountId: null, name: null, readOnly: false, count: 0 }];
const CARDS: (Contact & { uid: string; members: string[] })[] = [];
let nextId = 1;
/** Comptes de synchro ajoutés dans la démo : un carnet vide chacun, rien ne part sur le réseau. */
const ACCOUNTS: SyncAccount[] = [];

const fields = (over: Partial<ContactFields>): ContactFields => ({ ...emptyFields(), ...over });
const mail = (value: string, label: Labeled["label"] = "work", pref = false): Labeled => ({ value, label, pref });

/** Photo de démonstration : un dégradé (aucun fichier). */
const PHOTO = `data:image/svg+xml;utf8,${encodeURIComponent('<svg xmlns="http://www.w3.org/2000/svg" width="96" height="96"><defs><linearGradient id="g" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="#f0a56c"/><stop offset="1" stop-color="#c2577a"/></linearGradient></defs><rect width="96" height="96" fill="url(#g)"/><circle cx="48" cy="38" r="17" fill="#fff" opacity=".85"/><path d="M16 92c4-20 18-30 32-30s28 10 32 30z" fill="#fff" opacity=".85"/></svg>')}`;

/** Nom affiché d'une fiche (même règle que `vcard::display_name`). */
export function cardDisplayName(f: ContactFields): string {
  if (f.fullName.trim()) return f.fullName.trim();
  const parts = [f.prefix, f.given, f.middle, f.family, f.suffix].map((s) => s.trim()).filter(Boolean).join(" ");
  return parts || [f.org, f.nickname, ...f.emails.map((e) => e.value)].map((s) => s.trim()).find(Boolean) || "";
}

function put(f: ContactFields, over: { photo?: boolean; members?: string[] } = {}) {
  const id = nextId++;
  const card = { id, bookId: DEFAULT_BOOK, hasPhoto: !!over.photo, updatedAt: new Date(0).toISOString(), ...f, fullName: cardDisplayName(f), memberIds: [], groupIds: [], uid: `demo-${id}`, members: over.members ?? [] };
  CARDS.push(card);
  return card;
}

function seed() {
  if (CARDS.length) return;
  const camille = put(fields({ given: "Camille", family: "Laurent", org: "Atelier Nord", title: c("titleCamille"), emails: [mail("camille.laurent@atelier-nord.fr", "work", true)], phones: [mail("+33 4 72 00 12 34"), mail("+33 6 12 34 56 78", "mobile")], addresses: [{ street: "12 quai Saint-Antoine", locality: "Lyon", region: "", postcode: "69002", country: "France", label: "work", pref: false }], note: c("noteCamille") }), { photo: true });
  const julie = put(fields({ given: "Julie", family: "Moreau", org: "Atelier Nord", title: c("titleJulie"), emails: [mail("julie.moreau@atelier-nord.fr")] }));
  const thomas = put(fields({ given: "Thomas", family: "Bernard", org: "Atelier Nord", emails: [mail("thomas.bernard@atelier-nord.fr")], phones: [mail("+33 6 98 76 54 32", "mobile")] }));
  put(fields({ given: "Julie", family: "Moreau", emails: [mail("julie.m@example.com", "home")], birthday: "--04-18" }));
  const lucas = put(fields({ given: "Lucas", family: "Petit", emails: [mail("lucas.petit@gmail.com", "home")], birthday: "1991-09-03", urls: [mail("https://lucaspetit.photo", "home")] }));
  put(fields({ given: "Sophie", family: "Martin", prefix: "Me", org: "Cabinet Martin", title: c("titleSophie"), emails: [mail("sophie.martin@cabinet-martin.fr")], phones: [mail("+33 1 45 00 00 00")] }));
  put(fields({ org: "Studio Lumière", emails: [mail("rushes@studio-lumiere.fr")], note: c("noteStudio") }));
  put(fields({ group: true, fullName: c("groupTeam") }), { members: [camille.uid, julie.uid, thomas.uid] });
  put(fields({ group: true, fullName: c("groupFriends") }), { members: [lucas.uid] });
}

const byUid = (uid: string) => CARDS.find((x) => x.uid === uid);
const groupsOf = (uid: string) => CARDS.filter((g) => g.group && g.members.includes(uid));

function full(card: (typeof CARDS)[number]): Contact {
  const { uid: _uid, members, ...rest } = card;
  return {
    ...rest,
    memberIds: members.map((u) => byUid(u)?.id).filter((id): id is number => id !== undefined),
    groupIds: groupsOf(card.uid).map((g) => g.id),
  };
}

const summary = (x: (typeof CARDS)[number]): ContactSummary => ({
  id: x.id, bookId: x.bookId, group: x.group, name: x.fullName, email: x.emails[0]?.value.toLowerCase() ?? null, org: x.org || null, hasPhoto: x.hasPhoto, updatedAt: x.updatedAt,
});

const find = (id: number) => {
  const card = CARDS.find((x) => x.id === id);
  if (!card) throw new Error(t("errors:rust.contacts.not_found"));
  return card;
};
const touch = (x: (typeof CARDS)[number]) => { x.updatedAt = new Date().toISOString(); };

function save(d: ContactDraft): Contact {
  const { id, bookId, memberIds, groupIds, ...f } = d;
  const card = id == null ? put(fields({ group: f.group })) : find(id);
  Object.assign(card, f, { fullName: cardDisplayName(f as ContactFields), bookId: id == null ? bookId : card.bookId });
  if (card.group) card.members = memberIds.map((m) => find(m).uid);
  else {
    const wanted = new Set(groupIds);
    for (const g of CARDS.filter((x) => x.group)) {
      const has = g.members.includes(card.uid);
      if (wanted.has(g.id) && !has) g.members.push(card.uid);
      if (!wanted.has(g.id) && has) g.members = g.members.filter((u) => u !== card.uid);
    }
  }
  touch(card);
  return full(card);
}

function remove(ids: number[]) {
  for (const id of ids) {
    const i = CARDS.findIndex((x) => x.id === id);
    if (i < 0) continue;
    const [gone] = CARDS.splice(i, 1);
    for (const g of groupsOf(gone.uid)) g.members = g.members.filter((u) => u !== gone.uid);
  }
}

const norm = (s: string) => s.trim().split(/\s+/).join(" ").toLowerCase();

function duplicates(): ContactSummary[][] {
  const people = CARDS.filter((x) => !x.group);
  const parent = people.map((_, i) => i);
  const root = (i: number): number => (parent[i] === i ? i : (parent[i] = root(parent[i])));
  const first = new Map<string, number>();
  people.forEach((p, i) => {
    // Clés par carnet : deux fiches de carnets différents ne se fusionnent pas.
    for (const key of [`n:${norm(p.fullName)}`, ...p.emails.map((e) => `e:${e.value.toLowerCase()}`)]) {
      if (key.length <= 2) continue;
      const j = first.get(`${p.bookId}:${key}`);
      if (j === undefined) first.set(`${p.bookId}:${key}`, i);
      else parent[root(i)] = root(j);
    }
  });
  const groups = new Map<number, ContactSummary[]>();
  people.forEach((p, i) => groups.set(root(i), [...(groups.get(root(i)) ?? []), summary(p)]));
  return [...groups.values()].filter((g) => g.length > 1);
}

function merge(ids: number[]): Contact {
  const [keepId, ...others] = ids;
  const keep = find(keepId);
  const union = (a: Labeled[], b: Labeled[], key: (l: Labeled) => string) => [...a, ...b.filter((l) => !a.some((x) => key(x) === key(l)))];
  for (const id of others) {
    const o = find(id);
    for (const k of ["prefix", "given", "middle", "family", "suffix", "nickname", "org", "department", "title"] as const) if (!keep[k].trim()) keep[k] = o[k];
    keep.birthday ??= o.birthday;
    if (o.note.trim() && !keep.note.includes(o.note.trim())) keep.note = [keep.note.trim(), o.note.trim()].filter(Boolean).join("\n\n");
    keep.emails = union(keep.emails, o.emails, (l) => l.value.toLowerCase());
    keep.phones = union(keep.phones, o.phones, (l) => l.value.replace(/[^\d+]/g, ""));
    keep.urls = union(keep.urls, o.urls, (l) => l.value.toLowerCase());
    keep.addresses = [...keep.addresses, ...o.addresses.filter((a) => !keep.addresses.some((x) => `${x.street}|${x.postcode}` === `${a.street}|${a.postcode}`))];
    keep.hasPhoto ||= o.hasPhoto;
    for (const g of groupsOf(o.uid)) g.members = [...new Set(g.members.map((u) => (u === o.uid ? keep.uid : u)))];
    remove([id]);
  }
  touch(keep);
  return full(keep);
}

function addAccount(kind: SyncKind, label: string, mailAccountId: string | null = null): Promise<SyncAccount> {
  const a: SyncAccount = { id: `sync-${ACCOUNTS.length + 1}`, kind, label, url: null, username: null, mailAccountId, lastSyncAt: new Date().toISOString(), syncError: null };
  ACCOUNTS.push(a);
  BOOKS.push({ id: Math.max(...BOOKS.map((b) => b.id)) + 1, syncAccountId: a.id, name: c("remoteBook"), readOnly: false, count: 0 });
  return delay(a, 400);
}

export const demoContacts: Pick<Backend, "addressBooks" | "createAddressBook" | "renameAddressBook" | "deleteAddressBook" | "listContacts" | "contactGroups" | "getContact" | "contactByEmail" | "saveContact" | "deleteContacts" | "mergeContacts" | "duplicateContacts" | "suggestGroups" | "importVcards" | "exportVcards" | "pickContactPhoto" | "removeContactPhoto" | "contactPhotoSrc" | "syncAccounts" | "addDavAccount" | "addOauthSyncAccount" | "addJmapSyncAccount" | "removeSyncAccount" | "syncContacts"> = {
  addressBooks: () => { seed(); return delay(BOOKS.map((b) => ({ ...b, count: CARDS.filter((x) => x.bookId === b.id && !x.group).length }))); },
  createAddressBook: (name) => { const id = Math.max(...BOOKS.map((b) => b.id)) + 1; BOOKS.push({ id, syncAccountId: null, name: name.trim(), readOnly: false, count: 0 }); return delay(id); },
  renameAddressBook: (id, name) => { const b = BOOKS.find((x) => x.id === id); if (b) b.name = name.trim(); return delay(undefined); },
  deleteAddressBook: (id) => {
    if (id === DEFAULT_BOOK) return Promise.reject(new Error(t("errors:rust.contacts.default_book")));
    BOOKS.splice(BOOKS.findIndex((b) => b.id === id), 1);
    remove(CARDS.filter((x) => x.bookId === id).map((x) => x.id));
    return delay(undefined);
  },
  listContacts: (bookId, groupId, query) => {
    seed();
    const q = query.trim().toLowerCase();
    const group = groupId === null ? null : CARDS.find((x) => x.id === groupId);
    return delay(CARDS.filter((x) => !x.group && (bookId === null || x.bookId === bookId) && (!group || group.members.includes(x.uid)) && (!q || x.fullName.toLowerCase().includes(q) || x.org.toLowerCase().includes(q) || x.emails.some((e) => e.value.toLowerCase().includes(q)))).map(summary));
  },
  contactGroups: () => { seed(); return delay(CARDS.filter((x) => x.group).map(summary)); },
  getContact: (id) => { seed(); try { return delay(full(find(id))); } catch (e) { return Promise.reject(e); } },
  contactByEmail: (email) => { seed(); const e = email.trim().toLowerCase(); const hit = CARDS.find((x) => !x.group && x.emails.some((m) => m.value.toLowerCase() === e)); return delay(hit ? summary(hit) : null, 20); },
  saveContact: (draft) => delay(save(draft)),
  deleteContacts: (ids) => { remove(ids); return delay(undefined); },
  mergeContacts: (ids) => delay(merge(ids)),
  duplicateContacts: () => { seed(); return delay(duplicates()); },
  suggestGroups: (query) => {
    seed();
    const q = query.trim().toLowerCase();
    if (!q) return delay([], 20);
    const out: GroupSuggestion[] = CARDS.filter((g) => g.group && g.fullName.toLowerCase().includes(q)).map((g) => ({
      id: g.id, name: g.fullName,
      members: g.members.map(byUid).filter((m) => m?.emails.length).map((m) => ({ name: m!.fullName, address: m!.emails[0].value.toLowerCase() })),
    })).filter((g) => g.members.length);
    return delay(out, 20);
  },
  importVcards: () => Promise.resolve(null), // pas de sélecteur de fichiers dans le navigateur
  exportVcards: () => Promise.resolve(null),
  pickContactPhoto: () => Promise.resolve(null),
  removeContactPhoto: (id) => { const x = find(id); x.hasPhoto = false; touch(x); return delay(full(x)); },
  contactPhotoSrc: (c) => (c.hasPhoto ? PHOTO : null),
  syncAccounts: () => delay(ACCOUNTS.map((a) => ({ ...a }))),
  addDavAccount: (url, username) => addAccount("dav", `${username} (${url.replace(/^\w+:\/\//, "").split("/")[0]})`),
  addOauthSyncAccount: (kind) => addAccount(kind, kind === "google" ? "camille@gmail.com" : "camille@outlook.com"),
  addJmapSyncAccount: (mailAccountId) => addAccount("jmap", mailAccountId, mailAccountId),
  removeSyncAccount: (id) => {
    ACCOUNTS.splice(ACCOUNTS.findIndex((a) => a.id === id), 1);
    for (const b of BOOKS.filter((x) => x.syncAccountId === id)) {
      remove(CARDS.filter((x) => x.bookId === b.id).map((x) => x.id));
      BOOKS.splice(BOOKS.indexOf(b), 1);
    }
    return delay(undefined);
  },
  syncContacts: (id) => {
    for (const a of ACCOUNTS.filter((x) => id === null || x.id === id)) a.lastSyncAt = new Date().toISOString();
    return delay(undefined, 300);
  },
};

/** Adresses des fiches de la démo (suggestions de destinataires : les fiches d'abord, comme le moteur). */
export function demoCardAddresses(q: string): { name: string; address: string }[] {
  seed();
  return CARDS.filter((x) => !x.group).flatMap((x) => x.emails.map((e) => ({ name: x.fullName, address: e.value.toLowerCase(), org: x.org })))
    .filter((a) => a.address.includes(q) || a.name.toLowerCase().includes(q) || a.org.toLowerCase().includes(q))
    .map(({ name, address }) => ({ name, address }));
}
