//! Valeurs fermées des colonnes de `accounts` : fournisseur, mode d'authentification, état de synchro. Un type par
//! colonne, partagé par l'application, la découverte des serveurs et le serveur MCP (mêmes textes en base, vers
//! l'interface et dans les sorties MCP).

use serde::{Deserialize, Serialize};

/// Fournisseur d'un compte (`accounts.provider`). `Generic` : tout serveur IMAP/SMTP configuré à la main ou deviné.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, sqlx::Type)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(export))]
#[serde(rename_all = "lowercase")]
#[sqlx(type_name = "TEXT", rename_all = "lowercase")]
pub enum Provider {
    Gmail,
    Outlook,
    Icloud,
    Yahoo,
    Fastmail,
    Infomaniak,
    Ovh,
    Gandi,
    /// Compte spécial « Sur cet ordinateur » (dossiers locaux, sans serveur).
    Local,
    #[serde(rename = "imap")]
    #[sqlx(rename = "imap")]
    Generic,
}

impl Provider {
    /// Tous les fournisseurs, pour les essais : ce que la base (déclencheurs de la migration 0028) accepte doit
    /// concorder avec l'énumération ; chaque nouveau fournisseur demande une migration qui les recrée, et l'union
    /// `Provider` de `src/lib/api.ts`.
    pub const ALL: [Provider; 10] = [
        Provider::Gmail,
        Provider::Outlook,
        Provider::Icloud,
        Provider::Yahoo,
        Provider::Fastmail,
        Provider::Infomaniak,
        Provider::Ovh,
        Provider::Gandi,
        Provider::Local,
        Provider::Generic,
    ];

    /// Valeur stockée en base ; aussi le nom sous lequel les secrets propres au fournisseur sont rangés (trousseau).
    pub fn as_str(self) -> &'static str {
        match self {
            Provider::Gmail => "gmail",
            Provider::Outlook => "outlook",
            Provider::Icloud => "icloud",
            Provider::Yahoo => "yahoo",
            Provider::Fastmail => "fastmail",
            Provider::Infomaniak => "infomaniak",
            Provider::Ovh => "ovh",
            Provider::Gandi => "gandi",
            Provider::Local => "local",
            Provider::Generic => "imap",
        }
    }

    /// Les dossiers personnels sont des libellés : y copier un message l'étiquette sans le dupliquer (Gmail).
    /// Ailleurs, une copie serait un second exemplaire. (Côté interface : `labelAccounts`, `views.ts`.)
    pub fn has_labels(self) -> bool {
        matches!(self, Provider::Gmail)
    }

    /// Le serveur peut offrir ManageSieve (RFC 5804) sur l'hôte IMAP : les grands fournisseurs ne l'ouvrent pas
    /// (filtres propres à leur interface web) ; ailleurs, seul un essai le dira. (Côté interface : `sieveAccounts`.)
    pub fn may_offer_sieve(self) -> bool {
        // Exhaustif : un nouveau fournisseur oblige à décider.
        match self {
            Provider::Gmail
            | Provider::Outlook
            | Provider::Icloud
            | Provider::Yahoo
            | Provider::Fastmail
            | Provider::Local => false,
            Provider::Infomaniak | Provider::Ovh | Provider::Gandi | Provider::Generic => true,
        }
    }

    /// Le serveur range lui-même un message envoyé dans « Envoyés » : y déposer une copie ferait un doublon.
    pub fn files_sent_itself(self) -> bool {
        // Exhaustif : un nouveau fournisseur oblige à décider.
        match self {
            Provider::Gmail => true,
            Provider::Outlook
            | Provider::Icloud
            | Provider::Yahoo
            | Provider::Fastmail
            | Provider::Infomaniak
            | Provider::Ovh
            | Provider::Gandi
            | Provider::Local
            | Provider::Generic => false,
        }
    }
}

/// Mode d'authentification (`accounts.auth_kind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(export))]
#[serde(rename_all = "lowercase")]
#[sqlx(type_name = "TEXT", rename_all = "lowercase")]
pub enum AuthKind {
    Password,
    OAuth2,
}

/// Protocole d'un compte (`accounts.protocol`) : IMAP pour lire et SMTP pour envoyer, JMAP pour tout (RFC 8620/8621),
/// ou l'API du fournisseur (API Gmail, Microsoft Graph) pour tout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, sqlx::Type)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(export))]
#[serde(rename_all = "lowercase")]
#[sqlx(type_name = "TEXT", rename_all = "lowercase")]
pub enum Protocol {
    #[default]
    Imap,
    Jmap,
    Gmail,
    Graph,
}

/// État de la synchro d'un compte (`accounts.sync_status`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(export))]
#[serde(rename_all = "lowercase")]
#[sqlx(type_name = "TEXT", rename_all = "lowercase")]
pub enum SyncStatus {
    Idle,
    Syncing,
    Error,
}

/// Vérification d'identité de l'expéditeur échouée (`messages.auth_fail`, lue dans `Authentication-Results`) :
/// possible usurpation. DMARC d'abord, sinon SPF ou DKIM.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "lowercase")]
#[sqlx(type_name = "TEXT", rename_all = "lowercase")]
#[cfg_attr(feature = "ts", ts(export))]
pub enum AuthFail {
    Dmarc,
    Spf,
    Dkim,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn json<T: Serialize>(v: T) -> String {
        serde_json::to_string(&v).unwrap()
    }

    /// `as_str` (base, trousseau) et la forme sérialisée vers l'interface concordent pour chaque fournisseur ; le nom
    /// sous lequel les secrets d'un fournisseur sont rangés (trousseau) ne doit jamais changer.
    #[test]
    fn textes_stockes_inchanges() {
        for p in Provider::ALL {
            assert_eq!(json(p), format!("\"{}\"", p.as_str()));
        }
        assert_eq!(Provider::Generic.as_str(), "imap");
        assert_eq!(Provider::Gmail.as_str(), "gmail");
        assert_eq!(Provider::Outlook.as_str(), "outlook");
        assert_eq!(json(AuthKind::OAuth2), "\"oauth2\"");
        assert_eq!(json(SyncStatus::Syncing), "\"syncing\"");
        assert!(Provider::Gmail.files_sent_itself() && !Provider::Generic.files_sent_itself());
    }
}
