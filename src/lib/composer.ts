import { create } from "zustand";
import { attachmentError, draftFrom, forgotAttachment, draftFromQueued, draftFromServer, emptyDraft, knownAlias, isBlank, readAsBase64, toOutgoing, type ComposeMode, type Draft, type Recipient } from "./compose";
import { scheduledAt } from "./format";
import { pref } from "./pref";
import { scopeAccount, useMail, type State } from "./store";
import { BackendError } from "./backendError";
import { t } from "./i18n";

/** Fenêtre d'annulation de l'envoi : rien ne part tant qu'elle n'est pas écoulée (comme l'archivage). */
const UNDO_MS = 5000;
const SAVED_KEY = "envelope.draft";
/** Délai après la dernière modification avant d'enregistrer le brouillon sur le serveur. */
export const SAVE_DELAY_MS = 5000;

export const serverDraftsEnabled = () => pref.get("serverDrafts", "on") === "on";
export const setServerDrafts = (on: boolean) => pref.set("serverDrafts", on ? "on" : "off");

/** Réglage « Envoyer les nouveaux messages depuis » : un compte, ou `""` (le compte de la boîte affichée). */
export const composeFrom = () => pref.get<string>("composeFrom", "");
export const setComposeFrom = (accountId: string) => pref.set("composeFrom", accountId);

/** Compte d'un nouveau message : celui du réglage, sinon celui de la boîte affichée, sinon le premier (comme Mail). */
export function newMessageAccount(s: Pick<State, "accounts" | "view" | "accountFilter">): string | undefined {
  const known = (id: string | null): id is string => id !== null && s.accounts.some((a) => a.id === id);
  const chosen = composeFrom();
  if (known(chosen)) return chosen;
  const shown = scopeAccount(s);
  return known(shown) ? shown : s.accounts[0]?.id;
}

/** Forme écrite dans le stockage local : les pièces jointes (volumineuses) n'y sont pas, seuls leurs noms sont gardés. */
const toSaved = (d: Draft): Draft => ({ ...d, attachments: [], lostAttachments: d.attachments.map((a) => a.name), pgpPassphrase: undefined, pgpAskPassphrase: undefined });

const readSaved = (): Draft | null => {
  try {
    const raw = localStorage.getItem(SAVED_KEY);
    if (!raw) return null;
    const d = JSON.parse(raw) as Draft;
    // Un brouillon d'avant l'éditeur riche (texte dans `body`, sans identifiant ni `html`) est abandonné.
    return d.id && typeof d.html === "string" ? { ...d, attachments: [] } : null;
  } catch { return null; }
};
const writeSaved = (d: Draft | null) => {
  try {
    if (d) localStorage.setItem(SAVED_KEY, JSON.stringify(toSaved(d))); else localStorage.removeItem(SAVED_KEY);
  } catch { /* stockage indisponible : le brouillon reste en mémoire */ }
};

/** État de l'enregistrement du brouillon ouvert sur le serveur. */
export type DraftSync = "idle" | "saving" | "saved" | "error";

interface ComposerState {
  /** Brouillon ouvert dans le panneau (null : panneau fermé). */
  draft: Draft | null;
  syncState: DraftSync;
  /** Rouvre le brouillon d'une conversation du dossier Brouillons. */
  openDraft(threadId: number): Promise<void>;
  /** Dernier brouillon fermé sans être envoyé (un seul emplacement, conservé localement). */
  saved: Draft | null;
  /** Nouveau message ; `to` : destinataires déjà connus (fiche de contact, groupe). */
  compose(to?: Recipient[]): void;
  respond(mode: Exclude<ComposeMode, "new">): void;
  update(patch: Partial<Draft>): void;
  attach(files: File[]): Promise<void>;
  detach(id: string): void;
  resume(): void;
  /** Ferme le panneau en conservant le brouillon s'il n'est pas vide. */
  close(): void;
  discard(): void;
  /** `force` : envoyer malgré le rappel de pièce jointe oubliée. */
  send(force?: boolean): void;
  /** Programme l'envoi à `at` (ms) : le message part tout seul, application ouverte. */
  schedule(at: number, force?: boolean): Promise<void>;
  /** Retire un envoi programmé de la file et le rouvre dans le panneau. */
  editScheduled(id: number, accountId: string): Promise<void>;
  /** Annule l'envoi en cours ; faux s'il n'y en a pas. */
  undoSend(): boolean;
}

/** Le moteur a refusé la phrase secrète de la clé de signature (ou le mot de passe du certificat S/MIME), absente ou
 *  fausse : on rouvre le brouillon avec le champ. */
const passphraseRefused = (e: unknown) => e instanceof BackendError && (e.wire.code === "pgp.passphrase_required" || e.wire.code === "smime.password_required");
/** Le même brouillon, avec le champ de la phrase secrète affiché et vide. */
const askingPassphrase = (d: Draft): Draft => ({ ...d, pgpAskPassphrase: true, pgpPassphrase: undefined });

/** Annule l'envoi en attente (sa minuterie) et rouvre le brouillon. */
let pendingSend: { cancel: () => void } | null = null;

// ───────────── Brouillons sur le serveur ─────────────

/** Brouillons présents sur le serveur : identifiant → compte (pour les supprimer au bon endroit). */
const onServer = new Map<string, string>();
/** Dernière version enregistrée de chaque brouillon : rien n'est renvoyé s'il n'a pas changé. */
const lastSig = new Map<string, string>();
/** Brouillons abandonnés pendant qu'un enregistrement était en cours : supprimés dès qu'il se termine. */
const discarded = new Set<string>();
let saveTimer: ReturnType<typeof setTimeout> | undefined;
let saving = false;
let waiting: Draft | null = null;

/** Contrôles avant tout envoi : destinataire présent, pièce jointe annoncée mais absente (`proceed` relance l'envoi sans ce rappel). */
function checkBeforeSend(draft: Draft, force: boolean, proceed: () => void): boolean {
  if (!draft.to.length) {
    useMail.getState().toast({ message: t("composer:needRecipient"), tone: "error" });
    return false;
  }
  if (!force && forgotAttachment(draft)) {
    useMail.getState().toast({ message: t("composer:forgotAttachment"), tone: "error", actionLabel: t("composer:sendAnyway"), onAction: proceed, duration: 8000 });
    return false;
  }
  return true;
}

/** Message à envoyer ou enregistrer : un alias supprimé depuis n'est plus utilisé comme expéditeur. */
const outgoing = (d: Draft) => {
  const account = useMail.getState().accounts.find((a) => a.id === d.accountId);
  return toOutgoing({ ...d, fromEmail: knownAlias(account, d.fromEmail) });
};

const signature = (d: Draft) => JSON.stringify([d.accountId, d.fromEmail, d.to, d.cc, d.bcc, d.subject, d.html, d.attachments.map((a) => a.id)]);

function deleteFromServer(id: string) {
  const account = onServer.get(id);
  onServer.delete(id);
  lastSig.delete(id);
  if (account) void useMail.getState().backend.deleteDraft(account, id).catch(() => {});
}

/** Enregistre `draft` sur le serveur : une seule opération à la fois, la dernière version demandée gagne. */
async function saveToServer(draft: Draft) {
  const backend = useMail.getState().backend;
  const sig = signature(draft);
  if (!serverDraftsEnabled() || !backend.can.serverDrafts || isBlank(draft) || lastSig.get(draft.id) === sig) return;
  if (saving) {
    waiting = draft;
    return;
  }
  saving = true;
  useComposer.setState({ syncState: "saving" });
  try {
    await backend.saveDraft(draft.accountId, outgoing(draft));
    onServer.set(draft.id, draft.accountId);
    lastSig.set(draft.id, sig);
    useComposer.setState({ syncState: "saved" });
    if (discarded.delete(draft.id)) deleteFromServer(draft.id);
  } catch {
    useComposer.setState({ syncState: "error" });
  } finally {
    saving = false;
    const next = waiting;
    waiting = null;
    if (next) void saveToServer(next);
  }
}

export const useComposer = create<ComposerState>((set, get) => {
  const toast = (message: string, tone: "default" | "error" = "default", duration?: number) => useMail.getState().toast({ message, tone, duration });
  /** Ouvre `draft` ; un brouillon déjà en cours n'est jamais écrasé, il est mis de côté. */
  const open = (draft: Draft) => {
    const cur = get().draft;
    const saved = cur && !isBlank(cur) ? cur : get().saved;
    writeSaved(saved);
    set({ draft, saved });
  };

  return {
    draft: null,
    syncState: "idle",
    saved: readSaved(),

    compose(to = []) {
      const s = useMail.getState();
      const accountId = newMessageAccount(s);
      if (!accountId) return toast(t("composer:addAccountFirst"), "error");
      open({ ...emptyDraft(accountId, s.accounts.find((a) => a.id === accountId)?.signature), to });
    },

    respond(mode) {
      const { selectedId, details, accounts } = useMail.getState();
      const thread = selectedId === null ? undefined : details[selectedId];
      const account = accounts.find((a) => a.id === thread?.accountId);
      if (!thread || !account || !thread.messages.length) return toast(t("composer:openToReply"));
      open(draftFrom(mode, thread, account));
    },

    update(patch) {
      const cur = get().draft;
      // Changer de compte expéditeur : le brouillon quitte le serveur de l'ancien compte (le suivant l'enregistrera ailleurs).
      if (cur && patch.accountId && patch.accountId !== cur.accountId) deleteFromServer(cur.id);
      set((s) => (s.draft ? { draft: { ...s.draft, ...patch } } : s));
    },

    async openDraft(threadId) {
      try {
        const data = await useMail.getState().backend.openDraft(threadId);
        const account = useMail.getState().accounts.find((a) => a.id === data.accountId);
        const draft = { ...draftFromServer(data), fromEmail: knownAlias(account, data.fromEmail) };
        onServer.set(draft.id, draft.accountId);
        lastSig.set(draft.id, signature(draft)); // tel que sur le serveur : pas de nouvel enregistrement tant que rien ne change
        discarded.delete(draft.id);
        open(draft);
        set({ syncState: "idle" });
      } catch (e) {
        toast(t("composer:openDraftFailed", { error: String(e) }), "error", 6000);
      }
    },

    async attach(files) {
      const d = get().draft;
      if (!d || !files.length) return;
      const error = attachmentError(d.attachments, files);
      if (error) return toast(error, "error", 5000);
      try {
        // Lecture fichier par fichier : un seul contenu en transit à la fois, les pastilles apparaissent au fur et à mesure.
        for (const f of files) {
          const added = { id: crypto.randomUUID(), name: f.name, mimeType: f.type || "application/octet-stream", size: f.size, dataBase64: await readAsBase64(f) };
          // Le panneau a pu changer pendant la lecture : on rattache au brouillon d'origine seulement.
          if (get().draft?.id !== d.id) return;
          set((cur) => (cur.draft ? { draft: { ...cur.draft, attachments: [...cur.draft.attachments, added] } } : cur));
        }
      } catch (e) {
        toast(t("composer:attachFailed", { error: String(e) }), "error");
      }
    },

    detach: (id) => set((s) => (s.draft ? { draft: { ...s.draft, attachments: s.draft.attachments.filter((a) => a.id !== id) } } : s)),

    resume() {
      const saved = get().saved;
      if (!saved) return;
      set({ saved: null });
      writeSaved(null);
      open({ ...saved, lostAttachments: undefined });
      if (saved.lostAttachments?.length) toast(t("composer:reattach", { names: saved.lostAttachments.join(", ") }), "default", 6000);
    },

    close() {
      const d = get().draft;
      if (!d) return;
      if (isBlank(d)) {
        deleteFromServer(d.id); // tout a été effacé : plus rien à garder sur le serveur
        return set({ draft: null });
      }
      clearTimeout(saveTimer);
      void saveToServer(d); // version finale sur le serveur ; la copie locale reste le tampon hors ligne
      writeSaved(d);
      set({ draft: null, saved: d });
      useMail.getState().toast({ message: t("composer:draftKept"), actionLabel: t("composer:resume"), onAction: () => get().resume(), duration: 4000 });
    },

    discard() {
      const d = get().draft;
      set({ draft: null });
      if (!d) return;
      if (saving) discarded.add(d.id); // un enregistrement est en cours : on supprimera à sa fin
      deleteFromServer(d.id);
    },

    send(force = false) {
      const draft = get().draft;
      if (!draft) return;
      if (!checkBeforeSend(draft, force, () => get().send(true))) return;
      set({ draft: null });
      const timer = setTimeout(async () => {
        pendingSend = null;
        try {
          const outcome = await useMail.getState().backend.sendEmail(draft.accountId, outgoing(draft), draft.pgpPassphrase);
          onServer.delete(draft.id); // le serveur retire le brouillon de lui-même après un envoi réussi
          lastSig.delete(draft.id);
          if (outcome === "queued") {
            void useMail.getState().refreshScheduled();
            toast(t("composer:queued"), "default", 6000);
          } else toast(t("composer:sent")); // la copie dans « Envoyés » se fait en arrière-plan : elle est mise en file côté moteur (reprise automatique) ; seuls `sent-copy:failed` et `sent-copy:local` arrivent ici
        } catch (e) {
          // Rien n'est perdu : le message revient dans le panneau (avec le champ de la phrase secrète si c'est elle).
          open(passphraseRefused(e) ? askingPassphrase(draft) : draft);
          toast(t("composer:sendFailed", { error: String(e) }), "error", 7000);
        }
      }, UNDO_MS);
      pendingSend = { cancel: () => { clearTimeout(timer); open(draft); } };
      useMail.getState().toast({ message: t("composer:sending"), actionLabel: t("common:cancel"), onAction: () => get().undoSend(), duration: UNDO_MS, countdown: true });
    },

    async schedule(at, force = false) {
      const draft = get().draft;
      if (!draft) return;
      if (!checkBeforeSend(draft, force, () => void get().schedule(at, true))) return;
      let id: number;
      try {
        id = await useMail.getState().backend.scheduleSend(draft.accountId, outgoing(draft), Math.floor(at / 1000), draft.pgpPassphrase);
      } catch (e) {
        if (passphraseRefused(e)) set({ draft: askingPassphrase(draft) });
        return toast(t("composer:scheduleFailed", { error: String(e) }), "error", 7000);
      }
      clearTimeout(saveTimer);
      set({ draft: null });
      onServer.delete(draft.id); // le brouillon du serveur est retiré à l'envoi, comme pour un envoi immédiat
      lastSig.delete(draft.id);
      void useMail.getState().refreshScheduled();
      useMail.getState().toast({ message: t("composer:scheduledAt", { when: scheduledAt(at) }), actionLabel: t("common:cancel"), onAction: () => void get().editScheduled(id, draft.accountId), duration: 6000 });
    },

    async editScheduled(id, accountId) {
      try {
        const m = await useMail.getState().backend.cancelScheduled(id);
        const account = useMail.getState().accounts.find((a) => a.id === accountId);
        open({ ...draftFromQueued(accountId, m), fromEmail: knownAlias(account, m.fromEmail) });
        void useMail.getState().refreshScheduled();
      } catch (e) {
        toast(t("composer:editFailed", { error: String(e) }), "error", 6000);
      }
    },

    undoSend() {
      if (!pendingSend) return false;
      pendingSend.cancel();
      pendingSend = null;
      toast(t("composer:sendCancelled"), "default", 2200);
      return true;
    },
  };
});

// Chaque modification du brouillon ouvert relance un délai ; il part sur le serveur quand on s'arrête d'écrire.
useComposer.subscribe((state, prev) => {
  if (!state.draft) return clearTimeout(saveTimer);
  if (state.draft === prev.draft) return; // changement d'état d'enregistrement seulement
  clearTimeout(saveTimer);
  const id = state.draft.id;
  saveTimer = setTimeout(() => {
    const cur = useComposer.getState().draft;
    if (cur?.id === id) void saveToServer(cur);
  }, SAVE_DELAY_MS);
});
