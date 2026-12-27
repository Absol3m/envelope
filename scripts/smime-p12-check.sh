#!/usr/bin/env bash
# Essai S/MIME de bout en bout avec de vrais fichiers PKCS#12 et le trousseau du système (macOS, Windows ou Linux selon
# la machine) : fabrique une autorité d'essai (racine + intermédiaire) et des fichiers .p12 variés (OpenSSL moderne et
# « legacy », RSA 2048/3072/4096, mot de passe vide, export du Trousseau macOS, cas refusés), les fait importer, signer,
# chiffrer et relire par le code de l'application (exemple `smime_check`), puis fait relire chaque message produit par
# OpenSSL et déchiffrer par l'application un message chiffré par OpenSSL.
#
# Les clés passent dans le trousseau du système (service dev.envelope.app) le temps de l'essai, puis en sont retirées.
#   scripts/smime-p12-check.sh [dossier de travail]   (sans dossier : dossier temporaire, effacé à la fin)
set -u
cd "$(dirname "$0")/.."
REPO="$(pwd)"
command -v openssl >/dev/null || { echo "openssl introuvable"; exit 2; }
if [ $# -ge 1 ]; then W="$1"; mkdir -p "$W"; else W="$(mktemp -d)"; trap 'rm -rf "$W"' EXIT; fi
echo "Dossier de travail : $W"

# L'exemple est construit une fois, puis appelé directement.
(cd src-tauri && cargo build -q --example smime_check) || exit 1
TARGET=$(cd src-tauri && cargo metadata -q --format-version 1 --no-deps | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')
CHECK="$TARGET/debug/examples/smime_check"
[ -x "$CHECK" ] || { echo "exemple introuvable : $CHECK"; exit 1; }
cd "$W"
PASS=secret
DAYS=3650
fails=0

check() { # libellé, commande… : ✓ ou ✗ (compté)
  local label=$1; shift
  if "$@" >/dev/null 2>&1; then echo "  ✓ $label"; else echo "  ✗ $label"; fails=$((fails + 1)); fi
}

ca() { # nom, sujet, [émetteur]
  if [ $# -eq 2 ]; then
    openssl req -x509 -newkey rsa:3072 -nodes -keyout "$1.key" -out "$1.pem" -subj "$2" -days $DAYS \
      -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign,cRLSign" 2>/dev/null
  else
    openssl req -new -newkey rsa:3072 -nodes -keyout "$1.key" -out "$1.csr" -subj "$2" 2>/dev/null
    printf "basicConstraints=critical,CA:TRUE,pathlen:0\nkeyUsage=critical,keyCertSign,cRLSign\n" > "$1.cnf"
    openssl x509 -req -in "$1.csr" -CA "$3.pem" -CAkey "$3.key" -CAcreateserial -out "$1.pem" -days $DAYS \
      -extfile "$1.cnf" 2>/dev/null
  fi
}
ca root "/CN=Envelope Essai Racine"
ca inter "/CN=Envelope Essai Intermediaire" root
cat inter.pem root.pem > chain.pem

leaf() { # nom, algorithme de clé (rsa:N | ec), adresse (vide : aucune)
  local n=$1 alg=$2 email=$3
  if [ "$alg" = ec ]; then openssl ecparam -name prime256v1 -genkey -noout -out "$n.key"
  else openssl genrsa -out "$n.key" "${alg#rsa:}" 2>/dev/null; fi
  openssl req -new -key "$n.key" -out "$n.csr" -subj "/CN=Essai $n" 2>/dev/null
  {
    echo "basicConstraints=CA:FALSE"
    echo "keyUsage=critical,digitalSignature,keyEncipherment"
    echo "extendedKeyUsage=emailProtection"
    [ -n "$email" ] && echo "subjectAltName=email:$email"
  } > "$n.cnf"
  openssl x509 -req -in "$n.csr" -CA inter.pem -CAkey inter.key -CAcreateserial -out "$n.pem" -days 825 \
    -extfile "$n.cnf" 2>/dev/null
}
p12() { # nom, fichier de sortie, mot de passe, [options]
  local n=$1 out=$2 pw=$3; shift 3
  openssl pkcs12 -export -inkey "$n.key" -in "$n.pem" -certfile chain.pem -out "$out" -passout "pass:$pw" "$@"
}

leaf rsa2048 rsa:2048 alice@example.org; p12 rsa2048 rsa2048_moderne.p12 $PASS
p12 rsa2048 rsa2048_legacy.p12 $PASS -legacy
p12 rsa2048 rsa2048_sans_mot_de_passe.p12 ""
leaf rsa3072 rsa:3072 bob@example.org; p12 rsa3072 rsa3072.p12 $PASS
leaf rsa4096 rsa:4096 carol@example.org; p12 rsa4096 rsa4096.p12 $PASS
leaf ecp256 ec dave@example.org; p12 ecp256 ec_p256.p12 $PASS
leaf noemail rsa:2048 ""; p12 noemail sans_adresse.p12 $PASS

# Export par le Trousseau macOS (le format que produit « Exporter » dans Trousseaux d'accès), via un trousseau
# temporaire, jamais celui de l'utilisateur. `security import` ne lit que l'ancien format (celui de « -legacy »).
if command -v security >/dev/null && [ "$(uname)" = Darwin ]; then
  KC="$W/essai.keychain-db"
  before=$(security list-keychains -d user)
  security create-keychain -p essai "$KC" && security unlock-keychain -p essai "$KC" &&
    security import rsa2048_legacy.p12 -k "$KC" -P $PASS -A >/dev/null &&
    security export -k "$KC" -t identities -f pkcs12 -P $PASS -o trousseau_macos.p12 >/dev/null 2>&1 &
  pid=$!
  (sleep 30; kill $pid) >/dev/null 2>&1 &
  watchdog=$!
  wait $pid 2>/dev/null
  { kill $watchdog; wait $watchdog; } 2>/dev/null
  security delete-keychain "$KC" 2>/dev/null
  [ "$(security list-keychains -d user)" = "$before" ] || echo "attention : liste des trousseaux modifiée"
  [ -s trousseau_macos.p12 ] || echo "export du Trousseau macOS impossible (autorisation demandée ?) : cas ignoré"
fi

decrypt() { openssl cms -decrypt -in "$1" -inkey "$2.key" -recip "$2.pem"; }
decrypt_verify() { decrypt "$1" "$2" > "$1.inner" && openssl cms -verify -in "$1.inner" -CAfile chain.pem -out /dev/null; }

run() { # fichier, mot de passe, certificat (nom de base de .key/.pem), [option de l'exemple]
  local f=$1 pw=$2 leaf=$3 opt=${4:-}
  [ -s "$f" ] || return
  echo "── $f"
  local out="$W/out_${f%.p12}"; rm -rf "$out"; mkdir -p "$out"
  printf "Content-Type: text/plain; charset=utf-8\r\n\r\nChiffré par OpenSSL pour %s\r\n" "$f" > "$out/clair.txt"
  openssl smime -encrypt -aes256 -in "$out/clair.txt" -out "$out/entrant.eml" "$leaf.pem"
  "$CHECK" $opt "$W/$f" "$pw" "$out" "$out/entrant.eml" || { echo "  ✗ application"; fails=$((fails + 1)); return; }
  # OpenSSL relit ce que l'application a produit (avec l'intermédiaire, que le fichier contienne la chaîne ou non).
  for mode in trousseau protégée; do
    check "OpenSSL : signature vérifiée ($mode)" openssl cms -verify -in "$out/${mode}_signed.eml" -CAfile chain.pem -out /dev/null
    check "OpenSSL : déchiffré ($mode)" decrypt "$out/${mode}_encrypted.eml" "$leaf"
    check "OpenSSL : déchiffré puis signature vérifiée ($mode)" decrypt_verify "$out/${mode}_signed_encrypted.eml" "$leaf"
  done
  grep -h "micalg" "$out/trousseau_signed.eml" | head -1 | sed 's/^ */  en-tête : /'
}

refused() { # fichier, mot de passe, motif attendu dans l'erreur
  echo "── $1 (refus attendu)"
  local log; log=$("$CHECK" "$W/$1" "$2" "$W/out_refus" 2>&1)
  echo "$log"
  check "refus : $3" grep -q "$3" <<<"$log"
}

run rsa2048_moderne.p12 $PASS rsa2048
run rsa2048_legacy.p12 $PASS rsa2048
run rsa2048_sans_mot_de_passe.p12 "" rsa2048
run rsa3072.p12 $PASS rsa3072
run rsa4096.p12 $PASS rsa4096
# L'export du Trousseau ne contient que le certificat final, sans la chaîne : l'application ne peut juger la signature
# que « non fiable » ; un destinataire qui a l'intermédiaire (ici OpenSSL) la vérifie.
run trousseau_macos.p12 $PASS rsa2048 --sans-chaine
refused rsa2048_moderne.p12 faux smime.bad_password
refused ec_p256.p12 $PASS smime.unsupported_key
refused sans_adresse.p12 $PASS "pas d'adresse"

echo
[ $fails -eq 0 ] && echo "✓ Tous les essais PKCS#12 passent." || { echo "✗ $fails échec(s)."; exit 1; }
