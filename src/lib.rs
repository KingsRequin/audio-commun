//! Son de Windows partagé par Prisme (LED), Horizon (barre) et Essaim (curseur).
//!
//! - [`capture`] : lit une sortie son en loopback (WASAPI, mode événement, mono) dans un fil
//!   dédié, avec priorité audio (MMCSS), relance quand la sortie change et silence injecté quand
//!   rien ne joue ; sortie par défaut ou choisie ([`capture::sorties`], [`capture::start_sur`]),
//!   ou son de certaines applications ([`capture::applis_sonores`], [`capture::start_ecoute`]).
//!   Ce qu'on fait des échantillons est laissé au [`capture::Sink`].
//! - [`spectre`] : analyse par FFT (bandes mel, charleston, tempo, intensité, tonalité), à cadence
//!   fixe, avec la grosse caisse et la caisse claire de [`kick`] ; [`spectre::start`] la branche
//!   sur la capture.
//! - [`kick`] : détection de grosse caisse et de caisse claire à très faible délai (biquads,
//!   sans FFT), niveau et hauteur de la basse ; utilisée par Essaim, qui veut réagir en 10 à 20 ms,
//!   et par [`spectre`].
//! - [`pulsation`] : tempo (BPM) et phase du temps d'après les seuls instants des kicks, sans
//!   FFT ; relais pendant un passage sans kick.
//!
//! Chaque application garde sa propre capture : partager l'analyse entre processus ajouterait
//! du délai et une dépendance au lancement d'un autre programme, pour un gain négligeable
//! (une capture loopback ne fait que lire le mélange déjà calculé par Windows).

/// Amplitude maximale gardée d'un échantillon (+18 dB au-dessus de la pleine échelle : un mélange
/// en flottants peut dépasser 1, jamais de loin). Au-delà, les carrés des calculs de puissance
/// débordent en infini.
pub const ECHANTILLON_MAX: f32 = 8.0;

/// Échantillon ramené dans des bornes sûres, 0 s'il n'est pas fini. Une appli peut émettre un
/// NaN ou un infini : un seul suffirait à bloquer pour toujours les filtres et les moyennes
/// glissantes de l'analyse. Sans effet sur un son normal.
#[inline]
pub fn echantillon_sain(x: f32) -> f32 {
    if x.is_finite() {
        x.clamp(-ECHANTILLON_MAX, ECHANTILLON_MAX)
    } else {
        0.0
    }
}

/// Fait traiter les nombres sous-normaux comme zéro dans le fil appelant (bits FTZ et DAZ du
/// registre MXCSR, x86 et x86-64 ; sans effet ailleurs). À appeler au départ de tout fil qui
/// analyse du son : [`capture`] le fait dans le sien.
///
/// Dans le silence, les états des filtres récursifs (biquads de [`kick`]) décroissent jusqu'aux
/// sous-normaux, 40 fois plus lents : ~50 ms de calcul par seconde de silence au lieu de 1 ms.
/// Seules changent les valeurs sous 2,2·10⁻³⁰⁸ (1,2·10⁻³⁸ en `f32`), sans effet sur aucune mesure.
/// Le mot de contrôle est propre au fil : les autres fils de l'application n'en voient rien.
pub fn sans_sous_normaux() {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    {
        /// FTZ (bit 15) : un résultat sous-normal devient 0 ; DAZ (bit 6) : une entrée sous-normale
        /// est lue comme 0.
        const FTZ_DAZ: u32 = 0x8040;
        let mut mxcsr = 0u32;
        // SAFETY : `stmxcsr` écrit 4 octets dans `mxcsr`, `ldmxcsr` les relit ; aucun autre état
        // touché. Assembleur plutôt que `_mm_getcsr`/`_mm_setcsr`, dépréciés. Le compilateur suppose
        // l'environnement par défaut : au pire, un calcul plié à la compilation garde un sous-normal
        // que le processeur aurait mis à 0, sans conséquence ici.
        unsafe {
            std::arch::asm!("stmxcsr [{}]", in(reg) &mut mxcsr, options(nostack, preserves_flags));
            mxcsr |= FTZ_DAZ;
            std::arch::asm!("ldmxcsr [{}]", in(reg) &mxcsr, options(nostack, preserves_flags, readonly));
        }
    }
}

#[cfg(feature = "capture")]
pub mod capture;
pub mod kick;
mod kick_modele;
pub mod pulsation;
#[cfg(feature = "spectre")]
pub mod spectre;
