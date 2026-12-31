import { Plus, Search, Star, X } from "lucide-react";
import { useEffect, useMemo, useRef, useState, type KeyboardEvent, type ReactNode } from "react";
import { useShallow } from "zustand/react/shallow";
import type { ContactDraft, ContactLabel, ContactSummary, Labeled, PostalAddress } from "@/lib/api";
import { labelText, sortContacts, useContacts } from "@/lib/contacts";
import { t as tr } from "@/lib/i18n";
import { dragRegion, isMac, shortcut } from "@/lib/platform";
import { useMail } from "@/lib/store";
import { cn } from "@/lib/utils";
import { btnGhost, btnPrimary, IconButton, inputCls } from "../ui/primitives";

const LABELS: Record<"email" | "phone" | "url" | "address", ContactLabel[]> = {
  email: ["home", "work", "other"],
  phone: ["mobile", "home", "work", "fax", "other"],
  url: ["home", "work", "other"],
  address: ["home", "work", "other"],
};

function Field({ label, children, className }: { label: string; children: ReactNode; className?: string }) {
  return (
    <label className={cn("block", className)}>
      <span className="mb-1 block text-[11.5px] font-medium text-muted">{label}</span>
      {children}
    </label>
  );
}

function LabelSelect({ kinds, value, onChange }: { kinds: ContactLabel[]; value: ContactLabel; onChange(l: ContactLabel): void }) {
  return (
    <select value={value} onChange={(e) => onChange(e.target.value as ContactLabel)} aria-label={tr("contacts:labelKind")} className={cn(inputCls, "h-8 w-[110px] shrink-0 px-2")}>
      {kinds.map((k) => <option key={k} value={k}>{labelText(k)}</option>)}
    </select>
  );
}

function Block({ title, children, onAdd, addLabel }: { title: string; children: ReactNode; onAdd?: () => void; addLabel?: string }) {
  return (
    <section className="mt-6">
      <h3 className="mb-2 text-[12px] font-semibold uppercase tracking-wider text-faint">{title}</h3>
      <div className="space-y-2">{children}</div>
      {onAdd && <button onClick={onAdd} className="press mt-2 inline-flex items-center gap-1 text-[12.5px] font-medium text-accent hover:underline"><Plus size={13} /> {addLabel}</button>}
    </section>
  );
}

/** Liste modifiable (adresses, téléphones, sites) : nature, valeur, préférée, retrait. */
function LabeledList({ kind, items, onChange, type, placeholder }: { kind: keyof typeof LABELS; items: Labeled[]; onChange(next: Labeled[]): void; type: string; placeholder: string }) {
  const set = (i: number, patch: Partial<Labeled>) => onChange(items.map((x, j) => (j === i ? { ...x, ...patch } : patch.pref ? { ...x, pref: false } : x)));
  return (
    <>
      {items.map((it, i) => (
        <div key={i} className="flex items-center gap-2">
          <LabelSelect kinds={LABELS[kind]} value={it.label} onChange={(label) => set(i, { label })} />
          <input type={type} value={it.value} onChange={(e) => set(i, { value: e.target.value })} placeholder={placeholder} className={cn(inputCls, "h-8 flex-1")} />
          <IconButton label={tr(it.pref ? "contacts:preferred" : "contacts:makePreferred")} onClick={() => set(i, { pref: !it.pref })}>
            <Star size={14} className={it.pref ? "fill-star text-star" : "text-faint"} />
          </IconButton>
          <IconButton label={tr("contacts:removeValue")} onClick={() => onChange(items.filter((_, j) => j !== i))}><X size={14} /></IconButton>
        </div>
      ))}
    </>
  );
}

const emptyAddress = (): PostalAddress => ({ street: "", locality: "", region: "", postcode: "", country: "", label: "home", pref: false });

/** Anniversaire : date complète, ou jour et mois seulement (`--MM-JJ`). */
function BirthdayInput({ value, onChange }: { value: string | null; onChange(v: string | null): void }) {
  const noYear = value?.startsWith("--") ?? false;
  const asDate = value ? (noYear ? `2000${value.slice(1)}` : value) : "";
  return (
    <div className="flex items-center gap-3">
      <input type="date" value={asDate} onChange={(e) => onChange(e.target.value ? (noYear ? `-${e.target.value.slice(4)}` : e.target.value) : null)} className={cn(inputCls, "h-8 w-[170px]")} />
      <label className="flex items-center gap-1.5 text-[12.5px] text-muted">
        <input type="checkbox" checked={noYear} disabled={!value} onChange={(e) => value && onChange(e.target.checked ? `-${asDate.slice(4)}` : `${new Date().getFullYear()}${value.slice(1)}`)} />
        {tr("contacts:noYear")}
      </label>
    </div>
  );
}

/** Personnes du carnet (membres d'un groupe) ou groupes (ceux d'une personne), cochables. */
function Picker({ options, chosen, onChange, filterable }: { options: ContactSummary[]; chosen: number[]; onChange(ids: number[]): void; filterable: boolean }) {
  const [q, setQ] = useState("");
  const shown = options.filter((o) => !q.trim() || `${o.name} ${o.email ?? ""}`.toLowerCase().includes(q.trim().toLowerCase()));
  const toggle = (id: number) => onChange(chosen.includes(id) ? chosen.filter((x) => x !== id) : [...chosen, id]);
  return (
    <div>
      {filterable && <FilterInput value={q} onChange={setQ} placeholder={tr("contacts:filterPeople")} />}
      <div className={cn("flex flex-wrap gap-1.5", filterable && "mt-2 max-h-[260px] overflow-y-auto")}>
        {shown.map((o) => (
          <button key={o.id} type="button" onClick={() => toggle(o.id)} aria-pressed={chosen.includes(o.id)}
            className={cn("press rounded-full border px-2.5 py-0.5 text-[12px]", chosen.includes(o.id) ? "border-accent bg-accent-soft text-accent" : "border-border hover:bg-hover")}>
            {o.name || o.email}
          </button>
        ))}
        {shown.length === 0 && <span className="text-[12.5px] text-faint">{tr("contacts:noResults")}</span>}
      </div>
    </div>
  );
}

/** Champ de filtre (membres d'un groupe). */
function FilterInput({ value, onChange, placeholder }: { value: string; onChange(v: string): void; placeholder: string }) {
  const ref = useRef<HTMLInputElement>(null);
  return (
    <div className="relative">
      <Search size={13} className="pointer-events-none absolute left-2.5 top-1/2 -translate-y-1/2 text-faint" />
      <input ref={ref} value={value} onChange={(e) => onChange(e.target.value)} placeholder={placeholder} className={cn(inputCls, "h-8 pl-8 pr-7")} />
      {value && <button aria-label={tr("contacts:clear")} onClick={() => { onChange(""); ref.current?.focus(); }} className="absolute right-2 top-1/2 -translate-y-1/2 text-faint hover:text-fg"><X size={13} /></button>}
    </div>
  );
}

export function ContactEditor({ draft: initial }: { draft: ContactDraft }) {
  const [d, setD] = useState(initial);
  const [more, setMore] = useState(Boolean(initial.prefix || initial.middle || initial.suffix || initial.nickname));
  const [saving, setSaving] = useState(false);
  const [people, setPeople] = useState<ContactSummary[]>([]);
  const { groups, save, cancelEdit } = useContacts(useShallow((s) => ({ groups: s.groups, save: s.save, cancelEdit: s.cancelEdit })));
  const bookGroups = useMemo(() => groups.filter((g) => g.bookId === d.bookId), [groups, d.bookId]);
  const set = <K extends keyof ContactDraft>(k: K, v: ContactDraft[K]) => setD((x) => ({ ...x, [k]: v }));

  useEffect(() => {
    if (!d.group) return;
    void useMail.getState().backend.listContacts(d.bookId, null, "").then((rows) => setPeople(sortContacts(rows)));
  }, [d.group, d.bookId]);

  const empty = d.group ? !d.fullName.trim() : ![d.fullName, d.given, d.family, d.org, d.nickname, ...d.emails.map((e) => e.value)].some((s) => s.trim());
  const submit = async () => {
    if (empty || saving) return;
    setSaving(true);
    await save(d);
    setSaving(false);
  };
  const onKeyDown = (e: KeyboardEvent) => {
    if ((isMac ? e.metaKey : e.ctrlKey) && e.key === "Enter") { e.preventDefault(); void submit(); }
  };
  const title = d.group ? tr(d.id === null ? "contacts:newGroup" : "contacts:editGroup") : tr(d.id === null ? "contacts:newContact" : "contacts:editContact");

  return (
    <div className="flex min-h-0 flex-1 flex-col" onKeyDown={onKeyDown}>
      <div {...dragRegion} className="flex h-[46px] shrink-0 items-center gap-2 border-b border-border px-4">
        <h2 className="flex-1 truncate text-[13.5px] font-semibold">{title}</h2>
        <button className={cn(btnGhost, "h-8 px-3 text-[12.5px]")} onClick={cancelEdit}>{tr("contacts:cancel")}</button>
        <button className={cn(btnPrimary, "h-8 px-3 text-[12.5px]")} disabled={empty || saving} onClick={() => void submit()} title={shortcut("mod+enter")}>{tr("contacts:save")}</button>
      </div>
      <div className="min-h-0 flex-1 overflow-y-auto">
        <div className="mx-auto max-w-[620px] px-8 pb-12 pt-6">
          {d.group ? (
            <>
              <Field label={tr("contacts:groupName")}><input autoFocus value={d.fullName} onChange={(e) => set("fullName", e.target.value)} className={cn(inputCls, "h-9")} /></Field>
              <Block title={tr("contacts:membersTitle")}>
                <Picker options={people} chosen={d.memberIds} onChange={(ids) => set("memberIds", ids)} filterable />
              </Block>
            </>
          ) : (
            <>
              <div className="grid grid-cols-2 gap-3">
                <Field label={tr("contacts:given")}><input autoFocus value={d.given} onChange={(e) => set("given", e.target.value)} className={cn(inputCls, "h-9")} /></Field>
                <Field label={tr("contacts:family")}><input value={d.family} onChange={(e) => set("family", e.target.value)} className={cn(inputCls, "h-9")} /></Field>
                {more && (
                  <>
                    <Field label={tr("contacts:prefix")}><input value={d.prefix} onChange={(e) => set("prefix", e.target.value)} className={cn(inputCls, "h-8")} /></Field>
                    <Field label={tr("contacts:middle")}><input value={d.middle} onChange={(e) => set("middle", e.target.value)} className={cn(inputCls, "h-8")} /></Field>
                    <Field label={tr("contacts:suffix")}><input value={d.suffix} onChange={(e) => set("suffix", e.target.value)} className={cn(inputCls, "h-8")} /></Field>
                    <Field label={tr("contacts:nickname")}><input value={d.nickname} onChange={(e) => set("nickname", e.target.value)} className={cn(inputCls, "h-8")} /></Field>
                    <Field label={tr("contacts:fullName")} className="col-span-2"><input value={d.fullName} onChange={(e) => set("fullName", e.target.value)} placeholder={tr("contacts:fullNameHint")} className={cn(inputCls, "h-8")} /></Field>
                  </>
                )}
              </div>
              {!more && <button onClick={() => setMore(true)} className="mt-2 text-[12.5px] font-medium text-accent hover:underline">{tr("contacts:moreNames")}</button>}
              <div className="mt-4 grid grid-cols-2 gap-3">
                <Field label={tr("contacts:org")}><input value={d.org} onChange={(e) => set("org", e.target.value)} className={cn(inputCls, "h-8")} /></Field>
                <Field label={tr("contacts:department")}><input value={d.department} onChange={(e) => set("department", e.target.value)} className={cn(inputCls, "h-8")} /></Field>
                <Field label={tr("contacts:jobTitle")} className="col-span-2"><input value={d.title} onChange={(e) => set("title", e.target.value)} className={cn(inputCls, "h-8")} /></Field>
              </div>

              <Block title={tr("contacts:emails")} onAdd={() => set("emails", [...d.emails, { value: "", label: "home", pref: d.emails.length === 0 }])} addLabel={tr("contacts:addEmail")}>
                <LabeledList kind="email" type="email" items={d.emails} onChange={(v) => set("emails", v)} placeholder={tr("contacts:emailPlaceholder")} />
              </Block>
              <Block title={tr("contacts:phones")} onAdd={() => set("phones", [...d.phones, { value: "", label: "mobile", pref: false }])} addLabel={tr("contacts:addPhone")}>
                <LabeledList kind="phone" type="tel" items={d.phones} onChange={(v) => set("phones", v)} placeholder={tr("contacts:phonePlaceholder")} />
              </Block>
              <Block title={tr("contacts:addresses")} onAdd={() => set("addresses", [...d.addresses, emptyAddress()])} addLabel={tr("contacts:addAddress")}>
                {d.addresses.map((a, i) => {
                  const upd = (patch: Partial<PostalAddress>) => set("addresses", d.addresses.map((x, j) => (j === i ? { ...x, ...patch } : x)));
                  return (
                    <div key={i} className="rounded-lg border border-border p-3">
                      <div className="mb-2 flex items-center gap-2">
                        <LabelSelect kinds={LABELS.address} value={a.label} onChange={(label) => upd({ label })} />
                        <span className="flex-1" />
                        <IconButton label={tr("contacts:removeValue")} onClick={() => set("addresses", d.addresses.filter((_, j) => j !== i))}><X size={14} /></IconButton>
                      </div>
                      <textarea value={a.street} onChange={(e) => upd({ street: e.target.value })} rows={2} placeholder={tr("contacts:street")} className={cn(inputCls, "min-h-[52px] py-1.5")} />
                      <div className="mt-2 grid grid-cols-[110px_1fr] gap-2">
                        <input value={a.postcode} onChange={(e) => upd({ postcode: e.target.value })} placeholder={tr("contacts:postcode")} className={cn(inputCls, "h-8")} />
                        <input value={a.locality} onChange={(e) => upd({ locality: e.target.value })} placeholder={tr("contacts:locality")} className={cn(inputCls, "h-8")} />
                        <input value={a.region} onChange={(e) => upd({ region: e.target.value })} placeholder={tr("contacts:region")} className={cn(inputCls, "h-8")} />
                        <input value={a.country} onChange={(e) => upd({ country: e.target.value })} placeholder={tr("contacts:country")} className={cn(inputCls, "h-8")} />
                      </div>
                    </div>
                  );
                })}
              </Block>
              <Block title={tr("contacts:birthday")}>
                <BirthdayInput value={d.birthday} onChange={(v) => set("birthday", v)} />
              </Block>
              <Block title={tr("contacts:websites")} onAdd={() => set("urls", [...d.urls, { value: "", label: "home", pref: false }])} addLabel={tr("contacts:addWebsite")}>
                <LabeledList kind="url" type="url" items={d.urls} onChange={(v) => set("urls", v)} placeholder="https://" />
              </Block>
              {bookGroups.length > 0 && (
                <Block title={tr("contacts:groups")}>
                  <Picker options={bookGroups} chosen={d.groupIds} onChange={(ids) => set("groupIds", ids)} filterable={false} />
                </Block>
              )}
              <Block title={tr("contacts:note")}>
                <textarea value={d.note} onChange={(e) => set("note", e.target.value)} rows={4} className={cn(inputCls, "min-h-[90px] py-2")} />
              </Block>
            </>
          )}
        </div>
      </div>
    </div>
  );
}
