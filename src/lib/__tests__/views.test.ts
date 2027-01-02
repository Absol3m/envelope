import { describe, expect, it } from "vitest";
import type { FolderRow } from "../api";
import { apiTarget, destinationsFor, folderTree, isEmptiableView, isPurgeView, LOCAL_ACCOUNT, placeOf, serverFilesSent, type View } from "../views";

const inbox: View = { kind: "role", role: "inbox" };
const localFolder: View = { kind: "folder", folderId: 9, name: "Clients", local: true };

describe("dossiers locaux", () => {
  it("l'archivage local est proposé depuis les boîtes d'un compte, pas depuis un dossier local", () => {
    expect(destinationsFor(inbox)).toContain("local");
    expect(destinationsFor({ kind: "role", role: "trash" })).toContain("local");
    expect(destinationsFor(localFolder)).toEqual([]);
  });
  it("on supprime pour de bon depuis la corbeille, le spam et les dossiers locaux ; on ne vide que corbeille et spam", () => {
    expect(isPurgeView(localFolder)).toBe(true);
    expect(isPurgeView({ kind: "folder", folderId: 3, name: "Pro" })).toBe(false);
    expect(isPurgeView({ kind: "role", role: "junk" })).toBe(true);
    expect(isEmptiableView(localFolder)).toBe(false);
    expect(isEmptiableView({ kind: "role", role: "trash" })).toBe(true);
  });
  it("une conversation est placée dans le dossier de son dernier message, d'après la liste des dossiers", () => {
    const f = (id: number, accountId: string, name: string, role: FolderRow["role"]): FolderRow => ({ id, accountId, path: name, name, role, unreadCount: 0, totalCount: 0, parentId: null });
    const folders = [f(1, "a", "INBOX", "inbox"), f(4, "a", "Pro", null), f(9, LOCAL_ACCOUNT, "Clients", null)];
    expect(placeOf({ folderId: 9 }, folders)).toEqual(localFolder);
    expect(placeOf({ folderId: 1 }, folders)).toEqual(inbox);
    expect(placeOf({ folderId: 4 }, folders)).toEqual({ kind: "folder", folderId: 4, name: "Pro" });
    expect(placeOf({ folderId: 77 }, folders)).toBeNull(); // dossier inconnu
    expect(placeOf({ folderId: null }, folders)).toBeNull();
  });
});

describe("dossiers du serveur en arbre", () => {
  const f = (id: number, name: string, parentId: number | null): FolderRow => ({ id, accountId: "a", path: name, name, role: null, unreadCount: 0, totalCount: 0, parentId });
  it("chaque dossier est suivi de ses sous-dossiers ; un parent non affiché (INBOX, boîte à rôle) laisse l'enfant à la racine", () => {
    // Ordre reçu du moteur : par nom. « Clients 2 » ne s'intercale pas entre « Clients » et son sous-dossier.
    const tree = folderTree([f(2, "2026", 1), f(1, "Clients", null), f(3, "Clients 2", null), f(4, "Q1", 2), f(5, "Vieux", 99)]);
    expect(tree.map(({ folder, level }) => `${level}:${folder.name}`)).toEqual(["0:Clients", "1:2026", "2:Q1", "0:Clients 2", "0:Vieux"]);
  });
});

describe("API des fournisseurs", () => {
  it("seul un compte Google ou Microsoft connecté en IMAP par OAuth peut passer à l'API", () => {
    const imap = { protocol: "imap", authKind: "oauth2" } as const;
    expect(apiTarget({ ...imap, provider: "gmail" })).toBe("gmail");
    expect(apiTarget({ ...imap, provider: "outlook" })).toBe("graph");
    expect(apiTarget({ ...imap, provider: "icloud" })).toBeNull();
    expect(apiTarget({ ...imap, provider: "gmail", authKind: "password" })).toBeNull();
    expect(apiTarget({ protocol: "gmail", authKind: "oauth2", provider: "gmail" })).toBeNull();
  });

  it("hors IMAP, le serveur range lui-même les envoyés", () => {
    expect(serverFilesSent({ provider: "outlook", protocol: "graph" })).toBe(true);
    expect(serverFilesSent({ provider: "outlook", protocol: "imap" })).toBe(false);
  });
});
