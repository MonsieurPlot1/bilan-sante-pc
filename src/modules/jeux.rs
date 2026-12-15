//! Module jeux et affichage (hors score) : fréquence des écrans, pilote de la carte graphique et Mode jeu.
//!
//! Lecture seule : on demande à Windows les réglages des écrans et on lit le registre, on ne change rien.

use chrono::{Local, NaiveDate};
use windows_sys::Win32::Graphics::Gdi::{DEVMODEW, DISPLAY_DEVICEW, EnumDisplayDevicesW, EnumDisplaySettingsW};
use windows_sys::core::GUID;

use crate::modules::pilotes::{CLE_CLASSES, cles_pilotes, date_pilote};
use crate::systeme::{self, Cle, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, Valeur};

/// Vraies cartes graphiques : les écrans virtuels (Microsoft, logiciels de partage d'écran…) n'ont rien à régler.
fn fabricant(fournisseur: &str) -> Option<&'static str> {
    Some(match fournisseur {
        "NVIDIA" => "NVIDIA",
        "Advanced Micro Devices, Inc." | "AMD" | "ATI Technologies Inc." => "AMD",
        "Intel Corporation" => "Intel",
        _ => return None,
    })
}

const CLASSE_AFFICHAGE: GUID = GUID::from_u128(0x4d36e968_e325_11ce_bfc1_08002be10318); // GUID_DEVCLASS_DISPLAY
const CLE_MODE_JEU: &str = r"Software\Microsoft\GameBar";
const ATTACHE_AU_BUREAU: u32 = 0x1; // DISPLAY_DEVICE_ATTACHED_TO_DESKTOP
const PRINCIPAL: u32 = 0x4; // DISPLAY_DEVICE_PRIMARY_DEVICE
const MODE_ACTUEL: u32 = u32::MAX; // ENUM_CURRENT_SETTINGS
pub const ENTRELACE: u32 = 0x2; // DM_INTERLACED : image moins nette, pas un vrai réglage à conseiller

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Ecran {
    pub principal: bool,
    pub largeur: u32,
    pub hauteur: u32,
    pub frequence: u32,
    pub maximum: u32,
}

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Carte {
    pub nom: String,
    pub fabricant: String,
    pub date: Option<NaiveDate>,
    pub age: Option<i64>,
    pub memoire: u64,
}

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Jeux {
    pub constats: Vec<String>,
    pub ecrans: Vec<Ecran>,
    pub cartes: Vec<Carte>,
    pub carte_jeux: Option<Carte>,
    pub mode_jeu: bool,
    pub sur_batterie: bool,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Mode {
    // DEVMODEW (partie écran)
    nom: [u16; 32],
    version: u16,
    version_pilote: u16,
    taille: u16,
    extra: u16,
    champs: u32,
    position: [u8; 16],
    couleur: [i16; 5],
    formulaire: [u16; 32],
    pixels_logiques: u16,
    bits: u32,
    largeur: u32,
    hauteur: u32,
    drapeaux: u32,
    frequence: u32,
    reste: [u32; 8],
}

fn mode_vide() -> Mode {
    let mut mode: Mode = unsafe { std::mem::zeroed() };
    mode.taille = size_of::<Mode>() as u16;
    mode
}

/// Tous les modes (résolution, fréquence…) qu'accepte l'écran branché sur `peripherique`.
fn modes_de(peripherique: *const u16) -> Vec<(u32, u32, u32, u32)> {
    let mut modes = Vec::new();
    let mut numero = 0;
    loop {
        let mut mode = mode_vide();
        if unsafe { EnumDisplaySettingsW(peripherique, numero, &mut mode as *mut Mode as *mut DEVMODEW) } == 0 {
            return modes;
        }
        modes.push((mode.largeur, mode.hauteur, mode.frequence, mode.drapeaux));
        numero += 1;
    }
}

/// La plus haute fréquence (Hz) acceptée à cette résolution ; modes : (largeur, hauteur, fréquence, drapeaux).
///
/// Un écran tourné d'un quart de tour peut lister ses modes dans l'autre sens : les deux comptent.
pub fn frequence_maximale(modes: &[(u32, u32, u32, u32)], largeur: u32, hauteur: u32) -> u32 {
    modes
        .iter()
        .filter(|(l, h, _, drapeaux)| {
            ((largeur, hauteur) == (*l, *h) || (largeur, hauteur) == (*h, *l)) && drapeaux & ENTRELACE == 0
        })
        .map(|(_, _, frequence, _)| *frequence)
        .max()
        .unwrap_or(0)
}

/// Chaque écran allumé, le principal d'abord : résolution, fréquence utilisée et fréquence maximale à cette
/// résolution (en Hz).
pub fn ecrans() -> Vec<Ecran> {
    let mut trouves = Vec::new();
    let mut numero = 0;
    loop {
        let mut peripherique: DISPLAY_DEVICEW = unsafe { std::mem::zeroed() };
        peripherique.cb = size_of::<DISPLAY_DEVICEW>() as u32;
        if unsafe { EnumDisplayDevicesW(std::ptr::null(), numero, &mut peripherique, 0) } == 0 {
            break;
        }
        numero += 1;
        let mut actuel = mode_vide();
        if peripherique.StateFlags & ATTACHE_AU_BUREAU == 0
            || unsafe { EnumDisplaySettingsW(peripherique.DeviceName.as_ptr(), MODE_ACTUEL,
                                             &mut actuel as *mut Mode as *mut DEVMODEW) } == 0
            || actuel.frequence <= 1 // 0 ou 1 : « fréquence par défaut du matériel », inconnue
        {
            continue;
        }
        let modes = modes_de(peripherique.DeviceName.as_ptr());
        trouves.push(Ecran { principal: peripherique.StateFlags & PRINCIPAL != 0, largeur: actuel.largeur,
                             hauteur: actuel.hauteur, frequence: actuel.frequence,
                             maximum: actuel.frequence.max(frequence_maximale(&modes, actuel.largeur, actuel.hauteur)) });
    }
    trouves.sort_by_key(|ecran| !ecran.principal);
    trouves
}

/// Cartes graphiques présentes d'un vrai fabricant : nom, fabricant, date et âge du pilote (jours), mémoire.
pub fn cartes_graphiques(aujourd_hui: NaiveDate) -> Vec<Carte> {
    let mut cartes = Vec::new();
    for cle_pilote in cles_pilotes(Some(&CLASSE_AFFICHAGE)) {
        // Clé illisible : carte ignorée.
        let Some(cle) = Cle::ouvrir(HKEY_LOCAL_MACHINE, &format!(r"{CLE_CLASSES}\{cle_pilote}"), 0) else { continue };
        let (Some(nom), Some(fournisseur)) = (cle.texte("DriverDesc"), cle.texte("ProviderName")) else { continue };
        let Some(marque) = fabricant(&fournisseur) else { continue };
        if nom.is_empty() {
            continue;
        }
        let date = cle.texte("DriverDate").and_then(|texte| date_pilote(&texte));
        let memoire = |nom: &str| cle.valeur(nom).and_then(Valeur::nombre).filter(|octets| *octets != 0);
        cartes.push(Carte { nom, fabricant: marque.to_string(), date, age: date.map(|date| (aujourd_hui - date).num_days()),
                            memoire: memoire("HardwareInformation.qwMemorySize")
                                .or_else(|| memoire("HardwareInformation.MemorySize"))
                                .unwrap_or(0) });
    }
    cartes
}

/// Celle qui fait tourner les jeux : la plus de mémoire dédiée (sur un PC portable à deux cartes, la carte
/// graphique séparée plutôt que celle intégrée au processeur).
pub fn carte_des_jeux(cartes: &[Carte]) -> Option<&Carte> {
    cartes.iter().fold(None, |meilleure: Option<&Carte>, carte| match meilleure {
        Some(actuelle) if actuelle.memoire >= carte.memoire => Some(actuelle),
        _ => Some(carte),
    })
}

/// Vrai si le Mode jeu de Windows est activé (il l'est par défaut : seul un 0 noté par Windows le coupe).
pub fn mode_jeu() -> bool {
    // Clé absente : réglage jamais changé.
    Cle::ouvrir(HKEY_CURRENT_USER, CLE_MODE_JEU, 0)
        .and_then(|cle| cle.valeur("AutoGameModeEnabled"))
        .and_then(Valeur::nombre)
        != Some(0)
}

pub fn constats(liste_ecrans: &[Ecran], cartes: &[Carte], carte: Option<&Carte>, actif: bool) -> Vec<String> {
    let mut lignes = Vec::new();
    for (position, ecran) in liste_ecrans.iter().enumerate() {
        let nom = if liste_ecrans.len() == 1 {
            "Écran".to_string()
        } else {
            format!("Écran {}{}", position + 1, if ecran.principal { " (principal)" } else { "" })
        };
        let reglage = format!("{nom} : {} Hz en {} × {}", ecran.frequence, ecran.largeur, ecran.hauteur);
        if ecran.maximum as i64 - ecran.frequence as i64 > 2 {
            // 59 et 60 Hz : la même fréquence, arrondie différemment.
            lignes.push(format!("{reglage}, alors qu'il peut aller jusqu'à {} Hz.", ecran.maximum));
        } else {
            lignes.push(format!("{reglage}, le maximum de cet écran."));
        }
    }
    if liste_ecrans.is_empty() {
        lignes.push("Fréquence de l'écran non lisible sur ce PC.".to_string());
    }
    let est_celle_des_jeux = |autre: &Carte| carte.is_some_and(|c| std::ptr::eq(c, autre));
    let mut ordre: Vec<&Carte> = cartes.iter().collect();
    ordre.sort_by_key(|autre| !est_celle_des_jeux(autre)); // celle des jeux d'abord
    for autre in ordre {
        let quoi = if cartes.len() == 1 { "Carte graphique" }
                   else if est_celle_des_jeux(autre) { "Carte graphique pour les jeux" }
                   else { "Autre carte graphique" };
        let quand = autre.date.map_or(String::new(), |date| format!(", pilote du {}", date.format("%d/%m/%Y")));
        lignes.push(format!("{quoi} : {}{quand}.", autre.nom));
    }
    if cartes.is_empty() {
        lignes.push("Carte graphique non reconnue.".to_string());
    }
    lignes.push(format!("Mode jeu de Windows : {}.", if actif { "activé" } else { "désactivé" }));
    lignes
}

/// Point d'entrée du module (hors score) : renvoie les réglages lus et les constats.
pub fn scan() -> Jeux {
    let (liste_ecrans, cartes, actif) = (ecrans(), cartes_graphiques(Local::now().date_naive()), mode_jeu());
    let carte = carte_des_jeux(&cartes);
    Jeux {
        constats: constats(&liste_ecrans, &cartes, carte, actif),
        carte_jeux: carte.cloned(),
        ecrans: liste_ecrans,
        mode_jeu: actif,
        sur_batterie: systeme::etat_batterie().is_some_and(|(_, branche)| !branche),
        cartes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frequence_maximale_a_la_resolution_actuelle() {
        let modes = [(1920, 1080, 60, 0), (1920, 1080, 144, 0), (1280, 720, 240, 0), (1920, 1080, 165, ENTRELACE)];
        assert_eq!(frequence_maximale(&modes, 1920, 1080), 144); // ni une autre résolution, ni un mode entrelacé
        assert_eq!(frequence_maximale(&modes, 1080, 1920), 144); // écran tourné d'un quart de tour
        assert_eq!(frequence_maximale(&modes, 2560, 1440), 0); // résolution inconnue de la liste
    }

    #[test]
    fn choix_de_la_carte_des_jeux() {
        let integree = Carte { nom: "AMD Radeon(TM) Graphics".into(), memoire: 512 * 1024 * 1024, ..Default::default() };
        let separee = Carte { nom: "NVIDIA GeForce RTX 3060 Laptop GPU".into(), memoire: 6 * 1024 * 1024 * 1024,
                              ..Default::default() };
        let cartes = [integree, separee];
        assert_eq!(carte_des_jeux(&cartes).unwrap().nom, "NVIDIA GeForce RTX 3060 Laptop GPU"); // PC portable à deux cartes
        assert_eq!(carte_des_jeux(&[]), None);
    }

    #[test]
    fn textes_des_constats() {
        let ecran = Ecran { principal: true, largeur: 1920, hauteur: 1080, frequence: 60, maximum: 144 };
        let cartes = [Carte { nom: "AMD Radeon(TM) Graphics".into(), date: NaiveDate::from_ymd_opt(2022, 9, 28), memoire: 1,
                              ..Default::default() },
                      Carte { nom: "NVIDIA GeForce RTX 3060".into(), date: NaiveDate::from_ymd_opt(2026, 9, 17), memoire: 2,
                              ..Default::default() }];
        assert_eq!(constats(&[ecran], &cartes, Some(&cartes[1]), false), [
            "Écran : 60 Hz en 1920 × 1080, alors qu'il peut aller jusqu'à 144 Hz.",
            "Carte graphique pour les jeux : NVIDIA GeForce RTX 3060, pilote du 17/09/2026.",
            "Autre carte graphique : AMD Radeon(TM) Graphics, pilote du 28/09/2022.",
            "Mode jeu de Windows : désactivé."]);
        assert_eq!(constats(&[], &[], None, true), ["Fréquence de l'écran non lisible sur ce PC.",
                                                    "Carte graphique non reconnue.", "Mode jeu de Windows : activé."]);
    }

    #[test]
    fn scan_reel() {
        let lu = scan();
        assert!(lu.ecrans.iter().all(|ecran| 1 < ecran.frequence && ecran.frequence <= ecran.maximum));
        assert!(lu.cartes.iter().all(|carte| ["NVIDIA", "AMD", "Intel"].contains(&carte.fabricant.as_str())));
        assert!(lu.constats.last().unwrap().starts_with("Mode jeu de Windows"));
    }
}
