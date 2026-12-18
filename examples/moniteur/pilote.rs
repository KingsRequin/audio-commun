//! Source écoutée (capture ou fichier rejoué), et diffusion des images vers les pages ouvertes.

use crate::analyse::{Analyse, Genre};
use crate::json::{self, Objet};
use anyhow::Context;
use audio_commun::capture::{self, Capture, Ecoute, Sink, Sortie};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Messages gardés pour une page qui se connecte (10 s d'images) : elle affiche aussitôt un
/// historique au lieu d'un écran vide.
const GARDES: usize = 600;

/// Dernières images publiées, numérotées ; les pages ouvertes attendent les suivantes.
pub struct Diffusion {
    t0: Instant,
    /// Heure de lancement (ms depuis 1970) : la page reconnaît un moniteur relancé.
    pub id: u64,
    generation: AtomicU64,
    journal: Mutex<Journal>,
    nouveau: Condvar,
}

struct Journal {
    /// Numéro du prochain message.
    suivant: u64,
    messages: VecDeque<(u64, Arc<str>)>,
}

/// Verrou repris même si un fil a paniqué en le tenant (le moniteur ne s'arrête pas pour ça).
fn verrou<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Diffusion {
    fn new() -> Self {
        Self {
            t0: Instant::now(),
            id: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64),
            generation: AtomicU64::new(0),
            journal: Mutex::new(Journal {
                suivant: 0,
                messages: VecDeque::with_capacity(GARDES),
            }),
            nouveau: Condvar::new(),
        }
    }

    /// Millisecondes depuis le lancement : l'horloge de tous les instants envoyés à la page.
    pub fn ms(&self, t: Instant) -> f64 {
        t.saturating_duration_since(self.t0).as_secs_f64() * 1000.0
    }

    /// Les captures suivantes publient sous un nouveau numéro, les précédentes sont ignorées.
    fn nouvelle_generation(&self) -> u64 {
        self.generation.fetch_add(1, Ordering::SeqCst) + 1
    }

    pub fn publier(&self, generation: u64, message: String) {
        if generation != self.generation.load(Ordering::SeqCst) {
            return; // capture remplacée dont le fil n'est pas encore arrêté
        }
        let mut j = verrou(&self.journal);
        let n = j.suivant;
        j.suivant += 1;
        if j.messages.len() == GARDES {
            j.messages.pop_front();
        }
        j.messages.push_back((n, message.into()));
        self.nouveau.notify_all();
    }

    /// Numéro à partir duquel une page qui arrive reçoit les messages (tout ce qui est gardé).
    pub fn debut(&self) -> u64 {
        let j = verrou(&self.journal);
        j.messages.front().map_or(j.suivant, |m| m.0)
    }

    /// Messages numérotés à partir de `depuis`, en attendant au plus `delai` qu'il en vienne ;
    /// rend aussi le numéro à demander ensuite.
    pub fn attendre(&self, depuis: u64, delai: Duration) -> (u64, Vec<Arc<str>>) {
        let mut j = verrou(&self.journal);
        if j.suivant <= depuis {
            j = self
                .nouveau
                .wait_timeout_while(j, delai, |j| j.suivant <= depuis)
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
        }
        let messages = j.messages.iter().filter(|m| m.0 >= depuis).map(|m| m.1.clone()).collect();
        (j.suivant, messages)
    }
}

/// Ce que le moniteur écoute.
#[derive(Clone)]
pub enum Source {
    Ecoute(Ecoute),
    /// Morceau du banc rejoué sans le son.
    Fichier(PathBuf),
}

enum EnCours {
    Rien,
    Capture(Capture),
    /// Gardée pour son `Drop`, qui arrête la lecture.
    Fichier { _lecture: Lecture },
}

pub struct Pilote {
    pub diffusion: Arc<Diffusion>,
    etat: Mutex<(Source, EnCours)>,
}

impl Pilote {
    pub fn new() -> Self {
        Self {
            diffusion: Arc::new(Diffusion::new()),
            etat: Mutex::new((Source::Ecoute(Ecoute::default()), EnCours::Rien)),
        }
    }

    /// Arrête la source en cours et lance `source` ; si elle ne démarre pas, l'ancienne est
    /// relancée (le moniteur ne reste pas muet) et l'erreur rendue.
    pub fn lancer(&self, source: Source) -> anyhow::Result<()> {
        let mut etat = verrou(&self.etat);
        etat.1 = EnCours::Rien; // arrête l'ancienne avant d'ouvrir la nouvelle
        match self.demarrer(&source) {
            Ok(en_cours) => {
                *etat = (source, en_cours);
                Ok(())
            }
            Err(e) => {
                if let Ok(ancienne) = self.demarrer(&etat.0) {
                    etat.1 = ancienne;
                }
                Err(e)
            }
        }
    }

    fn demarrer(&self, source: &Source) -> anyhow::Result<EnCours> {
        let analyse = Analyse::new(self.diffusion.nouvelle_generation(), self.diffusion.clone());
        Ok(match source {
            Source::Ecoute(e) => EnCours::Capture(capture::start_ecoute("moniteur-capture", e.clone(), analyse)?),
            Source::Fichier(chemin) => EnCours::Fichier {
                _lecture: Lecture::lancer(chemin, analyse, &self.diffusion)?,
            },
        })
    }

    /// Relance la capture si son fil s'est arrêté (panique rattrapée), comme le ferait une
    /// application. Ne rend jamais la main.
    pub fn surveiller(&self) {
        loop {
            std::thread::sleep(Duration::from_secs(1));
            let source = {
                let etat = verrou(&self.etat);
                match &etat.1 {
                    EnCours::Capture(c) if !c.actif() => Some(etat.0.clone()),
                    _ => None,
                }
            };
            if let Some(source) = source {
                println!("capture arrêtée d'elle-même : relancée");
                if let Err(e) = self.lancer(source) {
                    println!("relance impossible : {e:#}");
                }
            }
        }
    }

    /// Ce qui peut être écouté et ce qui l'est, pour la page (JSON).
    pub fn sources(&self) -> String {
        let sorties = json::tableau(
            capture::sorties()
                .into_iter()
                .map(|(id, nom)| Objet::new().texte("id", &id).texte("nom", &nom).fin()),
        );
        let applis = json::tableau(
            capture::applis_sonores_detail()
                .into_iter()
                .map(|a| Objet::new().texte("exe", &a.exe).texte("nom", &a.nom).booleen("joue", a.joue).fin()),
        );
        let actuelle = match &verrou(&self.etat).0 {
            Source::Ecoute(Ecoute::Sortie(Sortie::ParDefaut)) => Objet::new().texte("type", "sortie").texte("id", ""),
            Source::Ecoute(Ecoute::Sortie(Sortie::Id(id))) => Objet::new().texte("type", "sortie").texte("id", id),
            Source::Ecoute(Ecoute::Applis(noms)) => {
                Objet::new().texte("type", "applis").brut("noms", &json::tableau(noms.iter().map(|n| json::texte(n))))
            }
            Source::Fichier(chemin) => Objet::new()
                .texte("type", "fichier")
                .texte("nom", &chemin.file_stem().unwrap_or_default().to_string_lossy())
                .booleen("references", Reference::lire_toutes(chemin).iter().any(|r| !r.instants.is_empty())),
        }
        .fin();
        Objet::new()
            .brut("sorties", &sorties)
            .brut("applis", &applis)
            .brut("actuelle", &actuelle)
            .fin()
    }
}

/// Coups de référence d'un morceau du banc (`<nom>.kicks`, `<nom>.caisses`, `<nom>.charlestons` :
/// un instant en secondes par ligne), et ceux où la référence est incertaine (mêmes noms suivis de
/// `_doute` : le banc n'y compte une détection ni juste ni fausse).
struct Reference {
    genre: Genre,
    doute: bool,
    instants: Vec<f64>,
}

impl Reference {
    fn lire_toutes(morceau: &Path) -> Vec<Reference> {
        [
            (Genre::RefKick, "kicks", false),
            (Genre::RefKick, "kicks_doute", true),
            (Genre::RefCaisse, "caisses", false),
            (Genre::RefCaisse, "caisses_doute", true),
            (Genre::RefCharleston, "charlestons", false),
            (Genre::RefCharleston, "charlestons_doute", true),
        ]
        .into_iter()
        .map(|(genre, ext, doute)| {
                let mut instants: Vec<f64> = std::fs::read_to_string(morceau.with_extension(ext))
                    .unwrap_or_default()
                    .lines()
                    .filter_map(|l| l.trim().parse().ok())
                    .filter(|t: &f64| t.is_finite())
                    .collect();
                instants.sort_by(f64::total_cmp);
                Reference { genre, doute, instants }
            })
            .collect()
    }
}

/// Fréquence des morceaux du banc.
const SR_BANC: u32 = 48_000;

/// Morceau rejoué en temps réel dans un fil, comme le remettrait la capture (sans le son).
struct Lecture {
    stop: Arc<AtomicBool>,
    fil: Option<JoinHandle<()>>,
}

impl Lecture {
    fn lancer(chemin: &Path, mut analyse: Analyse, diffusion: &Arc<Diffusion>) -> anyhow::Result<Self> {
        let octets = std::fs::read(chemin).with_context(|| format!("lecture de {}", chemin.display()))?;
        anyhow::ensure!(
            octets.len() % 4 == 0 && !octets.is_empty(),
            "{} : attendu des f32 mono petit-boutistes à 48 kHz",
            chemin.display()
        );
        let son: Vec<f32> = octets.chunks_exact(4).map(|o| f32::from_le_bytes([o[0], o[1], o[2], o[3]])).collect();
        let references = Reference::lire_toutes(chemin);
        let stop = Arc::new(AtomicBool::new(false));
        let s = stop.clone();
        let diffusion = diffusion.clone();
        let fil = std::thread::Builder::new().name("moniteur-fichier".into()).spawn(move || {
            audio_commun::sans_sous_normaux();
            analyse.open(SR_BANC);
            let debut = Instant::now();
            let debut_ms = diffusion.ms(debut);
            let mut prochaines = vec![0usize; references.len()];
            let mut pos = 0usize;
            while !s.load(Ordering::Relaxed) {
                let now = Instant::now();
                let cible = (now.duration_since(debut).as_secs_f64() * SR_BANC as f64) as usize;
                if cible > pos {
                    let fin = cible.min(son.len());
                    if fin > pos {
                        analyse.samples(&son[pos..fin]);
                    }
                    if cible > fin.max(pos) {
                        analyse.silence(cible - fin.max(pos));
                    }
                    let entendu_s = cible as f64 / SR_BANC as f64;
                    for (r, prochaine) in references.iter().zip(prochaines.iter_mut()) {
                        while let Some(&t) = r.instants.get(*prochaine).filter(|&&t| t <= entendu_s) {
                            analyse.reference(r.genre, debut_ms + t * 1000.0, r.doute);
                            *prochaine += 1;
                        }
                    }
                    if cible >= son.len() && pos < son.len() {
                        analyse.finir();
                    }
                    pos = cible;
                }
                let attente = analyse.tick(now).clamp(Duration::from_millis(1), Duration::from_millis(10));
                std::thread::sleep(attente);
            }
        })?;
        Ok(Lecture { stop, fil: Some(fil) })
    }
}

impl Drop for Lecture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(f) = self.fil.take() {
            let _ = f.join();
        }
    }
}
