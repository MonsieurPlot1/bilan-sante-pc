//! Un module = un fichier, avec une fonction `scan()` qui renvoie les mesures et les constats (le score est calculé dans
//! `score.rs`). Les modules tournent sans interface.

pub mod alimentation;
pub mod batterie;
pub mod connexion;
pub mod demarrage;
pub mod disque;
pub mod doublons;
pub mod fichiers;
pub mod installation_pilotes;
pub mod jeux;
pub mod menage;
pub mod mise_a_jour;
pub mod pilotes;
pub mod redemarrage;
pub mod ressources;
pub mod score;
pub mod stockage;

/// État de la batterie dans une analyse.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum EtatBatterie {
    /// PC sans batterie : la partie n'apparaît pas.
    #[default]
    Absente,
    /// Le module a planté : on ne sait pas.
    Erreur,
    Presente(batterie::Batterie),
}

/// Résultat de chaque module (None : il a planté ou n'a pas été lancé).
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Modules {
    pub demarrage: Option<demarrage::Demarrage>,
    pub disque: Option<disque::Disque>,
    pub fichiers: Option<fichiers::Fichiers>,
    pub ressources: Option<ressources::Ressources>,
    pub redemarrage: Option<redemarrage::Redemarrage>,
    pub alimentation: Option<alimentation::Alimentation>,
    pub jeux: Option<jeux::Jeux>,
    pub pilotes: Option<pilotes::Pilotes>,
    pub batterie: EtatBatterie,
}

impl Modules {
    /// Constats d'une partie, None si elle a planté.
    pub fn constats(&self, cle: &str) -> Option<&[String]> {
        match cle {
            "demarrage" => self.demarrage.as_ref().map(|m| m.constats.as_slice()),
            "disque" => self.disque.as_ref().map(|m| m.constats.as_slice()),
            "fichiers" => self.fichiers.as_ref().map(|m| m.constats.as_slice()),
            "ressources" => self.ressources.as_ref().map(|m| m.constats.as_slice()),
            "redemarrage" => self.redemarrage.as_ref().map(|m| m.constats.as_slice()),
            "alimentation" => self.alimentation.as_ref().map(|m| m.constats.as_slice()),
            "jeux" => self.jeux.as_ref().map(|m| m.constats.as_slice()),
            "pilotes" => self.pilotes.as_ref().map(|m| m.constats.as_slice()),
            "batterie" => match &self.batterie {
                EtatBatterie::Presente(batterie) => Some(batterie.constats.as_slice()),
                _ => None,
            },
            _ => None,
        }
    }
}
