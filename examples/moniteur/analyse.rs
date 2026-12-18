//! Ce que les applications calculent, refait sur le son écouté, et envoyé image par image.

use crate::json::{self, Objet};
use crate::pilote::Diffusion;
use audio_commun::capture::Sink;
use audio_commun::kick;
use audio_commun::pulsation::Pulsation;
use audio_commun::spectre::{self, AudioFeatures, EventCounter};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Images d'analyse par seconde, comme Prisme et Horizon.
pub const CADENCE: f32 = 60.0;
/// Bandes mel (réglage par défaut de `spectre::Options`).
const BANDES: usize = 32;
/// Le détecteur de kick reçoit le son par blocs de cette taille (~2,7 ms à 48 kHz) : l'instant d'un
/// coup est celui du bloc où il est reconnu.
const BLOC: usize = 128;

/// Ce qui se passe à un instant précis (en ms depuis le lancement du moniteur).
#[derive(Clone, Copy)]
pub enum Genre {
    /// Grosse caisse, caisse claire et charleston reconnus par `kick` (les mêmes que ceux de
    /// `spectre`).
    Kick,
    Caisse,
    Charleston,
    /// Temps de `spectre` (grille du tempo, ou les kicks sans tempo fiable).
    Temps,
    /// Temps de `pulsation` (tempo des seuls kicks, celui d'Essaim).
    Pulsation,
    /// Retour brutal de l'énergie après un passage calme (`spectre`).
    Drop,
    /// Coups de référence d'un morceau du banc (mode fichier).
    RefKick,
    RefCaisse,
    RefCharleston,
}

impl Genre {
    fn nom(self) -> &'static str {
        match self {
            Genre::Kick => "kick",
            Genre::Caisse => "caisse",
            Genre::Charleston => "charleston",
            Genre::Temps => "temps",
            Genre::Pulsation => "pulsation",
            Genre::Drop => "drop",
            Genre::RefKick => "ref_kick",
            Genre::RefCaisse => "ref_caisse",
            Genre::RefCharleston => "ref_charleston",
        }
    }
}

struct Evenement {
    genre: Genre,
    t: f64,
    /// Force du coup (0,4 à 1) quand le détecteur en donne une, sinon 1.
    force: f32,
}

/// Détecteur de grosse caisse, de caisse claire et de charleston, et tempo de ses kicks : ce que
/// fait Essaim.
struct Batterie {
    an: kick::Analyzer,
    kicks: u32,
    caisses: u32,
    charlestons: u32,
    pulsation: Pulsation,
}

impl Batterie {
    fn new(sample_rate: u32) -> Self {
        Self {
            an: kick::Analyzer::new(sample_rate),
            kicks: 0,
            caisses: 0,
            charlestons: 0,
            pulsation: Pulsation::new(),
        }
    }

    /// Note les coups reconnus depuis l'appel précédent, à l'instant `t`. Deux coups d'un même
    /// détecteur sont espacés d'au moins 50 ms : un bloc en contient au plus un de chaque.
    fn noter(&mut self, t: f64, evenements: &mut Vec<Evenement>) {
        if self.an.kicks != self.kicks {
            self.kicks = self.an.kicks;
            self.pulsation.kick(self.an.t);
            evenements.push(Evenement {
                genre: Genre::Kick,
                t,
                force: self.an.kick_force,
            });
        }
        if self.an.caisses != self.caisses {
            self.caisses = self.an.caisses;
            evenements.push(Evenement {
                genre: Genre::Caisse,
                t,
                force: self.an.caisse_force,
            });
        }
        if self.an.charlestons != self.charlestons {
            self.charlestons = self.an.charlestons;
            evenements.push(Evenement {
                genre: Genre::Charleston,
                t,
                force: self.an.charleston_force,
            });
        }
    }
}

/// Niveaux efficaces accumulés pendant une image.
#[derive(Default)]
struct Niveaux {
    carres: f64,
    echantillons: u64,
    gauche: f64,
    droite: f64,
    paquets: u32,
    /// Derniers niveaux stéréo publiés : gardés pour une image sans paquet (paquets de 10 ms,
    /// images de 16,7 ms), remis à zéro quand du silence est injecté.
    stereo: (f32, f32),
}

fn decibels(rms: f64) -> f64 {
    20.0 * rms.max(1e-6).log10()
}

/// Le `Sink` du moniteur. `generation` identifie la capture : une capture remplacée qui
/// publierait encore un instant (son fil peut être détaché) est ignorée.
pub struct Analyse {
    generation: u64,
    diffusion: Arc<Diffusion>,
    sample_rate: u32,
    spectre: Option<spectre::Analyzer>,
    batterie: Option<Batterie>,
    image: AudioFeatures,
    temps: EventCounter,
    drops: EventCounter,
    evenements: Vec<Evenement>,
    niveaux: Niveaux,
    /// Phase précédente de `pulsation` (un temps tombe quand elle repart de 0).
    phase_pulsation: Option<f32>,
    prochaine: Instant,
    repli: bool,
    fin: bool,
}

impl Analyse {
    pub fn new(generation: u64, diffusion: Arc<Diffusion>) -> Self {
        Self {
            generation,
            diffusion,
            sample_rate: 0,
            spectre: None,
            batterie: None,
            image: AudioFeatures::default(),
            temps: EventCounter::default(),
            drops: EventCounter::default(),
            evenements: Vec::new(),
            niveaux: Niveaux::default(),
            phase_pulsation: None,
            prochaine: Instant::now(),
            repli: false,
            fin: false,
        }
    }

    fn ms(&self, t: Instant) -> f64 {
        self.diffusion.ms(t)
    }

    /// Coup de référence (mode fichier), à l'instant `t` (ms) ; un coup douteux est envoyé avec la
    /// force 0,5 (la page le pâlit).
    pub fn reference(&mut self, genre: Genre, t: f64, doute: bool) {
        let force = if doute { 0.5 } else { 1.0 };
        self.evenements.push(Evenement { genre, t, force });
    }

    /// Le fichier rejoué est fini : la suite est du silence.
    pub fn finir(&mut self) {
        self.fin = true;
    }

    /// Une image d'analyse, envoyée avec les événements survenus depuis la précédente.
    fn image_suivante(&mut self, now: Instant) {
        let t = self.ms(now);
        let Some(s) = &mut self.spectre else { return };
        s.analyze(&mut self.image);
        let f = &self.image;
        for (genre, compteur, n) in [(Genre::Temps, &mut self.temps, f.beats), (Genre::Drop, &mut self.drops, f.drops)] {
            for _ in 0..compteur.take(n) {
                self.evenements.push(Evenement { genre, t, force: 1.0 });
            }
        }

        let (mut bpm, mut phase, mut relais, mut pitch) = (None, None, false, 0.0);
        if let Some(b) = &mut self.batterie {
            let ta = b.an.t;
            b.pulsation.avancer(ta, !f.silent);
            bpm = b.pulsation.bpm();
            phase = b.pulsation.phase(ta);
            relais = b.pulsation.relais(ta);
            pitch = b.an.pitch;
        }
        if let (Some(bpm), Some(ph), Some(avant)) = (bpm, phase, self.phase_pulsation) {
            if ph < avant - 0.5 && bpm > 0.0 {
                // Le temps est tombé il y a `ph` période.
                let t = t - ph as f64 * 60_000.0 / bpm as f64;
                self.evenements.push(Evenement { genre: Genre::Pulsation, t, force: 1.0 });
            }
        }
        self.phase_pulsation = phase;

        let n = &mut self.niveaux;
        let dbfs = decibels((n.carres / n.echantillons.max(1) as f64).sqrt());
        if n.paquets > 0 {
            let p = n.paquets as f64;
            n.stereo = ((n.gauche / p).sqrt() as f32, (n.droite / p).sqrt() as f32);
        }
        let (gauche, droite) = n.stereo;
        (n.carres, n.echantillons, n.gauche, n.droite, n.paquets) = (0.0, 0, 0.0, 0.0, 0);

        let ev = json::tableau(self.evenements.drain(..).map(|e| {
            let mut s = format!("[\"{}\",", e.genre.nom());
            json::nombre_dans(&mut s, e.t, 1);
            s.push(',');
            json::nombre_dans(&mut s, e.force as f64, 2);
            s.push(']');
            s
        }));
        let message = Objet::new()
            .entier("srv", self.diffusion.id)
            .entier("gen", self.generation)
            .nombre("t", t, 1)
            .booleen("silent", f.silent)
            .nombre("volume", f.volume as f64, 3)
            .nombre("bass", f.bass as f64, 3)
            .nombre("mid", f.mid as f64, 3)
            .nombre("treble", f.treble as f64, 3)
            .nombre("kick", f.kick as f64, 3)
            .nombre("snare", f.snare as f64, 3)
            .nombre("hihat", f.hihat as f64, 3)
            .entier("kicks", f.kicks as u64)
            .entier("snares", f.snares as u64)
            .entier("hihats", f.hihats as u64)
            .entier("beats", f.beats as u64)
            .nombre("bpm", f.bpm as f64, 2)
            .nombre("beat_phase", f.beat_phase as f64, 3)
            .nombre("tempo_confidence", f.tempo_confidence as f64, 3)
            .nombre("intensity", f.intensity as f64, 3)
            .entier("drops", f.drops as u64)
            .nombre("centroid", f.centroid as f64, 3)
            .nombre("tone", f.tone as f64, 4)
            .nombre("tone_strength", f.tone_strength as f64, 3)
            .nombre("kick_bass", f.kick_bass as f64, 3)
            .nombres("bands", &f.bands, 3)
            .nombre("pitch", pitch as f64, 2)
            .nombre_ou_rien("puls_bpm", bpm.map(f64::from), 2)
            .nombre_ou_rien("puls_phase", phase.map(f64::from), 3)
            .booleen("relais", relais)
            .nombre("dbfs", dbfs, 1)
            .nombre("gauche", decibels(gauche as f64), 1)
            .nombre("droite", decibels(droite as f64), 1)
            .booleen("repli", self.repli)
            .booleen("fin", self.fin)
            .brut("ev", &ev)
            .fin();
        self.diffusion.publier(self.generation, message);
    }
}

impl Sink for Analyse {
    fn open(&mut self, sample_rate: u32) {
        self.sample_rate = sample_rate;
        self.spectre = Some(spectre::Analyzer::new(sample_rate, BANDES, CADENCE));
        self.batterie = Some(Batterie::new(sample_rate));
        self.phase_pulsation = None;
        self.prochaine = Instant::now() + Duration::from_secs_f32(1.0 / CADENCE);
    }

    fn samples(&mut self, mono: &[f32]) {
        let fin = self.ms(Instant::now());
        let n = &mut self.niveaux;
        n.carres += mono.iter().map(|&x| audio_commun::echantillon_sain(x) as f64).map(|x| x * x).sum::<f64>();
        n.echantillons += mono.len() as u64;
        if let Some(s) = &mut self.spectre {
            s.push(mono);
        }
        let ms_par_echantillon = 1000.0 / self.sample_rate.max(1) as f64;
        if let Some(b) = &mut self.batterie {
            let mut reste = mono.len();
            for bloc in mono.chunks(BLOC) {
                b.an.push(bloc);
                reste -= bloc.len();
                b.noter(fin - reste as f64 * ms_par_echantillon, &mut self.evenements);
            }
        }
    }

    fn silence(&mut self, frames: usize) {
        let fin = self.ms(Instant::now());
        self.niveaux.echantillons += frames as u64;
        self.niveaux.stereo = (0.0, 0.0);
        if let Some(s) = &mut self.spectre {
            s.push_silence(frames);
        }
        let ms_par_echantillon = 1000.0 / self.sample_rate.max(1) as f64;
        if let Some(b) = &mut self.batterie {
            let mut reste = frames;
            while reste > 0 {
                let bloc = reste.min(BLOC);
                b.an.push_silence(bloc);
                reste -= bloc;
                b.noter(fin - reste as f64 * ms_par_echantillon, &mut self.evenements);
            }
        }
    }

    fn stereo(&mut self, gauche: f32, droite: f32) {
        let n = &mut self.niveaux;
        n.gauche += (gauche as f64).powi(2);
        n.droite += (droite as f64).powi(2);
        n.paquets += 1;
    }

    fn tick(&mut self, now: Instant) -> Duration {
        let dt = Duration::from_secs_f32(1.0 / CADENCE);
        if now >= self.prochaine {
            self.image_suivante(now);
            self.prochaine += dt;
            if self.prochaine < now {
                self.prochaine = now + dt; // retard (machine chargée) : pas de rafale
            }
        }
        self.prochaine.saturating_duration_since(now)
    }

    /// Flux perdu : plus d'image jusqu'au prochain `open` (la page dit que rien n'arrive).
    fn lost(&mut self) {
        self.image.quiet();
    }

    fn repli(&mut self, actif: bool) {
        self.repli = actif;
    }
}
