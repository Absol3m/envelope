import * as Dropdown from "@radix-ui/react-dropdown-menu";
import { AlertTriangle, Check, MoreHorizontal, RefreshCw } from "lucide-react";
import { useShallow } from "zustand/react/shallow";
import type { SyncAccount, SyncService } from "@/lib/api";
import { describeStored } from "@/lib/backendError";
import { relativeTime } from "@/lib/format";
import { t as tr } from "@/lib/i18n";
import { useMail } from "@/lib/store";
import { useSyncAccounts } from "@/lib/syncAccounts";
import { cn } from "@/lib/utils";
import { NavHeading } from "./ui/nav";
import { IconButton, menuContentCls, menuItemCls, menuSeparatorCls } from "./ui/primitives";

/** En-tête d'un compte de synchro dans la barre latérale (carnets ou agendas) : nom, état de la dernière synchro,
 *  synchro immédiate, ce qu'il synchronise, retrait. */
export function SyncAccountHeading({ account: a }: { account: SyncAccount }) {
  const { syncing, syncNow, remove, setService } = useSyncAccounts(
    useShallow((s) => ({ syncing: s.syncing.includes(a.id), syncNow: s.syncNow, remove: s.remove, setService: s.setService })),
  );
  const backend = useMail((s) => s.backend);
  const error = describeStored(a.syncError);
  const failed = !!error && !syncing;
  const status = syncing ? tr("syncAccounts:syncing") : error ?? (a.lastSyncAt ? tr("syncAccounts:syncedAgo", { when: relativeTime(a.lastSyncAt) }) : tr("syncAccounts:neverSynced"));
  const confirmRemove = async () => {
    if (await backend.confirm(tr("syncAccounts:confirmRemove", { name: a.label }), tr("syncAccounts:remove"))) await remove(a.id);
  };
  /** Un compte garde au moins un service ; un abonnement n'a que son agenda. */
  const services: SyncService[] = a.kind === "webcal" ? [] : ["contacts", "calendars"];
  const only = a.contacts !== a.calendars;
  return (
    <>
      <NavHeading action={
        <span className="flex items-center">
          <IconButton label={tr("syncAccounts:syncNow")} tooltipSide="right" onClick={() => void syncNow(a.id)}><RefreshCw size={13} className={cn(syncing && "animate-spin")} /></IconButton>
          <Dropdown.Root>
            <Dropdown.Trigger asChild><IconButton label={tr("syncAccounts:optionsFor", { name: a.label })}><MoreHorizontal size={14} /></IconButton></Dropdown.Trigger>
            <Dropdown.Portal>
              <Dropdown.Content align="start" sideOffset={4} className={cn(menuContentCls, "anim-fade-in z-[70] min-w-[200px]")}>
                <Dropdown.Item className={menuItemCls} onSelect={() => void syncNow(a.id)}>{tr("syncAccounts:syncNow")}</Dropdown.Item>
                {services.length > 0 && <Dropdown.Separator className={menuSeparatorCls} />}
                {services.map((s) => (
                  <Dropdown.CheckboxItem key={s} checked={a[s]} disabled={a[s] && only} onCheckedChange={(on) => void setService(a.id, s, on)}
                    className={cn(menuItemCls, "flex items-center gap-2 data-[disabled]:opacity-50")}>
                    <span className="w-3.5"><Dropdown.ItemIndicator><Check size={13} /></Dropdown.ItemIndicator></span>
                    {tr(`syncAccounts:service.${s}`)}
                  </Dropdown.CheckboxItem>
                ))}
                <Dropdown.Separator className={menuSeparatorCls} />
                <Dropdown.Item className={cn(menuItemCls, "text-danger")} onSelect={() => void confirmRemove()}>{tr("syncAccounts:remove")}</Dropdown.Item>
              </Dropdown.Content>
            </Dropdown.Portal>
          </Dropdown.Root>
        </span>
      } caps={false}>
        <span title={a.label}>{a.label}</span>
      </NavHeading>
      <p title={status} className={cn("-mt-0.5 mb-0.5 flex items-center gap-1 truncate px-2.5 text-[11px] max-[1100px]:hidden", failed ? "text-danger" : "text-faint")}>
        {failed && <AlertTriangle size={11} className="shrink-0" />}<span className="truncate">{status}</span>
      </p>
    </>
  );
}
