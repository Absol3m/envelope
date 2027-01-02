// @vitest-environment jsdom
import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { AddAccountForm } from "@/components/AddAccountForm";
import { t } from "../i18n";
import { demoBackend } from "../mock";
import { useMail } from "../store";

beforeAll(() => {
  (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
});
let root: Root | undefined;
afterEach(async () => {
  await act(async () => root?.unmount());
  document.body.innerHTML = "";
  vi.useRealTimers();
});

const hasButton = (host: HTMLElement, label: string) => [...host.querySelectorAll("button")].some((b) => b.textContent === label);
const passwordPlaceholder = (host: HTMLElement) => host.querySelector<HTMLInputElement>('input[type="password"]')?.placeholder;

/** Saisit l'adresse et attend la détection (délai de frappe + latence de la démo). */
async function typed(email: string) {
  vi.useFakeTimers();
  useMail.setState({ backend: demoBackend });
  const host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
  await act(async () => { root!.render(createElement(AddAccountForm)); });
  const input = host.querySelector<HTMLInputElement>('input[type="email"]')!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, email);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await act(async () => { await vi.advanceTimersByTimeAsync(1000); });
  return host;
}

describe("ajout d'un compte : mots de passe d'application", () => {
  it("iCloud : l'aide et le lien vers la page d'Apple s'affichent, le champ demande un mot de passe d'application", async () => {
    const host = await typed("alex@icloud.com");
    expect(host.textContent).toContain(t("accountForm:appPasswords.icloud"));
    expect(hasButton(host, t("accountForm:appPasswords.howTo"))).toBe(true);
    expect(passwordPlaceholder(host)).toBe(t("accountForm:appPassword"));
  });

  it("Outlook.com : pas d'option mot de passe, Microsoft les refuse tous", async () => {
    const host = await typed("alex@outlook.com");
    expect(host.textContent).toContain(t("accountForm:appPasswords.microsoft"));
    expect(hasButton(host, t("accountForm:appPassword"))).toBe(false);
  });

  it("serveur sans exigence connue : aucune aide", async () => {
    const host = await typed("alex@exemple-inconnu.fr");
    expect(host.textContent).not.toContain(t("accountForm:appPasswords.howTo"));
    expect(passwordPlaceholder(host)).toBe(t("accountForm:passwordOrApp"));
  });
});
