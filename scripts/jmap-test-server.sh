#!/bin/sh
# Serveur JMAP de test (Stalwart dans Docker, sans TLS) pour l'essai réel des comptes JMAP (#12) :
#   scripts/jmap-test-server.sh start   puis
#   ENVELOPE_TEST_JMAP=http://localhost:8080 cargo test -p envelope -- --ignored jmap_reel   (dans src-tauri/)
#   scripts/jmap-test-server.sh stop
# Domaine « example.org », comptes « alice » et « bob » (mot de passe « envelope-test-pw »). Jamais pour de vraies
# données : HTTP en clair, mots de passe connus. Version figée (0.11) : son administrateur se lit au démarrage et les
# comptes se créent par l'API d'administration ; les versions 1.x demandent une installation dans le navigateur.
# Le conteneur s'appelle « localhost » et garde le port 8080 : les adresses que la session JMAP annonce (API,
# téléchargement, dépôt) sont alors joignables depuis la machine.
set -eu
IMAGE=stalwartlabs/mail-server:v0.11.8
URL=http://localhost:8080
case "${1:-}" in
  start)
    docker rm -f envelope-jmap >/dev/null 2>&1 || true
    docker run -d --name envelope-jmap --hostname localhost -p 8080:8080 "$IMAGE" >/dev/null
    echo "attente du serveur…"
    for _ in $(seq 1 60); do
      PW=$(docker logs envelope-jmap 2>&1 | sed -n "s/.*password '\(.*\)'.*/\1/p")
      if [ -n "$PW" ] && curl -fs "$URL/.well-known/jmap" -o /dev/null -w '%{http_code}' 2>/dev/null | grep -q 401; then break; fi
      sleep 1
    done
    [ -n "${PW:-}" ] || { echo "le serveur ne répond pas : docker logs envelope-jmap" >&2; exit 1; }
    api() { curl -fs -u "admin:$PW" -X POST "$URL/api/principal" -H 'Content-Type: application/json' -d "$1" >/dev/null; }
    api '{"type":"domain","name":"example.org"}'
    for u in alice bob; do
      api "{\"type\":\"individual\",\"name\":\"$u\",\"secrets\":[\"envelope-test-pw\"],\"emails\":[\"$u@example.org\"],\"roles\":[\"user\"]}"
    done
    # Envoi (EmailSubmission) : la 0.11 refuse sinon l'expéditeur du compte (« not allowed to send from this address »).
    curl -fs -u "admin:$PW" -X POST "$URL/api/settings" -H 'Content-Type: application/json' \
      -d '[{"type":"insert","prefix":null,"values":[["session.auth.must-match-sender","false"]],"assert_empty":false}]' >/dev/null
    curl -fs -u "admin:$PW" "$URL/api/reload" >/dev/null
    curl -fs -u alice:envelope-test-pw "$URL/.well-known/jmap" -o /dev/null
    echo "prêt : $URL" ;;
  stop) docker rm -f envelope-jmap >/dev/null ;;
  *) echo "usage : $0 start|stop" >&2; exit 2 ;;
esac
