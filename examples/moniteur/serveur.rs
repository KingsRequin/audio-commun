//! Petit serveur HTTP local : la page, le flux des images (Server-Sent Events), la liste des
//! sources et le changement de source. Un fil par connexion.

use crate::pilote::{Pilote, Source};
use audio_commun::capture::Ecoute;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::time::Duration;

const PAGE: &str = include_str!("page.html");

/// Taille maximale de l'en-tête d'une requête.
const ENTETE_MAX: usize = 16 * 1024;

pub fn servir(ecoute: TcpListener, port: u16, pilote: Arc<Pilote>) {
    for flux in ecoute.incoming() {
        let Ok(flux) = flux else { continue };
        let pilote = pilote.clone();
        let _ = std::thread::Builder::new().name("moniteur-http".into()).spawn(move || {
            let _ = traiter(flux, port, &pilote);
        });
    }
}

struct Requete {
    methode: String,
    chemin: String,
    parametres: Vec<(String, String)>,
    hote: Option<String>,
    origine: Option<String>,
}

fn lire_requete(flux: &TcpStream) -> std::io::Result<Option<Requete>> {
    let mut lecteur = BufReader::new(flux.take(ENTETE_MAX as u64));
    let mut ligne = String::new();
    if lecteur.read_line(&mut ligne)? == 0 {
        return Ok(None);
    }
    let mut morceaux = ligne.split_whitespace();
    let (Some(methode), Some(cible)) = (morceaux.next(), morceaux.next()) else {
        return Ok(None);
    };
    let (chemin, requete) = cible.split_once('?').unwrap_or((cible, ""));
    let mut r = Requete {
        methode: methode.to_owned(),
        chemin: chemin.to_owned(),
        parametres: requete
            .split('&')
            .filter(|p| !p.is_empty())
            .map(|p| {
                let (k, v) = p.split_once('=').unwrap_or((p, ""));
                (decoder(k), decoder(v))
            })
            .collect(),
        hote: None,
        origine: None,
    };
    let mut corps = 0usize;
    loop {
        let mut l = String::new();
        if lecteur.read_line(&mut l)? == 0 || l.trim().is_empty() {
            break;
        }
        if let Some((nom, valeur)) = l.split_once(':') {
            let valeur = valeur.trim().to_owned();
            match nom.trim().to_ascii_lowercase().as_str() {
                "host" => r.hote = Some(valeur),
                "origin" => r.origine = Some(valeur),
                "content-length" => corps = valeur.parse().unwrap_or(0),
                _ => {}
            }
        }
    }
    // Corps lu et ignoré (les paramètres passent par l'adresse) : un corps non lu ferait couper la
    // connexion avant la réponse.
    let _ = std::io::copy(&mut lecteur.take(corps.min(ENTETE_MAX) as u64), &mut std::io::sink());
    Ok(Some(r))
}

/// Décode `%XX` et `+` d'un paramètre d'adresse (UTF-8).
fn decoder(s: &str) -> String {
    let o = s.as_bytes();
    let mut sortie = Vec::with_capacity(o.len());
    let mut i = 0;
    while i < o.len() {
        match o[i] {
            b'+' => sortie.push(b' '),
            b'%' if i + 2 < o.len() => {
                match u8::from_str_radix(std::str::from_utf8(&o[i + 1..i + 3]).unwrap_or("zz"), 16) {
                    Ok(b) => {
                        sortie.push(b);
                        i += 2;
                    }
                    Err(_) => sortie.push(b'%'),
                }
            }
            b => sortie.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&sortie).into_owned()
}

/// La requête vient-elle bien de la page du moniteur ? Un site ouvert dans le navigateur pourrait
/// sinon changer la source écoutée (`Origin`) ou lire le flux par un nom de domaine qui pointe
/// vers 127.0.0.1 (`Host`).
fn autorisee(r: &Requete, port: u16) -> bool {
    let hotes = [format!("127.0.0.1:{port}"), format!("localhost:{port}")];
    let hote_ok = r.hote.as_deref().is_some_and(|h| hotes.iter().any(|x| x.eq_ignore_ascii_case(h)));
    let origine_ok = r
        .origine
        .as_deref()
        .is_none_or(|o| hotes.iter().any(|x| o.eq_ignore_ascii_case(&format!("http://{x}"))));
    hote_ok && origine_ok
}

fn repondre(flux: &mut TcpStream, statut: &str, type_mime: &str, corps: &str) -> std::io::Result<()> {
    write!(
        flux,
        "HTTP/1.1 {statut}\r\nContent-Type: {type_mime}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{corps}",
        corps.len()
    )
}

fn traiter(mut flux: TcpStream, port: u16, pilote: &Pilote) -> std::io::Result<()> {
    flux.set_read_timeout(Some(Duration::from_secs(5)))?;
    let Some(r) = lire_requete(&flux)? else { return Ok(()) };
    if !autorisee(&r, port) {
        return repondre(&mut flux, "403 Forbidden", "text/plain; charset=utf-8", "origine refusée\n");
    }
    match (r.methode.as_str(), r.chemin.as_str()) {
        ("GET", "/") => repondre(&mut flux, "200 OK", "text/html; charset=utf-8", PAGE),
        ("GET", "/flux") => diffuser(flux, pilote),
        ("GET", "/sources") => repondre(&mut flux, "200 OK", "application/json", &pilote.sources()),
        ("POST", "/ecoute") => {
            let valeurs = |k: &str| r.parametres.iter().filter(|p| p.0 == k).map(|p| p.1.clone()).collect::<Vec<_>>();
            let sortie = valeurs("sortie").into_iter().next().unwrap_or_default();
            let source = Source::Ecoute(Ecoute::depuis_reglages(&sortie, &valeurs("appli")));
            match pilote.lancer(source) {
                Ok(()) => repondre(&mut flux, "200 OK", "application/json", &pilote.sources()),
                Err(e) => repondre(&mut flux, "500 Internal Server Error", "text/plain; charset=utf-8", &format!("{e:#}\n")),
            }
        }
        _ => repondre(&mut flux, "404 Not Found", "text/plain; charset=utf-8", "introuvable\n"),
    }
}

/// Flux des images : tout ce qui est gardé, puis chaque nouvelle image dès sa publication. Une
/// ligne de commentaire chaque seconde sans image fait voir une page fermée (écriture refusée).
fn diffuser(mut flux: TcpStream, pilote: &Pilote) -> std::io::Result<()> {
    flux.set_nodelay(true)?;
    flux.write_all(
        b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-store\r\nConnection: keep-alive\r\n\r\n",
    )?;
    let diffusion = &pilote.diffusion;
    let mut depuis = diffusion.debut();
    let mut tampon = String::new();
    loop {
        let (suivant, messages) = diffusion.attendre(depuis, Duration::from_secs(1));
        tampon.clear();
        if messages.is_empty() {
            tampon.push_str(": rien\n\n");
        }
        for m in &messages {
            tampon.push_str("data: ");
            tampon.push_str(m);
            tampon.push_str("\n\n");
        }
        flux.write_all(tampon.as_bytes())?;
        depuis = suivant;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_les_parametres() {
        assert_eq!(decoder("%7B0.0.0.00000000%7D.%7Babc%7D"), "{0.0.0.00000000}.{abc}");
        assert_eq!(decoder("Haut-parleurs+%C3%A9"), "Haut-parleurs é");
        assert_eq!(decoder("50%"), "50%");
        assert_eq!(decoder("%zz"), "%zz");
    }

    #[test]
    fn refuse_une_autre_origine() {
        let r = |hote: &str, origine: Option<&str>| Requete {
            methode: "POST".into(),
            chemin: "/ecoute".into(),
            parametres: Vec::new(),
            hote: Some(hote.into()),
            origine: origine.map(Into::into),
        };
        assert!(autorisee(&r("127.0.0.1:8770", None), 8770));
        assert!(autorisee(&r("localhost:8770", Some("http://localhost:8770")), 8770));
        assert!(!autorisee(&r("127.0.0.1:8770", Some("https://exemple.org")), 8770));
        assert!(!autorisee(&r("piege.exemple.org:8770", None), 8770));
    }
}
