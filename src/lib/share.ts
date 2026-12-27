import type { ShareKind } from "./api";

/** Services de dépôt des grosses pièces jointes. Ces tables reprennent celles du moteur
 *  (`src-tauri/src/share/`) ; `share.test.ts` vérifie qu'elles n'ont pas divergé. */
export const SHARE_KINDS: ShareKind[] = ["nextcloud", "onedrive", "gdrive", "transfernow", "smash", "filemail"];

/** Noms propres des services (non traduits) : `Kind::name`. */
export const SHARE_NAMES: Record<ShareKind, string> = { nextcloud: "Nextcloud", transfernow: "TransferNow", smash: "Smash", filemail: "Filemail", onedrive: "OneDrive", gdrive: "Google Drive" };

/** Services à clé d'API (`Kind::uses_api_key`) ; les autres se connectent dans le navigateur. */
export const usesApiKey = (k: ShareKind) => k === "transfernow" || k === "smash" || k === "filemail";

/** Lien à durée limitée (`Kind::link_expires`) : OneDrive et Drive gardent le lien tant que le dossier existe. */
export const linkExpires = (k: ShareKind) => k !== "onedrive" && k !== "gdrive";

/** Régions des clés Smash (`smash::REGIONS`). */
export const SMASH_REGIONS = ["eu-west-1", "eu-west-2", "eu-west-3", "eu-central-1", "us-east-1", "us-east-2", "us-west-1", "us-west-2", "ca-central-1"];

/** Durées de validité proposées (jours) : de 1 à `MAX_EXPIRY_DAYS`, `DEFAULT_EXPIRY_DAYS` par défaut. */
export const EXPIRY_CHOICES = [1, 7, 14, 30, 90, 365];
export const DEFAULT_EXPIRY_DAYS = 14;
