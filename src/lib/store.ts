import { create } from "zustand";
import { shallow } from "zustand/shallow";
import { parseColors, parseTheme, renderAppearance, type ColorsPref, type ThemePref } from "./theme";
import { applyFont, savedFont, type FontPref } from "./font";
import { pref } from "./pref";
import { loadNotifyPrefs, saveNotifyPrefs, type NotifyPrefs } from "./notify";
import { demoBackend } from "./mock";
import { isTauri, tauriBackend, type Account, type Backend, type FolderRow, type LockStatus, type ReminderKind, type ScheduledSend, type ThreadDetail, type ThreadQuery, type ThreadSummary } from "./api";
import type { Category } from "./categories";
import { DESTINATIONS, folderMove, isEmptiableView, isInboxView, isPurgeView, labelAdd, LOCAL_ACCOUNT, placeOf, type Destination, type MoveTexts, type View } from "./views";
import { t as tr } from "./i18n";

export type { View };

export type SettingsTab = "accounts" | "rules" | "security" | "agent" | "appearance" | "shortcuts" | "about";
export type Density = "comfortable" | "compact";
export type PaletteMode = "commands" | "move" | "label";

export interface Toast {
  id: number;
  message: string;
  tone: "default" | "error";
  actionLabel?: string;
  onAction?: () => void;
  duration: number;
  /** Affiche la barre de compte à rebours : réservé aux actions réellement différées jusqu'à la fin du délai (envoi). */
  countdown?: boolean;
}

const PAGE = 100;

/** Une ou plusieurs conversations : les actions s'appliquent à l'ensemble. */
type Ids = number | readonly number[];
const toIds = (ids: Ids): readonly number[] => (typeof ids === "number" ? [ids] : ids);
const NO_IDS: ReadonlySet<number> = new Set();

/** Lance les opérations d'un lot ; sépare celles qui ont abouti de celles qui ont échoué (première raison conservée). */
async function settleBatch<T>(items: readonly T[], run: (item: T) => Promise<unknown>) {
  const results = await Promise.allSettled(items.map(run));
  const ok = new Set(results.flatMap((r, i) => (r.status === "fulfilled" ? [i] : [])));
  const failure = results.find((r): r is PromiseRejectedResult => r.status === "rejected");
  return { done: items.filter((_, i) => ok.has(i)), failed: items.filter((_, i) => !ok.has(i)), reason: failure?.reason };
}


export type AppModule = "mail" | "calendar" | "contacts";

export interface State {
  backend: Backend;
  ready: boolean;
  needsOnboarding: boolean;
  importOpen: boolean;
  /** Envois programmés en file (liste « Programmés »). */
  scheduled: ScheduledSend[];
  /** Verrouillage de l'application (null tant qu'il n'est pas connu). Verrouillé : seul l'écran de déverrouillage s'affiche. */
  lock: LockStatus | null;
  scheduledOpen: boolean;
  /** Historique encore à rapatrier du serveur, par compte (absent ou 0 : complet). */
  backfill: Readonly<Record<string, number>>;
  accounts: Account[];
  folders: FolderRow[];
  accountFilter: string | null;
  view: View;
  category: Category;
  query: string;
  threads: ThreadSummary[];
  threadsLoading: boolean;
  hasMore: boolean;
  selectedId: number | null;
  /** Sélection multiple (Maj/Cmd/Ctrl+clic) : prend le pas sur `selectedId` dès qu'elle compte 2 conversations ou plus. */
  checked: ReadonlySet<number>;
  /** Point de départ des sélections par plage (Maj+clic). */
  anchorId: number | null;
  /** Conversations archivées en attente de validation (fenêtre d'annulation) : masquées de la liste. */
  hiddenIds: ReadonlySet<number>;
  details: Record<number, ThreadDetail>;
  toasts: Toast[];
  paletteOpen: boolean;
  /** `move` : la palette s'ouvre sur le choix d'un dossier de destination (touche V). */
  paletteMode: PaletteMode;
  settingsTab: SettingsTab | null;
  /** Espace affiché : courrier ou carnet de contacts (l'agenda viendra s'y ajouter). */
  module: AppModule;
  helpOpen: boolean;
  theme: ThemePref;
  colors: ColorsPref;
  density: Density;
  font: FontPref;
  previews: boolean;
  expandThreads: boolean;
  /** Notifications : activées, pause, heures calmes, zone de focus. */
  notify: NotifyPrefs;

  init(): Promise<void>;
  enterDemo(): Promise<void>;
  reload(opts?: { silent?: boolean }): Promise<void>;
  refreshAccounts(): Promise<void>;
  setBackfill(accountId: string, remaining: number): void;
  setImportOpen(open: boolean): void;
  setScheduledOpen(open: boolean): void;
  /** Verrouille tout de suite : le moteur refuse alors toute commande, et les données affichées sont effacées. */
  lockNow(): Promise<void>;
  /** Après un déverrouillage réussi : recharge la boîte. */
  unlocked(): Promise<void>;
  setLockStatus(lock: LockStatus): void;
  refreshScheduled(): Promise<void>;
  loadMore(): Promise<void>;
  setView(v: View): void;
  setAccount(id: string | null): void;
  setCategory(c: Category): void;
  setQuery(q: string): void;
  select(id: number | null): void;
  toggleCheck(id: number): void;
  rangeCheck(id: number): void;
  checkAll(): void;
  clearChecked(): void;
  move(delta: 1 | -1): void;
  toggleRead(ids: Ids): void;
  /** Télécharge le contenu d'un message volumineux puis recharge sa conversation. */
  downloadMessage(messageId: number): Promise<void>;
  toggleStar(ids: Ids): void;
  /** Épingle (en tête de la liste) ou détache ; un lot mixte est épinglé en entier. */
  togglePin(ids: Ids): void;
  /** Pose un rappel (report ou relance) ; `at` en millisecondes. */
  remind(id: number, kind: ReminderKind, at: number): void;
  clearReminder(id: number): void;
  /** Archive, corbeille ou spam, avec fenêtre d'annulation. */
  /** `targetFolderId` : dossier local visé quand `to` vaut « local » (par défaut « Archives »). */
  moveTo(ids: Ids, to: Destination, targetFolderId?: number): void;
  /** Vers un dossier précis : du serveur (même compte que la conversation) ou local. */
  moveToFolder(ids: Ids, folderId: number): void;
  /** Ajoute le libellé (dossier d'un compte Gmail) sans retirer la conversation de là où elle est. */
  addLabel(ids: Ids, folderId: number): void;
  /** Suppression définitive depuis la corbeille ou le spam, après confirmation. */
  deleteForever(ids: Ids): Promise<void>;
  /** Vide la corbeille ou le spam affiché (tous les comptes de la vue), après confirmation. */
  emptyView(): Promise<void>;
  toast(t: Partial<Toast> & { message: string }): void;
  dismissToast(id: number): void;
  setPalette(open: boolean, mode?: PaletteMode): void;
  openSettings(tab: SettingsTab | null): void;
  setModule(module: AppModule): void;
  setHelp(open: boolean): void;
  setTheme(t: ThemePref): void;
  setColors(c: ColorsPref): void;
  setDensity(d: Density): void;
  setFont(f: FontPref): void;
  setPreviews(p: boolean): void;
  setExpandThreads(on: boolean): void;
  setNotify(patch: Partial<NotifyPrefs>): void;
}

let toastSeq = 0;
let searchTimer: ReturnType<typeof setTimeout> | undefined;
let markReadTimer: ReturnType<typeof setTimeout> | undefined;
let toastTimer: ReturnType<typeof setTimeout> | undefined;
let loadSeq = 0; // une réponse tardive d'une ancienne requête ne doit pas écraser la liste actuelle
/** Dossier d'où part une conversation : celui de la vue affichée, à défaut (vues transverses) la boîte de réception. */
function sourceFolder(s: Pick<State, "view" | "folders" | "query">, thread: ThreadSummary) {
  // Résultats de recherche : la conversation vient du dossier où elle se trouve, pas de la vue affichée.
  if (s.query.trim() && thread.folderId !== null) return s.folders.find((f) => f.id === thread.folderId);
  const v = s.view;
  const role = v.kind === "role" ? v.role : "inbox";
  return s.folders.find((f) => (v.kind === "folder" ? f.id === v.folderId : f.accountId === thread.accountId && f.role === role));
}

/** Conversations à déplacer ou copier vers `folder` : IMAP n'agit qu'à l'intérieur d'un compte, celles d'un autre
 *  compte (et celles qui y sont déjà) restent où elles sont. */
function sameAccountMoves(s: Pick<State, "view" | "folders" | "query" | "threads">, ids: Ids, folder: FolderRow) {
  return toIds(ids).flatMap((id) => {
    const thread = s.threads.find((t) => t.id === id);
    const from = thread && thread.accountId === folder.accountId ? sourceFolder(s, thread) : undefined;
    return from && from.id !== folder.id ? [{ id, from: from.id }] : [];
  });
}

/** Vue qui détermine les actions possibles sur ces conversations : en recherche, le dossier de la première. */
export function actionView(s: Pick<State, "view" | "query" | "threads" | "folders">, ids: readonly number[]): View {
  if (!s.query.trim()) return s.view;
  const t = s.threads.find((x) => x.id === ids[0]);
  return (t && placeOf(t, s.folders)) ?? s.view;
}

/** Navigation remise à zéro : état initial et entrée en démo partagent ces valeurs. */
const NAV_RESET = { accountFilter: null, view: { kind: "role", role: "inbox" } as View, category: "all" as Category, query: "", selectedId: null, checked: NO_IDS, anchorId: null as number | null, hiddenIds: new Set<number>() as ReadonlySet<number> };

/** Compte affiché : celui d'une sous-boîte dépliée de la vue unifiée, sinon le compte choisi (`null` : tous). */
export const scopeAccount = (s: Pick<State, "view" | "accountFilter">): string | null => (s.view.kind === "role" && s.view.accountId) || s.accountFilter;

function buildQuery(s: Pick<State, "view" | "accountFilter" | "query" | "category">): ThreadQuery {
  const q: ThreadQuery = { limit: PAGE };
  const account = scopeAccount(s);
  if (account) q.accountId = account;
  // Une recherche couvre tous les dossiers (hors corbeille et spam, sauf `dans:`), quelle que soit la vue affichée.
  if (s.query.trim()) return { ...q, query: s.query.trim() };
  const v = s.view;
  switch (v.kind) {
    case "role": q.role = v.role; break;
    case "starred": q.starredOnly = true; break;
    case "unread": q.role = "inbox"; q.unreadOnly = true; break;
    case "attachments": q.withAttachments = true; break;
    case "reminders": q.remindersOnly = true; break;
    case "folder": q.folderId = v.folderId; break;
  }
  // Boîte intelligente : catégorie calculée par le moteur, dans la boîte de réception seulement.
  if (s.category !== "all" && isInboxView(v)) q.category = s.category;
  return q;
}

/** Conversations affichées : sans celles en cours d'archivage (la catégorie est filtrée par le moteur). */
export function visibleThreads(s: Pick<State, "threads" | "hiddenIds">): ThreadSummary[] {
  return s.threads.filter((t) => !s.hiddenIds.has(t.id));
}

/** Conversations visées par une action : la sélection multiple, à défaut la conversation ouverte. */
export function selectionIds(s: Pick<State, "checked" | "selectedId">): number[] {
  return s.checked.size > 1 ? [...s.checked] : s.selectedId !== null ? [s.selectedId] : [];
}

/** Conversations emportées par un glisser depuis cette ligne : toute la sélection si elle en fait partie. */
export function dragIds(s: Pick<State, "checked">, id: number): number[] {
  return s.checked.size > 1 && s.checked.has(id) ? [...s.checked] : [id];
}

export const useMail = create<State>((set, get) => {
  const patchThread = (id: number, patch: Partial<ThreadSummary>) =>
    set((s) => ({ threads: s.threads.map((t) => (t.id === id ? { ...t, ...patch } : t)) }));
  const patchDetail = (id: number, fn: (d: ThreadDetail) => ThreadDetail) =>
    set((s) => (s.details[id] ? { details: { ...s.details, [id]: fn(s.details[id]) } } : s));
  /** Conversations de la liste correspondant à ces identifiants (une seule passe, pas de `includes` en boucle). */
  const threadsOf = (ids: Ids) => {
    const wanted = new Set(toIds(ids));
    return get().threads.filter((t) => wanted.has(t.id));
  };
  let badge = -1;
  const loadFolders = async () => {
    try {
      const folders = await get().backend.listFolders();
      set({ folders });
      // Pastille sur l'icône : non-lus de toutes les boîtes de réception (appel natif seulement si le total change).
      const unread = folders.reduce((n, f) => n + (f.role === "inbox" ? f.unreadCount : 0), 0);
      if (unread !== badge) {
        badge = unread;
        void get().backend.setBadge(unread).catch(() => { badge = -1; });
      }
    } catch { /* compteurs : non bloquant */ }
  };
  /** Après une action : un seul rafraîchissement des compteurs, même si les actions s'enchaînent. */
  let foldersTimer: ReturnType<typeof setTimeout> | undefined;
  const scheduleFolders = () => {
    clearTimeout(foldersTimer);
    foldersTimer = setTimeout(() => void loadFolders(), 500);
  };
  const setHidden = (ids: number | readonly number[], hidden: boolean) =>
    set((cur) => {
      const h = new Set(cur.hiddenIds);
      for (const id of toIds(ids)) { if (hidden) h.add(id); else h.delete(id); }
      return { hiddenIds: h };
    });
  /** Retire de la liste des conversations déplacées ou supprimées côté serveur, puis rafraîchit les compteurs. */
  const dropThreads = (ids: readonly number[]) => {
    const gone = new Set(ids);
    set((cur) => ({ threads: cur.threads.filter((t) => !gone.has(t.id)) }));
    scheduleFolders();
  };
  /** Masque ces conversations ; si la conversation ouverte en fait partie, la suivante prend sa place (l'écran ne se vide jamais). */
  const hideAndAdvance = (ids: readonly number[]) => {
    const s = get();
    const gone = new Set(ids);
    const list = visibleThreads(s);
    const rest = list.filter((t) => !gone.has(t.id));
    const next = rest[Math.min(list.findIndex((t) => gone.has(t.id)), rest.length - 1)];
    setHidden(ids, true);
    if (s.selectedId !== null && gone.has(s.selectedId)) get().select(next?.id ?? null);
    else if (s.checked.size > 0) get().clearChecked();
  };
  const fail = (message: string, e: unknown) => get().toast({ message: `${message} — ${String(e)}`, tone: "error", duration: 6000 });
  /** Déplacement d'un lot : masqué aussitôt, exécuté tout de suite, remis en place en cas d'échec. */
  type Move = { id: number; from: number };
  /** `keep` : les conversations restent où elles sont (copie, libellé) : rien à masquer ni à retirer de la liste. */
  const runMoves = (moves: Move[], texts: MoveTexts, run: (m: Move) => Promise<unknown>, keep = false) => {
    if (moves.length === 0) return get().toast({ message: texts.already });
    if (!keep) hideAndAdvance(moves.map((m) => m.id));
    void settleBatch(moves, run).then(({ done, failed, reason }) => {
      if (!keep) setHidden(failed.map((m) => m.id), false);
      if (done.length > 0) {
        if (!keep) dropThreads(done.map((m) => m.id));
        get().toast({ message: done.length === 1 ? texts.done : texts.doneMany(done.length) });
      }
      if (failed.length > 0) fail(texts.failed, reason);
    });
  };

  /** Rechargement : une conversation inchangée garde son objet (les lignes mémoïsées ne se redessinent pas) ; rien de
   *  changé du tout : le même tableau. */
  const keepUnchanged = (prev: ThreadSummary[], rows: ThreadSummary[]) => {
    const byId = new Map(prev.map((t) => [t.id, t]));
    const merged = rows.map((r) => {
      const old = byId.get(r.id);
      return old && shallow(old, r) ? old : r;
    });
    return merged.length === prev.length && merged.every((t, i) => t === prev[i]) ? prev : merged;
  };

  async function fetchThreads(reset: boolean, silent = false) {
    const seq = ++loadSeq;
    const s = get();
    if (!silent) set({ threadsLoading: true });
    try {
      const rows = await s.backend.listThreads({ ...buildQuery(s), offset: reset ? 0 : s.threads.length });
      if (seq !== loadSeq) return;
      set((cur) => {
        const threads = reset ? keepUnchanged(cur.threads, rows) : [...cur.threads, ...rows];
        // Une conversation disparue (synchro, autre appareil) ne reste pas sélectionnée à l'insu de l'utilisateur.
        const alive = new Set(threads.map((t) => t.id));
        const checked = new Set([...cur.checked].filter((id) => alive.has(id)));
        return { threads, hasMore: rows.length === PAGE, threadsLoading: false, ...(checked.size !== cur.checked.size && { checked: checked.size > 1 ? checked : NO_IDS }) };
      });
    } catch (e) {
      if (seq !== loadSeq) return;
      set({ threadsLoading: false });
      fail(tr("errors:load"), e);
    }
  }

  /** Une sélection d'une seule conversation n'en est pas une : c'est la conversation ouverte. */
  const setChecked = (ids: Set<number>, anchor: number | null) => {
    if (ids.size === 1) return get().select([...ids][0]);
    clearTimeout(markReadTimer);
    set((cur) => ({ checked: ids, anchorId: anchor ?? cur.anchorId }));
  };

  const selectFirst = () => get().select(visibleThreads(get())[0]?.id ?? null);

  /** Après un changement de vue/filtre : recharge la liste et reprend la sélection sur le premier élément. */
  const refetchAndSelect = async () => {
    await fetchThreads(true);
    selectFirst();
  };

  /** Affichage optimiste : l'état est déjà modifié ; si le serveur refuse, `revert` le rétablit et l'erreur s'affiche. */
  const optimistic = (call: Promise<unknown>, revert: () => void, label = tr("errors:action"), onOk?: () => void) =>
    call.then(() => { onOk?.(); scheduleFolders(); }, (e) => { revert(); fail(label, e); });

  return {
    backend: demoBackend,
    ready: false,
    needsOnboarding: false,
    importOpen: false,
    scheduled: [],
    lock: null,
    scheduledOpen: false,
    backfill: {},
    accounts: [],
    folders: [],
    ...NAV_RESET,
    threads: [],
    threadsLoading: true,
    hasMore: false,
    details: {},
    toasts: [],
    paletteOpen: false,
    paletteMode: "commands",
    settingsTab: null,
    module: "mail",
    helpOpen: false,
    theme: parseTheme(pref.get("theme", "system")),
    colors: parseColors(pref.get("colors", "system")),
    density: pref.get<Density>("density", "comfortable"),
    font: savedFont(),
    previews: pref.get("previews", "on") === "on",
    expandThreads: pref.get("expandThreads", "on") === "on",
    notify: loadNotifyPrefs(),

    async init() {
      if (!isTauri()) return get().enterDemo(); // aperçu navigateur : boîte de démonstration
      set({ backend: tauriBackend });
      try {
        // Le verrouillage d'abord : verrouillé, le moteur refuserait tout le reste.
        const lock = await tauriBackend.lockStatus();
        set({ lock });
        if (lock.locked) return void set({ ready: true, threadsLoading: false });
        const accounts = await tauriBackend.listAccounts();
        set({ accounts, needsOnboarding: accounts.length === 0, ready: true });
        if (accounts.length) {
          await loadFolders();
          await refetchAndSelect();
          void get().refreshScheduled();
        } else {
          set({ threadsLoading: false });
        }
      } catch (e) {
        set({ ready: true, threadsLoading: false });
        fail(tr("errors:start"), e);
      }
    },

    async enterDemo() {
      set({ backend: demoBackend, needsOnboarding: false, threads: [], details: {}, ...NAV_RESET });
      const accounts = await demoBackend.listAccounts();
      set({ accounts, ready: true });
      await loadFolders();
      await refetchAndSelect();
    },

    async reload(opts) {
      const b = get().backend;
      try {
        const accounts = await b.listAccounts();
        set({ accounts, needsOnboarding: b.can.manageAccounts && accounts.length === 0 });
      } catch { /* conservé */ }
      await loadFolders();
      await fetchThreads(true, opts?.silent);
    },

    setImportOpen: (importOpen) => set({ importOpen }),
    setLockStatus: (lock) => set({ lock }),
    async lockNow() {
      await get().backend.lockNow();
      // On efface ce qui est affiché : l'écran de verrouillage ne doit rien laisser derrière lui en mémoire.
      set({ lock: { ...get().lock!, locked: true }, accounts: [], folders: [], threads: [], details: {}, scheduled: [], settingsTab: null, paletteOpen: false, ...NAV_RESET });
    },
    async unlocked() {
      set({ lock: await get().backend.lockStatus(), threadsLoading: true });
      // Démarrage, pas une permission : on relance le mode en cours (voir `Backend.demo`).
      await (get().backend.demo ? get().enterDemo() : get().init());
    },
    setScheduledOpen: (scheduledOpen) => set({ scheduledOpen }),
    async refreshScheduled() {
      try { set({ scheduled: await get().backend.listScheduled() }); } catch { /* conservé */ }
    },

    setBackfill(accountId, remaining) {
      set((s) => (s.backfill[accountId] === remaining ? s : { backfill: { ...s.backfill, [accountId]: remaining } }));
    },

    async refreshAccounts() {
      try { set({ accounts: await get().backend.listAccounts() }); } catch { /* conservé */ }
    },

    async loadMore() {
      const s = get();
      if (s.hasMore && !s.threadsLoading) await fetchThreads(false, true);
    },

    setView(view) {
      // Une sous-boîte d'un compte appartient à la vue unifiée (voir `setAccount`).
      const unified = view.kind === "role" && view.accountId ? { accountFilter: null } : {};
      set({ view, ...unified, category: "all", query: "", selectedId: null });
      void refetchAndSelect();
    },
    setAccount(accountFilter) {
      const v = get().view;
      // Une sous-boîte d'un compte n'a de sens que dans la vue unifiée : on garde la boîte, pour le compte choisi.
      set(v.kind === "role" && v.accountId ? { accountFilter, view: { kind: "role", role: v.role } } : { accountFilter });
      void refetchAndSelect();
    },
    setCategory(category) {
      set({ category });
      void refetchAndSelect();
    },
    setQuery(query) {
      set({ query, threadsLoading: true });
      clearTimeout(searchTimer);
      searchTimer = setTimeout(() => void refetchAndSelect(), 180);
    },

    select(id) {
      clearTimeout(markReadTimer);
      set({ selectedId: id, anchorId: id, checked: NO_IDS });
      if (id === null) return;
      const s = get();
      // Ouvrir une conversation revenue (rappel échu) l'acquitte.
      if (s.threads.find((t) => t.id === id)?.reminderFired) get().clearReminder(id);
      if (!s.details[id]) {
        s.backend.getThread(id).then(
          (d) => set((cur) => ({ details: { ...cur.details, [id]: d } })),
          (e) => fail(tr("errors:unreadable"), e),
        );
      }
      // Lue après un court instant d'affichage : parcourir la liste (J/K) ne marque rien comme lu.
      markReadTimer = setTimeout(() => {
        const t = get().threads.find((x) => x.id === id);
        if (t && t.unreadCount > 0 && get().selectedId === id) get().toggleRead(id);
      }, 900);
    },

    /** Cmd/Ctrl+clic : ajoute ou retire une conversation (la conversation ouverte en fait partie d'office). */
    toggleCheck(id) {
      const s = get();
      const next = new Set(s.checked.size > 0 ? s.checked : s.selectedId !== null ? [s.selectedId] : []);
      if (!next.delete(id)) next.add(id);
      setChecked(next, id);
    },

    /** Maj+clic : toutes les conversations entre le point de départ et celle-ci. */
    rangeCheck(id) {
      const s = get();
      const list = visibleThreads(s);
      const from = list.findIndex((t) => t.id === (s.anchorId ?? s.selectedId));
      const to = list.findIndex((t) => t.id === id);
      if (to < 0) return;
      const [lo, hi] = from < 0 ? [to, to] : [Math.min(from, to), Math.max(from, to)];
      setChecked(new Set(list.slice(lo, hi + 1).map((t) => t.id)), s.anchorId ?? s.selectedId);
    },

    checkAll() {
      setChecked(new Set(visibleThreads(get()).map((t) => t.id)), null);
    },

    clearChecked() {
      const id = get().selectedId;
      if (get().checked.size > 0) set({ checked: NO_IDS, anchorId: id });
    },

    move(delta) {
      const s = get();
      const list = visibleThreads(s);
      if (list.length === 0) return;
      const i = list.findIndex((t) => t.id === s.selectedId);
      const next = list[Math.min(list.length - 1, Math.max(0, i < 0 ? 0 : i + delta))];
      if (next) s.select(next.id);
    },

    async downloadMessage(messageId) {
      const s = get();
      const threadId = Object.values(s.details).find((d) => d.messages.some((m) => m.id === messageId))?.id;
      try {
        await s.backend.downloadMessage(messageId);
        if (threadId !== undefined) {
          const d = await s.backend.getThread(threadId);
          set((cur) => ({ details: { ...cur.details, [threadId]: d } }));
        }
      } catch (e) {
        fail(tr("reader:downloadFailed"), e);
      }
    },

    toggleRead(ids) {
      const list = threadsOf(ids);
      const read = list.some((t) => t.unreadCount > 0); // un lot mixte devient lu ; sinon non lu
      for (const t of list.filter((t) => (t.unreadCount > 0) === read)) {
        const prev = t.unreadCount;
        patchThread(t.id, { unreadCount: read ? 0 : 1 });
        patchDetail(t.id, (d) => ({ ...d, messages: d.messages.map((m, i, a) => ({ ...m, isRead: read ? true : i < a.length - 1 })) }));
        void optimistic(get().backend.setRead(t.id, read), () => patchThread(t.id, { unreadCount: prev }));
      }
    },

    remind(id, kind, at) {
      const prev = get().threads.find((t) => t.id === id);
      if (!prev) return;
      const due = Math.floor(at / 1000);
      // Un report fait sortir la conversation des listes (sauf « Rappels », où elle reste).
      if (kind === "snooze" && get().view.kind !== "reminders") dropThreads([id]);
      else patchThread(id, { reminderKind: kind, reminderDue: due, reminderFired: null });
      void optimistic(get().backend.setReminder(id, kind, due), () => void get().reload({ silent: true }), tr("errors:reminder"));
    },

    clearReminder(id) {
      const t = get().threads.find((x) => x.id === id);
      if (!t?.reminderKind) return;
      if (get().view.kind === "reminders") dropThreads([id]);
      else patchThread(id, { reminderKind: null, reminderDue: null, reminderFired: null });
      void optimistic(get().backend.clearReminder(id), () => void get().reload({ silent: true }), tr("errors:reminder"));
    },

    toggleStar(ids) {
      const list = threadsOf(ids);
      const starred = list.some((t) => !t.isStarred); // un lot mixte est suivi en entier ; sinon on ne suit plus
      for (const t of list.filter((t) => t.isStarred !== starred)) {
        patchThread(t.id, { isStarred: starred });
        patchDetail(t.id, (d) => ({ ...d, isStarred: starred }));
        void optimistic(get().backend.setStarred(t.id, starred), () => patchThread(t.id, { isStarred: !starred }), tr("errors:action"), () => {
          // Dans la vue « Suivis », retirer l'étoile fait sortir la conversation de la liste.
          if (!starred && get().view.kind === "starred") get().select(visibleThreads(get()).find((x) => x.id !== t.id && x.isStarred)?.id ?? null);
        });
      }
    },

    togglePin(ids) {
      const pinned = threadsOf(ids).some((t) => !t.isPinned);
      const changed = new Set(threadsOf(ids).filter((t) => t.isPinned !== pinned).map((t) => t.id));
      if (changed.size === 0) return;
      const patch = (isPinned: boolean) => set((s) => ({ threads: s.threads.map((t) => (changed.has(t.id) ? { ...t, isPinned } : t)) }));
      patch(pinned);
      // Un seul appel pour le lot ; l'ordre de la liste change (épinglées en tête, peut-être hors de la page chargée) : relue une fois.
      void optimistic(get().backend.setPinned([...changed], pinned), () => patch(!pinned), tr("errors:action"), () => void get().reload({ silent: true }));
    },

    moveTo(ids, to, targetFolderId) {
      const s = get();
      const dest = DESTINATIONS[to];
      // Archivage local : dossier visé (par défaut le premier dossier local, « Archives »).
      const target = to === "local" ? (targetFolderId ?? s.folders.find((f) => f.accountId === LOCAL_ACCOUNT)?.id) : undefined;
      if (to === "local" && target === undefined) return s.toast({ message: dest.failed, tone: "error" });
      const moves = toIds(ids).flatMap((id) => {
        const thread = s.threads.find((t) => t.id === id);
        const from = thread && sourceFolder(s, thread);
        if (!thread || !from) return [];
        // Une conversation locale n'a pas de serveur : elle ne va que vers un autre dossier local.
        if (thread.accountId === LOCAL_ACCOUNT && to !== "local") return [];
        return (to === "local" ? from.id !== target : from.role !== to) ? [{ id, from: from.id }] : [];
      });
      // Exécuté aussitôt (comme Gmail ou Apple Mail). Archivage local : copie vérifiée, puis suppression sur le serveur.
      runMoves(moves, dest, to === "local" ? (m) => get().backend.archiveLocal(m.id, m.from, target!) : (m) => get().backend.moveThread(m.id, m.from, to));
    },

    moveToFolder(ids, folderId) {
      const s = get();
      const folder = s.folders.find((f) => f.id === folderId);
      if (!folder) return;
      if (folder.accountId === LOCAL_ACCOUNT) return s.moveTo(ids, "local", folderId);
      runMoves(sameAccountMoves(s, ids, folder), folderMove(folder.name), (m) => get().backend.moveThreadToFolder(m.id, m.from, folderId));
    },

    addLabel(ids, folderId) {
      const s = get();
      const folder = s.folders.find((f) => f.id === folderId);
      if (!folder) return;
      // La conversation reste affichée ; la copie apparaît dans le libellé à la synchro.
      runMoves(sameAccountMoves(s, ids, folder), labelAdd(folder.name), (m) => get().backend.copyThreadToFolder(m.id, m.from, folderId), true);
    },

    async deleteForever(ids) {
      if (!toIds(ids).some((id) => isPurgeView(actionView(get(), [id])))) return;
      const count = (list: readonly number[]) => list.filter((id) => get().threads.some((t) => t.id === id)).length;
      const n = count(toIds(ids));
      if (n === 0) return;
      const what = tr("store:thisConversation", { count: n });
      const local = get().threads.some((t) => toIds(ids).includes(t.id) && t.accountId === LOCAL_ACCOUNT);
      const warning = local ? tr("store:irreversibleLocal") : tr("store:irreversible");
      if (!(await get().backend.confirm(tr("store:deleteConfirm", { what, warning }), tr("store:delete")))) return;
      // L'état a pu changer pendant la boîte de dialogue : on repart de l'état courant.
      const s = get();
      const deletes = toIds(ids).flatMap((id) => {
        const thread = s.threads.find((t) => t.id === id);
        const from = thread && sourceFolder(s, thread);
        return from && isPurgeView(actionView(s, [id])) ? [{ id, from: from.id }] : [];
      });
      if (deletes.length === 0) return;
      hideAndAdvance(deletes.map((d) => d.id));
      const { done, failed, reason } = await settleBatch(deletes, (d) => get().backend.deleteThread(d.id, d.from));
      setHidden(failed.map((d) => d.id), false);
      if (done.length > 0) {
        dropThreads(done.map((d) => d.id));
        get().toast({ message: tr("store:deleted", { count: done.length }) });
      }
      if (failed.length > 0) fail(tr("errors:delete"), reason);
    },

    async emptyView() {
      const s = get();
      const view = s.view;
      if (!isEmptiableView(view)) return;
      const account = scopeAccount(s);
      const folders = s.folders.filter((f) => f.role === view.role && (!account || f.accountId === account));
      const what = view.role === "trash" ? tr("store:theTrash") : tr("store:theSpam");
      if (folders.length === 0 || !(await s.backend.confirm(tr("store:emptyConfirm", { what }), tr("store:empty")))) return;
      try {
        for (const f of folders) await s.backend.emptyFolder(f.id);
        get().toast({ message: view.role === "trash" ? tr("store:trashEmptied") : tr("store:spamEmptied") });
      } catch (e) {
        fail(tr("errors:empty"), e);
      } finally {
        void get().reload({ silent: true }); // même en cas d'échec : des dossiers ont pu être vidés avant l'erreur
      }
    },

    toast(t) {
      const id = ++toastSeq;
      const toast: Toast = { id, tone: "default", duration: 3200, ...t };
      // Un seul toast à la fois : le dernier remplace le précédent (pas d'empilement bruyant).
      set({ toasts: [toast] });
      clearTimeout(toastTimer);
      toastTimer = setTimeout(() => get().dismissToast(id), toast.duration);
    },
    dismissToast(id) {
      set((s) => ({ toasts: s.toasts.filter((t) => t.id !== id) }));
    },

    setPalette: (paletteOpen, paletteMode = "commands") => set({ paletteOpen, paletteMode }),
    openSettings: (settingsTab) => set({ settingsTab }),
    setModule: (module) => set({ module }),
    setHelp: (helpOpen) => set({ helpOpen }),
    setTheme(theme) {
      pref.set("theme", theme);
      set({ theme });
      renderAppearance(get());
    },
    setColors(colors) {
      pref.set("colors", colors);
      set({ colors });
      renderAppearance(get());
    },
    setDensity(density) {
      pref.set("density", density);
      set({ density });
    },
    setFont(font) {
      pref.set("font", font);
      set({ font });
      void applyFont(font);
    },
    setPreviews(previews) {
      pref.set("previews", previews ? "on" : "off");
      set({ previews });
    },
    setExpandThreads(expandThreads) {
      pref.set("expandThreads", expandThreads ? "on" : "off");
      set({ expandThreads });
    },
    setNotify(patch) {
      const notify = { ...get().notify, ...patch };
      saveNotifyPrefs(notify);
      set({ notify });
    },
  };
});
