// @vitest-environment jsdom
import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { ThreadList } from "@/components/ThreadList";
import { TooltipProvider } from "@/components/ui/primitives";
import type { ThreadSummary } from "../api";
import { demoBackend } from "../mock";
import { useMail } from "../store";

const VIEWPORT = 600;
const ROW = 54;

beforeAll(() => {
  (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
  // jsdom n'a pas de mise en page : on lui donne une fenêtre de 600 px et des lignes de 54 px.
  class RO { constructor(private cb: ResizeObserverCallback) {} observe(el: Element) { this.cb([{ target: el, contentRect: { width: 400, height: VIEWPORT } } as ResizeObserverEntry], this as unknown as ResizeObserver); } unobserve() {} disconnect() {} }
  vi.stubGlobal("ResizeObserver", RO);
  (document.defaultView as unknown as { ResizeObserver: typeof RO }).ResizeObserver = RO; // la bibliothèque lit celui de la fenêtre du document
  Element.prototype.getBoundingClientRect = function () { return { width: 400, height: (this as HTMLElement).dataset.index ? ROW : VIEWPORT, top: 0, left: 0, right: 400, bottom: 0, x: 0, y: 0, toJSON() {} } as DOMRect; };
  Object.defineProperty(HTMLElement.prototype, "offsetHeight", { configurable: true, get() { return (this as HTMLElement).dataset.index ? ROW : VIEWPORT; } });
  Object.defineProperty(HTMLElement.prototype, "offsetWidth", { configurable: true, get() { return 400; } });
  Object.defineProperty(HTMLElement.prototype, "clientHeight", { configurable: true, get() { return VIEWPORT; } });
  Object.defineProperty(HTMLElement.prototype, "clientWidth", { configurable: true, get() { return 400; } });
  Element.prototype.scrollTo = function () {};
});
afterEach(() => { document.body.innerHTML = ""; });

const summary = (i: number): ThreadSummary => ({ id: i + 1, accountId: "a", subject: `Objet ${i + 1}`, snippet: "aperçu", lastMessageAt: new Date(Date.UTC(2026, 0, 1) - i * 3_600_000).toISOString(), messageCount: 1, unreadCount: 0, isStarred: false, isPinned: false, hasAttachments: false, fromName: "Zoe", fromAddr: "zoe@x.fr", participants: null, folderId: 1, reminderKind: null, reminderDue: null, reminderFired: null, category: "priority" });

describe("liste des conversations", () => {
  it("ne met dans le DOM que les lignes visibles, quel que soit le nombre de conversations chargées", async () => {
    useMail.setState({ backend: demoBackend, threads: Array.from({ length: 3000 }, (_, i) => summary(i)), hasMore: false, threadsLoading: false, ready: true, view: { kind: "role", role: "inbox" }, query: "", category: "all" });
    const host = document.body.appendChild(document.createElement("div"));
    await act(async () => { createRoot(host).render(createElement(TooltipProvider, null, createElement(ThreadList))); });
    await act(async () => { await new Promise((r) => setTimeout(r, 50)); }); // le fenêtrage se calcule après la mesure du conteneur
    const options = host.querySelectorAll('[role="option"]');
    expect(options.length).toBeGreaterThan(5);
    expect(options.length).toBeLessThan(60); // 3000 conversations chargées : une quarantaine de lignes dans le DOM, pas 3000
    // Les lecteurs d'écran connaissent la taille réelle de la liste et la position de chaque ligne.
    expect(options[0].getAttribute("aria-setsize")).toBe("3000");
    expect(options[0].getAttribute("aria-posinset")).toBe("1");
    expect(host.textContent).toContain("Objet 1");
    expect(host.textContent).not.toContain("Objet 2999");
  });

  it("la liste est focalisable et désigne la conversation sélectionnée (aria-activedescendant)", async () => {
    useMail.setState({ backend: demoBackend, threads: Array.from({ length: 30 }, (_, i) => summary(i)), hasMore: false, threadsLoading: false, ready: true, view: { kind: "role", role: "inbox" }, query: "", category: "all", selectedId: 3 });
    const host = document.body.appendChild(document.createElement("div"));
    await act(async () => { createRoot(host).render(createElement(TooltipProvider, null, createElement(ThreadList))); });
    await act(async () => { await new Promise((r) => setTimeout(r, 50)); });
    const list = host.querySelector('[role="listbox"]')!;
    expect(list.getAttribute("tabindex")).toBe("0");
    expect(list.getAttribute("aria-activedescendant")).toBe("thread-3");
    expect(host.querySelector("#thread-3")?.getAttribute("role")).toBe("option");
  });
  it("vue de plusieurs comptes : pastille du compte sur chaque ligne ; un seul compte affiché : aucune", async () => {
    const accounts = [{ id: "a", email: "a@x.fr" }, { id: "b", email: "b@y.fr" }] as ReturnType<typeof useMail.getState>["accounts"];
    const threads = [summary(0), { ...summary(1), accountId: "b" }];
    const render = async () => {
      document.body.innerHTML = "";
      const host = document.body.appendChild(document.createElement("div"));
      await act(async () => { createRoot(host).render(createElement(TooltipProvider, null, createElement(ThreadList))); });
      await act(async () => { await new Promise((r) => setTimeout(r, 50)); });
      return [...host.querySelectorAll('[role="option"] [role="img"]')].map((e) => e.getAttribute("title"));
    };
    useMail.setState({ backend: demoBackend, accounts, accountFilter: null, threads, hasMore: false, threadsLoading: false, ready: true, view: { kind: "role", role: "inbox" }, query: "", category: "all" });
    expect(await render()).toEqual(["a@x.fr", "b@y.fr"]);
    useMail.setState({ view: { kind: "role", role: "inbox", accountId: "a" }, threads: [summary(0)] });
    expect(await render()).toEqual([]);
  });
});
