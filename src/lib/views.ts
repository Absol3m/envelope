import { AlarmClock, Archive, FileText, HardDrive, Inbox, Mail, Paperclip, Send, ShieldAlert, Star, Trash2 } from "lucide-react";
import type { ComponentType } from "react";
import type { FolderRole, FolderRow, Protocol, Provider } from "./api";
import type { ServerDestination } from "./bindings/ServerDestination";
import { t } from "./i18n";

export const ROLES = ["inbox", "sent", "drafts", "archive", "junk", "trash"] as const satisfies readonly FolderRole[]; // un rôle renommé côté Rust casse la compilation
export type Role = (typeof ROLES)[number];

/** Destinations qui passent par le serveur (générées depuis `ServerDestination` côté Rust). */
export type { ServerDestination };

/** Dossiers où l'on peut déplacer une conversation : le serveur, ou l'archivage local. */
export type Destination = ServerDestination | "local";

/** Compte spécial « Sur cet ordinateur » : dossiers locaux, sans serveur (miroir de `account::LOCAL_ID`). */
export const LOCAL_ACCOUNT = "local";

export type View =
  /** `accountId` : la boîte d'un seul compte (sous-entrée dépliée de la vue unifiée). */
  | { kind: "role"; role: Role; accountId?: string }
  | { kind: "starred" }
  | { kind: "unread" }
  | { kind: "attachments" }
  | { kind: "reminders" }
  | { kind: "folder"; folderId: number; name: string; /** Dossier local (sans serveur). */ local?: boolean };

export interface NavItem {
  view: View;
  label: string;
  icon: ComponentType<{ size?: number; strokeWidth?: number; className?: string }>;
  /** Raccourci « g puis lettre ». */
  go?: string;
}

const role = (r: Role): View => ({ kind: "role", role: r });

/** Entrée de navigation : le libellé est lu à l'affichage (langue active), jamais figé à l'import. */
const nav = (view: View, key: string, icon: NavItem["icon"], go?: string): NavItem => ({
  view,
  icon,
  go,
  get label() {
    return t(`nav:views.${key}`);
  },
});

/** Source unique des vues : barre latérale, palette, titres, raccourcis G+lettre et aide en dérivent. */
export const NAV_MAILBOXES: NavItem[] = [
  nav(role("inbox"), "inbox", Inbox, "i"),
  nav({ kind: "starred" }, "starred", Star, "s"),
  nav(role("drafts"), "drafts", FileText, "d"),
  nav(role("sent"), "sent", Send, "t"),
  nav(role("archive"), "archive", Archive, "a"),
  nav(role("junk"), "junk", ShieldAlert),
  nav(role("trash"), "trash", Trash2),
];

export const NAV_SMART: NavItem[] = [
  nav({ kind: "unread" }, "unread", Mail, "u"),
  nav({ kind: "attachments" }, "attachments", Paperclip),
  nav({ kind: "reminders" }, "reminders", AlarmClock),
];

const ALL = [...NAV_MAILBOXES, ...NAV_SMART];

export function sameView(a: View, b: View): boolean {
  if (a.kind !== b.kind) return false;
  if (a.kind === "role") return a.role === (b as typeof a).role && a.accountId === (b as typeof a).accountId;
  if (a.kind === "folder") return a.folderId === (b as typeof a).folderId;
  return true;
}

export const isInboxView = (v: View) => v.kind === "role" && v.role === "inbox";

export const viewTitle = (v: View): string => (v.kind === "folder" ? v.name : ALL.find((i) => sameView(i.view, v.kind === "role" ? role(v.role) : v))?.label ?? "");

export const GO_VIEWS: Record<string, View> = Object.fromEntries(ALL.filter((i) => i.go).map((i) => [i.go as string, i.view]));

/** Messages d'un déplacement, lus à l'affichage (langue active). */
export interface MoveTexts {
  readonly done: string;
  readonly already: string;
  readonly failed: string;
  /** « 3 conversations archivées » (`count` ≥ 2). */
  doneMany(count: number): string;
}
/** Textes lus à chaque affichage (langue active) sous `prefix` (`done`, `already`, `failed`, `doneMany`). */
class Texts implements MoveTexts {
  constructor(protected readonly prefix: string, private readonly vars: Record<string, string> = {}) {}
  get done() { return t(`${this.prefix}.done`, this.vars); }
  get already() { return t(`${this.prefix}.already`, this.vars); }
  get failed() { return t(`${this.prefix}.failed`, this.vars); }
  doneMany(count: number) { return t(`${this.prefix}.doneMany`, { ...this.vars, count }); }
}

/** Vers un dossier choisi par son nom (dossiers personnels du serveur). */
export const folderMove = (name: string): MoveTexts => new Texts("nav:moves.folder", { name });
/** Libellé Gmail ajouté (copie dans le dossier du libellé). */
export const labelAdd = (name: string): MoveTexts => new Texts("nav:moves.label", { name });

class DestinationInfo extends Texts {
  constructor(id: Destination, readonly icon: NavItem["icon"], readonly key: string) { super(`nav:moves.${id}`); }
  get label() { return t(`${this.prefix}.label`); }
}
const dest = (id: Destination, icon: NavItem["icon"], key: string) => new DestinationInfo(id, icon, key);

/** Source unique des déplacements : boutons, palette, raccourcis, aide et messages en dérivent. */
export const DESTINATIONS: Record<Destination, DestinationInfo> = {
  inbox: dest("inbox", Inbox, "I"),
  archive: dest("archive", Archive, "E"),
  trash: dest("trash", Trash2, "#"),
  local: dest("local", HardDrive, "L"),
  junk: dest("junk", ShieldAlert, "!"),
};
export const isDestination = (role: string): role is Destination => Object.hasOwn(DESTINATIONS, role);
export const DESTINATION_IDS = Object.keys(DESTINATIONS) as Destination[];

/** Destinations proposées depuis cette vue : jamais la vue courante ; « remettre dans la boîte de réception » seulement depuis archives, spam et corbeille. */
export function destinationsFor(view: View): Destination[] {
  if (view.kind === "folder" && view.local) return NO_DESTINATIONS; // les dossiers locaux n'ont pas de serveur : on y déplace par glisser
  const here = view.kind === "role" ? view.role : null;
  let list = DESTINATIONS_BY_PLACE.get(here);
  if (!list) {
    const restorable = here === "archive" || here === "junk" || here === "trash";
    list = DESTINATION_IDS.filter((d) => d !== here && (d !== "inbox" || restorable));
    DESTINATIONS_BY_PLACE.set(here, list);
  }
  return list; // même tableau d'un appel à l'autre : les lignes de la liste restent mémoïsées
}
/** Dossiers où déplacer ces conversations d'un geste (« Déplacer vers… ») : les dossiers personnels de leurs comptes
 *  (IMAP ne déplace pas d'un compte à l'autre) et les dossiers locaux. */
export const moveTargets = (folders: readonly FolderRow[], accounts: ReadonlySet<string>): FolderRow[] =>
  folders.filter((f) => f.accountId === LOCAL_ACCOUNT || (f.role === null && accounts.has(f.accountId)));
/** Comptes dont les dossiers personnels sont des libellés (y copier étiquette sans dupliquer) : Gmail. Même règle que
 *  `Provider::has_labels` côté moteur, qui refuse une copie ailleurs. */
export const labelAccounts = (accounts: readonly { id: string; provider: string }[]): Set<string> =>
  new Set(accounts.filter((a) => a.provider === "gmail").map((a) => a.id));
/** Comptes dont le serveur peut offrir ManageSieve : même règle que `Account::may_offer_sieve` côté moteur. */
const SIEVE_PROVIDERS: ReadonlySet<Provider> = new Set<Provider>(["infomaniak", "ovh", "gandi", "imap"]);
export const sieveAccounts = <A extends { provider: Provider; protocol: Protocol }>(accounts: readonly A[]): A[] =>
  accounts.filter((a) => a.protocol === "imap" && SIEVE_PROVIDERS.has(a.provider));
/** Le serveur range lui-même les envoyés : même règle que `Account::server_files_sent` côté moteur. */
export const serverFilesSent = (a: { provider: Provider; protocol: Protocol }): boolean => a.provider === "gmail" || a.protocol !== "imap";
/** API du fournisseur vers laquelle un compte connecté en IMAP peut passer : même règle que la commande
 *  `convert_account_to_api` (compte Google ou Microsoft connecté par OAuth). */
export const apiTarget = (a: { provider: Provider; protocol: Protocol; authKind: string }): "gmail" | "graph" | null => {
  if (a.protocol !== "imap" || a.authKind !== "oauth2") return null;
  return a.provider === "gmail" ? "gmail" : a.provider === "outlook" ? "graph" : null;
};
/** Libellés proposés pour ces comptes : dossiers personnels du serveur des comptes à libellés. */
export const labelTargets = (folders: readonly FolderRow[], accountIds: ReadonlySet<string>, labelled: ReadonlySet<string>): FolderRow[] =>
  moveTargets(folders, accountIds).filter((f) => labelled.has(f.accountId));
const DESTINATIONS_BY_PLACE = new Map<Role | null, Destination[]>();
const NO_DESTINATIONS: Destination[] = [];

/** Où se trouve une conversation : le dossier de son dernier message (résultats de recherche, tous dossiers confondus). */
export function placeOf(t: { folderId: number | null }, folders: readonly FolderRow[]): View | null {
  const f = t.folderId === null ? undefined : folders.find((x) => x.id === t.folderId);
  if (!f) return null;
  return f.accountId !== LOCAL_ACCOUNT && f.role && (ROLES as readonly string[]).includes(f.role) ? { kind: "role", role: f.role as Role } : folderView(f);
}

/** Ordre d'arbre des dossiers affichés : chacun suivi de ses sous-dossiers (dans l'ordre reçu), avec son niveau.
 *  Un dossier dont le parent n'est pas affiché (boîte à rôle, `INBOX` d'un espace de noms `INBOX.`) part de la racine. */
export function folderTree(folders: readonly FolderRow[]): { folder: FolderRow; level: number }[] {
  const shown = new Set(folders.map((f) => f.id));
  const children = new Map<number | null, FolderRow[]>();
  for (const f of folders) {
    const key = f.parentId !== null && shown.has(f.parentId) ? f.parentId : null;
    children.set(key, [...(children.get(key) ?? []), f]);
  }
  const out: { folder: FolderRow; level: number }[] = [];
  const walk = (key: number | null, level: number) => {
    for (const folder of children.get(key) ?? []) {
      out.push({ folder, level });
      walk(folder.id, level + 1);
    }
  };
  walk(null, 0);
  return out;
}

/** Libellé d'un compte : son nom affiché, à défaut son adresse. */
export const accountLabel = (a: { displayName: string | null; email: string }) => a.displayName ?? a.email;

/** Vue d'un dossier affiché pour lui-même (dossier personnel du serveur ou dossier local). */
export const folderView = (f: FolderRow): View =>
  f.accountId === LOCAL_ACCOUNT ? { kind: "folder", folderId: f.id, name: f.name, local: true } : { kind: "folder", folderId: f.id, name: f.name };

/** Type MIME du glisser-déposer d'une conversation vers un dossier de la barre latérale. */
export const DRAG_TYPE = "application/x-envelope-thread";

/** Vue où l'on peut supprimer pour de bon : corbeille, spam, et dossiers locaux (où rien d'autre ne retient le message). */
export const isPurgeView = (v: View): boolean => (v.kind === "role" && (v.role === "trash" || v.role === "junk")) || (v.kind === "folder" && v.local === true);
/** Corbeille ou spam d'un compte : les seules vues qu'on peut vider d'un geste. */
export const isEmptiableView = (v: View): v is { kind: "role"; role: "trash" | "junk" } => v.kind === "role" && (v.role === "trash" || v.role === "junk");

/** Identifiants de conversations d'un glisser (tableau JSON) ; tout autre contenu est ignoré. */
export function parseDragIds(raw: string): number[] {
  try {
    const v: unknown = JSON.parse(raw);
    return Array.isArray(v) && v.every((n) => Number.isInteger(n)) ? v : [];
  } catch {
    return [];
  }
}
