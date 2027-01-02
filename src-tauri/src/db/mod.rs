//! Couche SQLite : ouverture du pool, pragmas et migrations embarquées.

use std::path::{Path, PathBuf};
use std::str::FromStr;

use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use sqlx::SqlitePool;

use crate::error::{AppError, Result};

/// Réglage interne (table `settings`) ; `None` s'il n'a jamais été écrit.
pub async fn setting<'e>(db: impl sqlx::SqliteExecutor<'e>, key: &str) -> Result<Option<String>> {
    Ok(
        sqlx::query_scalar("SELECT value FROM settings WHERE key = ?")
            .bind(key)
            .fetch_optional(db)
            .await?,
    )
}

/// Écrit (ou remplace) un réglage interne.
pub async fn set_setting<'e>(
    db: impl sqlx::SqliteExecutor<'e>,
    key: &str,
    value: &str,
) -> Result<()> {
    sqlx::query("INSERT INTO settings (key, value) VALUES (?, ?) ON CONFLICT (key) DO UPDATE SET value = excluded.value")
        .bind(key)
        .bind(value)
        .execute(db)
        .await?;
    Ok(())
}

/// Chemin du fichier de base dans le dossier de données de l'application.
pub fn db_path(data_dir: &Path) -> PathBuf {
    data_dir.join(envelope_core::db::DB_FILE)
}

/// Ouvre (et crée si besoin) la base, active WAL + clés étrangères, applique les migrations.
pub async fn init(path: &Path) -> Result<SqlitePool> {
    init_with_backups(path, None).await
}

/// `init` de la base de l'application : copie gardée dans `backups` avant une migration (`backup_before_migrations`).
pub async fn init_with_backups(path: &Path, backups: Option<&Path>) -> Result<SqlitePool> {
    if let Some(parent) = path.parent() {
        crate::private::create_dir_all_sync(parent)?;
    }
    crate::private::restrict_database(path)?; // avant l'ouverture : SQLite copie ces droits sur ses fichiers -wal et -shm
    let opts = SqliteConnectOptions::from_str(&format!("sqlite://{}", path.display()))?
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal) // lecteurs concurrents pendant la synchro
        .synchronous(SqliteSynchronous::Normal)
        .foreign_keys(true)
        // `PRAGMA optimize` à la fermeture d'une connexion : statistiques du planificateur tenues à jour sans
        // `ANALYZE` complet (la lecture est bornée à 400 lignes par index), utiles aux requêtes de lecture.
        .optimize_on_close(true, 400);

    let pool = SqlitePoolOptions::new()
        .max_connections(5)
        .connect_with(opts)
        .await?;
    let migrator = sqlx::migrate!("./migrations");
    if let Some(dir) = backups {
        backup_before_migrations(&pool, &migrator, dir).await;
    }
    migrator.run(&pool).await?;
    Ok(pool)
}

/// Dossier des copies de la base prises avant une migration (dans le dossier de données).
pub const BACKUP_DIR: &str = "backups";
const BACKUP_PREFIX: &str = "before-migration-";
/// Copies gardées : la plus récente et la précédente.
const BACKUPS_KEPT: usize = 2;

/// Une migration est à sens unique (une version plus ancienne de l'application ne relit plus la base) : avant d'en
/// appliquer une à une base existante, copie cohérente de la base (`VACUUM INTO`) dans `backups/`, droits de
/// l'utilisateur seul, en ne gardant que les `BACKUPS_KEPT` dernières. Rien pour une base neuve ou déjà à jour. Un échec
/// (disque plein…) est journalisé sans empêcher le démarrage : la migration elle-même échouerait alors aussi.
async fn backup_before_migrations(
    pool: &SqlitePool,
    migrator: &sqlx::migrate::Migrator,
    dir: &Path,
) {
    use sqlx::migrate::Migrate;
    // Dernière version appliquée, lue par sqlx lui-même ; base neuve (aucune) ou à jour (rien de plus récent) : rien.
    let applied = async {
        let mut conn = pool.acquire().await?;
        conn.ensure_migrations_table(&migrator.table_name).await?;
        Ok::<_, AppError>(conn.list_applied_migrations(&migrator.table_name).await?)
    }
    .await;
    let Some(from) = applied.ok().and_then(|a| a.iter().map(|m| m.version).max()) else {
        return;
    };
    // Migrations en ajout seulement (numéros croissants) : en attente = plus récente que la dernière appliquée.
    if migrator.iter().all(|m| m.version <= from) {
        return;
    }
    let at = chrono::Utc::now().timestamp_millis();
    let file = dir.join(format!("{BACKUP_PREFIX}{at}-v{from}.db"));
    let copied = async {
        crate::private::create_dir_all(dir).await?;
        crate::private::restrict_database(&file)?; // fichier vide en 0600 : `VACUUM INTO` le remplit et garde ses droits
        sqlx::query("VACUUM INTO ?")
            .bind(file.to_string_lossy().into_owned())
            .execute(pool)
            .await?;
        Ok::<_, AppError>(())
    }
    .await;
    if let Err(e) = copied {
        let _ = tokio::fs::remove_file(&file).await;
        tracing::warn!("couldn't copy the database before migrating: {e}");
        return;
    }
    tracing::info!("database copied before migrating: {}", file.display());
    if let Err(e) = prune_backups(dir).await {
        tracing::warn!("couldn't remove old database copies: {e}");
    }
}

/// Retire les copies au-delà des `BACKUPS_KEPT` plus récentes (le nom commence par l'heure de la copie).
async fn prune_backups(dir: &Path) -> Result<()> {
    let mut names = Vec::new();
    let mut entries = tokio::fs::read_dir(dir).await?;
    while let Some(entry) = entries.next_entry().await? {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with(BACKUP_PREFIX) {
            names.push(name);
        }
    }
    // Millisecondes à 13 chiffres juste après le préfixe : l'ordre du texte est celui du temps.
    names.sort_unstable_by(|a, b| b.cmp(a));
    for name in names.into_iter().skip(BACKUPS_KEPT) {
        tokio::fs::remove_file(dir.join(name)).await?;
    }
    Ok(())
}

/// Base SQLite en mémoire (tests). Une seule connexion : chaque connexion `:memory:` est distincte.
#[cfg(test)]
pub async fn init_memory() -> Result<SqlitePool> {
    let opts = SqliteConnectOptions::from_str("sqlite::memory:")?.foreign_keys(true);
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(opts)
        .await?;
    sqlx::migrate!("./migrations").run(&pool).await?;
    Ok(pool)
}

#[cfg(test)]
mod tests {
    /// Base neuve ou à jour : pas de copie. Une migration en attente sur une base existante : copie lisible, avec les
    /// données ; seules les deux plus récentes restent.
    #[tokio::test]
    async fn copie_avant_migration() {
        use super::*;
        let dir = std::env::temp_dir().join(format!("envelope-db-{}", uuid::Uuid::new_v4()));
        let backups = dir.join(BACKUP_DIR);
        let pool = init_with_backups(&dir.join("envelope.db"), Some(&backups))
            .await
            .unwrap();
        assert!(!backups.exists(), "base neuve : rien à copier");
        let migrator = sqlx::migrate!("./migrations");
        backup_before_migrations(&pool, &migrator, &backups).await;
        assert!(!backups.exists(), "base à jour : rien à copier");

        sqlx::query("INSERT INTO settings (key, value) VALUES ('t', 'v')")
            .execute(&pool)
            .await
            .unwrap();
        // Dernière migration « pas encore appliquée » (base d'une version précédente de l'application).
        sqlx::query("DELETE FROM _sqlx_migrations WHERE version = (SELECT MAX(version) FROM _sqlx_migrations)")
            .execute(&pool)
            .await
            .unwrap();
        for _ in 0..3 {
            backup_before_migrations(&pool, &migrator, &backups).await;
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        let files: Vec<_> = std::fs::read_dir(&backups)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        assert_eq!(files.len(), BACKUPS_KEPT, "{files:?}");
        let copy = SqlitePool::connect(&format!("sqlite://{}", files[0].display()))
            .await
            .unwrap();
        let v: String = sqlx::query_scalar("SELECT value FROM settings WHERE key = 't'")
            .fetch_one(&copy)
            .await
            .unwrap();
        assert_eq!(v, "v");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&files[0]).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 0051 reconstruit `accounts` (contrainte élargie à `gmail` et `graph`) : ce qui dépend d'un compte reste, les
    /// clés étrangères et les déclencheurs aussi.
    #[tokio::test]
    async fn comptes_reconstruits_sans_rien_perdre() {
        use super::*;
        let opts = SqliteConnectOptions::from_str("sqlite::memory:")
            .unwrap()
            .foreign_keys(true);
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(opts)
            .await
            .unwrap();
        let mut before = sqlx::migrate!("./migrations");
        before.migrations = before
            .migrations
            .iter()
            .filter(|m| m.version < 51)
            .cloned()
            .collect::<Vec<_>>()
            .into();
        before.run(&pool).await.unwrap();
        for q in [
            "INSERT INTO accounts (id,email,username,imap_host,smtp_host,provider,signature) VALUES ('a','a@x.fr','a','i','s','gmail','-- A')",
            "INSERT INTO folders (account_id,path,name) VALUES ('a','INBOX','INBOX')",
            "INSERT INTO identities (account_id,email) VALUES ('a','alias@x.fr')",
        ] {
            sqlx::query(q).execute(&pool).await.unwrap();
        }
        sqlx::migrate!("./migrations").run(&pool).await.unwrap();

        let (signature, folders, identities): (String, i64, i64) = sqlx::query_as(
            "SELECT signature, (SELECT COUNT(*) FROM folders WHERE account_id = 'a'), \
             (SELECT COUNT(*) FROM identities WHERE account_id = 'a') FROM accounts WHERE id = 'a'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!((signature.as_str(), folders, identities), ("-- A", 1, 1));
        sqlx::query("UPDATE accounts SET protocol = 'graph' WHERE id = 'a'")
            .execute(&pool)
            .await
            .unwrap();
        assert!(
            sqlx::query("UPDATE accounts SET protocol = 'pop' WHERE id = 'a'")
                .execute(&pool)
                .await
                .is_err()
        );
        assert!(
            sqlx::query("UPDATE accounts SET provider = 'inconnu' WHERE id = 'a'")
                .execute(&pool)
                .await
                .is_err(),
            "déclencheurs recréés"
        );
        let fk: bool = sqlx::query_scalar("PRAGMA foreign_keys")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert!(fk, "clés étrangères remises");
        sqlx::query("DELETE FROM accounts WHERE id = 'a'")
            .execute(&pool)
            .await
            .unwrap();
        let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM folders WHERE account_id = 'a'")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(left, 0, "suppression en cascade toujours là");
    }

    /// Le serveur MCP retrouve la base grâce à cet identifiant : il doit suivre `tauri.conf.json`.
    #[test]
    fn app_id_matches_tauri_conf() {
        let conf: serde_json::Value =
            serde_json::from_str(include_str!("../../tauri.conf.json")).unwrap();
        assert_eq!(conf["identifier"], envelope_core::db::APP_ID);
    }

    /// Les données de l'utilisateur ne sont lisibles que par lui : dossier, base, et fichiers `-wal`/`-shm` de SQLite
    /// (qui reprennent les droits de la base), y compris pour une installation antérieure restée en 755/644.
    #[cfg(unix)]
    #[tokio::test]
    async fn base_et_dossier_a_l_utilisateur_seul_meme_apres_une_installation_ouverte() {
        use super::init;
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let dir = std::env::temp_dir().join(format!("envelope-db-{}", uuid::Uuid::new_v4()));
        let path = dir.join("envelope.db");
        // Installation antérieure : dossier et base ouverts à tous.
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(&path, b"").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();

        let pool = init(&path).await.unwrap();
        sqlx::query("INSERT INTO settings (key, value) VALUES ('t', 'v')")
            .execute(&pool)
            .await
            .unwrap(); // crée -wal et -shm
        assert_eq!((mode(&dir), mode(&path)), (0o700, 0o600));
        for suffix in ["-wal", "-shm"] {
            let f = dir.join(format!("envelope.db{suffix}"));
            assert!(f.exists(), "{suffix} attendu");
            assert_eq!(mode(&f), 0o600, "{suffix}");
        }
        // Base neuve : créée directement avec les bons droits.
        let fresh = std::env::temp_dir()
            .join(format!("envelope-db-{}", uuid::Uuid::new_v4()))
            .join("envelope.db");
        init(&fresh).await.unwrap();
        assert_eq!(
            (mode(fresh.parent().unwrap()), mode(&fresh)),
            (0o700, 0o600)
        );
    }
}
