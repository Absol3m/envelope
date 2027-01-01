// Comptes de synchro de la boîte de démonstration : mêmes choix que le moteur (`src-tauri/src/sync_accounts`), en
// mémoire ; un carnet et un agenda vides chacun, rien ne part sur le réseau.
import type { Backend, SyncAccount, SyncKind } from "./api";
import { demoAccountCalendar, demoDropAccountCalendars } from "./mockCalendar";
import { demoAccountBook, demoDropAccountBooks } from "./mockContacts";
import { t } from "./i18n";
import { delay } from "./mockDelay";

const ACCOUNTS: SyncAccount[] = [];
let nextId = 1;

const host = (url: string) => url.replace(/^\w+:\/\//, "").split("/")[0];

function addAccount(kind: SyncKind, label: string, mailAccountId: string | null = null): Promise<SyncAccount> {
  const webcal = kind === "webcal";
  const a: SyncAccount = { id: `sync-${nextId++}`, kind, label, url: null, username: null, mailAccountId, lastSyncAt: new Date().toISOString(), syncError: null, contacts: !webcal, calendars: true, calendarUrl: null };
  ACCOUNTS.push(a);
  if (a.contacts) demoAccountBook(a.id);
  demoAccountCalendar(a.id, webcal ? label : t("demo:calendar.remoteCalendar"), webcal);
  return delay(a, 400);
}

export const demoSyncAccounts: Pick<Backend, "syncAccounts" | "addDavAccount" | "addOauthSyncAccount" | "addJmapSyncAccount" | "addWebcalAccount" | "removeSyncAccount" | "setSyncService" | "syncAccountsNow"> = {
  syncAccounts: () => delay(ACCOUNTS.map((a) => ({ ...a }))),
  addDavAccount: (url, _calendarUrl, username) => addAccount("dav", `${username} (${host(url)})`),
  addOauthSyncAccount: (kind) => addAccount(kind, kind === "google" ? "camille@gmail.com" : "camille@outlook.com"),
  addJmapSyncAccount: (mailAccountId) => addAccount("jmap", mailAccountId, mailAccountId),
  addWebcalAccount: (url) => addAccount("webcal", t("demo:calendar.subscription", { host: host(url) })),
  removeSyncAccount: (id) => {
    ACCOUNTS.splice(ACCOUNTS.findIndex((a) => a.id === id), 1);
    demoDropAccountBooks(id);
    demoDropAccountCalendars(id);
    return delay(undefined);
  },
  setSyncService: (id, service, on) => {
    const a = ACCOUNTS.find((x) => x.id === id);
    if (a && a[service] !== on) {
      a[service] = on;
      if (service === "contacts") (on ? demoAccountBook : demoDropAccountBooks)(id);
      else if (on) demoAccountCalendar(id, t("demo:calendar.remoteCalendar"), false);
      else demoDropAccountCalendars(id);
    }
    return delay(undefined);
  },
  syncAccountsNow: (id) => {
    for (const a of ACCOUNTS.filter((x) => id === null || x.id === id)) a.lastSyncAt = new Date().toISOString();
    return delay(undefined, 300);
  },
};
