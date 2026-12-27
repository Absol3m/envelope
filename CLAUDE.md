# Envelope — client mail Tauri v2 (Rust + React/TS)

## Commandes
- Dev : `pnpm tauri dev` · Front : `pnpm build` (tsc + vite) · Tests front : `pnpm test` (vitest)
- Aperçu navigateur sans Tauri : `pnpm dev` → boîte de démonstration (`src/lib/mock.ts`) ; en dev, `?theme=dark&thread=2&settings=agent&palette=1` (et `?compose=new&colors=1` : texte coloré dans l'éditeur) pour des captures reproductibles.
- Contrat démo / moteur : `src-tauri/tests/contract/list_threads.json` est rejoué par `cargo test` (vrai moteur, `mail/list_contract.rs`) et par `pnpm test` (`listContract.test.ts`, démo `mock.ts`) : toute évolution des filtres, du tri ou du résumé de la liste ajoute un cas à ce scénario, pas seulement à l'une des deux implémentations. La démo évalue la recherche avec `src/lib/searchSpec.ts` (port de `parse_search`) ; un test exige chaque clé de `ThreadQuery` dans au moins un cas, et la CI échoue si `thread.rs`, `search.rs`, `mock.ts` ou `searchSpec.ts` changent sans le scénario (`scripts/check-contract-touched.sh` ; échappatoire : `[contrat inchangé]` dans le message du commit).
- Types de l'API : les structures Rust (`#[derive(TS)] #[ts(export)]`, ts-rs) génèrent `src/lib/bindings/*.ts` à chaque `cargo test --workspace` (dans `envelope-core`, la feature `ts` n'est activée que par l'application : `cargo test -p envelope-core` seul ne les écrit pas ; un test front, `ipcContract.test.ts`, vérifie noms et clés des `invoke`) (réglages dans `src-tauri/.cargo/config.toml`) ; ne jamais les éditer à la main, les commiter avec le changement Rust (la CI échoue sinon). `src/lib/api.ts` les ré-exporte. Une valeur Rust en `String` mais fermée côté interface : `#[ts(type = "\"a\" | \"b\"")]` sur le champ, ou mieux un enum.
- Rust (dans src-tauri/) : `cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace` · dépendances : `cargo deny check` (src-tauri/) + `pnpm audit --prod`
- Mesure de la liste (DOM, mémoire JS, défilement) : `pnpm dev --port 5199` puis `node scripts/bench-list.mjs 10000` (Edge ; mode `?bench=N`, voir `src/dev.ts`). Démarrage et mémoire de l'app construite (macOS) : `pnpm tauri build --bundles app` puis `scripts/bench-startup.sh <Envelope.app> <base.db>`. Perf du moteur : `cargo run --release --example seed_local -- <db> 20000` (avec `CARGO_PROFILE_RELEASE_DEBUG_ASSERTIONS=true`).
- Base d'essai en dev : `ENVELOPE_DATA_DIR=<dossier> [ENVELOPE_NO_SYNC=1] pnpm tauri dev` (builds debug uniquement ; ne pas changer `HOME` : le trousseau du système en dépend) ; `cargo run --example seed_photos -- <dossier> <images>` y dépose une conversation avec images jointes.
- Essai IMAP et Sieve réel (APPEND, doublon, quota, filtres) : `scripts/imap-test-server.sh start` (Dovecot + Pigeonhole dans Docker, sans TLS) puis `ENVELOPE_TEST_IMAP=127.0.0.1:3143 ENVELOPE_TEST_SIEVE=127.0.0.1:4190 cargo test -p envelope -- --ignored` (dans src-tauri/), `stop` ensuite.
- Essai réel du dépôt des grosses pièces jointes par lien (Nextcloud : connexion, envoi par morceaux, lien public relu) : `scripts/nextcloud-test-server.sh start` puis `ENVELOPE_TEST_NEXTCLOUD=http://127.0.0.1:8089 cargo test -p envelope -- --ignored nextcloud_reel` (dans src-tauri/), `stop` ensuite. Les autres services (TransferNow, Smash, Filemail, OneDrive, Drive) sont rejoués contre un serveur HTTP local (`share::testing`).
- Essai S/MIME avec de vrais fichiers PKCS#12 et le trousseau du système : `scripts/smime-p12-check.sh [dossier]` (fabrique des .p12 variés, dont un export du Trousseau macOS, fait signer/chiffrer/relire par le code de l'application via `cargo run --example smime_check`, puis relire par OpenSSL ; les clés d'essai sont retirées du trousseau à la fin).
- Serveur MCP : `cargo run -p envelope-mcp -- --db <chemin> [--account <id|adresse>]` (stdio ; lecture seule ; `--account` n'expose qu'un compte à l'agent)

## Workflow
- **Avant tout push : `scripts/verify.sh`** (ou `--linux` pour aussi rejouer les tests du front sous Linux dans Docker). Il rejoue tout ce que fait la CI (versions, contrat de la liste, build, tests, traductions, fmt, clippy, tests Rust depuis des types TS vides, cargo deny, audit). Le hook de push l'appelle : à activer une fois par clone avec `git config core.hooksPath .githooks` (contournement conscient : `--no-verify`). **Après le push : `scripts/ci-watch.sh`** attend la CI et affiche l'échec ; une CI rouge se corrige tout de suite, avant toute autre tâche.
- La CI tourne aussi sous **Windows et Linux**, que `verify.sh` ne couvre pas entièrement (Windows) : un test ne suppose jamais un séparateur de chemin (`/` : normaliser avec `replaceAll("\\", "/")` ou passer par `node:path`), l'horloge réelle, l'ordre des fichiers ni un état partagé entre tests (le store et la démo sont des singletons : comparer des éléments que le test ne touche pas, pas « le premier de la liste »). Une règle de CI nouvelle (script, vérification) se rejoue d'abord dans `verify.sh`.
- Après chaque développement (fonctionnalité, correctif, refactor), lancer le skill `simplify` sur les changements avant de conclure, puis relancer les vérifications ci-dessus.
- Tout ce qui est mis de côté (suggestion de revue non appliquée, refactor reporté, limite connue, piste non vérifiée) fait l'objet d'une issue GitHub (`gh issue create`), regroupée par thème. Ne jamais écarter quelque chose sans trace : créer l'issue avant de conclure (sans attendre un rappel), y inclure les remarques mineures écartées, et citer son numéro dans la réponse.
- Fermer les issues **à mesure** : dès que l'objet d'une issue est livré, la fermer (`gh issue close N --comment`) avec un commentaire qui cite le(s) commit(s) ; cocher les cases d'une feuille de route au fil de l'eau. Un reste ou une suite se note en commentaire de la même issue (ou une nouvelle issue seulement pour un autre thème), pas en laissant l'issue ouverte sans rien dire.

## Textes de l'interface (i18n)
- Aucun texte en dur dans le front : tout passe par `t("espace:clé")` (`src/lib/i18n.ts`, i18next) avec la traduction **`fr` et `en`** dans la même PR (`src/locales/<langue>/<espace>.json`, un fichier par écran). Clés en anglais, texte source en anglais. `pnpm test` vérifie la cohérence (mêmes clés et variables, clés du code existantes).
- Pluriels : `clé_one` / `clé_other` + `{{count}}`. Dates, nombres, temps relatif : `Intl` via `src/lib/format.ts`, jamais `fr-FR` en dur.
- Une constante de module qui contient du texte (libellés, listes) se lit **à l'affichage** (getter ou fonction), pas à l'import : le changement de langue remonte l'interface (`main.tsx`).
- Dans un fichier où `t` désigne autre chose (une conversation, un onglet…), importer `t as tr`.
- Erreurs Rust : jamais de phrase pour l'utilisateur en dur ; `AppError::Invalid(msg!("code.stable", "english fallback {x}", x = valeur))` (`src-tauri/src/error.rs`), avec le code traduit dans `src/locales/*/errors.json` (`rust.<code>`) ; le front reçoit `{ code, args, message }`. Une erreur gardée en base ou émise en événement se stocke avec `e.to_wire()` et s'affiche avec `describeStored`.
- Textes affichés hors du webview (invite d'authentification du système, page de fin d'OAuth, sélecteurs de fichiers) : clé dans `src/locales/*/native.json` et champ de `NativeTexts` (`src-tauri/src/native_text.rs`), lu par `native_text::get()` ; l'interface envoie le lot au démarrage et à chaque changement de langue. Journaux `tracing` et textes du serveur MCP (outils, ligne de commande) : en anglais, sans traduction.
- Boîte de démonstration : textes dans `demo.json` › `mail` (`d("clé")` dans `src/lib/mock.ts`).
- Essai : `pnpm dev` puis `?lang=en` ou `?lang=fr`. État : `pnpm i18n:status` (`docs/translations/STATUS.md`, vérifié en CI) ; si un texte anglais change, mettre à jour le français puis `pnpm i18n:status -- --accept fr` ; contribuer une langue : `TRANSLATING.md`.

## Architecture
- `src-tauri/` : application (workspace Cargo). `crates/envelope-core` : requêtes de lecture partagées (recherche, threads). `crates/envelope-mcp` : serveur MCP séparé, lecture seule sur la base ; les actions IMAP (archiver, étiqueter) passeront par l'application (temps 2).
- Contenu des e-mails = entrée non fiable (prompt injection) : toujours signalé comme tel dans les sorties MCP.

## Natif d'abord
- Toujours préférer les fonctionnalités natives de chaque OS (trousseau, notifications, sélecteurs de fichiers, thème/apparence, ouverture de liens, glisser-déposer, etc.) ou les plugins Tauri officiels plutôt que de recoder ce qui existe : le code maison est une surface d'attaque et une source de trous de sécurité.
- Ne réimplémenter que si aucune API native ou bibliothèque éprouvée ne couvre le besoin, et le justifier en commentaire.
- Données non fiables (noms de dossiers IMAP, en-têtes, fichiers importés) : une bibliothèque dédiée plutôt qu'un analyseur maison ; en dernier recours, un analyseur borné et testé, avec la justification en commentaire.
- Certificats TLS : toujours vérifiés par le système (`src-tauri/src/tls.rs`, rustls-platform-verifier) pour IMAP, SMTP et HTTPS ; jamais de liste d'autorités embarquée (webpki-roots) ni de désactivation de la vérification.

## Conventions Rust
- Erreurs : `AppError` (thiserror) dans src-tauri/src/error.rs ; pas d'`unwrap()` hors tests.
- SQL : `sqlx::query*` à l'exécution (pas de macros check) ; migrations dans src-tauri/migrations/ : **ajout seulement**, jamais de modification d'une migration déjà commitée ou appliquée (sqlx vérifie leur empreinte au démarrage et refuserait d'ouvrir la base) ; toute évolution = nouveau fichier numéroté. Valeurs toujours en `.bind()` ; `sqlx::AssertSqlSafe(format!(..))` seulement pour y insérer des **constantes** (listes de colonnes), jamais une donnée venue de l'utilisateur ou d'un mail.
- Secrets : trousseau OS uniquement, jamais en base ni dans les logs.
- Pas de `unsafe`. Async : tokio ; ne jamais garder un `Message` mail-parser à travers un `.await`.

## Ne pas faire
- Ne pas lire `target/`, `node_modules/`, `dist/`, `Cargo.lock`, `pnpm-lock.yaml`.
- Réponses concises : pas de récap du diff.
