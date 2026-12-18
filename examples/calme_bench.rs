//! Banc du calme et du charleston de `spectre` :
//! `cargo run --release --example calme_bench -- <dossier>... [--calme | --charleston] [--gain <dB>] [-v]`
//!
//! Sans option, chaque dossier contient des sons sans batterie (`<nom>.f32` : mono, f32
//! petit-boutiste, 48 kHz ; voix, piano, cordes, bruits…) : tout kick, toute caisse claire, tout
//! charleston y est faux. Affiche par dossier, et par catégorie pour un son nommé
//! `<catégorie>__<titre>`, les coups annoncés par minute de son (hors silence), et les temps émis
//! par minute quand aucun tempo n'est annoncé (ce sont alors les kicks qui en font office).
//!
//! Avec `--calme`, les dossiers sont ceux de `kick_bench` (`<nom>.kicks`, `<nom>.caisses`,
//! `<nom>.charlestons` et leurs `_doute`) : seuls comptent les passages calmes des morceaux (intro,
//! pont, fin), là où aucune référence (sûre ou douteuse, kick, caisse claire, charleston ou cymbale)
//! ne tombe pendant au moins 5 s ; on les juge de 0,5 s après le coup qui les précède à 0,5 s avant
//! celui qui les suit. Un coup annoncé y est faux (les toms, que la référence n'annote pas, mis à part).
//!
//! Avec `--charleston`, le charleston de `spectre` est jugé sur les morceaux qui ont une référence
//! (`<nom>.charlestons`, `<nom>.charlestons_doute` : `scripts/kick_bench.py charleston`) : un coup
//! annoncé compte juste s'il tombe de 20 ms avant à 70 ms après un charleston de référence (comme
//! `kick_bench`), ni juste ni faux s'il tombe sur un instant douteux (charleston vu d'une seule
//! écoute, cymbale). Précision, rappel et F1 par dossier et par style.
//!
//! `--gain <dB>` change le volume des sons (écoute plus basse : `--gain -30`). `-v` détaille chaque son.

use audio_commun::spectre::{Analyzer, AudioFeatures};
use std::collections::BTreeMap;
use std::path::Path;

const SR: u32 = 48000;
const RATE: u32 = 60;
/// Passage calme (`--calme`) : durée minimale sans aucun coup de référence, et marge de part et
/// d'autre (la fin d'un coup, l'approche du suivant).
const CALME_S: f64 = 5.0;
const MARGE_S: f64 = 0.5;
/// Fenêtre d'un charleston juste autour de la référence (l'analyse est causale : elle répond après).
const AVANT_S: f64 = 0.02;
const APRES_S: f64 = 0.07;

/// Ce que `spectre` annonce sur un son : instants (s) des coups, des temps émis sans tempo annoncé,
/// et de chaque image hors silence.
#[derive(Default)]
struct Annonces {
    kicks: Vec<f64>,
    caisses: Vec<f64>,
    charlestons: Vec<f64>,
    temps_libres: Vec<f64>,
    sonores: Vec<f64>,
}

fn annoncer(son: &[f32]) -> Annonces {
    let mut a = Analyzer::new(SR, 32, RATE as f32);
    let mut f = AudioFeatures::default();
    let mut out = Annonces::default();
    let mut n = 0;
    for bloc in son.chunks((SR / RATE) as usize) {
        let avant = (f.kicks, f.snares, f.hihats, f.beats);
        a.push(bloc);
        a.analyze(&mut f);
        n += bloc.len();
        let t = n as f64 / SR as f64;
        if !f.silent {
            out.sonores.push(t);
        }
        let noter = |v: &mut Vec<f64>, apres: u32, avant: u32| v.extend(std::iter::repeat_n(t, apres.wrapping_sub(avant) as usize));
        noter(&mut out.kicks, f.kicks, avant.0);
        noter(&mut out.caisses, f.snares, avant.1);
        noter(&mut out.charlestons, f.hihats, avant.2);
        if f.bpm == 0.0 {
            noter(&mut out.temps_libres, f.beats, avant.3);
        }
    }
    out
}

/// Coups annoncés sur un son, ou sur un ensemble de sons.
#[derive(Default, Clone)]
struct Compte {
    sons: usize,
    /// Minutes de son jugées (hors silence de `spectre`).
    minutes: f64,
    kicks: usize,
    caisses: usize,
    charlestons: usize,
    temps_libres: usize,
    /// Charleston jugé (`--charleston`) : références, annoncés hors instants douteux, justes, délais.
    refs: usize,
    annonces: usize,
    justes: usize,
    delais: Vec<f64>,
}

impl Compte {
    /// Ce qui tombe dans les passages `segments` (début, fin).
    fn dans(a: &Annonces, segments: &[(f64, f64)]) -> Self {
        let n = |v: &[f64]| v.iter().filter(|&&t| segments.iter().any(|&(d, f)| t >= d && t < f)).count();
        Compte {
            sons: 1,
            minutes: n(&a.sonores) as f64 / RATE as f64 / 60.0,
            kicks: n(&a.kicks),
            caisses: n(&a.caisses),
            charlestons: n(&a.charlestons),
            temps_libres: n(&a.temps_libres),
            ..Compte::default()
        }
    }

    fn ajouter(&mut self, o: &Compte) {
        self.sons += o.sons;
        self.minutes += o.minutes;
        self.kicks += o.kicks;
        self.caisses += o.caisses;
        self.charlestons += o.charlestons;
        self.temps_libres += o.temps_libres;
        self.refs += o.refs;
        self.annonces += o.annonces;
        self.justes += o.justes;
        self.delais.extend_from_slice(&o.delais);
    }

    fn ligne(&self, nom: &str) -> String {
        let m = self.minutes.max(1e-9);
        format!(
            "{nom:<34} {:>4} {:>7.1} {:>8.1} {:>9.1} {:>10.1} {:>8.1}",
            self.sons,
            self.minutes,
            self.kicks as f64 / m,
            self.caisses as f64 / m,
            self.charlestons as f64 / m,
            self.temps_libres as f64 / m
        )
    }

    fn ligne_charleston(&self, nom: &str) -> String {
        let p = self.justes as f64 / self.annonces.max(1) as f64;
        let r = self.justes as f64 / self.refs.max(1) as f64;
        let f1 = if p + r > 0.0 { 2.0 * p * r / (p + r) } else { 0.0 };
        let mut d = self.delais.clone();
        d.sort_by(f64::total_cmp);
        let delai = d.get(d.len() / 2).map_or(f64::NAN, |x| x * 1000.0);
        format!(
            "{nom:<34} {:>4} {:>6} {:>8} {:>6.2} {:>6.2} {:>5.2} {:>6.0} {:>8.1}",
            self.sons,
            self.refs,
            self.annonces,
            p,
            r,
            f1,
            delai,
            self.charlestons as f64 / self.minutes.max(1e-9)
        )
    }
}

fn entete(charleston: bool) -> String {
    if charleston {
        format!(
            "{:<34} {:>4} {:>6} {:>8} {:>6} {:>6} {:>5} {:>6} {:>8}",
            "", "sons", "réf.", "annoncés", "préc.", "rappel", "F1", "délai", "par min"
        )
    } else {
        format!(
            "{:<34} {:>4} {:>7} {:>8} {:>9} {:>10} {:>8}",
            "", "sons", "minutes", "kicks/mn", "caisse/mn", "charleston", "temps/mn"
        )
    }
}

/// Juge les charlestons annoncés face aux références (même règle que `kick_bench`).
fn juger(c: &mut Compte, refs: &[f64], doutes: &[f64], annonces: &[f64]) {
    let pres = |h: f64, r: &[f64]| r.iter().any(|&r| h >= r - AVANT_S && h <= r + APRES_S);
    let annonces: Vec<f64> = annonces.iter().copied().filter(|&h| pres(h, refs) || !pres(h, doutes)).collect();
    let mut pris = vec![false; refs.len()];
    for &h in &annonces {
        let meilleur = refs
            .iter()
            .enumerate()
            .filter(|&(i, &r)| !pris[i] && h >= r - AVANT_S && h <= r + APRES_S)
            .min_by(|a, b| (h - a.1).abs().total_cmp(&(h - b.1).abs()));
        if let Some((i, &r)) = meilleur {
            pris[i] = true;
            c.justes += 1;
            c.delais.push(h - r);
        }
    }
    c.refs += refs.len();
    c.annonces += annonces.len();
}

fn lire_son(chemin: &Path, gain: f32) -> std::io::Result<Vec<f32>> {
    let o = std::fs::read(chemin)?;
    Ok(o.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]) * gain).collect())
}

/// Instants (s) d'un fichier de référence, triés ; `None` s'il n'existe pas.
fn lire_instants(chemin: &Path) -> Option<Vec<f64>> {
    let mut v: Vec<f64> = std::fs::read_to_string(chemin)
        .ok()?
        .lines()
        .filter_map(|l| l.split_whitespace().next()?.parse().ok())
        .collect();
    v.sort_by(f64::total_cmp);
    Some(v)
}

/// Passages calmes d'un morceau : au moins `CALME_S` sans aucun coup de référence. `None` s'il
/// manque une des références (on ne saurait pas où joue la batterie).
fn passages_calmes(chemin: &Path, duree_s: f64) -> Option<Vec<(f64, f64)>> {
    let mut coups = Vec::new();
    for ext in ["kicks", "caisses", "charlestons"] {
        coups.extend(lire_instants(&chemin.with_extension(ext))?);
        coups.extend(lire_instants(&chemin.with_extension(format!("{ext}_doute"))).unwrap_or_default());
    }
    coups.sort_by(f64::total_cmp);
    let bornes: Vec<f64> = std::iter::once(-MARGE_S).chain(coups).chain(std::iter::once(duree_s + MARGE_S)).collect();
    Some(
        bornes
            .windows(2)
            .filter(|w| w[1] - w[0] >= CALME_S)
            .map(|w| (w[0] + MARGE_S, w[1] - MARGE_S))
            .collect(),
    )
}

fn main() -> std::io::Result<()> {
    audio_commun::sans_sous_normaux();
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut gain = 1.0f32;
    if let Some(k) = args.iter().position(|a| a == "--gain") {
        let db: f32 = args.get(k + 1).and_then(|v| v.parse().ok()).unwrap_or(0.0);
        gain = 10f32.powf(db / 20.0);
        args.drain(k..(k + 2).min(args.len()));
    }
    let calme = args.iter().any(|a| a == "--calme");
    let charleston = args.iter().any(|a| a == "--charleston");
    let verbeux = args.iter().any(|a| a == "-v");
    let dossiers: Vec<&String> = args.iter().filter(|a| !a.starts_with('-')).collect();
    if dossiers.is_empty() || (calme && charleston) {
        eprintln!("usage : calme_bench <dossier>... [--calme | --charleston] [--gain <dB>] [-v]");
        std::process::exit(2);
    }
    let ligne = |c: &Compte, nom: &str| if charleston { c.ligne_charleston(nom) } else { c.ligne(nom) };
    println!("{}", entete(charleston));
    let mut total = Compte::default();
    let mut categories: BTreeMap<String, Compte> = BTreeMap::new();
    for dossier in dossiers {
        let mut fichiers: Vec<_> = std::fs::read_dir(dossier)?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|e| e == "f32"))
            .collect();
        fichiers.sort();
        let mut du_dossier = Compte::default();
        for chemin in fichiers {
            let refs = lire_instants(&chemin.with_extension("charlestons"));
            if charleston && refs.is_none() {
                continue;
            }
            let son = lire_son(&chemin, gain)?;
            let duree_s = son.len() as f64 / SR as f64;
            let segments = if calme {
                match passages_calmes(&chemin, duree_s) {
                    Some(s) if !s.is_empty() => s,
                    _ => continue,
                }
            } else {
                vec![(0.0, f64::MAX)]
            };
            let a = annoncer(&son);
            let mut c = Compte::dans(&a, &segments);
            if let (true, Some(refs)) = (charleston, refs) {
                let doutes = lire_instants(&chemin.with_extension("charlestons_doute")).unwrap_or_default();
                juger(&mut c, &refs, &doutes, &a.charlestons);
            }
            let nom = chemin.file_stem().unwrap_or_default().to_string_lossy().into_owned();
            if verbeux {
                println!("{}", ligne(&c, &nom.chars().take(34).collect::<String>()));
            }
            let categorie = nom.split_once("__").map_or("(sans catégorie)", |(c, _)| c).to_owned();
            categories.entry(categorie).or_default().ajouter(&c);
            du_dossier.ajouter(&c);
        }
        let nom = Path::new(dossier).file_name().unwrap_or_default().to_string_lossy().into_owned();
        println!("{}", ligne(&du_dossier, &format!("= {nom}")));
        total.ajouter(&du_dossier);
    }
    if categories.len() > 1 {
        println!();
        for (nom, c) in &categories {
            println!("{}", ligne(c, nom));
        }
    }
    println!("{}", ligne(&total, "= ensemble"));
    Ok(())
}
