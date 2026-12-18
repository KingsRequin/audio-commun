//! Écriture de JSON à la main (le moniteur n'ajoute aucune dépendance à la bibliothèque).

use std::fmt::Write;

/// Objet JSON construit clé par clé.
pub struct Objet(String);

impl Objet {
    pub fn new() -> Self {
        Objet(String::from("{"))
    }

    fn cle(&mut self, k: &str) {
        if self.0.len() > 1 {
            self.0.push(',');
        }
        texte_dans(&mut self.0, k);
        self.0.push(':');
    }

    /// Nombre à `decimales` chiffres après la virgule ; 0 s'il n'est pas fini (JSON n'a ni NaN ni
    /// infini).
    pub fn nombre(mut self, k: &str, v: f64, decimales: usize) -> Self {
        self.cle(k);
        nombre_dans(&mut self.0, v, decimales);
        self
    }

    /// Nombre, ou `null` s'il manque.
    pub fn nombre_ou_rien(self, k: &str, v: Option<f64>, decimales: usize) -> Self {
        match v {
            Some(v) => self.nombre(k, v, decimales),
            None => self.brut(k, "null"),
        }
    }

    pub fn entier(mut self, k: &str, v: u64) -> Self {
        self.cle(k);
        let _ = write!(self.0, "{v}");
        self
    }

    pub fn booleen(self, k: &str, v: bool) -> Self {
        self.brut(k, if v { "true" } else { "false" })
    }

    pub fn texte(mut self, k: &str, v: &str) -> Self {
        self.cle(k);
        texte_dans(&mut self.0, v);
        self
    }

    pub fn nombres(mut self, k: &str, v: &[f32], decimales: usize) -> Self {
        self.cle(k);
        self.0.push('[');
        for (i, x) in v.iter().enumerate() {
            if i > 0 {
                self.0.push(',');
            }
            nombre_dans(&mut self.0, *x as f64, decimales);
        }
        self.0.push(']');
        self
    }

    /// Valeur déjà écrite en JSON (tableau, objet, `null`).
    pub fn brut(mut self, k: &str, json: &str) -> Self {
        self.cle(k);
        self.0.push_str(json);
        self
    }

    pub fn fin(mut self) -> String {
        self.0.push('}');
        self.0
    }
}

/// Tableau JSON de valeurs déjà écrites.
pub fn tableau(valeurs: impl IntoIterator<Item = String>) -> String {
    let mut s = String::from("[");
    for (i, v) in valeurs.into_iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        s.push_str(&v);
    }
    s.push(']');
    s
}

pub fn nombre_dans(s: &mut String, v: f64, decimales: usize) {
    let v = if v.is_finite() { v } else { 0.0 };
    let _ = write!(s, "{v:.decimales$}");
}

/// Chaîne entre guillemets, échappée (noms de sorties et d'applis : guillemets, barres obliques
/// inverses, caractères de contrôle).
pub fn texte_dans(s: &mut String, v: &str) {
    s.push('"');
    for c in v.chars() {
        match c {
            '"' => s.push_str("\\\""),
            '\\' => s.push_str("\\\\"),
            '\n' => s.push_str("\\n"),
            '\r' => s.push_str("\\r"),
            '\t' => s.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(s, "\\u{:04x}", c as u32);
            }
            c => s.push(c),
        }
    }
    s.push('"');
}

pub fn texte(v: &str) -> String {
    let mut s = String::new();
    texte_dans(&mut s, v);
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn echappe_et_borne() {
        let o = Objet::new()
            .texte("nom", "Haut-parleurs \"Realtek\" C:\\x\n")
            .nombre("v", f64::NAN, 2)
            .nombre_ou_rien("r", None, 1)
            .nombres("b", &[0.5, f32::INFINITY], 1)
            .fin();
        assert_eq!(o, r#"{"nom":"Haut-parleurs \"Realtek\" C:\\x\n","v":0.00,"r":null,"b":[0.5,0.0]}"#);
    }
}
