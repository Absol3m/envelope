// Éléments de la barre latérale partagés par les espaces (courrier, contacts) : entrée de navigation, saisie d'un nom.
import { useState, type DragEvent } from "react";
import { cn } from "@/lib/utils";
import { t } from "@/lib/i18n";
import { DRAG_TYPE, parseDragIds, type NavItem as NavItemData } from "@/lib/views";

type Icon = NavItemData["icon"];

/** Dépôt d'une conversation glissée depuis la liste : `onDrop` reçoit son identifiant. */
export function NavItem({ icon: Icon, label, count, active, onClick, onDrop }: { icon: Icon; label: string; count?: number; active: boolean; onClick: () => void; onDrop?: (threadIds: number[]) => void }) {
  const [over, setOver] = useState(false);
  const accepts = (e: DragEvent) => onDrop !== undefined && e.dataTransfer.types.includes(DRAG_TYPE);
  return (
    <button
      onClick={onClick}
      data-drop={onDrop ? "" : undefined}
      data-over={over ? "" : undefined}
      onDragOver={(e) => { if (accepts(e)) { e.preventDefault(); e.dataTransfer.dropEffect = "move"; setOver(true); } }}
      onDragLeave={(e) => { if (!e.currentTarget.contains(e.relatedTarget as Node)) setOver(false); }}
      onDrop={(e) => {
        setOver(false);
        const ids = parseDragIds(e.dataTransfer.getData(DRAG_TYPE));
        if (accepts(e) && ids.length > 0) { e.preventDefault(); onDrop?.(ids); }
      }}
      title={label}
      aria-current={active ? "page" : undefined}
      className={cn(
        "nav-target press group flex h-[30px] w-full items-center gap-2.5 rounded-md px-2.5 text-left text-[13px] font-medium max-[1100px]:justify-center max-[1100px]:px-0",
        active ? "bg-active text-fg" : "text-muted hover:bg-hover hover:text-fg",
      )}
    >
      <Icon size={16} strokeWidth={active ? 2.1 : 1.8} className={cn("shrink-0", active && "text-accent")} />
      <span className="flex-1 truncate max-[1100px]:hidden">{label}</span>
      {count ? <span className={cn("tnum text-[11px] font-semibold max-[1100px]:hidden", active ? "text-fg" : "text-faint")}>{count}</span> : null}
    </button>
  );
}

export function NameInput({ value, onChange, onDone, onCancel, label = t("sidebar:folderName"), placeholder }: { value: string; onChange(v: string): void; onDone(): void; onCancel(): void; label?: string; placeholder?: string }) {
  return (
    <input
      autoFocus
      value={value}
      maxLength={80}
      aria-label={label}
      placeholder={placeholder}
      onChange={(e) => onChange(e.target.value)}
      onBlur={onDone}
      onKeyDown={(e) => {
        if (e.key === "Enter") onDone();
        else if (e.key === "Escape") { e.stopPropagation(); onCancel(); }
      }}
      className="selectable my-px h-[30px] w-full rounded-md border border-accent/60 bg-bg px-2.5 text-[13px] outline-none ring-[3px] ring-accent-soft"
    />
  );
}
