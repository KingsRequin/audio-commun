//! Flux spectral : somme des hausses de magnitude (log-compressée) d'une plage de fréquences,
//! signal d'attaques du suivi de tempo.

/// Flux spectral d'une plage de cases FFT.
pub(crate) struct Flux {
    bins: (usize, usize),
    /// Compression log : `ln(1 + γ·a/gain)`. Plus γ est grand, plus les sons faibles comptent.
    gamma: f32,
    prev: Vec<f32>,
}

impl Flux {
    pub fn new(bins: (usize, usize), gamma: f32) -> Self {
        let (k0, k1) = (bins.0, bins.1.max(bins.0));
        Self {
            bins: (k0, k1),
            gamma,
            prev: vec![0.0; k1 - k0 + 1],
        }
    }

    /// Hausse moyenne de la magnitude log (relative à `gain`) depuis l'image précédente.
    pub fn update(&mut self, power: &[f32], gain: f32, silent: bool) -> f32 {
        let (k0, k1) = self.bins;
        let mut flux = 0.0f32;
        for (p, prev) in power[k0..=k1].iter().zip(self.prev.iter_mut()) {
            let mag = if silent {
                0.0
            } else {
                (1.0 + self.gamma * p.sqrt() / gain).ln()
            };
            flux += (mag - *prev).max(0.0);
            *prev = mag;
        }
        flux / self.prev.len() as f32
    }
}
