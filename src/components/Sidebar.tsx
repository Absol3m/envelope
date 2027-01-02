import * as Dropdown from "@radix-ui/react-dropdown-menu";
import { Fragment, lazy, Suspense, useEffect, useMemo, useState, type ReactNode } from "react";
import { Bot, CalendarDays, Check, ChevronRight, ChevronsUpDown, Clock, Download, Lock, Mail, ShieldCheck, TriangleAlert, FolderPlus, HardDrive, Inbox, Layers, MoreHorizontal, PenSquare, RefreshCw, Settings, UserPlus, Users } from "lucide-react";
import type { DiskEncryption, FolderRow } from "@/lib/api";
import { formatNumber, relativeTime } from "@/lib/format";
import { useShallow } from "zustand/react/shallow";
import { useComposer } from "@/lib/composer";
import { loadComposer, loadContactsStore } from "@/lib/lazy";
import { useMail, type AppModule } from "@/lib/store";
import { accountColor, useAccountColors } from "@/lib/accountColor";
import { pref } from "@/lib/pref";
import { LOCAL_ACCOUNT, accountLabel, folderTree, folderView, isDestination, NAV_MAILBOXES, NAV_SMART, sameView, type Role, type View, type NavItem as NavItemData } from "@/lib/views";
import { cn } from "@/lib/utils";
import { dragRegion, isMac, isWindows, settingsLabel } from "@/lib/platform";
import { installUpdate, useUpdate } from "@/lib/update";
import { btnPrimary, IconButton, menuContentCls, menuItemCls, Spinner, Tip, menuSeparatorCls } from "./ui/primitives";
import { NameInput, NavItem } from "./ui/nav";
import { t } from "@/lib/i18n";
import { describeStored } from "@/lib/backendError";
import { DndIndicator } from "./DndMenu";

type Icon = NavItemData["icon"];

const ContactsNav = lazy(() => import("./contacts/ContactsNav").then((m) => ({ default: m.ContactsNav })));
const CalendarNav = lazy(() => import("./calendar/CalendarNav").then((m) => ({ default: m.CalendarNav })));
/** Chargés au survol du bouton de l'espace : il s'ouvre sans attente. */
const loadContacts = () => void import("./contacts/ContactsView");
const loadCalendar = () => void import("./calendar/CalendarView");

/** Espaces de l'application (⌘1, ⌘2, ⌘3 comme Outlook). */
function ModuleSwitch() {
  const { module, setModule } = useMail(useShallow((s) => ({ module: s.module, setModule: s.setModule })));
  const items: { id: AppModule; icon: Icon; label: string; kbd: string; preload?: () => void }[] = [
    { id: "mail", icon: Mail, label: t("sidebar:mail"), kbd: "mod+1" },
    { id: "calendar", icon: CalendarDays, label: t("sidebar:calendar"), kbd: "mod+2", preload: loadCalendar },
    { id: "contacts", icon: Users, label: t("sidebar:contacts"), kbd: "mod+3", preload: loadContacts },
  ];
  return (
    <div role="tablist" aria-label={t("sidebar:spaces")} className="mx-2.5 mb-2 flex gap-0.5 rounded-lg bg-hover p-0.5 max-[1100px]:flex-col">
      {items.map(({ id, icon: Icon, label, kbd, preload }) => (
        <Tip key={id} label={label} kbd={kbd} side="bottom">
          <button role="tab" aria-selected={module === id} onClick={() => setModule(id)} onPointerEnter={preload} onFocus={preload}
            className={cn("press flex h-7 flex-1 items-center justify-center gap-1.5 rounded-md text-[12.5px] font-medium", module === id ? "bg-bg text-fg shadow-card" : "text-muted hover:text-fg")}>
            <Icon size={14} /> <span className="max-[1100px]:hidden">{label}</span>
          </button>
        </Tip>
      ))}
    </div>
  );
}

/** Où créer un dossier de premier niveau : un compte (ou « cet ordinateur »). */
interface CreateTarget { id: string; label: string }
type Editing = { kind: "rename"; id: number } | { kind: "new"; accountId: string; parentId?: number } | null;

/** Un dossier local se crée sur cet ordinateur (un seul choix : le libellé ne s'affiche pas). */
const LOCAL_TARGET: CreateTarget[] = [{ id: LOCAL_ACCOUNT, label: "" }];

/** Retrait d'un sous-dossier (supprimé quand la barre est réduite aux icônes). */
function Indent({ level, className, children }: { level: number; className?: string; children: ReactNode }) {
  return <div style={{ marginLeft: level * 12 }} className={cn("max-[1100px]:!ml-0", className)}>{children}</div>;
}

/** Dossiers personnels, du serveur ou de cet ordinateur : créer (et, sur un serveur, un sous-dossier), renommer,
 *  supprimer (si vide), exporter (locaux) ; on y dépose des conversations. `folders` dans l'ordre de l'arbre (chemin). */
function FolderSection({ title, hint, icon, folders, targets, newLabel, header, view, setView, moveToFolder }: {
  title: string; hint?: string; icon: Icon; folders: FolderRow[]; targets: CreateTarget[]; newLabel: string; header?: ReactNode;
  view: View; setView(v: View): void; moveToFolder(ids: number[], folderId: number): void;
}) {
  const { backend, reload, toast } = useMail(useShallow((s) => ({ backend: s.backend, reload: s.reload, toast: s.toast })));
  const [editing, setEditing] = useState<Editing>(null);
  const [name, setName] = useState("");
  const run = async (action: () => Promise<unknown>, failure: string) => {
    try {
      await action();
      await reload({ silent: true });
    } catch (e) {
      toast({ message: `${failure} — ${String(e)}`, tone: "error", duration: 6000 });
    }
  };
  /** Export : mbox (un fichier) ou EML (un fichier par message, dans un sous-dossier du dossier choisi). */
  const exportTo = async (f: FolderRow, format: "mbox" | "eml") => {
    try {
      const token = await backend.exportPick(format, f.name); // sélecteur natif ouvert par l'application
      if (!token) return;
      toast({ message: t("sidebar:exporting", { name: f.name }), duration: 3000 });
      const r = await backend.exportFolder(f.id, format, token);
      toast({ message: r.missing > 0 ? t("sidebar:exportedMissing", { count: r.exported, missing: r.missing }) : t("sidebar:exported", { count: r.exported }), tone: r.missing > 0 ? "error" : "default", duration: 5000 });
    } catch (e) {
      toast({ message: t("sidebar:exportFailed", { error: String(e) }), tone: "error", duration: 7000 });
    }
  };
  const startNew = (accountId: string, parentId?: number) => { setName(""); setEditing({ kind: "new", accountId, parentId }); };
  const commit = () => {
    const e = editing;
    const value = name.trim();
    setEditing(null);
    if (e === null || !value) return;
    if (e.kind === "new") void run(() => backend.createFolder(e.accountId, value, e.parentId), t("sidebar:createFailed"));
    else void run(() => backend.renameFolder(e.id, value), t("sidebar:renameFailed"));
  };
  const input = (level: number) => (
    <Indent level={level}><NameInput value={name} onChange={setName} onDone={commit} onCancel={() => setEditing(null)} /></Indent>
  );
  if (folders.length === 0 && targets.length === 0) return null;
  return (
    <>
      <div className="flex items-center px-2.5 pb-1 pt-4 max-[1100px]:hidden">
        <p className="flex-1 text-[10.5px] font-semibold uppercase tracking-wider text-faint" title={hint}>{title}</p>
        {header}
        {targets.length === 1 ? (
          <IconButton label={newLabel} tooltipSide="right" onClick={() => startNew(targets[0].id)}><FolderPlus size={14} /></IconButton>
        ) : targets.length > 1 ? (
          <Dropdown.Root>
            <Dropdown.Trigger asChild>
              <IconButton label={newLabel} tooltipSide="right"><FolderPlus size={14} /></IconButton>
            </Dropdown.Trigger>
            <Dropdown.Portal>
              <Dropdown.Content align="start" sideOffset={4} className={cn(menuContentCls, "min-w-[180px]")}>
                <Dropdown.Label className="px-2.5 py-1 text-[11px] text-muted">{t("sidebar:newFolderIn")}</Dropdown.Label>
                {targets.map((a) => <Dropdown.Item key={a.id} onSelect={() => startNew(a.id)} className={menuItemCls}>{a.label}</Dropdown.Item>)}
              </Dropdown.Content>
            </Dropdown.Portal>
          </Dropdown.Root>
        ) : null}
      </div>
      <div className="hidden pt-3 max-[1100px]:block" />
      {folderTree(folders).map(({ folder: f, level }) => {
        const active = view.kind === "folder" && view.folderId === f.id;
        const local = f.accountId === LOCAL_ACCOUNT;
        return (
          <Fragment key={f.id}>
            {editing?.kind === "rename" && editing.id === f.id ? input(level) : (
              <Indent level={level} className="group/folder relative">
                <NavItem icon={icon} label={f.name} count={f.unreadCount} active={active} onClick={() => setView(folderView(f))} onDrop={active ? undefined : (ids) => moveToFolder(ids, f.id)} />
                <Dropdown.Root>
                  <Dropdown.Trigger asChild>
                    <button aria-label={t("sidebar:folderOptions", { name: f.name })} className="press absolute right-1 top-1/2 hidden -translate-y-1/2 rounded p-1 text-muted hover:bg-hover hover:text-fg group-hover/folder:block data-[state=open]:block max-[1100px]:hidden">
                      <MoreHorizontal size={14} />
                    </button>
                  </Dropdown.Trigger>
                  <Dropdown.Portal>
                    <Dropdown.Content align="start" sideOffset={4} className={cn(menuContentCls, "min-w-[160px]")}>
                      <Dropdown.Item onSelect={() => { setName(f.name); setEditing({ kind: "rename", id: f.id }); }} className={menuItemCls}>{t("sidebar:rename")}</Dropdown.Item>
                      {local ? (
                        <>
                          <Dropdown.Item onSelect={() => void exportTo(f, "mbox")} className={menuItemCls}>{t("sidebar:exportMbox")}</Dropdown.Item>
                          <Dropdown.Item onSelect={() => void exportTo(f, "eml")} className={menuItemCls}>{t("sidebar:exportEml")}</Dropdown.Item>
                        </>
                      ) : (
                        <Dropdown.Item onSelect={() => startNew(f.accountId, f.id)} className={menuItemCls}>{t("sidebar:newSubfolder")}</Dropdown.Item>
                      )}
                      <Dropdown.Separator className={menuSeparatorCls} />
                      <Dropdown.Item onSelect={() => void run(() => backend.deleteFolder(f.id), t("sidebar:deleteFailed"))} className={cn(menuItemCls, "text-danger")}>{t("sidebar:deleteIfEmpty")}</Dropdown.Item>
                    </Dropdown.Content>
                  </Dropdown.Portal>
                </Dropdown.Root>
              </Indent>
            )}
            {editing?.kind === "new" && editing.parentId === f.id && input(level + 1)}
          </Fragment>
        );
      })}
      {editing?.kind === "new" && editing.parentId === undefined && input(0)}
    </>
  );
}


/** Comment activer le chiffrement du disque, selon le système. */
const enableEncryption = () => t(isMac ? "sidebar:encrypt.mac" : isWindows ? "sidebar:encrypt.windows" : "sidebar:encrypt.linux");

/** Pastille de chiffrement du disque : verte s'il est chiffré, triangle jaune sinon ; rien si le système ne le dit pas. */
function DiskEncryptionBadge() {
  const backend = useMail((s) => s.backend);
  const [state, setState] = useState<DiskEncryption>("unknown");
  useEffect(() => { backend.diskEncryption().then(setState, () => {}); }, [backend]);
  if (state === "unknown") return null;
  const on = state === "on";
  return (
    <Tip label={on ? t("sidebar:diskEncrypted") : `${t("sidebar:diskNotEncrypted")} ${enableEncryption()}`} side="top">
      <span role="img" aria-label={on ? t("sidebar:diskEncryptedShort") : t("sidebar:diskNotEncryptedShort")} tabIndex={0} className={cn("inline-flex h-7 w-7 items-center justify-center rounded-md", on ? "text-success" : "text-warn")}>
        {on ? <ShieldCheck size={14} /> : <TriangleAlert size={14} />}
      </span>
    </Tip>
  );
}

const EXPANDED_KEY = "sidebarExpanded";
/** Boîtes dépliées par compte (vue unifiée), gardées d'une session à l'autre ; la réception l'est d'abord. */
function readExpanded(): Role[] {
  const v = pref.json(EXPANDED_KEY, ["inbox"]);
  return Array.isArray(v) ? v.filter((r): r is Role => typeof r === "string") : [];
}

/** Boîte de la vue unifiée et, dépliée, une entrée par compte (pastille de sa couleur), comme dans Mail. */
function MailboxEntry({ item, count, accounts, open, onToggle, view, setView, onDrop, unreadOf }: {
  item: NavItemData; count?: number; accounts: { id: string; email: string }[]; open: boolean; onToggle(): void;
  view: View; setView(v: View): void; onDrop?: (ids: number[]) => void; unreadOf(accountId: string): number | undefined;
}) {
  const colors = useAccountColors((s) => s.chosen);
  const all = useMail((s) => s.accounts);
  const role = item.view.kind === "role" ? item.view.role : null;
  return (
    <>
      <div className="relative">
        {accounts.length > 0 && (
          <button
            aria-expanded={open} aria-label={t(open ? "sidebar:hideAccounts" : "sidebar:showAccounts", { name: item.label })} onClick={onToggle}
            className="press absolute -left-[10px] top-1/2 -translate-y-1/2 rounded text-faint hover:text-fg max-[1100px]:hidden"
          >
            <ChevronRight size={10} className={cn("transition-transform", open && "rotate-90")} />
          </button>
        )}
        <NavItem icon={item.icon} label={item.label} count={count} active={sameView(view, item.view)} onClick={() => setView(item.view)} onDrop={onDrop} />
      </div>
      {open && role && accounts.map((a) => {
        const sub: View = { kind: "role", role, accountId: a.id };
        return (
          <Indent key={a.id} level={1} className="max-[1100px]:hidden">
            <NavItem dot={accountColor(colors, all, a.id)} label={a.email} count={unreadOf(a.id)} active={sameView(view, sub)} onClick={() => setView(sub)} />
          </Indent>
        );
      })}
    </>
  );
}

export function Sidebar() {
  const { module, accounts, folders, accountFilter, view, setView, setAccount, openSettings, backend, moveTo, moveToFolder, scheduledCount, setScheduledOpen, lockEnabled, lockNow } = useMail(useShallow((s) => ({ module: s.module, lockEnabled: (s.lock?.method ?? "off") !== "off", lockNow: s.lockNow, scheduledCount: s.scheduled.length, setScheduledOpen: s.setScheduledOpen, moveTo: s.moveTo, moveToFolder: s.moveToFolder, accounts: s.accounts, folders: s.folders, accountFilter: s.accountFilter, view: s.view, setView: s.setView, setAccount: s.setAccount, openSettings: s.openSettings, backend: s.backend })));
  const scoped = folders.filter((f) => f.accountId !== LOCAL_ACCOUNT && (!accountFilter || f.accountId === accountFilter));
  const localFolders = folders.filter((f) => f.accountId === LOCAL_ACCOUNT);
  /** Non lus d'une boîte : des comptes affichés, ou d'un seul. */
  const unread = (role: string, accountId?: string) => scoped.filter((f) => f.role === role && (!accountId || f.accountId === accountId)).reduce((n, f) => n + f.unreadCount, 0);
  /** Boîtes où l'on peut déposer une conversation (archives, corbeille, spam, réception), sauf la vue affichée. */
  const dropFor = (v: View) => {
    const role = v.kind === "role" && isDestination(v.role) ? v.role : undefined;
    return role && !sameView(v, view) ? (ids: number[]) => moveTo(ids, role) : undefined;
  };
  // Vue unifiée : chaque boîte se déplie en une entrée par compte, comme dans Mail.
  const unified = !accountFilter && accounts.length > 1;
  const [expanded, setExpanded] = useState(readExpanded);
  const toggle = (role: Role) => {
    const next = expanded.includes(role) ? expanded.filter((r) => r !== role) : [...expanded, role];
    setExpanded(next);
    pref.set(EXPANDED_KEY, JSON.stringify(next));
  };
  /** Rôles présents par compte (`compte:rôle`), calculés une fois par mise à jour des dossiers. */
  const boxes = useMemo(() => new Set(folders.map((f) => `${f.accountId}:${f.role}`)), [folders]);
  /** Seuls la boîte de réception et « Non lus » affichent un compteur. */
  const countFor = (i: NavItemData) => (i.view.kind === "unread" || (i.view.kind === "role" && i.view.role === "inbox") ? unread("inbox") : undefined);
  const custom = scoped.filter((f) => f.role === null);
  const current = accounts.find((a) => a.id === accountFilter);
  const serverTargets = (current ? [current] : accounts).map((a) => ({ id: a.id, label: accountLabel(a) }));
  const syncing = accounts.some((a) => a.syncStatus === "syncing");
  const backfillLeft = useMail((s) => Object.values(s.backfill).reduce((n, v) => n + v, 0));
  const errored = accounts.find((a) => a.syncStatus === "error");
  const pendingActions = accounts.reduce((n, a) => n + a.pendingActions, 0); // actions hors ligne à rejouer
  const pendingCopies = accounts.reduce((n, a) => n + a.pendingCopies, 0); // copies dans « Envoyés » à déposer
  const copyError = accounts.find((a) => a.pendingCopyError)?.pendingCopyError ?? null;
  const lastSync = accounts.map((a) => a.lastSyncAt).filter(Boolean).sort().pop() ?? null;

  return (
    <aside className="row-span-2 flex h-full min-h-0 flex-col border-r border-border bg-sidebar">
      {/* macOS : zone de glisser sous les feux tricolores en surimpression ; ailleurs, barre de titre native */}
      <div {...dragRegion} className={cn("shrink-0", isMac ? "h-[46px]" : "h-3")} />

      <ModuleSwitch />

      {module === "mail" && <div className="px-2.5 pb-2">
        <Dropdown.Root>
          <Dropdown.Trigger asChild>
            <button className="press flex h-10 w-full items-center gap-2.5 rounded-lg px-2 text-left hover:bg-hover max-[1100px]:justify-center max-[1100px]:px-0">
              <span className="inline-flex h-7 w-7 shrink-0 items-center justify-center rounded-lg bg-gradient-to-br from-accent to-[#8b5cf6] text-white shadow-card">
                {current ? <span className="text-[11px] font-bold">{accountLabel(current)[0].toUpperCase()}</span> : <Layers size={14} />}
              </span>
              <span className="min-w-0 flex-1 max-[1100px]:hidden">
                <span className="block truncate text-[13px] font-semibold leading-tight">{current ? accountLabel(current) : t("sidebar:allMailboxes")}</span>
                <span className="block truncate text-[11px] leading-tight text-muted">{current ? current.email : t("sidebar:accountCount", { count: accounts.length })}</span>
              </span>
              <ChevronsUpDown size={14} className="shrink-0 text-faint max-[1100px]:hidden" />
            </button>
          </Dropdown.Trigger>
          <Dropdown.Portal>
            <Dropdown.Content align="start" sideOffset={6} className="anim-fade-in z-[70] w-[236px] rounded-xl bg-elevated p-1.5 shadow-pop">
              {[{ id: null as string | null, label: t("sidebar:allMailboxes"), sub: t("sidebar:unified") }, ...accounts.map((a) => ({ id: a.id as string | null, label: accountLabel(a), sub: a.email }))].map((o) => (
                <Dropdown.Item
                  key={o.id ?? "all"}
                  onSelect={() => setAccount(o.id)}
                  className="flex cursor-default items-center gap-2 rounded-md px-2 py-1.5 text-[13px] outline-none data-[highlighted]:bg-hover"
                >
                  <span className="min-w-0 flex-1">
                    <span className="block truncate font-medium">{o.label}</span>
                    <span className="block truncate text-[11px] text-muted">{o.sub}</span>
                  </span>
                  {accountFilter === o.id && <Check size={14} className="text-accent" />}
                </Dropdown.Item>
              ))}
              <Dropdown.Separator className={menuSeparatorCls} />
              <Dropdown.Item onSelect={() => openSettings("accounts")} className="flex cursor-default items-center gap-2 rounded-md px-2 py-1.5 text-[13px] text-muted outline-none data-[highlighted]:bg-hover data-[highlighted]:text-fg">
                <Settings size={14} /> {t("sidebar:manageAccounts")}
              </Dropdown.Item>
            </Dropdown.Content>
          </Dropdown.Portal>
        </Dropdown.Root>
      </div>}

      {module === "calendar" ? null : module === "contacts" ? (
        <div className="px-2.5 pb-2">
          <Tip label={t("contacts:new")} kbd="C" side="right">
            <button onClick={() => void loadContactsStore().then((m) => m.useContacts.getState().startNew())} className="press flex h-9 w-full items-center justify-center gap-2 rounded-lg bg-accent text-[13px] font-medium text-white shadow-card hover:opacity-90">
              <UserPlus size={15} /> <span className="max-[1100px]:hidden">{t("contacts:new")}</span>
            </button>
          </Tip>
        </div>
      ) : <div className="px-2.5 pb-2">
        <Tip label={t("sidebar:newMessage")} kbd="C" side="right">
          <button onClick={() => useComposer.getState().compose()} onPointerEnter={() => void loadComposer()} onFocus={() => void loadComposer()} className="press flex h-9 w-full items-center justify-center gap-2 rounded-lg bg-accent text-[13px] font-medium text-white shadow-card hover:opacity-90">
            <PenSquare size={15} /> <span className="max-[1100px]:hidden">{t("sidebar:newMessage")}</span>
          </button>
        </Tip>
      </div>}

      {module === "calendar" ? (
        <nav className="min-h-0 flex-1 space-y-px overflow-y-auto px-2.5 pb-3" aria-label={t("sidebar:calendar")}>
          <Suspense fallback={null}><CalendarNav /></Suspense>
        </nav>
      ) : module === "contacts" ? (
        <nav className="min-h-0 flex-1 space-y-px overflow-y-auto px-2.5 pb-3" aria-label={t("sidebar:contacts")}>
          <Suspense fallback={null}><ContactsNav /></Suspense>
        </nav>
      ) : <nav className="min-h-0 flex-1 space-y-px overflow-y-auto px-2.5 pb-3" aria-label={t("sidebar:folders")}>
        {NAV_MAILBOXES.map((i) => {
          const role = i.view.kind === "role" ? i.view.role : null;
          if (!role) return <NavItem key={i.label} icon={i.icon} label={i.label} count={countFor(i)} active={sameView(view, i.view)} onClick={() => setView(i.view)} onDrop={dropFor(i.view)} />;
          const subs = unified ? accounts.filter((a) => boxes.has(`${a.id}:${role}`)) : [];
          return (
            <MailboxEntry
              key={i.label} item={i} count={countFor(i)} accounts={subs} open={subs.length > 0 && expanded.includes(role)} onToggle={() => toggle(role)}
              view={view} setView={setView} onDrop={dropFor(i.view)} unreadOf={(id) => (role === "inbox" ? unread("inbox", id) : undefined)}
            />
          );
        })}

        <p className="px-2.5 pb-1 pt-4 text-[10.5px] font-semibold uppercase tracking-wider text-faint max-[1100px]:hidden">{t("sidebar:smartViews")}</p>
        <div className="hidden pt-3 max-[1100px]:block" />
        {NAV_SMART.map((i) => (
          <NavItem key={i.label} icon={i.icon} label={i.label} count={countFor(i)} active={sameView(view, i.view)} onClick={() => setView(i.view)} />
        ))}

        {scheduledCount > 0 && <NavItem icon={Clock} label={t("sidebar:scheduled")} count={scheduledCount} active={false} onClick={() => setScheduledOpen(true)} />}

        <FolderSection title={t("sidebar:foldersTitle")} icon={Inbox} folders={custom} targets={serverTargets} newLabel={t("sidebar:newFolder")} view={view} setView={setView} moveToFolder={moveToFolder} />
        <FolderSection
          title={t("sidebar:local")} hint={t("sidebar:localHint")} icon={HardDrive} folders={localFolders} targets={LOCAL_TARGET} newLabel={t("sidebar:newLocalFolder")}
          header={<IconButton label={t("sidebar:import")} tooltipSide="right" onClick={() => useMail.getState().setImportOpen(true)}><Download size={14} /></IconButton>}
          view={view} setView={setView} moveToFolder={moveToFolder}
        />
      </nav>}

      <UpdateBanner />

      <div className="flex items-center gap-1 border-t border-border px-2.5 py-2 max-[1100px]:flex-col">
        <div className="min-w-0 flex-1 px-1 text-[11px] text-muted max-[1100px]:hidden">
          {backend.demo ? (
            <span className="inline-flex items-center gap-1.5 whitespace-nowrap rounded-full bg-accent-soft px-2 py-0.5 font-medium text-accent">{t("sidebar:demo")}</span>
          ) : errored ? (
            <span className="flex items-center gap-1.5 text-danger" title={describeStored(errored.syncError) ?? undefined}>● {t("sidebar:syncError")}</span>
          ) : backfillLeft > 0 ? (
            <span className="flex items-center gap-1.5" title={t("sidebar:backfillHint")}><Spinner size={11} /> {t("sidebar:backfill", { n: formatNumber(backfillLeft) })}</span>
          ) : syncing ? (
            <span className="flex items-center gap-1.5"><Spinner size={11} /> {t("sidebar:syncing")}</span>
          ) : pendingActions > 0 ? (
            <span className="flex items-center gap-1.5 text-warn" title={t("sidebar:actionsPendingHint")}><span className="h-1.5 w-1.5 rounded-full bg-warn" /> {t("sidebar:actionsPending", { count: pendingActions })}</span>
          ) : pendingCopies > 0 ? (
            <span className="flex items-center gap-1.5 text-warn" title={describeStored(copyError) ?? undefined}><span className="h-1.5 w-1.5 rounded-full bg-warn" /> {t("sidebar:copiesPending", { count: pendingCopies })}</span>
          ) : (
            <span className="flex items-center gap-1.5"><span className="h-1.5 w-1.5 rounded-full bg-success" /> {t("sidebar:synced", { when: relativeTime(lastSync) })}</span>
          )}
        </div>
        <DiskEncryptionBadge />
        <DndIndicator />
        <IconButton label={t("sidebar:sync")} tooltipSide="top" onClick={() => accounts.forEach((a) => void backend.syncNow(a.id))}>
          <RefreshCw size={15} />
        </IconButton>
        {lockEnabled && (
          <IconButton label={t("sidebar:lock")} tooltipSide="top" onClick={() => void lockNow()}>
            <Lock size={15} />
          </IconButton>
        )}
        <IconButton label={t("sidebar:agent")} tooltipSide="top" onClick={() => openSettings("agent")}>
          <Bot size={15} />
        </IconButton>
        <IconButton label={settingsLabel()} kbd="mod+," tooltipSide="top" onClick={() => openSettings("accounts")}>
          <Settings size={15} />
        </IconButton>
      </div>
    </aside>
  );
}

/** Nouvelle version publiée (vérification : lib/update.ts) : installation en un clic, puis redémarrage. */
function UpdateBanner() {
  const { available, status, error } = useUpdate(useShallow((s) => ({ available: s.available, status: s.status, error: s.error })));
  if (!available) return null;
  const installing = status === "installing";
  const install = () => void installUpdate();
  return (
    <>
      <div className="mx-2.5 mb-2 rounded-lg bg-accent-soft px-3 py-2 text-[12px] max-[1100px]:hidden">
        <p className="font-medium text-accent">{t("sidebar:updateAvailable", { version: available })}</p>
        {error && <p className="mt-0.5 text-danger">{error}</p>}
        <button disabled={installing} onClick={install} className={cn(btnPrimary, "mt-1.5 h-7 gap-1.5 rounded-md px-2.5 text-[12px] shadow-none")}>
          {installing ? <><Spinner size={11} /> {t("sidebar:installing")}</> : <><Download size={13} /> {t("sidebar:install")}</>}
        </button>
      </div>
      <div className="mb-1 hidden justify-center max-[1100px]:flex">
        <IconButton label={error ?? t("sidebar:installVersion", { version: available })} tooltipSide="right" disabled={installing} onClick={install} className="text-accent">
          {installing ? <Spinner size={13} /> : <Download size={15} />}
        </IconButton>
      </div>
    </>
  );
}
