/** Panneau de composition (Tiptap) : chargé à la demande, et d'avance au survol du bouton « Nouveau message ». */
export const loadComposer = () => import("@/components/Composer");

/** Store de l'espace « Contacts » : chargé au premier usage (barre latérale, fiche de l'expéditeur). */
export const loadContactsStore = () => import("@/lib/contacts");
