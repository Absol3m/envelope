// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { accountColor } from "../accountColor";
import { SWATCHES } from "../colors";
import { newMessageAccount, setComposeFrom } from "../composer";
import { scopeAccount, useMail } from "../store";
import { sameView, viewTitle, type View } from "../views";

const tick = (ms: number) => vi.advanceTimersByTimeAsync(ms);
async function boot() {
  const p = useMail.getState().enterDemo();
  await tick(1000);
  await p;
}

const initial = useMail.getState();
beforeEach(() => {
  useMail.setState(initial, true);
  localStorage.clear();
  vi.useFakeTimers();
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.useRealTimers();
});

describe("boîte unifiée", () => {
  it("une sous-boîte dépliée ne montre que les conversations de son compte, avec le comportement de sa boîte", async () => {
    await boot();
    const [pro, perso] = useMail.getState().accounts;
    const unified = useMail.getState().threads;
    expect(new Set(unified.map((t) => t.accountId))).toEqual(new Set([pro.id, perso.id]));

    useMail.getState().setView({ kind: "role", role: "inbox", accountId: perso.id });
    await tick(1000);
    const s = useMail.getState();
    expect(scopeAccount(s)).toBe(perso.id);
    expect(s.threads.length).toBeGreaterThan(0);
    expect(s.threads.every((t) => t.accountId === perso.id)).toBe(true);
    expect(viewTitle(s.view)).toBe(viewTitle({ kind: "role", role: "inbox" })); // même titre que la boîte, compte en plus dans la liste
  });

  it("choisir un compte garde la boîte affichée, pour ce compte", async () => {
    await boot();
    const [pro, perso] = useMail.getState().accounts;
    useMail.getState().setView({ kind: "role", role: "sent", accountId: perso.id });
    useMail.getState().setAccount(pro.id);
    const s = useMail.getState();
    expect(s.view).toEqual({ kind: "role", role: "sent" });
    expect(scopeAccount(s)).toBe(pro.id);
  });

  it("une sous-boîte n'est pas la boîte unifiée", () => {
    const all: View = { kind: "role", role: "inbox" };
    expect(sameView(all, { kind: "role", role: "inbox", accountId: "a" })).toBe(false);
    expect(sameView({ kind: "role", role: "inbox", accountId: "a" }, { kind: "role", role: "inbox", accountId: "a" })).toBe(true);
  });

  it("nouveau message : le compte du réglage, sinon celui de la boîte affichée, sinon le premier", async () => {
    await boot();
    const [pro, perso] = useMail.getState().accounts;
    expect(newMessageAccount(useMail.getState())).toBe(pro.id);
    useMail.getState().setView({ kind: "role", role: "inbox", accountId: perso.id });
    expect(newMessageAccount(useMail.getState())).toBe(perso.id);
    setComposeFrom(pro.id);
    expect(newMessageAccount(useMail.getState())).toBe(pro.id);
    setComposeFrom("compte-retiré");
    expect(newMessageAccount(useMail.getState())).toBe(perso.id);
  });

  it("couleurs : la choisie, sinon une par rang, distincte de la pastille « non lu » pour le premier compte", () => {
    const accounts = [{ id: "a" }, { id: "b" }];
    const a = accountColor({}, accounts, "a");
    const b = accountColor({}, accounts, "b");
    expect(a).not.toBe(b);
    expect(a).not.toBe(SWATCHES[0]);
    expect(accountColor({ a: SWATCHES[0] }, accounts, "a")).toBe(SWATCHES[0]);
  });
});
