import * as Dropdown from "@radix-ui/react-dropdown-menu";
import { useEffect, useState, type ReactNode } from "react";
import { BellOff } from "lucide-react";
import { weekdayTimeOf } from "@/lib/format";
import { t } from "@/lib/i18n";
import { dndUntil, inQuietHours, nextMorning, type NotifyPrefs } from "@/lib/notify";
import { useShallow } from "zustand/react/shallow";
import { useMail } from "@/lib/store";
import { IconButton, menuContentCls, menuItemCls, menuSeparatorCls } from "./ui/primitives";

const HOUR = 3_600_000;

/** Heure courante, relue chaque minute : fin d'une pause, début ou fin des heures calmes. */
export function useMinute(): Date {
  const [now, setNow] = useState(() => new Date());
  useEffect(() => {
    const id = window.setInterval(() => setNow(new Date()), 60_000);
    return () => window.clearInterval(id);
  }, []);
  return now;
}

/** État de « Ne pas déranger » pour l'affichage : pause en cours, heures calmes, ou rien. */
export function dndStatus(p: NotifyPrefs, now = new Date()): string | null {
  const until = dndUntil(p, now.getTime());
  if (until === Infinity) return t("notify:dnd.untilOff");
  if (until !== null) return t("notify:dnd.until", { when: weekdayTimeOf(new Date(until)) });
  return inQuietHours(p.quiet, now) ? t("notify:dnd.quiet") : null;
}

/** Choix proposés (menu, palette) : reprendre si une pause est en cours, sinon les durées de pause. Libellés complets,
 *  lisibles hors du menu. */
export function dndChoices(p: NotifyPrefs): { label: string; dnd: () => number | null }[] {
  if (dndUntil(p) !== null) return [{ label: t("notify:dnd.resume"), dnd: () => null }];
  return [
    { label: t("notify:dnd.hour"), dnd: () => Date.now() + HOUR },
    { label: t("notify:dnd.morning"), dnd: () => nextMorning() },
    { label: t("notify:dnd.forever"), dnd: () => Infinity },
  ];
}

/** Menu de pause ; `trigger` : le bouton qui l'ouvre ; `settingsLink` : lien vers les réglages (hors des réglages). */
export function DndMenu({ trigger, status, settingsLink = false }: { trigger: ReactNode; status: string | null; settingsLink?: boolean }) {
  const { notify, setNotify, openSettings } = useMail(useShallow((s) => ({ notify: s.notify, setNotify: s.setNotify, openSettings: s.openSettings })));
  return (
    <Dropdown.Root>
      <Dropdown.Trigger asChild>{trigger}</Dropdown.Trigger>
      <Dropdown.Portal>
        <Dropdown.Content side="top" align="start" sideOffset={6} className={`${menuContentCls} min-w-[240px]`}>
          <Dropdown.Label className="px-2.5 py-1 text-[11px] text-muted">{status ?? t("notify:dnd.title")}</Dropdown.Label>
          {dndChoices(notify).map((c) => <Dropdown.Item key={c.label} onSelect={() => setNotify({ dnd: c.dnd() })} className={menuItemCls}>{c.label}</Dropdown.Item>)}
          {settingsLink && (<>
            <Dropdown.Separator className={menuSeparatorCls} />
            <Dropdown.Item onSelect={() => openSettings("appearance")} className={menuItemCls}>{t("notify:dnd.settings")}</Dropdown.Item>
          </>)}
        </Dropdown.Content>
      </Dropdown.Portal>
    </Dropdown.Root>
  );
}

/** Barre latérale : n'apparaît que pendant une pause ou les heures calmes (la place y est comptée, comme pour la
 *  pastille de chiffrement) ; on suspend depuis la palette ou les réglages. */
export function DndIndicator() {
  const notify = useMail((s) => s.notify);
  const status = dndStatus(notify, useMinute());
  if (!notify.enabled || !status) return null;
  return <DndMenu status={status} settingsLink trigger={<IconButton label={status} tooltipSide="top" active><BellOff size={15} /></IconButton>} />;
}
