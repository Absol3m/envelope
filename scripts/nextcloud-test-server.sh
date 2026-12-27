#!/bin/sh
# Nextcloud de test (Docker, SQLite, sans TLS) pour l'essai réel du dépôt des grosses pièces jointes par lien :
#   scripts/nextcloud-test-server.sh start   puis
#   ENVELOPE_TEST_NEXTCLOUD=http://127.0.0.1:8089 cargo test -p envelope -- --ignored nextcloud_reel   (dans src-tauri/)
#   scripts/nextcloud-test-server.sh stop
# Compte « alice » / « envelope-test-pw ». Jamais pour de vraies données : HTTP en clair, mot de passe connu.
set -eu
case "${1:-}" in
  start)
    docker rm -f envelope-nextcloud >/dev/null 2>&1 || true
    docker run -d --name envelope-nextcloud -p 8089:80 -e SQLITE_DATABASE=nc \
      -e NEXTCLOUD_ADMIN_USER=alice -e NEXTCLOUD_ADMIN_PASSWORD=envelope-test-pw \
      -e NEXTCLOUD_TRUSTED_DOMAINS="127.0.0.1 localhost" nextcloud:stable-apache >/dev/null
    echo "attente du serveur (installation de Nextcloud, une à deux minutes)…"
    for _ in $(seq 1 180); do
      if curl -fs http://127.0.0.1:8089/status.php 2>/dev/null | grep -q '"installed":true'; then echo "prêt : http://127.0.0.1:8089"; exit 0; fi
      sleep 2
    done
    echo "le serveur ne répond pas : docker logs envelope-nextcloud" >&2; exit 1 ;;
  stop) docker rm -f envelope-nextcloud >/dev/null ;;
  *) echo "usage : $0 start|stop" >&2; exit 2 ;;
esac
