import * as Dropdown from "@radix-ui/react-dropdown-menu";
import { CloudUpload, X } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import type { ShareProgress, ShareService } from "@/lib/api";
import { withSharedLink } from "@/lib/compose";
import { useComposer } from "@/lib/composer";
import { fileSize } from "@/lib/format";
import { t as tr } from "@/lib/i18n";
import { SHARE_NAMES } from "@/lib/share";
import { useMail } from "@/lib/store";
import { cn, errText } from "@/lib/utils";
import { IconButton, menuContentCls, menuItemCls, menuSeparatorCls } from "./ui/primitives";

type Upload = ShareProgress & { uploadId: string; service: string };

/** Grosses pièces jointes par lien : choix du service, dépôts en cours (progression, annulation) et
 *  paragraphe du lien ajouté au message, avant la signature. Fermer la fenêtre annule les dépôts. */
export function useShareUploads(draftId: string | undefined, onBodyChanged: () => void) {
  const { backend, toast } = useMail.getState();
  const [uploads, setUploads] = useState<Upload[]>([]);
  const running = useRef(new Set<string>());
  // Brouillon fermé ou remplacé : ses dépôts n'ont plus de message où mettre leur lien.
  useEffect(() => {
    const ids = running.current;
    return () => ids.forEach((id) => void backend.shareCancel(id));
  }, [backend, draftId]);

  const start = async (service: ShareService) => {
    const uploadId = crypto.randomUUID();
    running.current.add(uploadId);
    // Mise à jour en place : plusieurs dépôts gardent leur ordre.
    const progress = (p: ShareProgress) => setUploads((l) => {
      const next = { ...p, uploadId, service: service.label };
      return l.some((u) => u.uploadId === uploadId) ? l.map((u) => (u.uploadId === uploadId ? next : u)) : [...l, next];
    });
    try {
      const link = await backend.shareUpload(service.id, uploadId, progress);
      const draft = useComposer.getState().draft;
      if (!link || !draft || draft.id !== draftId) return;
      const account = useMail.getState().accounts.find((a) => a.id === draft.accountId);
      useComposer.getState().update({ html: withSharedLink(draft, account, link) });
      onBodyChanged();
    } catch (e) {
      toast({ message: tr("composer:share.failed", { error: errText(e) }), tone: "error" });
    } finally {
      running.current.delete(uploadId);
      setUploads((l) => l.filter((u) => u.uploadId !== uploadId));
    }
  };
  return { uploads, start };
}

export function ShareButton({ onPick }: { onPick: (s: ShareService) => void }) {
  const { backend, openSettings } = useMail.getState();
  const [services, setServices] = useState<ShareService[] | null>(null);
  return (
    <Dropdown.Root onOpenChange={(o) => o && void backend.shareServices().then(setServices).catch(() => setServices([]))}>
      <Dropdown.Trigger asChild>
        <IconButton label={tr("composer:share.button")} tooltipSide="top"><CloudUpload size={16} /></IconButton>
      </Dropdown.Trigger>
      <Dropdown.Portal>
        <Dropdown.Content side="top" align="start" sideOffset={8} className={cn(menuContentCls, "anim-fade-in z-[70] min-w-[240px] max-w-[340px]")}>
          <div className="px-2.5 py-1 text-[11px] text-faint">{tr("composer:share.hint")}</div>
          {services?.map((s) => (
            <Dropdown.Item key={s.id} onSelect={() => onPick(s)} className={cn(menuItemCls, "flex items-baseline gap-2")}>
              <span className="shrink-0">{SHARE_NAMES[s.kind]}</span>
              <span className="min-w-0 truncate text-[12px] text-muted">{s.label}</span>
            </Dropdown.Item>
          ))}
          {services?.length === 0 && <div className="px-2.5 py-1.5 text-muted">{tr("composer:share.none")}</div>}
          <Dropdown.Separator className={menuSeparatorCls} />
          <Dropdown.Item onSelect={() => openSettings("accounts")} className={menuItemCls}>{tr("composer:share.manage")}</Dropdown.Item>
        </Dropdown.Content>
      </Dropdown.Portal>
    </Dropdown.Root>
  );
}

export function ShareUploads({ uploads }: { uploads: Upload[] }) {
  const backend = useMail((s) => s.backend);
  if (uploads.length === 0) return null;
  return (
    <ul className="shrink-0 space-y-1.5 border-t border-border px-3 py-2" aria-label={tr("composer:share.uploading")}>
      {uploads.map((u) => {
        const pct = u.total ? Math.round((u.sent / u.total) * 100) : 0;
        return (
          <li key={u.uploadId} className="flex items-center gap-2 text-[12.5px]">
            <CloudUpload size={13} className="shrink-0 text-muted" />
            <span className="min-w-0 flex-1 truncate" title={u.names.join(", ")}>{tr("composer:share.progress", { names: u.names.join(", "), service: u.service })}</span>
            <span className="tnum shrink-0 text-muted">{fileSize(u.sent)} / {fileSize(u.total)}</span>
            <progress className="h-1.5 w-20 shrink-0 accent-[var(--accent)]" value={pct} max={100} aria-label={`${pct} %`} />
            <button type="button" aria-label={tr("composer:share.cancel")} onClick={() => void backend.shareCancel(u.uploadId)} className="press rounded p-0.5 text-muted hover:bg-active hover:text-fg"><X size={12} /></button>
          </li>
        );
      })}
    </ul>
  );
}
