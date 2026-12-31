import * as Dropdown from "@radix-ui/react-dropdown-menu";
import { Cake, Copy, Download, Globe, ImagePlus, Mail, MapPin, MoreHorizontal, Pencil, Phone, Search, StickyNote, UserPlus, Users } from "lucide-react";
import { lazy, Suspense, useEffect, useMemo, type ReactNode } from "react";
import { useShallow } from "zustand/react/shallow";
import type { Contact, ContactSummary, Labeled } from "@/lib/api";
import { useComposer } from "@/lib/composer";
import { labelText, photoOf, sectionOf, targetBook, useContacts } from "@/lib/contacts";
import { birthday } from "@/lib/format";
import { t as tr } from "@/lib/i18n";
import { dragRegion, isEditable } from "@/lib/platform";
import { useMail } from "@/lib/store";
import { cn, openExternal } from "@/lib/utils";
import { Avatar, btnGhost, btnPrimary, IconButton, inputCls, menuContentCls, menuItemCls, Spinner } from "../ui/primitives";

const ContactEditor = lazy(() => import("./ContactEditor").then((m) => ({ default: m.ContactEditor })));
const DuplicatesDialog = lazy(() => import("./DuplicatesDialog").then((m) => ({ default: m.DuplicatesDialog })));
const AddAccountDialog = lazy(() => import("./AddAccountDialog").then((m) => ({ default: m.AddAccountDialog })));

/** Espace « Contacts » : liste à gauche, fiche (ou modification) à droite. Occupe les deux colonnes du courrier. */
export function ContactsView() {
  const { editing, duplicatesOpen, addAccountOpen } = useContacts(useShallow((s) => ({ editing: s.editing, duplicatesOpen: s.duplicatesOpen, addAccountOpen: s.addAccountOpen })));
  useEffect(() => { void useContacts.getState().refresh(); }, []);
  useContactShortcuts();
  return (
    <div className="col-span-2 col-start-2 row-span-2 row-start-1 grid min-h-0 grid-cols-[minmax(320px,380px)_minmax(0,1fr)] max-[1100px]:grid-cols-[minmax(280px,340px)_minmax(0,1fr)]">
      <ContactList />
      <section className="flex min-h-0 flex-col bg-bg">
        {editing ? <Suspense fallback={null}><ContactEditor key={editing.id ?? "new"} draft={editing} /></Suspense> : <ContactPane />}
      </section>
      {duplicatesOpen && <Suspense fallback={null}><DuplicatesDialog /></Suspense>}
      {addAccountOpen && <Suspense fallback={null}><AddAccountDialog /></Suspense>}
    </div>
  );
}

/** J/K ou flèches : fiche suivante ou précédente ; / : recherche ; C : nouvelle fiche ; E ou Entrée : modifier ; Échap. */
function useContactShortcuts() {
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const mail = useMail.getState();
      if (mail.module !== "contacts" || mail.paletteOpen || mail.settingsTab || mail.helpOpen || useComposer.getState().draft) return;
      const s = useContacts.getState();
      if (e.key === "Escape" && !s.duplicatesOpen && !s.addAccountOpen) { if (s.editing) s.cancelEdit(); else void s.select(null); return; }
      if (isEditable(e.target) || e.metaKey || e.ctrlKey || e.altKey || s.editing || s.duplicatesOpen || s.addAccountOpen) return;
      const move = (d: number) => {
        const i = s.list.findIndex((c) => c.id === s.selectedId);
        const next = s.list[Math.min(s.list.length - 1, Math.max(0, i + d))];
        if (next) { e.preventDefault(); void s.select(next.id); document.querySelector(`[data-contact="${next.id}"]`)?.scrollIntoView({ block: "nearest" }); }
      };
      switch (e.key) {
        case "j": case "ArrowDown": move(1); break;
        case "k": case "ArrowUp": move(-1); break;
        case "/": e.preventDefault(); document.getElementById("contact-search")?.focus(); break;
        case "c": e.preventDefault(); s.startNew(); break;
        case "e": case "Enter": if (s.contact) { e.preventDefault(); s.edit(); } break;
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);
}

function ContactList() {
  const { list, loading, query, selectedId, setQuery, select, groupId, groups, books, bookId } = useContacts(
    useShallow((s) => ({ list: s.list, loading: s.loading, query: s.query, selectedId: s.selectedId, setQuery: s.setQuery, select: s.select, groupId: s.groupId, groups: s.groups, books: s.books, bookId: s.bookId })),
  );
  const sections = useMemo(() => {
    const out: { letter: string; rows: ContactSummary[] }[] = [];
    for (const c of list) {
      const letter = sectionOf(c.name);
      if (out.at(-1)?.letter !== letter) out.push({ letter, rows: [] });
      out.at(-1)!.rows.push(c);
    }
    return out;
  }, [list]);
  const book = books.find((b) => b.id === bookId);
  const title = groupId !== null ? groups.find((g) => g.id === groupId)?.name ?? "" : book ? book.name ?? tr("contacts:defaultBook") : tr("contacts:all");
  return (
    <section className="flex min-h-0 flex-col border-r border-border bg-bg" aria-label={tr("contacts:listLabel")}>
      <div {...dragRegion} className="flex h-[46px] shrink-0 items-center gap-2 border-b border-border px-3">
        <div className="relative flex-1">
          <Search size={14} className="pointer-events-none absolute left-2.5 top-1/2 -translate-y-1/2 text-faint" />
          <input id="contact-search" value={query} onChange={(e) => setQuery(e.target.value)} placeholder={tr("contacts:search")} aria-label={tr("contacts:search")} className={cn(inputCls, "h-8 pl-8")} />
        </div>
        <IconButton label={tr("contacts:new")} kbd="C" onClick={() => useContacts.getState().startNew()}><UserPlus size={16} /></IconButton>
      </div>
      <div className="flex items-baseline justify-between px-4 pb-1 pt-3">
        <h2 className="truncate text-[15px] font-semibold tracking-tight">{title}</h2>
        <span className="tnum shrink-0 text-[11.5px] text-muted">{tr("contacts:count", { count: list.length })}</span>
      </div>
      <div className="min-h-0 flex-1 overflow-y-auto pb-3">
        {loading && list.length === 0 ? (
          <div className="flex justify-center pt-10"><Spinner /></div>
        ) : list.length === 0 ? (
          <EmptyList searching={query.trim() !== ""} />
        ) : sections.map((sec) => (
          <div key={sec.letter} className="[content-visibility:auto]">
            <div className="sticky top-0 z-[1] bg-bg/90 px-4 py-1 text-[11px] font-semibold text-faint backdrop-blur">{sec.letter}</div>
            {sec.rows.map((c) => (
              <button key={c.id} data-contact={c.id} onClick={() => void select(c.id)} aria-current={c.id === selectedId ? "true" : undefined}
                className={cn("press mx-2 flex w-[calc(100%-1rem)] items-center gap-3 rounded-lg px-2 py-1.5 text-left", c.id === selectedId ? "bg-active" : "hover:bg-hover")}>
                <Avatar name={c.name} address={c.email} size={32} photo={photoOf(c)} />
                <span className="min-w-0 flex-1">
                  <span className="block truncate text-[13px] font-medium">{c.name || tr("contacts:noName")}</span>
                  <span className="block truncate text-[11.5px] text-muted">{c.org && c.org !== c.name ? c.org : c.email ?? "\u00a0"}</span>
                </span>
              </button>
            ))}
          </div>
        ))}
      </div>
    </section>
  );
}

function EmptyList({ searching }: { searching: boolean }) {
  const target = useContacts(targetBook);
  if (searching) return <p className="px-4 pt-8 text-center text-[13px] text-muted">{tr("contacts:noResults")}</p>;
  return (
    <div className="flex flex-col items-center gap-3 px-6 pt-12 text-center">
      <Users size={28} className="text-faint" />
      <p className="text-[13px] text-muted">{tr("contacts:emptyHint")}</p>
      <div className="flex gap-2">
        <button className={cn(btnPrimary, "h-8 px-3 text-[12.5px]")} onClick={() => useContacts.getState().startNew()}><UserPlus size={14} /> {tr("contacts:new")}</button>
        <button className={cn(btnGhost, "h-8 px-3 text-[12.5px]")} onClick={() => void useContacts.getState().importInto(target)}><Download size={14} /> {tr("contacts:import")}</button>
      </div>
    </div>
  );
}

function ContactPane() {
  const { contact, selectedId } = useContacts(useShallow((s) => ({ contact: s.contact, selectedId: s.selectedId })));
  if (!contact) {
    return (
      <>
        <div {...dragRegion} className="h-[46px] shrink-0 border-b border-border" />
        <div className="flex flex-1 items-center justify-center text-[13px] text-faint">{selectedId === null ? tr("contacts:pick") : <Spinner />}</div>
      </>
    );
  }
  return <ContactCard c={contact} />;
}

/** Ligne d'une fiche : icône, libellé (Domicile, Travail…), valeur. */
function Row({ icon: Icon, label, children }: { icon: typeof Mail; label?: string; children: ReactNode }) {
  return (
    <div className="flex gap-3 py-1.5">
      <Icon size={15} className="mt-[3px] shrink-0 text-faint" />
      <div className="min-w-0 flex-1">
        {label && <div className="text-[11px] text-muted">{label}</div>}
        <div className="break-words text-[13.5px]">{children}</div>
      </div>
    </div>
  );
}

const valueLabel = (l: Labeled) => labelText(l.label) + (l.pref ? ` · ${tr("contacts:preferred")}` : "");

function copy(text: string) {
  void navigator.clipboard.writeText(text).then(() => useMail.getState().toast({ message: tr("contacts:copied"), duration: 3000 }), () => undefined);
}

function ContactCard({ c }: { c: Contact }) {
  const { books, groups, edit, remove, setGroup, select, setPhoto, exportContacts } = useContacts(
    useShallow((s) => ({ books: s.books, groups: s.groups, edit: s.edit, remove: s.remove, setGroup: s.setGroup, select: s.select, setPhoto: s.setPhoto, exportContacts: s.exportContacts })),
  );
  const readOnly = books.find((b) => b.id === c.bookId)?.readOnly ?? false;
  const backend = useMail((s) => s.backend);
  const subtitle = [c.title, [c.org, c.department].filter(Boolean).join(" · ")].filter(Boolean).join(" — ");
  const write = (list: { name: string; address: string }[]) => useComposer.getState().compose(list);
  const primary = c.emails.find((e) => e.pref) ?? c.emails[0];
  const hasDetails = c.emails.length > 0 || c.phones.length > 0 || c.addresses.length > 0 || !!c.birthday || c.urls.length > 0 || !!c.note;
  const confirmDelete = async () => {
    if (await backend.confirm(tr(c.group ? "contacts:confirmDeleteGroup" : "contacts:confirmDelete", { name: c.fullName }), tr("contacts:delete"))) await remove([c.id]);
  };
  const showMessages = (address: string) => {
    const mail = useMail.getState();
    mail.setModule("mail");
    mail.setQuery(`from:${address}`);
  };
  return (
    <>
      <div {...dragRegion} className="flex h-[46px] shrink-0 items-center justify-end gap-0.5 border-b border-border px-3">
        {primary && <IconButton label={tr("contacts:write")} onClick={() => write([{ name: c.fullName, address: primary.value }])}><Mail size={16} /></IconButton>}
        {primary && <IconButton label={tr("contacts:messages")} onClick={() => showMessages(primary.value)}><Search size={16} /></IconButton>}
        {!readOnly && <IconButton label={tr("contacts:edit")} kbd="E" onClick={edit}><Pencil size={16} /></IconButton>}
        <Dropdown.Root>
          <Dropdown.Trigger asChild><IconButton label={tr("contacts:more")}><MoreHorizontal size={16} /></IconButton></Dropdown.Trigger>
          <Dropdown.Portal>
            <Dropdown.Content align="end" sideOffset={6} className={cn(menuContentCls, "anim-fade-in z-[70] min-w-[200px]")}>
              <Dropdown.Item className={menuItemCls} onSelect={() => void exportContacts([c.id], null, c.fullName)}>{tr("contacts:exportOne")}</Dropdown.Item>
              {!readOnly && <Dropdown.Item className={cn(menuItemCls, "text-danger")} onSelect={() => void confirmDelete()}>{tr(c.group ? "contacts:deleteGroup" : "contacts:delete")}</Dropdown.Item>}
            </Dropdown.Content>
          </Dropdown.Portal>
        </Dropdown.Root>
      </div>
      <div className="min-h-0 flex-1 overflow-y-auto">
        <div className="mx-auto max-w-[620px] px-8 pb-10 pt-8">
          <header className="flex items-center gap-5">
            <Dropdown.Root>
              <Dropdown.Trigger disabled={readOnly || c.group} aria-label={tr("contacts:photo")} className="group/photo relative shrink-0 rounded-full">
                {c.group ? <span className="inline-flex h-[72px] w-[72px] items-center justify-center rounded-full bg-accent-soft text-accent"><Users size={30} /></span> : <Avatar name={c.fullName} address={primary?.value} size={72} photo={photoOf(c)} />}
                {!readOnly && !c.group && <span className="absolute inset-0 hidden items-center justify-center rounded-full bg-black/40 text-white group-hover/photo:flex"><ImagePlus size={20} /></span>}
              </Dropdown.Trigger>
              <Dropdown.Portal>
                <Dropdown.Content align="start" sideOffset={6} className={cn(menuContentCls, "anim-fade-in z-[70] min-w-[180px]")}>
                  <Dropdown.Item className={menuItemCls} onSelect={() => void setPhoto(c.id, true)}>{tr("contacts:changePhoto")}</Dropdown.Item>
                  {c.hasPhoto && <Dropdown.Item className={menuItemCls} onSelect={() => void setPhoto(c.id, false)}>{tr("contacts:removePhoto")}</Dropdown.Item>}
                </Dropdown.Content>
              </Dropdown.Portal>
            </Dropdown.Root>
            <div className="min-w-0">
              <h1 className="select-text text-[22px] font-semibold leading-tight tracking-tight">{c.fullName || tr("contacts:noName")}</h1>
              {c.nickname && <p className="select-text text-[13px] text-muted">« {c.nickname} »</p>}
              {subtitle && <p className="select-text text-[13px] text-muted">{subtitle}</p>}
            </div>
          </header>

          {(hasDetails || !c.group) && <div className="mt-6 select-text divide-y divide-border rounded-xl border border-border px-4 py-1">
            {c.emails.map((e) => (
              <Row key={`e${e.value}`} icon={Mail} label={valueLabel(e)}>
                <button className="text-accent hover:underline" onClick={() => write([{ name: c.fullName, address: e.value }])}>{e.value}</button>
              </Row>
            ))}
            {c.phones.map((p) => (
              <Row key={`p${p.value}`} icon={Phone} label={valueLabel(p)}>
                <span className="inline-flex items-center gap-1.5">{p.value}<IconButton label={tr("contacts:copy")} onClick={() => copy(p.value)}><Copy size={13} /></IconButton></span>
              </Row>
            ))}
            {c.addresses.map((a, i) => (
              <Row key={`a${i}`} icon={MapPin} label={labelText(a.label)}>
                <span className="whitespace-pre-line">{[a.street, [a.postcode, a.locality].filter(Boolean).join(" "), a.region, a.country].filter(Boolean).join("\n")}</span>
              </Row>
            ))}
            {c.birthday && <Row icon={Cake} label={tr("contacts:birthday")}>{birthday(c.birthday)}</Row>}
            {c.urls.map((u) => (
              <Row key={`u${u.value}`} icon={Globe} label={labelText(u.label)}>
                {/^https?:\/\//i.test(u.value) ? <button className="text-accent hover:underline" onClick={() => void openExternal(u.value)}>{u.value}</button> : u.value}
              </Row>
            ))}
            {c.note && <Row icon={StickyNote} label={tr("contacts:note")}><span className="whitespace-pre-wrap">{c.note}</span></Row>}
            {!hasDetails && <p className="py-3 text-[13px] text-faint">{tr("contacts:nothing")}</p>}
          </div>}

          {!c.group && c.groupIds.length > 0 && (
            <div className="mt-5 flex flex-wrap items-center gap-1.5">
              <span className="mr-1 text-[11.5px] text-muted">{tr("contacts:groups")}</span>
              {c.groupIds.map((id) => {
                const g = groups.find((x) => x.id === id);
                return g ? <button key={id} onClick={() => setGroup(id)} className="press rounded-full bg-hover px-2.5 py-0.5 text-[12px] hover:bg-active">{g.name}</button> : null;
              })}
            </div>
          )}

          {c.group && <GroupMembers group={c} onOpen={(id) => void select(id)} onWrite={write} />}
        </div>
      </div>
    </>
  );
}

function GroupMembers({ group, onOpen, onWrite }: { group: Contact; onOpen(id: number): void; onWrite(to: { name: string; address: string }[]): void }) {
  const list = useContacts((s) => s.list);
  const members = list.filter((m) => group.memberIds.includes(m.id));
  const reachable = members.filter((m) => m.email).map((m) => ({ name: m.name, address: m.email! }));
  return (
    <div className="mt-6">
      <div className="mb-2 flex items-center justify-between">
        <h2 className="text-[13px] font-semibold">{tr("contacts:members", { count: group.memberIds.length })}</h2>
        {reachable.length > 0 && <button className={cn(btnGhost, "h-7 px-2.5 text-[12px]")} onClick={() => onWrite(reachable)}><Mail size={13} /> {tr("contacts:writeGroup")}</button>}
      </div>
      {members.length === 0 ? <p className="text-[13px] text-faint">{tr("contacts:noMembers")}</p> : (
        <div className="rounded-xl border border-border p-1">
          {members.map((m) => (
            <button key={m.id} onClick={() => onOpen(m.id)} className="press flex w-full items-center gap-3 rounded-lg px-2 py-1.5 text-left hover:bg-hover">
              <Avatar name={m.name} address={m.email} size={26} photo={photoOf(m)} />
              <span className="min-w-0 flex-1 truncate text-[13px]">{m.name}</span>
              <span className="truncate text-[12px] text-muted">{m.email}</span>
            </button>
          ))}
        </div>
      )}
    </div>
  );
}
