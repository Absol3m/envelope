// Fiche vide : module sans dépendance, partagé par le store des contacts, la démo et les tests.
import type { ContactFields } from "./api";

/** Carnet local créé par le moteur (migration 0044) : jamais supprimé. */
export const DEFAULT_BOOK = 1;

export const emptyFields = (group = false): ContactFields => ({
  group, fullName: "", prefix: "", given: "", middle: "", family: "", suffix: "", nickname: "", org: "", department: "", title: "",
  emails: [], phones: [], addresses: [], urls: [], birthday: null, note: "",
});
