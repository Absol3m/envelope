import * as Dropdown from "@radix-ui/react-dropdown-menu";
import { BookUser, Cloud, Copy, Download, Lock, Plus, Upload, Users } from "lucide-react";
import { useState, type ReactNode } from "react";
import { useShallow } from "zustand/react/shallow";
import type { AddressBook, ContactSummary, SyncAccount } from "@/lib/api";
import { DEFAULT_BOOK } from "@/lib/contactFields";
import { targetBook, useContacts } from "@/lib/contacts";
import { fail } from "@/lib/storeKit";
import { useComposer } from "@/lib/composer";
import { t as tr } from "@/lib/i18n";
import { useMail } from "@/lib/store";
import { useSyncAccounts } from "@/lib/syncAccounts";
import { cn } from "@/lib/utils";
import { ItemMenu, NameInput, NavHeading, NavItem } from "../ui/nav";
import { SyncAccountHeading } from "../SyncAccountHeading";
import { IconButton, menuItemCls } from "../ui/primitives";

const bookName = (b: AddressBook) => b.name ?? tr(b.syncAccountId ? "contacts:remoteBook" : "contacts:defaultBook");

/** Entrée de la barre latérale, avec un menu d'actions au survol (carnet, groupe). */
function Item({ menu, ...item }: Parameters<typeof NavItem>[0] & { menu?: ReactNode }) {
  if (!menu) return <NavItem {...item} />;
  return (
    <div className="group/item relative">
      <NavItem {...item} />
      <ItemMenu label={tr("contacts:optionsFor", { name: item.label })} className="absolute right-1 top-1/2 -translate-y-1/2 bg-hover">{menu}</ItemMenu>
    </div>
  );
}


/** Barre latérale de l'espace « Contacts » : carnets, groupes, outils (import, export, doublons). */
export function ContactsNav() {
  const accounts = useSyncAccounts((s) => s.accounts);
  const { books, groups, bookId, groupId, target, setBook, setGroup, startNew, editById, remove } = useContacts(
    useShallow((s) => ({ books: s.books, groups: s.groups, bookId: s.bookId, groupId: s.groupId, target: targetBook(s), setBook: s.setBook, setGroup: s.setGroup, startNew: s.startNew, editById: s.editById, remove: s.remove })),
  );
  const backend = useMail((s) => s.backend);
  const [naming, setNaming] = useState<{ id: number | null; name: string } | null>(null);
  const total = books.reduce((n, b) => n + b.count, 0);
  const store = () => useContacts.getState();

  const commitName = () => {
    const n = naming;
    setNaming(null);
    if (!n?.name.trim()) return;
    void (n.id === null ? store().createBook(n.name) : store().renameBook(n.id, n.name));
  };
  /** Écrire au groupe : ses membres qui ont une adresse. */
  const writeGroup = async (g: ContactSummary) => {
    try {
      const to = (await backend.listContacts(null, g.id, "")).flatMap((m) => (m.email ? [{ name: m.name, address: m.email }] : []));
      if (to.length) useComposer.getState().compose(to);
    } catch (e) { fail("contacts:loadFailed")(e); }
  };
  const nameInput = (
    <NameInput value={naming?.name ?? ""} onChange={(name) => setNaming((n) => n && { ...n, name })} onDone={commitName} onCancel={() => setNaming(null)}
      label={tr("contacts:bookName")} placeholder={tr("contacts:bookName")} />
  );

  return (
    <>
      <Item icon={BookUser} label={tr("contacts:all")} count={total} active={bookId === null && groupId === null} onClick={() => setBook(null)} />
      {books.length > 1 && books.filter((b) => b.syncAccountId === null).map((b) => (
        naming?.id === b.id ? <div key={b.id}>{nameInput}</div> : (
          <Item key={b.id} icon={BookUser} label={bookName(b)} count={b.count} active={bookId === b.id && groupId === null} onClick={() => setBook(b.id)}
            menu={!b.readOnly ? (
              <>
                <Dropdown.Item className={menuItemCls} onSelect={() => setNaming({ id: b.id, name: bookName(b) })}>{tr("contacts:renameBook")}</Dropdown.Item>
                <Dropdown.Item className={menuItemCls} onSelect={() => void store().exportContacts([], b.id, bookName(b))}>{tr("contacts:exportBook")}</Dropdown.Item>
                {b.id !== DEFAULT_BOOK && <Dropdown.Item className={cn(menuItemCls, "text-danger")} onSelect={() => void (async () => {
                  if (await backend.confirm(tr("contacts:confirmDeleteBook", { name: bookName(b), count: b.count }), tr("contacts:delete"))) await store().deleteBook(b.id);
                })()}>{tr("contacts:deleteBook")}</Dropdown.Item>}
              </>
            ) : undefined} />
        )
      ))}
      {naming?.id === null && <div className="pt-1">{nameInput}</div>}
      {accounts.filter((a) => a.contacts).map((a) => <AccountSection key={a.id} account={a} books={books.filter((b) => b.syncAccountId === a.id)} />)}

      <NavHeading action={<IconButton label={tr("contacts:newGroup")} tooltipSide="right" onClick={() => startNew({ group: true })}><Plus size={14} /></IconButton>}>{tr("contacts:groups")}</NavHeading>
      {groups.length === 0 && <p className="px-2.5 text-[12px] text-faint max-[1100px]:hidden">{tr("contacts:noGroups")}</p>}
      {groups.map((g) => (
        <Item key={g.id} icon={Users} label={g.name} active={groupId === g.id} onClick={() => setGroup(g.id)}
          menu={
            <>
              <Dropdown.Item className={menuItemCls} onSelect={() => void writeGroup(g)}>{tr("contacts:writeGroup")}</Dropdown.Item>
              <Dropdown.Item className={menuItemCls} onSelect={() => void editById(g.id)}>{tr("contacts:editGroup")}</Dropdown.Item>
              <Dropdown.Item className={cn(menuItemCls, "text-danger")} onSelect={() => void (async () => {
                if (await backend.confirm(tr("contacts:confirmDeleteGroup", { name: g.name }), tr("contacts:delete"))) await remove([g.id]);
              })()}>{tr("contacts:deleteGroup")}</Dropdown.Item>
            </>
          } />
      ))}

      <NavHeading>{tr("contacts:tools")}</NavHeading>
      <Item icon={Download} label={tr("contacts:import")} active={false} onClick={() => void store().importInto(target)} />
      <Item icon={Upload} label={tr("contacts:exportAll")} active={false} onClick={() => void store().exportContacts([], bookId, bookId === null ? tr("contacts:all") : bookName(books.find((b) => b.id === bookId)!))} />
      <Item icon={Copy} label={tr("contacts:duplicates")} active={false} onClick={() => store().setDuplicatesOpen(true)} />
      <Item icon={Plus} label={tr("contacts:newBook")} active={false} onClick={() => setNaming({ id: null, name: "" })} />
      <Item icon={Cloud} label={tr("syncAccounts:addAccount")} active={false} onClick={() => useSyncAccounts.getState().setAdding("account")} />
    </>
  );
}

/** Compte de synchro qui sert des carnets : son en-tête, ses carnets. */
function AccountSection({ account: a, books }: { account: SyncAccount; books: AddressBook[] }) {
  const { bookId, groupId, setBook } = useContacts(useShallow((s) => ({ bookId: s.bookId, groupId: s.groupId, setBook: s.setBook })));
  return (
    <>
      <SyncAccountHeading account={a} />
      {books.map((b) => (
        <Item key={b.id} icon={b.readOnly ? Lock : BookUser} label={bookName(b)} count={b.count} active={bookId === b.id && groupId === null} onClick={() => setBook(b.id)} />
      ))}
    </>
  );
}
