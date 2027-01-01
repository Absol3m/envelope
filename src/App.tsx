import { lazy, Suspense, useEffect } from "react";
import { loadComposer } from "@/lib/lazy";
import { useShallow } from "zustand/react/shallow";
import { Reader } from "@/components/Reader";
import { Sidebar } from "@/components/Sidebar";
import { TopBar } from "@/components/TopBar";
import { ThreadList } from "@/components/ThreadList";
import { Toasts } from "@/components/Toasts";
import { TooltipProvider } from "@/components/ui/primitives";
import { useShortcuts } from "@/hooks/useShortcuts";
import { isTauri } from "@/lib/api";
import { useAutoLock } from "@/lib/autolock";
import { useComposer } from "@/lib/composer";
import { notifyAlarm, notifyNewMail, type SyncedPayload } from "@/lib/notify";
import type { AlarmNotice } from "@/lib/bindings/AlarmNotice";
import { startUpdateChecks } from "@/lib/update";
import { useMail } from "@/lib/store";
import { dragRegion } from "@/lib/platform";
import { t as tr } from "@/lib/i18n";
import { describeStored } from "@/lib/backendError";
import { loadContactsStore } from "@/lib/lazy";
import { useSyncAccounts } from "@/lib/syncAccounts";
import { invalidateSenderCards } from "@/lib/senderCards";

/** Application verrouillée : le moteur refuserait toute lecture, les écouteurs d'événements s'abstiennent. */
const isLocked = () => useMail.getState().lock?.locked === true;

// Écrans rarement ouverts : chargés à la demande, hors du paquet initial.
const Onboarding = lazy(() => import("@/components/Onboarding").then((m) => ({ default: m.Onboarding })));
const Composer = lazy(() => loadComposer().then((m) => ({ default: m.Composer })));
const Palette = lazy(() => import("@/components/Palette").then((m) => ({ default: m.Palette })));
const Settings = lazy(() => import("@/components/Settings").then((m) => ({ default: m.Settings })));
const LockScreen = lazy(() => import("@/components/LockScreen").then((m) => ({ default: m.LockScreen })));
const ScheduledDialog = lazy(() => import("@/components/ScheduledDialog").then((m) => ({ default: m.ScheduledDialog })));
const ImportDialog = lazy(() => import("@/components/ImportDialog").then((m) => ({ default: m.ImportDialog })));
const ContactsView = lazy(() => import("@/components/contacts/ContactsView").then((m) => ({ default: m.ContactsView })));
const SyncAccountDialog = lazy(() => import("@/components/SyncAccountDialog").then((m) => ({ default: m.SyncAccountDialog })));
const CalendarView = lazy(() => import("@/components/calendar/CalendarView").then((m) => ({ default: m.CalendarView })));
const ShortcutsHelp = lazy(() => import("@/components/Shortcuts").then((m) => ({ default: m.ShortcutsHelp })));

/** Objet affiché dans un message d'état : « (sans objet) » quand il est vide. */
const noSubject = (subject: string) => subject || tr("list:noSubject");

export default function App() {
  const module = useMail((s) => s.module);
  const addingAccount = useSyncAccounts((s) => s.adding !== null);
  const { ready, needsOnboarding, density, paletteOpen, settingsOpen, helpOpen, importOpen, scheduledOpen, locked, autoLockSecs, lockEnabled } = useMail(
    useShallow((s) => ({ locked: s.lock?.locked === true, autoLockSecs: s.lock?.timeoutSecs ?? 0, lockEnabled: (s.lock?.method ?? "off") !== "off", scheduledOpen: s.scheduledOpen && s.scheduled.length > 0, importOpen: s.importOpen, ready: s.ready, needsOnboarding: s.needsOnboarding, density: s.density, paletteOpen: s.paletteOpen, settingsOpen: s.settingsTab !== null, helpOpen: s.helpOpen })),
  );
  const composing = useComposer((s) => s.draft !== null);
  useShortcuts();

  useEffect(() => {
    void useMail.getState().init();
    if (!isTauri()) return;
    // Événements du démon de synchro : la liste se met à jour sans geste de l'utilisateur.
    const unlisten: Promise<() => void>[] = [];
    import("@tauri-apps/api/event").then(({ listen }) => {
      unlisten.push(listen<SyncedPayload>("mail:synced", (e) => {
        const locked = isLocked();
        if (!locked) void useMail.getState().reload({ silent: true }); // verrouillé, le moteur refuserait
        void notifyNewMail(e.payload, useMail.getState().notify, locked);
      }));
      // Message envoyé, aussitôt montré dans « Envoyés » (avant que le serveur n'ait la copie).
      unlisten.push(listen("sent-copy:shown", () => {
        if (isLocked()) return;
        const { view, reload, refreshAccounts } = useMail.getState();
        void refreshAccounts(); // « copies en attente » (barre latérale, réglages)
        const showsSent = view.kind !== "role" || view.role === "sent"; // les autres boîtes se relisent à la synchro
        if (showsSent) void reload({ silent: true });
      }));
      unlisten.push(listen<{ accountId: string; remaining: number }>("mail:backfill", (e) => useMail.getState().setBackfill(e.payload.accountId, e.payload.remaining)));
      unlisten.push(listen<{ accountId: string; error: string }>("actions:dropped", (e) => {
        useMail.getState().toast({ message: tr("common:actionDropped", { error: describeStored(e.payload.error) }), tone: "error", duration: 8000 });
      }));
      unlisten.push(listen("mail:status", () => { if (!isLocked()) void useMail.getState().refreshAccounts(); }));
      // Synchro des carnets terminée : fiches des expéditeurs oubliées, carnet relu s'il est affiché.
      unlisten.push(listen("contacts:changed", () => {
        invalidateSenderCards();
        if (isLocked()) return;
        if (useMail.getState().module === "contacts") void loadContactsStore().then((m) => m.useContacts.getState().refresh());
        void useSyncAccounts.getState().refresh(); // état de la dernière synchro
      }));
      // Synchro des agendas terminée, ou invitation rangée à l'arrivée du courrier : agenda relu s'il est affiché.
      unlisten.push(listen("calendar:changed", () => {
        if (isLocked()) return;
        if (useMail.getState().module === "calendar") void import("@/lib/calendar").then((m) => m.useCalendar.getState().refresh());
        void useSyncAccounts.getState().refresh();
      }));
      unlisten.push(listen<number>("reminders:fired", (e) => {
        if (isLocked()) return;
        const { toast, reload } = useMail.getState();
        void reload({ silent: true });
        toast({ message: tr("notify:conversationsBack", { count: e.payload }) });
      }));
      unlisten.push(listen<AlarmNotice>("calendar:alarm", (e) => {
        const { notify, toast } = useMail.getState();
        void notifyAlarm(e.payload, notify, (message) => toast({ message, duration: 10000 }));
      }));
      unlisten.push(listen<number>("calendar:unsent", (e) => {
        useMail.getState().toast({ message: tr("calendar:unsent", { count: e.payload }), tone: "error", duration: 8000 });
      }));
      unlisten.push(listen<{ subject: string; error: string }>("sent-copy:failed", (e) => {
        useMail.getState().toast({ message: tr("composer:sentNoCopy", { subject: noSubject(e.payload.subject), error: describeStored(e.payload.error) }), tone: "error", duration: 8000 });
      }));
      unlisten.push(listen<string>("sent-copy:local", (e) => {
        useMail.getState().toast({ message: tr("composer:sentCopyLocal", { error: describeStored(e.payload) }), tone: "error", duration: 8000 });
      }));
      unlisten.push(listen<{ subject: string; error: string | null; outbox: boolean } | null>("scheduled:changed", (e) => {
        const { toast, refreshScheduled } = useMail.getState();
        void refreshScheduled();
        if (e.payload) toast(e.payload.error ? { message: tr("scheduled:sendFailedFor", { subject: noSubject(e.payload.subject), error: describeStored(e.payload.error) }), tone: "error", duration: 8000 } : { message: tr(e.payload.outbox ? "scheduled:outboxSent" : "scheduled:sentFor", { subject: noSubject(e.payload.subject) }) });
      }));
    });
    return () => void unlisten.forEach((p) => p.then((fn) => fn()));
  }, []);

  useEffect(startUpdateChecks, []);
  useAutoLock(autoLockSecs, lockEnabled && !locked);

  if (!ready) return <div className="h-full bg-bg" {...dragRegion} />;
  if (locked) return <Suspense fallback={null}><LockScreen /></Suspense>;

  return (
    <TooltipProvider delayDuration={350}>
      {needsOnboarding ? (
        <Suspense fallback={null}><Onboarding /></Suspense>
      ) : (
        <div
          data-density={density}
          className="grid h-full grid-cols-[232px_minmax(340px,420px)_minmax(0,1fr)] grid-rows-[auto_minmax(0,1fr)] max-[1100px]:grid-cols-[60px_minmax(320px,380px)_minmax(0,1fr)]"
        >
          <Sidebar />
          {module === "calendar" ? (
            <Suspense fallback={null}><CalendarView /></Suspense>
          ) : module === "contacts" ? (
            <Suspense fallback={null}><ContactsView /></Suspense>
          ) : (
            <>
              <TopBar />
              <ThreadList />
              <Reader />
            </>
          )}
        </div>
      )}
      <Suspense fallback={null}>
        {composing && <Composer />}
        {paletteOpen && <Palette />}
        {settingsOpen && <Settings />}
        {helpOpen && <ShortcutsHelp />}
        {importOpen && <ImportDialog />}
        {scheduledOpen && <ScheduledDialog />}
        {addingAccount && <SyncAccountDialog />}
      </Suspense>
      <Toasts />
    </TooltipProvider>
  );
}
