//! Essai S/MIME de bout en bout avec un vrai fichier PKCS#12 et le trousseau du système (voir `dev::smime_p12_check`).
//! Lancé par `scripts/smime-p12-check.sh`, qui fabrique les fichiers et fait relire les messages par OpenSSL.
//!
//!   cargo run --example smime_check -- [--sans-chaine] <fichier.p12> <mot de passe> <dossier de sortie> [message entrant]
//!
//! `--sans-chaine` : le fichier ne contient que le certificat final (export du Trousseau macOS).

#[tokio::main]
async fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let with_chain = match args.iter().position(|a| a == "--sans-chaine") {
        Some(i) => {
            args.remove(i);
            false
        }
        None => true,
    };
    let [p12, password, out, rest @ ..] = args.as_slice() else {
        eprintln!("usage : smime_check [--sans-chaine] <fichier.p12> <mot de passe> <dossier de sortie> [message entrant]");
        std::process::exit(2);
    };
    let incoming = rest.first().map(std::path::Path::new);
    let check = envelope_lib::dev::smime_p12_check(
        p12.as_ref(),
        password,
        out.as_ref(),
        incoming,
        with_chain,
    );
    if let Err(e) = check.await {
        eprintln!("  ÉCHEC : {}", e.to_wire());
        std::process::exit(1);
    }
}
