import { Channel, convertFileSrc, invoke as tauriInvoke } from "@tauri-apps/api/core";
import { toBackendError } from "./backendError";
import { i18next, t } from "./i18n";

/** Appel IPC : une erreur du moteur est levée en `BackendError`, dont le texte est traduit dans la langue active. */
const invoke = <T>(command: string, args?: Record<string, unknown>): Promise<T> => tauriInvoke<T>(command, args).catch((e: unknown) => { throw toBackendError(e); });
import { ask } from "@tauri-apps/plugin-dialog";
import type { ServerDestination } from "./views";

/** Types de l'API : générés depuis les structures Rust (ts-rs, `cargo test` les écrit dans `bindings/` ; le test de CI
 *  échoue si le dépôt n'est pas à jour). Seuls les alias de confort sont écrits ici. */
export type { Account } from "./bindings/Account";
export type { Addr } from "./bindings/Addr";
export type { AuthFail } from "./bindings/AuthFail";
export type { DetailAttachment } from "./bindings/DetailAttachment";
export type { DetailMessage } from "./bindings/DetailMessage";
export type { Detected } from "./bindings/Detected";
export type { DiskEncryption } from "./bindings/DiskEncryption";
export type { DraftData } from "./bindings/DraftData";
export type { ExportFormat } from "./bindings/ExportFormat";
export type { ExportReport } from "./bindings/ExportReport";
export type { FolderRole } from "./bindings/FolderRole";
export type { FolderRow } from "./bindings/FolderRow";
export type { Identity } from "./bindings/Identity";
export type { ImportFolder } from "./bindings/ImportFolder";
export type { ImportProgress } from "./bindings/ImportProgress";
export type { ImportReport } from "./bindings/ImportReport";
export type { ImportSource } from "./bindings/ImportSource";
export type { LockMethod } from "./bindings/LockMethod";
export type { LockStatus } from "./bindings/LockStatus";
export type { McpInfo } from "./bindings/McpInfo";
export type { NewAccount } from "./bindings/NewAccount";
export type { DecryptError } from "./bindings/DecryptError";
export type { PgpAcceptance } from "./bindings/PgpAcceptance";
export type { PgpAcceptanceInfo } from "./bindings/PgpAcceptanceInfo";
export type { PgpInspection } from "./bindings/PgpInspection";
export type { PgpKeyInfo } from "./bindings/PgpKeyInfo";
export type { PgpSignature } from "./bindings/PgpSignature";
export type { ShareKind } from "./bindings/ShareKind";
export type { ShareProgress } from "./bindings/ShareProgress";
export type { ShareService } from "./bindings/ShareService";
export type { SharedLink } from "./bindings/SharedLink";
export type { SmimeCertInfo } from "./bindings/SmimeCertInfo";
export type { SmimeInspection } from "./bindings/SmimeInspection";
export type { SmimeSignature } from "./bindings/SmimeSignature";
export type { SmimeState } from "./bindings/SmimeState";
export type { PgpSigningInfo } from "./bindings/PgpSigningInfo";
export type { SigState } from "./bindings/SigState";
export type { OAuthProviderId } from "./bindings/OAuthProviderId";
export type { OAuthStatus } from "./bindings/OAuthStatus";
export type { OutgoingMessage } from "./bindings/OutgoingMessage";
export type { Provider } from "./bindings/Provider";
export type { Protocol } from "./bindings/Protocol";
export type { Invite } from "./bindings/Invite";
export type { Reply as InviteReply } from "./bindings/Reply";
export type { PartStat } from "./bindings/PartStat";
export type { When } from "./bindings/When";
export type { AddressBook } from "./bindings/AddressBook";
export type { Contact } from "./bindings/Contact";
export type { ContactDraft } from "./bindings/ContactDraft";
export type { ContactFields } from "./bindings/ContactFields";
export type { ContactLabel } from "./bindings/ContactLabel";
export type { ContactSummary } from "./bindings/ContactSummary";
export type { GroupSuggestion } from "./bindings/GroupSuggestion";
export type { Labeled } from "./bindings/Labeled";
export type { PostalAddress } from "./bindings/PostalAddress";
export type { VcardImport } from "./bindings/VcardImport";
export type { SyncAccount } from "./bindings/SyncAccount";
export type { Calendar } from "./bindings/Calendar";
export type { EventOccurrence } from "./bindings/EventOccurrence";
export type { EventDetail } from "./bindings/EventDetail";
export type { IcsImport } from "./bindings/IcsImport";
export type { Repeat } from "./bindings/Repeat";
export type { Weekday } from "./bindings/Weekday";
export type { RepeatDay } from "./bindings/RepeatDay";
export type { RepeatFreq } from "./bindings/RepeatFreq";
export type { Alarm } from "./bindings/Alarm";
export type { EditScope } from "./bindings/EditScope";
export type { EventDraft } from "./bindings/EventDraft";
export type { CalendarChanges } from "./bindings/CalendarChanges";
export type { InviteTexts } from "./bindings/InviteTexts";
export type { Person } from "./bindings/Person";
export type { Attendee } from "./bindings/Attendee";
export type { MailText } from "./bindings/MailText";
export type { SyncKind } from "./bindings/SyncKind";
export type { SyncService } from "./bindings/SyncService";
export type { ReminderKind } from "./bindings/ReminderKind";
export type { Rule } from "./bindings/Rule";
export type { SieveState } from "./bindings/SieveState";
export type { Security } from "./bindings/Security";
export type { RuleMove } from "./bindings/RuleMove";
export type { ScheduledSend } from "./bindings/ScheduledSend";
export type { ServerConfig } from "./bindings/ServerConfig";
export type { Template } from "./bindings/Template";
export type { ThreadDetail } from "./bindings/ThreadDetail";
export type { ThreadSummary } from "./bindings/ThreadSummary";
export type { Unsubscribe } from "./bindings/Unsubscribe";
import type { Account } from "./bindings/Account";
import type { Invite } from "./bindings/Invite";
import type { Reply as InviteReply } from "./bindings/Reply";
import type { PgpAcceptance } from "./bindings/PgpAcceptance";
import type { PgpAcceptanceInfo } from "./bindings/PgpAcceptanceInfo";
import type { PgpInspection } from "./bindings/PgpInspection";
import type { SmimeCertInfo } from "./bindings/SmimeCertInfo";
import type { SmimeInspection } from "./bindings/SmimeInspection";
import type { PgpKeyInfo } from "./bindings/PgpKeyInfo";
import type { PgpSigningInfo } from "./bindings/PgpSigningInfo";
import type { Addr } from "./bindings/Addr";
import type { AddressBook } from "./bindings/AddressBook";
import type { Contact } from "./bindings/Contact";
import type { ContactDraft } from "./bindings/ContactDraft";
import type { ContactSummary } from "./bindings/ContactSummary";
import type { GroupSuggestion } from "./bindings/GroupSuggestion";
import type { VcardImport } from "./bindings/VcardImport";
import type { SyncAccount } from "./bindings/SyncAccount";
import type { SyncService } from "./bindings/SyncService";
import type { Calendar } from "./bindings/Calendar";
import type { EventOccurrence } from "./bindings/EventOccurrence";
import type { EventDetail } from "./bindings/EventDetail";
import type { IcsImport } from "./bindings/IcsImport";
import type { EditScope } from "./bindings/EditScope";
import type { EventDraft } from "./bindings/EventDraft";
import type { CalendarChanges } from "./bindings/CalendarChanges";
import type { InviteTexts } from "./bindings/InviteTexts";
import type { MailText } from "./bindings/MailText";
import type { Detected } from "./bindings/Detected";
import type { DiskEncryption } from "./bindings/DiskEncryption";
import type { DraftData } from "./bindings/DraftData";
import type { ExportFormat } from "./bindings/ExportFormat";
import type { ExportReport } from "./bindings/ExportReport";
import type { FolderRow } from "./bindings/FolderRow";
import type { ImportReport } from "./bindings/ImportReport";
import type { ImportSource } from "./bindings/ImportSource";
import type { LockMethod } from "./bindings/LockMethod";
import type { LockStatus } from "./bindings/LockStatus";
import type { McpInfo } from "./bindings/McpInfo";
import type { NewAccount } from "./bindings/NewAccount";
import type { OAuthProviderId } from "./bindings/OAuthProviderId";
import type { OAuthStatus } from "./bindings/OAuthStatus";
import type { OutgoingMessage } from "./bindings/OutgoingMessage";
import type { Rule } from "./bindings/Rule";
import type { SieveState } from "./bindings/SieveState";
import type { ShareKind } from "./bindings/ShareKind";
import type { ShareProgress } from "./bindings/ShareProgress";
import type { ShareService } from "./bindings/ShareService";
import type { SharedLink } from "./bindings/SharedLink";
import type { ReminderKind } from "./bindings/ReminderKind";
import type { ScheduledSend } from "./bindings/ScheduledSend";
import type { Template } from "./bindings/Template";
import type { ThreadDetail } from "./bindings/ThreadDetail";
import type { ThreadQuery as ThreadQueryFull } from "./bindings/ThreadQuery";
import type { ThreadSummary } from "./bindings/ThreadSummary";

/** Filtres de la liste : tous facultatifs (`#[serde(default)]` côté Rust). */
export type ThreadQuery = Partial<ThreadQueryFull>;

/** Tout ce dont l'interface a besoin du « serveur » : l'implémentation réelle (Tauri) ou la démo. */
/** Ce qu'une implémentation du `Backend` sait faire (la démo : rien de ce qui touche à un vrai serveur). */
export interface Capabilities { manageAccounts: boolean; serverDrafts: boolean }
export const FULL_CAPABILITIES: Capabilities = { manageAccounts: true, serverDrafts: true };

export interface Backend {
  /** Boîte de démonstration : sert à l'afficher (badge, bandeau) et à choisir quoi démarrer, pas à décider ce qui est possible (voir `can`). */
  readonly demo: boolean;
  /** Ce que cette implémentation sait faire : l'interface teste une capacité, pas `demo`, pour tout ce qui n'est ni l'affichage du mode ni le démarrage. */
  readonly can: Capabilities;
  listAccounts(): Promise<Account[]>;
  listFolders(): Promise<FolderRow[]>;
  listThreads(q: ThreadQuery): Promise<ThreadSummary[]>;
  getThread(id: number): Promise<ThreadDetail>;
  setRead(threadId: number, read: boolean): Promise<void>;
  setStarred(threadId: number, starred: boolean): Promise<void>;
  /** Épingle en tête de la liste (réglage local, sans serveur), tout un lot à la fois. */
  setPinned(threadIds: number[], pinned: boolean): Promise<void>;
  moveThread(threadId: number, folderId: number, to: ServerDestination): Promise<void>;
  /** Vers un dossier précis du serveur, du même compte (`folderId` : dossier d'origine). */
  moveThreadToFolder(threadId: number, folderId: number, toFolderId: number): Promise<void>;
  /** Copie vers un dossier du même compte sans retirer d'ici : sur Gmail, ajoute un libellé. */
  copyThreadToFolder(threadId: number, folderId: number, toFolderId: number): Promise<void>;
  deleteThread(threadId: number, folderId: number): Promise<void>;
  /** Archive en local (copie vérifiée sur cet ordinateur, puis suppression sur le serveur) ; entre dossiers locaux : simple déplacement. */
  archiveLocal(threadId: number, folderId: number, localFolderId: number): Promise<void>;
  /** Sélecteur de dossier natif, ouvert par l'application, puis liste des dossiers importables. `null` si annulé. */
  importPick(): Promise<ImportSource | null>;
  /** `token` : celui d'`importPick` (l'interface ne fournit jamais de chemin). */
  importRun(token: string, keys: string[]): Promise<ImportReport>;
  /** Sélecteur natif de la destination (fichier pour mbox, dossier pour eml) ; renvoie un jeton, `null` si annulé. */
  exportPick(format: ExportFormat, defaultName: string): Promise<string | null>;
  /** `token` : celui d'`exportPick`. */
  exportFolder(folderId: number, format: ExportFormat, token: string): Promise<ExportReport>;
  /** Dossier personnel sur cet ordinateur (`LOCAL_ACCOUNT`) ou sur le serveur du compte, sous `parentId` s'il est donné. */
  createFolder(accountId: string, name: string, parentId?: number): Promise<number>;
  renameFolder(folderId: number, name: string): Promise<void>;
  /** Seulement s'il est vide (et, sur un serveur, sans sous-dossier). */
  deleteFolder(folderId: number): Promise<void>;
  emptyFolder(folderId: number): Promise<void>;
  /** Confirmation native (boîte de dialogue de l'OS) avant une action irréversible. */
  confirm(message: string, okLabel: string): Promise<boolean>;
  /** Domaine enregistrable d'un hôte (liste des suffixes publics du moteur) : « www.x.fr » → « x.fr », « a.github.io » → « a.github.io ». */
  registrableDomain(host: string): Promise<string>;
  syncNow(accountId: string): Promise<void>;
  addAccount(input: NewAccount): Promise<Account>;
  addOAuthAccount(provider: OAuthProviderId, email: string): Promise<Account>;
  /** Renouvelle l'autorisation d'un compte OAuth2 (jeton expiré ou révoqué). */
  reconnectOAuthAccount(accountId: string): Promise<void>;
  /** Fait passer un compte Google ou Microsoft connecté en IMAP à l'API de son fournisseur (API Gmail, Microsoft Graph). */
  convertAccountToApi(accountId: string): Promise<Account>;
  detectServers(email: string): Promise<Detected>;
  oauthStatus(): Promise<OAuthStatus>;
  setOAuthClient(provider: OAuthProviderId, clientId: string, clientSecret?: string): Promise<void>;
  clearOAuthClient(provider: OAuthProviderId): Promise<void>;
  /** `queued` : serveur injoignable, le message est en boîte d'envoi et partira dès le retour de la connexion. */
  /** `passphrase` : phrase de la clé de signature OpenPGP, saisie pour cet envoi (jamais conservée avec le message). */
  sendEmail(accountId: string, message: OutgoingMessage, passphrase?: string): Promise<"sent" | "queued">;
  /** Enregistre le brouillon sur le serveur (nouvelle version, puis suppression des précédentes). */
  saveDraft(accountId: string, message: OutgoingMessage): Promise<void>;
  deleteDraft(accountId: string, draftId: string): Promise<void>;
  /** Relit le brouillon d'une conversation (dossier Brouillons) pour le rouvrir. */
  openDraft(threadId: number): Promise<DraftData>;
  suggestContacts(accountId: string | null, query: string): Promise<Addr[]>;
  removeAccount(accountId: string): Promise<void>;
  setAccountSignature(accountId: string, signature: string): Promise<void>;
  setAccountCopySent(accountId: string, on: boolean): Promise<void>;
  /** Met le message en file pour `sendAt` (secondes Unix) ; renvoie l'identifiant de l'envoi programmé. */
  scheduleSend(accountId: string, message: OutgoingMessage, sendAt: number, passphrase?: string): Promise<number>;
  /** Pose ou remplace le rappel de la conversation ; `dueAt` en secondes Unix. */
  setReminder(threadId: number, kind: ReminderKind, dueAt: number): Promise<void>;
  clearReminder(threadId: number): Promise<void>;
  listScheduled(): Promise<ScheduledSend[]>;
  /** Retire l'envoi de la file et rend le message, pour le rouvrir. */
  cancelScheduled(id: number): Promise<OutgoingMessage>;
  sendScheduledNow(id: number): Promise<void>;
  addIdentity(accountId: string, name: string, email: string): Promise<void>;
  removeIdentity(accountId: string, id: number): Promise<void>;
  setIdentitySignature(accountId: string, id: number, signature: string): Promise<void>;
  listRules(): Promise<Rule[]>;
  /** Crée (`id` 0) ou remplace la règle ; rend son identifiant. */
  saveRule(rule: Rule): Promise<number>;
  deleteRule(id: number): Promise<void>;
  /** Applique les règles aux conversations récentes de la boîte de réception ayant du courrier non lu ; rend le nombre de conversations traitées. */
  runRulesNow(): Promise<number>;
  /** Filtres du serveur (Sieve) du compte : notre script est-il actif, un autre l'est-il, quelles règles restent locales. */
  sieveStatus(accountId: string): Promise<SieveState>;
  /** Installe les règles du compte sur le serveur (refusé si un autre script est actif). */
  sieveInstall(accountId: string): Promise<SieveState>;
  sieveRemove(accountId: string): Promise<SieveState>;
  /** Services de dépôt des grosses pièces jointes, envoyées par lien. */
  shareServices(): Promise<ShareService[]>;
  /** TransferNow, Smash (avec la région de la clé), Filemail. */
  shareAddKey(kind: ShareKind, label: string, apiKey: string, region: string | null, expiryDays: number): Promise<ShareService>;
  /** Connexion dans le navigateur ; la promesse attend l'accord de l'utilisateur. */
  shareConnectNextcloud(server: string, expiryDays: number): Promise<ShareService>;
  shareConnectCloud(kind: "onedrive" | "gdrive"): Promise<ShareService>;
  shareRemove(id: string): Promise<void>;
  shareSetExpiry(id: string, expiryDays: number): Promise<void>;
  /** Sélecteur natif, puis dépôt ; `null` si aucun fichier choisi. `uploadId` (choisi par l'appelant) sert à annuler. */
  shareUpload(serviceId: string, uploadId: string, onProgress: (p: ShareProgress) => void): Promise<SharedLink | null>;
  shareCancel(uploadId: string): Promise<void>;
  listTemplates(): Promise<Template[]>;
  /** Un modèle du même nom est remplacé. */
  saveTemplate(template: Omit<Template, "id">): Promise<Template>;
  deleteTemplate(id: number): Promise<void>;
  /** Désabonne de la liste d'un message (POST en un clic ou message mailto). */
  unsubscribe(messageId: number): Promise<void>;
  openAttachment(id: number): Promise<void>;
  /** URL d'une pièce jointe affichable (`previewable`) pour un `<img>` ou un `<iframe>` (PDF) : le moteur la sert en flux, sans base64. */
  attachmentSrc(id: number): string;
  /** Sélecteur natif (« Enregistrer sous », ou un dossier s'il y en a plusieurs) ; rend le nombre enregistré, 0 si annulé. */
  saveAttachments(ids: number[]): Promise<number>;
  /** Glisser natif hors de la fenêtre (Finder, bureau, autre application) : à appeler au début du glisser. */
  dragAttachments(ids: number[]): Promise<void>;
  /** Images `cid:` du message : identifiant de contenu → URL (protocole `attachment://`). */
  inlineImages(messageId: number): Promise<Record<string, string>>;
  /** Invitation d'agenda jointe au message (iMIP), ou `null`. */
  /** `tz` : fuseau d'affichage des conflits avec l'agenda. */
  messageInvite(messageId: number, tz: string): Promise<Invite | null>;
  /** Répond à l'organisateur (objet et texte dans la langue de l'interface) ; la réponse est notée. */
  replyToInvite(messageId: number, reply: InviteReply, subject: string, body: string): Promise<void>;
  /** Ouvre l'invitation dans l'agenda du système. */
  openInvite(messageId: number): Promise<void>;
  /** Ajoute l'événement joint à l'agenda d'Envelope ; rend l'événement. */
  addInviteToCalendar(messageId: number): Promise<number>;
  // Carnet de contacts
  addressBooks(): Promise<AddressBook[]>;
  createAddressBook(name: string): Promise<number>;
  renameAddressBook(id: number, name: string): Promise<void>;
  deleteAddressBook(id: number): Promise<void>;
  /** Fiches d'un carnet (tous : `null`), d'un groupe, ou qui contiennent `query` (nom, organisation, adresse). Non triées. */
  listContacts(bookId: number | null, groupId: number | null, query: string): Promise<ContactSummary[]>;
  /** Groupes de tous les carnets. */
  contactGroups(): Promise<ContactSummary[]>;
  getContact(id: number): Promise<Contact>;
  /** Fiche d'une adresse (l'expéditeur d'un message), ou `null`. */
  contactByEmail(email: string): Promise<ContactSummary | null>;
  saveContact(draft: ContactDraft): Promise<Contact>;
  deleteContacts(ids: number[]): Promise<void>;
  /** Réunit les fiches dans la première. */
  mergeContacts(ids: number[]): Promise<Contact>;
  /** Personnes probablement en double (même adresse ou même nom), par lots. */
  duplicateContacts(): Promise<ContactSummary[][]>;
  /** Groupes à proposer comme destinataires, avec leurs membres qui ont une adresse. */
  suggestGroups(query: string): Promise<GroupSuggestion[]>;
  /** Sélecteur natif puis import d'un `.vcf` (`null` : annulé). */
  importVcards(bookId: number): Promise<VcardImport | null>;
  /** « Enregistrer sous » puis export (tout le carnet si `ids` est vide) ; nombre de fiches, `null` si annulé. */
  exportVcards(ids: number[], bookId: number | null, defaultName: string): Promise<number | null>;
  /** Sélecteur natif d'une image, qui devient la photo de la fiche (`null` : annulé). */
  pickContactPhoto(id: number): Promise<Contact | null>;
  removeContactPhoto(id: number): Promise<Contact>;
  /** URL de la photo d'une fiche (`null` : pas de photo ; `updatedAt` la change quand la fiche change). */
  contactPhotoSrc(c: { id: number; hasPhoto: boolean; updatedAt: string }): string | null;
  /** Comptes qui synchronisent carnets et agendas (CalDAV / CardDAV, Google, JMAP, Microsoft, abonnements webcal). */
  syncAccounts(): Promise<SyncAccount[]>;
  /** Serveur CalDAV / CardDAV : carnets et agendas découverts avant l'enregistrement (`calendarUrl` : adresse CalDAV
   *  si elle diffère). Sans mot de passe, celui du compte de courrier `mailAccountId` est repris. */
  addDavAccount(url: string, calendarUrl: string | null, username: string, password: string | null, mailAccountId: string | null): Promise<SyncAccount>;
  /** Google ou Microsoft : autorisation dans le navigateur. */
  addOauthSyncAccount(kind: "google" | "graph"): Promise<SyncAccount>;
  /** Contacts et agendas d'un compte de courrier JMAP. */
  addJmapSyncAccount(mailAccountId: string): Promise<SyncAccount>;
  /** Abonnement à un agenda publié (webcal:// ou https://), en lecture seule ; lu une première fois avant l'ajout. */
  addWebcalAccount(url: string): Promise<SyncAccount>;
  removeSyncAccount(id: string): Promise<void>;
  /** Synchronise (ou non) les carnets ou les agendas du compte ; arrêter retire ceux de cet appareil. */
  setSyncService(id: string, service: SyncService, on: boolean): Promise<void>;
  /** Synchronise maintenant (un compte, ou tous) ; rend à la fin, le résultat est noté sur le compte. */
  syncAccountsNow(id: string | null): Promise<void>;
  calendars(): Promise<Calendar[]>;
  createCalendar(name: string, color: string): Promise<number>;
  /** Nom (agenda local seulement), couleur (`#rrggbb`), visibilité ; absent : inchangé. */
  updateCalendar(id: number, changes: CalendarChanges): Promise<void>;
  deleteCalendar(id: number): Promise<void>;
  /** Occurrences des agendas visibles du jour `from` au jour `to` (exclu, `AAAA-MM-JJ`), en heure murale du fuseau
   *  `tz` (nom IANA) : répétitions, exceptions et fuseaux sont calculés par le moteur. */
  calendarOccurrences(from: string, to: string, tz: string): Promise<EventOccurrence[]>;
  /** Événements des agendas visibles dont le titre, le lieu, les notes ou les participants contiennent tous les mots
   *  (préfixes, accents ignorés), chacun par sa prochaine occurrence depuis le jour `today`, sinon la plus récente : à
   *  venir d'abord, puis passés. */
  searchEvents(query: string, today: string, tz: string): Promise<EventOccurrence[]>;
  eventDetail(id: number, comp: number): Promise<EventDetail>;
  /** Heures du brouillon dans le fuseau d'affichage `tz` ; rend l'identifiant de l'événement. */
  createEvent(draft: EventDraft, tz: string, texts: InviteTexts): Promise<number>;
  /** Modifie l'occurrence `rid` (`null` : tout l'événement) selon `scope` ; rend l'événement qui la porte désormais
   *  (nouvelle série pour « celle-ci et les suivantes »). */
  updateEvent(id: number, rid: string | null, scope: EditScope, draft: EventDraft, tz: string, texts: InviteTexts): Promise<number>;
  deleteEvent(id: number, rid: string | null, scope: EditScope, texts: InviteTexts): Promise<void>;
  /** Répond à une invitation enregistrée dans l'agenda (toute la série). */
  respondToEvent(id: number, reply: InviteReply, text: MailText): Promise<void>;
  /** Sélecteur natif puis import d'un `.ics` (`null` : annulé). */
  importIcs(calendarId: number): Promise<IcsImport | null>;
  /** « Enregistrer sous » puis export de l'agenda ; nombre d'événements, `null` si annulé. */
  exportIcs(calendarId: number, defaultName: string): Promise<number | null>;
  /** Télécharge le contenu d'un message volumineux (en-tête seul à la synchro). */
  downloadMessage(messageId: number): Promise<void>;
  pgpListKeys(): Promise<PgpKeyInfo[]>;
  /** Importe une clé OpenPGP armurée, publique ou privée. */
  pgpImportKey(armored: string): Promise<PgpKeyInfo>;
  /** Sélecteur natif de fichier puis import ; `null` si annulé. */
  pgpImportPick(): Promise<PgpKeyInfo | null>;
  pgpDeleteKey(fingerprint: string): Promise<void>;
  /** Décisions de confiance (clé, adresse). */
  pgpListAcceptances(): Promise<PgpAcceptanceInfo[]>;
  pgpSetAcceptance(fingerprint: string, email: string, decision: PgpAcceptance): Promise<void>;
  /** Clés de signature par adresse d'expéditeur. */
  pgpListSigningKeys(): Promise<PgpSigningInfo[]>;
  pgpSetSigningKey(accountId: string, email: string, fingerprint: string | null): Promise<void>;
  /** Empreinte de la clé qui servira à chiffrer à cette adresse, ou null : aucune clé acceptée. */
  pgpRecipientKey(email: string): Promise<string | null>;
  /** Signature et contenu déchiffré d'un message PGP ; `null` : le message n'est pas du PGP. `passphrase` : phrase secrète de la clé privée. */
  pgpInspect(messageId: number, passphrase?: string): Promise<PgpInspection | null>;
  /** Signature et contenu déchiffré d'un message S/MIME (`null` : pas du S/MIME). `passphrase` : mot de passe du certificat. */
  smimeInspect(messageId: number, passphrase?: string): Promise<SmimeInspection | null>;
  smimeListCerts(): Promise<SmimeCertInfo[]>;
  /** Sélecteur de fichier natif puis import du PKCS#12 choisi (`null` : annulé). `protect` : la clé reste chiffrée par `password`. */
  smimeImportPick(password: string, protect: boolean): Promise<SmimeCertInfo | null>;
  smimeDeleteCert(fingerprint: string): Promise<void>;
  /** Empreinte du certificat S/MIME qui servirait à chiffrer pour cette adresse (`null` : aucun). */
  smimeRecipientCert(email: string): Promise<string | null>;
  lockStatus(): Promise<LockStatus>;
  unlockPassword(password: string): Promise<void>;
  /** Ouvre l'invite d'authentification du système (Touch ID, Windows Hello) ; se termine quand elle est close. */
  unlockSystem(): Promise<void>;
  lockNow(): Promise<void>;
  /** Secours verrouillé : efface les données locales et le verrouillage (les e-mails restent sur les serveurs). */
  resetApp(): Promise<void>;
  /** `currentPassword` : exigé pour modifier un verrouillage par mot de passe déjà actif. */
  setLock(method: LockMethod, timeoutSecs: number, password?: string, currentPassword?: string): Promise<LockStatus>;
  /** Le disque qui contient les données est-il chiffré par le système (FileVault, BitLocker, LUKS) ? */
  diskEncryption(): Promise<DiskEncryption>;
  mcpInfo(): Promise<McpInfo>;
  /** Pastille de non-lus sur l'icône de l'application (0 : aucune). */
  setBadge(count: number): Promise<void>;
}

export const isTauri = () => typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

/** Réglages d'apparence du système hôte (crate envelope-appearance, `read`). */
export interface SystemAppearance {
  /** Préférence sombre du bureau, quand la vue web ne la voit pas (Linux). */
  dark: boolean | null;
  accentLight: string | null;
  accentDark: string | null;
  /** Schéma de couleurs de l'utilisateur (KDE). */
  palette: { window: string; view: string; fg: string; fgMuted: string } | null;
}

export const systemAppearance = () => invoke<SystemAppearance>("system_appearance");

/** Textes affichés hors du webview (invite de déverrouillage du système, page de fin d'OAuth, sélecteurs de fichiers),
 *  envoyés au moteur dans la langue active : toutes les clés de l'espace `native`, avec le repli habituel sur l'anglais. */
export const pushNativeTexts = () => {
  const texts = Object.fromEntries(Object.keys(i18next.getResourceBundle("en", "native") as object).map((k) => [k, t(`native:${k}`)]));
  return invoke<void>("set_native_texts", { texts });
};

export const tauriBackend: Backend = {
  demo: false,
  can: FULL_CAPABILITIES,
  listAccounts: () => invoke("list_accounts"),
  listFolders: () => invoke("list_folders", {}),
  listThreads: (query) => invoke("list_threads", { query }),
  getThread: (threadId) => invoke("get_thread_detail", { threadId }),
  setRead: (threadId, read) => invoke("set_thread_read", { threadId, read }),
  setStarred: (threadId, starred) => invoke("set_thread_starred", { threadId, starred }),
  setPinned: (threadIds, pinned) => invoke("set_threads_pinned", { threadIds, pinned }),
  moveThread: (threadId, folderId, to) => invoke("move_thread", { threadId, folderId, to }),
  moveThreadToFolder: (threadId, folderId, toFolderId) => invoke("move_thread_to_folder", { threadId, folderId, toFolderId }),
  copyThreadToFolder: (threadId, folderId, toFolderId) => invoke("copy_thread_to_folder", { threadId, folderId, toFolderId }),
  deleteThread: (threadId, folderId) => invoke("delete_thread", { threadId, folderId }),
  archiveLocal: (threadId, folderId, localFolderId) => invoke("archive_local", { threadId, folderId, localFolderId }),
  importPick: () => invoke("import_pick"),
  importRun: (token, keys) => invoke("import_run", { token, keys }),
  exportPick: (format, defaultName) => invoke("export_pick", { format, defaultName }),
  exportFolder: (folderId, format, token) => invoke("export_folder", { folderId, format, token }),
  createFolder: (accountId, name, parentId) => invoke("create_folder", { accountId, name, parentId: parentId ?? null }),
  renameFolder: (folderId, name) => invoke("rename_folder", { folderId, name }),
  deleteFolder: (folderId) => invoke("delete_folder", { folderId }),
  emptyFolder: (folderId) => invoke("empty_folder", { folderId }),
  setBadge: async (count) => {
    const { getCurrentWindow } = await import("@tauri-apps/api/window");
    await getCurrentWindow().setBadgeCount(count > 0 ? count : undefined);
  },
  registrableDomain: (host) => invoke("registrable_domain", { host }),
  confirm: (message, okLabel) => ask(message, { title: "Envelope", kind: "warning", okLabel, cancelLabel: t("common:cancel") }),
  syncNow: (accountId) => invoke("sync_now", { accountId }),
  addAccount: (input) => invoke("add_account", { input }),
  addOAuthAccount: (provider, email) => invoke("add_oauth_account", { provider, email }),
  reconnectOAuthAccount: (id) => invoke("reconnect_oauth_account", { id }),
  convertAccountToApi: (id) => invoke("convert_account_to_api", { id }),
  detectServers: (email) => invoke("detect_servers", { email }),
  oauthStatus: () => invoke("oauth_status"),
  setOAuthClient: (provider, clientId, clientSecret) => invoke("set_oauth_client", { provider, clientId, clientSecret }),
  clearOAuthClient: (provider) => invoke("clear_oauth_client", { provider }),
  sendEmail: (accountId, message, passphrase) => invoke("send_email", { accountId, message, passphrase: passphrase ?? null }),
  saveDraft: (accountId, message) => invoke("save_draft", { accountId, message }),
  deleteDraft: (accountId, draftId) => invoke("delete_draft", { accountId, draftId }),
  openDraft: (threadId) => invoke("open_draft", { threadId }),
  suggestContacts: (accountId, query) => invoke("suggest_contacts", { accountId, query }),
  removeAccount: (accountId) => invoke("remove_account", { accountId }),
  unsubscribe: (messageId) => invoke("unsubscribe", { messageId }),
  setAccountSignature: (accountId, signature) => invoke("set_account_signature", { accountId, signature }),
  setAccountCopySent: (accountId, on) => invoke("set_account_copy_sent", { accountId, on }),
  scheduleSend: (accountId, message, sendAt, passphrase) => invoke("schedule_send", { accountId, message, sendAt, passphrase: passphrase ?? null }),
  setReminder: (threadId, kind, dueAt) => invoke("set_reminder", { threadId, kind, dueAt }),
  clearReminder: (threadId) => invoke("clear_reminder", { threadId }),
  listScheduled: () => invoke("list_scheduled"),
  cancelScheduled: (id) => invoke("cancel_scheduled", { id }),
  sendScheduledNow: (id) => invoke("send_scheduled_now", { id }),
  addIdentity: (accountId, name, email) => invoke("add_identity", { accountId, name, email }),
  removeIdentity: (accountId, id) => invoke("remove_identity", { accountId, id }),
  setIdentitySignature: (accountId, id, signature) => invoke("set_identity_signature", { accountId, id, signature }),
  listRules: () => invoke("list_rules"),
  saveRule: (rule) => invoke("save_rule", { rule }),
  deleteRule: (id) => invoke("delete_rule", { id }),
  runRulesNow: () => invoke("run_rules_now"),
  sieveStatus: (accountId) => invoke("sieve_status", { accountId }),
  sieveInstall: (accountId) => invoke("sieve_install", { accountId }),
  sieveRemove: (accountId) => invoke("sieve_remove", { accountId }),
  shareServices: () => invoke("share_services"),
  shareAddKey: (kind, label, apiKey, region, expiryDays) => invoke("share_add_key", { kind, label, apiKey, region, expiryDays }),
  shareConnectNextcloud: (server, expiryDays) => invoke("share_connect_nextcloud", { server, expiryDays }),
  shareConnectCloud: (kind) => invoke("share_connect_cloud", { kind }),
  shareRemove: (id) => invoke("share_remove", { id }),
  shareSetExpiry: (id, expiryDays) => invoke("share_set_expiry", { id, expiryDays }),
  shareUpload: (serviceId, uploadId, onProgress) => {
    const channel = new Channel<ShareProgress>();
    channel.onmessage = onProgress;
    return invoke("share_upload", { serviceId, uploadId, onProgress: channel });
  },
  shareCancel: (uploadId) => invoke("share_cancel", { uploadId }),
  listTemplates: () => invoke("list_templates"),
  saveTemplate: (template) => invoke("save_template", { template }),
  deleteTemplate: (id) => invoke("delete_template", { id }),
  openAttachment: (attachmentId) => invoke("open_attachment", { attachmentId }),
  attachmentSrc: (id) => convertFileSrc(String(id), "attachment"),
  saveAttachments: (attachmentIds) => invoke("save_attachments", { attachmentIds }),
  dragAttachments: (attachmentIds) => invoke("drag_attachments", { attachmentIds }),
  addressBooks: () => invoke("address_books"),
  createAddressBook: (name) => invoke("create_address_book", { name }),
  renameAddressBook: (id, name) => invoke("rename_address_book", { id, name }),
  deleteAddressBook: (id) => invoke("delete_address_book", { id }),
  listContacts: (bookId, groupId, query) => invoke("list_contacts", { bookId, groupId, query }),
  contactGroups: () => invoke("contact_groups"),
  getContact: (id) => invoke("get_contact", { id }),
  contactByEmail: (email) => invoke("contact_by_email", { email }),
  saveContact: (draft) => invoke("save_contact", { draft }),
  deleteContacts: (ids) => invoke("delete_contacts", { ids }),
  mergeContacts: (ids) => invoke("merge_contacts", { ids }),
  duplicateContacts: () => invoke("duplicate_contacts"),
  suggestGroups: (query) => invoke("suggest_groups", { query }),
  importVcards: (bookId) => invoke("import_vcards", { bookId }),
  exportVcards: (ids, bookId, defaultName) => invoke("export_vcards", { ids, bookId, defaultName }),
  pickContactPhoto: (id) => invoke("pick_contact_photo", { id }),
  removeContactPhoto: (id) => invoke("remove_contact_photo", { id }),
  syncAccounts: () => invoke("sync_accounts"),
  addDavAccount: (url, calendarUrl, username, password, mailAccountId) => invoke("add_dav_account", { url, calendarUrl, username, password, mailAccountId }),
  addOauthSyncAccount: (kind) => invoke("add_oauth_sync_account", { kind }),
  addJmapSyncAccount: (mailAccountId) => invoke("add_jmap_sync_account", { mailAccountId }),
  addWebcalAccount: (url) => invoke("add_webcal_account", { url }),
  removeSyncAccount: (id) => invoke("remove_sync_account", { id }),
  setSyncService: (id, service, on) => invoke("set_sync_service", { id, service, on }),
  syncAccountsNow: (id) => invoke("sync_accounts_now", { id }),
  calendars: () => invoke("calendars"),
  createCalendar: (name, color) => invoke("create_calendar", { name, color }),
  updateCalendar: (id, changes) => invoke("update_calendar", { id, changes }),
  deleteCalendar: (id) => invoke("delete_calendar", { id }),
  calendarOccurrences: (from, to, tz) => invoke("calendar_occurrences", { from, to, tz }),
  searchEvents: (query, today, tz) => invoke("search_events", { query, today, tz }),
  eventDetail: (id, comp) => invoke("event_detail", { id, comp }),
  createEvent: (draft, tz, texts) => invoke("create_event", { draft, tz, texts }),
  updateEvent: (id, rid, scope, draft, tz, texts) => invoke("update_event", { id, rid, scope, draft, tz, texts }),
  deleteEvent: (id, rid, scope, texts) => invoke("delete_event", { id, rid, scope, texts }),
  respondToEvent: (id, reply, text) => invoke("respond_to_event", { id, reply, text }),
  importIcs: (calendarId) => invoke("import_ics", { calendarId }),
  exportIcs: (calendarId, defaultName) => invoke("export_ics", { calendarId, defaultName }),
  contactPhotoSrc: (c) => (c.hasPhoto ? `${convertFileSrc(String(c.id), "contact-photo")}?v=${encodeURIComponent(c.updatedAt)}` : null),
  messageInvite: (messageId, tz) => invoke("message_invite", { messageId, tz }),
  replyToInvite: (messageId, reply, subject, body) => invoke("reply_to_invite", { messageId, reply, subject, body }),
  openInvite: (messageId) => invoke("open_invite", { messageId }),
  addInviteToCalendar: (messageId) => invoke("add_invite_to_calendar", { messageId }),
  downloadMessage: (messageId) => invoke("download_message", { messageId }),
  pgpListKeys: () => invoke("pgp_list_keys"),
  pgpImportKey: (armored) => invoke("pgp_import_key", { armored }),
  pgpImportPick: () => invoke("pgp_import_pick"),
  pgpDeleteKey: (fingerprint) => invoke("pgp_delete_key", { fingerprint }),
  pgpListAcceptances: () => invoke("pgp_list_acceptances"),
  pgpSetAcceptance: (fingerprint, email, decision) => invoke("pgp_set_acceptance", { fingerprint, email, decision }),
  pgpListSigningKeys: () => invoke("pgp_list_signing_keys"),
  pgpSetSigningKey: (accountId, email, fingerprint) => invoke("pgp_set_signing_key", { accountId, email, fingerprint }),
  pgpRecipientKey: (email) => invoke("pgp_recipient_key", { email }),
  pgpInspect: (messageId, passphrase) => invoke("pgp_inspect", { messageId, passphrase: passphrase ?? null }),
  smimeInspect: (messageId, passphrase) => invoke("smime_inspect", { messageId, passphrase: passphrase ?? null }),
  smimeListCerts: () => invoke("smime_list_certs"),
  smimeImportPick: (password, protect) => invoke("smime_import_pick", { password, protect }),
  smimeDeleteCert: (fingerprint) => invoke("smime_delete_cert", { fingerprint }),
  smimeRecipientCert: (email) => invoke("smime_recipient_cert", { email }),
  inlineImages: async (messageId) => {
    const ids = await invoke<Record<string, number>>("inline_images", { messageId });
    return Object.fromEntries(Object.entries(ids).map(([cid, id]) => [cid, tauriBackend.attachmentSrc(id)]));
  },
  lockStatus: () => invoke("lock_status"),
  unlockPassword: (password) => invoke("unlock_password", { password }),
  unlockSystem: () => invoke("unlock_system"),
  lockNow: () => invoke("lock_now"),
  resetApp: () => invoke("reset_app"),
  setLock: (method, timeoutSecs, password, currentPassword) => invoke("set_lock", { method, timeoutSecs, password, currentPassword }),
  diskEncryption: () => invoke("disk_encryption"),
  mcpInfo: () => invoke("mcp_info"),
};
