// Éléments de la barre latérale partagés par les espaces (courrier, agenda, contacts) : entrée de navigation,
// titre de section, menu d'une entrée, saisie d'un nom.
import * as Dropdown from "@radix-ui/react-dropdown-menu";
import { MoreHorizontal } from "lucide-react";
import { useState, type DragEvent, type ReactNode } from "react";
import { cn } from "@/lib/utils";
import { t } from "@/lib/i18n";
import { DRAG_TYPE, parseDragIds, type NavItem as NavItemData } from "@/lib/views";
import { menuContentCls } from "./primitives";

type Icon = NavItemData["icon"];

/** Dépôt d'une conversation glissée depuis la liste : `onDrop` reçoit son identifiant. `dot` : pastille de couleur
 *  (un compte) à la place de l'icône. */
export function NavItem({ icon: Icon, dot, label, count, active, onClick, onDrop }: { icon?: Icon; dot?: string; label: string; count?: number; active: boolean; onClick: () => void; onDrop?: (threadIds: number[]) => void }) {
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
      {Icon ? <Icon size={16} strokeWidth={active ? 2.1 : 1.8} className={cn("shrink-0", active && "text-accent")} />
        : <span aria-hidden className="mx-[4px] h-2 w-2 shrink-0 rounded-full" style={{ background: dot }} />}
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

/** Titre de section ; `caps` : en petites capitales (pas pour un nom de compte, une adresse). */
export function NavHeading({ children, action, caps = true }: { children: ReactNode; action?: ReactNode; caps?: boolean }) {
  return (
    <>
      <div className="flex items-center px-2.5 pb-1 pt-4 max-[1100px]:hidden">
        <p className={cn("min-w-0 flex-1 truncate text-faint", caps ? "text-[10.5px] font-semibold uppercase tracking-wider" : "text-[12px] font-semibold")}>{children}</p>
        {action}
      </div>
      <div className="hidden pt-3 max-[1100px]:block" />
    </>
  );
}

/** Menu d'actions d'une entrée, révélé au survol de son parent (`group/item`). */
export function ItemMenu({ label, className, children }: { label: string; className?: string; children: ReactNode }) {
  return (
    <Dropdown.Root>
      <Dropdown.Trigger asChild>
        <button aria-label={label} className={cn("press hidden rounded p-1 text-muted hover:text-fg group-hover/item:block data-[state=open]:block max-[1100px]:hidden", className)}>
          <MoreHorizontal size={14} />
        </button>
      </Dropdown.Trigger>
      <Dropdown.Portal>
        <Dropdown.Content align="start" sideOffset={4} className={cn(menuContentCls, "anim-fade-in z-[70] min-w-[200px]")}>{children}</Dropdown.Content>
      </Dropdown.Portal>
    </Dropdown.Root>
  );
}
