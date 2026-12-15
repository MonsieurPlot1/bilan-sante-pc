//! Module redémarrage : depuis quand Windows tourne sans vrai redémarrage, et redémarrage en attente.
//!
//! Lecture seule : on lit l'heure de démarrage et deux clés du registre, on ne modifie rien.

use crate::systeme::{self, Cle, HKEY_LOCAL_MACHINE, KEY_WOW64_64KEY};

/// Clés créées par Windows quand une mise à jour attend un redémarrage pour s'installer.
const CLES_EN_ATTENTE: [&str; 2] = [
    r"SOFTWARE\Microsoft\Windows\CurrentVersion\WindowsUpdate\Auto Update\RebootRequired",
    r"SOFTWARE\Microsoft\Windows\CurrentVersion\Component Based Servicing\RebootPending",
];

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Redemarrage {
    pub constats: Vec<String>,
    pub jours: f64,
    pub en_attente: bool,
}

/// Vrai si la clé existe dans HKLM (vue 64 bits), ouverte en lecture seule.
pub fn cle_existe(chemin: &str) -> bool {
    Cle::ouvrir(HKEY_LOCAL_MACHINE, chemin, KEY_WOW64_64KEY).is_some()
}

/// « moins d'un jour », « 1 jour », « 12 jours ».
pub fn duree_lisible(jours: f64) -> String {
    match jours as i64 {
        ..1 => "moins d'un jour".into(),
        1 => "1 jour".into(),
        entiers => format!("{entiers} jours"),
    }
}

/// Point d'entrée du module : renvoie les mesures et les constats.
///
/// Avec le démarrage rapide de Windows, « Arrêter » ne remet pas ce compteur à zéro :
/// seul « Redémarrer » le fait. C'est voulu, c'est ce qui compte pour la fluidité.
pub fn scan() -> Redemarrage {
    let jours = systeme::secondes_depuis_allumage().max(0.0) / 86400.0;
    let en_attente = CLES_EN_ATTENTE.iter().any(|cle| cle_existe(cle));
    let mut constats = vec![format!("Dernier redémarrage complet : il y a {}.", duree_lisible(jours))];
    if en_attente {
        constats.push("Une mise à jour de Windows attend un redémarrage pour s'installer.".into());
    }
    Redemarrage { constats, jours, en_attente }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durees() {
        assert_eq!(duree_lisible(0.4), "moins d'un jour");
        assert_eq!(duree_lisible(1.9), "1 jour");
        assert_eq!(duree_lisible(12.2), "12 jours");
    }

    #[test]
    fn existence_d_une_cle() {
        assert!(cle_existe(r"SOFTWARE\Microsoft\Windows\CurrentVersion"));
        assert!(!cle_existe(r"SOFTWARE\Cle\Qui\N\Existe\Pas"));
    }

    #[test]
    fn scan_reel() {
        let resultat = scan();
        assert!(resultat.jours >= 0.0);
        assert!(resultat.constats[0].starts_with("Dernier redémarrage complet : il y a "));
        assert_eq!(resultat.constats.len(), if resultat.en_attente { 2 } else { 1 });
    }
}
