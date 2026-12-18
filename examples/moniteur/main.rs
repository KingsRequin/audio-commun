//! Moniteur en direct : tout ce que calcule la bibliothèque, affiché dans une page web locale, pour
//! juger à l'oreille si l'analyse suit la musique.
//!
//! `cargo run --release --example moniteur -- [--port 8770] [--fichier <morceau.f32>] [--pas-de-navigateur]`
//!
//! Le moniteur écoute la sortie son par défaut (la page permet d'en choisir une autre, ou le son de
//! certaines applications) et fait tourner ce que font les applications : l'analyse spectrale à
//! 60 images par seconde (`spectre`, comme Prisme et Horizon), le détecteur de grosse caisse, de
//! caisse claire et de charleston avec le tempo tiré de ses kicks (`kick` et `pulsation`, comme
//! Essaim), les niveaux stéréo de la capture. Chaque image part vers la page (Server-Sent Events)
//! avec les coups et les temps survenus depuis la précédente, datés à quelques millisecondes près.
//!
//! `--fichier` rejoue à la place un morceau du banc (`<nom>.f32` : mono, f32 petit-boutiste,
//! 48 kHz) en temps réel, sans le faire entendre, avec ses coups de référence (`<nom>.kicks`,
//! `<nom>.caisses`, `<nom>.charlestons`) s'ils sont à côté.
//!
//! Le serveur n'écoute que sur 127.0.0.1 et refuse les requêtes venues d'une autre origine.

mod analyse;
mod json;
mod pilote;
mod serveur;

use anyhow::Context;
use pilote::{Pilote, Source};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::Arc;

/// Port essayé en premier ; les 10 suivants s'il est pris.
const PORT: u16 = 8770;

struct Arguments {
    port: u16,
    fichier: Option<PathBuf>,
    navigateur: bool,
}

impl Arguments {
    fn lire() -> anyhow::Result<Self> {
        let mut a = Arguments {
            port: PORT,
            fichier: None,
            navigateur: true,
        };
        let mut args = std::env::args().skip(1);
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--port" => {
                    let p = args.next().context("--port attend un numéro")?;
                    a.port = p.parse().with_context(|| format!("port invalide : {p}"))?;
                }
                "--fichier" => a.fichier = Some(args.next().context("--fichier attend un chemin")?.into()),
                "--pas-de-navigateur" => a.navigateur = false,
                _ => anyhow::bail!(
                    "argument inconnu : {arg}\nusage : moniteur [--port 8770] [--fichier <morceau.f32>] [--pas-de-navigateur]"
                ),
            }
        }
        Ok(a)
    }
}

fn main() -> anyhow::Result<()> {
    let args = Arguments::lire()?;
    let source = match args.fichier {
        Some(chemin) => Source::Fichier(chemin),
        None => Source::Ecoute(Default::default()),
    };
    let pilote = Arc::new(Pilote::new());
    pilote.lancer(source)?;

    let (ecoute, port) = (args.port..args.port.saturating_add(11))
        .find_map(|p| TcpListener::bind(("127.0.0.1", p)).ok().map(|l| (l, p)))
        .with_context(|| format!("aucun port libre de {} à {}", args.port, args.port.saturating_add(10)))?;
    let url = format!("http://127.0.0.1:{port}/");
    println!("Moniteur audio-commun : {url} (Ctrl+C pour arrêter)");
    if args.navigateur {
        // `start` ouvre le navigateur par défaut ; le titre vide évite qu'il prenne l'adresse pour un titre.
        if let Err(e) = std::process::Command::new("cmd").args(["/C", "start", "", &url]).spawn() {
            println!("navigateur non ouvert ({e}) : ouvrir {url}");
        }
    }

    let p = pilote.clone();
    std::thread::Builder::new()
        .name("moniteur-surveillance".into())
        .spawn(move || p.surveiller())?;
    serveur::servir(ecoute, port, pilote);
    Ok(())
}
