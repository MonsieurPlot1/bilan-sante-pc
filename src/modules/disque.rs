//! Module disque : espace des disques et plus gros dossiers du profil utilisateur.
//!
//! Lecture seule : on mesure les tailles, on ne supprime ni ne déplace rien.

use std::ffi::c_void;
use std::fs;
use std::path::{Path, PathBuf};

use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{CreateFileW, OPEN_EXISTING};
use windows_sys::Win32::System::IO::DeviceIoControl;

use crate::systeme;

const NB_GROS_DOSSIERS: usize = 10;
const NB_FILS: usize = 4; // dossiers lus en même temps : l'analyse reste en priorité basse
const IOCTL_STORAGE_QUERY_PROPERTY: u32 = 0x2D1400;
const PROPRIETE_PENALITE: i32 = 7; // StorageDeviceSeekPenaltyProperty : vraie pour un disque à plateaux (HDD)

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct InfoDisque {
    pub disque: String,
    pub total: i64,
    pub utilise: i64,
    pub libre: i64,
    pub pourcentage: f64,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct GrosDossier {
    pub chemin: String,
    pub taille: i64,
}

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Disque {
    pub constats: Vec<String>,
    pub disques: Vec<InfoDisque>,
    pub systeme_hdd: Option<bool>,
    pub gros_dossiers: Vec<GrosDossier>,
}

#[repr(C)]
struct Requete {
    // STORAGE_PROPERTY_QUERY
    propriete: i32,
    genre: i32,
    extra: [u8; 1],
}

#[repr(C)]
#[derive(Default)]
struct Penalite {
    // DEVICE_SEEK_PENALTY_DESCRIPTOR
    version: u32,
    taille: u32,
    penalite: u8,
}

/// Vrai si `lecteur` (ex. « C: ») est un disque dur à plateaux (HDD), faux pour un SSD, None si inconnu.
///
/// Le volume est ouvert sans aucun droit d'accès : on interroge seulement le pilote, sans lire ni écrire.
pub fn disque_dur(lecteur: &str) -> Option<bool> {
    let chemin = systeme::large(format!("\\\\.\\{}", lecteur.trim_end_matches('\\')));
    let poignee = unsafe {
        CreateFileW(chemin.as_ptr(), 0, 3, std::ptr::null(), OPEN_EXISTING, 0, std::ptr::null_mut())
    };
    if poignee == INVALID_HANDLE_VALUE {
        return None;
    }
    let requete = Requete { propriete: PROPRIETE_PENALITE, genre: 0, extra: [0] };
    let mut reponse = Penalite::default();
    let mut lus = 0u32;
    let reussi = unsafe {
        DeviceIoControl(poignee, IOCTL_STORAGE_QUERY_PROPERTY, &requete as *const _ as *const c_void,
                        size_of::<Requete>() as u32, &mut reponse as *mut _ as *mut c_void,
                        size_of::<Penalite>() as u32, &mut lus, std::ptr::null_mut())
    };
    unsafe { CloseHandle(poignee) };
    // Échec : ex. volume réparti sur plusieurs disques.
    (reussi != 0).then_some(reponse.penalite != 0)
}

/// Convertit des octets en texte lisible, comme l'Explorateur (ex. « 12,3 Go »).
pub fn taille_lisible(octets: i64) -> String {
    let mut valeur = octets as f64;
    let mut unite = "To";
    for candidate in ["octets", "Ko", "Mo", "Go"] {
        if valeur < 1024.0 {
            unite = candidate;
            break;
        }
        valeur /= 1024.0;
    }
    if unite == "octets" { format!("{valeur:.0} {unite}") } else { format!("{valeur:.1} {unite}").replace('.', ",") }
}

/// Espace total, utilisé, libre et pourcentage utilisé de chaque disque.
pub fn lister_disques() -> Vec<InfoDisque> {
    systeme::racines_disques()
        .into_iter()
        .filter_map(|racine| {
            // Erreur : disque non prêt ou accès refusé.
            let espace = systeme::espace_disque(&racine).ok()?;
            Some(InfoDisque { total: espace.total, utilise: espace.utilise, libre: espace.libre,
                              pourcentage: espace.pourcentage(), disque: racine })
        })
        .collect()
}

/// Combien de dossiers lire en même temps sur ce disque : un seul sur un disque dur à plateaux, où plusieurs lectures
/// à la fois feraient sauter la tête de lecture et prendraient plus de temps.
pub fn fils_pour(chemin: &str) -> usize {
    let lecteur = chemin.get(..2).filter(|debut| debut.ends_with(':'));
    if lecteur.and_then(disque_dur) == Some(true) { 1 } else { NB_FILS }
}

/// Taille totale d'un dossier en octets, en ignorant les éléments inaccessibles.
pub fn taille_dossier(dossier: &str) -> i64 {
    let totaux = systeme::en_parallele(vec![PathBuf::from(dossier)], fils_pour(dossier), true, || 0i64, |courant, total, suivants| {
        let Ok(entrees) = fs::read_dir(&courant) else { return }; // dossier protégé : on passe
        for entree in entrees.flatten() {
            let Ok(genre) = entree.file_type() else { continue };
            // Jonctions et liens ignorés : ils pointent ailleurs (voire sur eux-mêmes).
            if genre.is_symlink() {
                continue;
            }
            if genre.is_dir() {
                suivants.push(entree.path());
            } else if let Ok(infos) = entree.metadata() {
                *total += infos.len() as i64;
            }
        }
    }, &|| false, None);
    totaux.map_or(0, |totaux| totaux.iter().sum())
}

/// Les `nombre` plus gros dossiers de premier niveau de `racine`, du plus gros au plus petit.
pub fn gros_dossiers(racine: &Path, nombre: usize) -> Vec<GrosDossier> {
    let Ok(entrees) = fs::read_dir(racine) else { return Vec::new() };
    let mut tailles: Vec<GrosDossier> = entrees
        .flatten()
        .filter(|entree| entree.file_type().is_ok_and(|genre| genre.is_dir() && !genre.is_symlink()))
        .map(|entree| {
            let chemin = entree.path().to_string_lossy().into_owned();
            GrosDossier { taille: taille_dossier(&chemin), chemin }
        })
        .collect();
    tailles.sort_by_key(|dossier| std::cmp::Reverse(dossier.taille));
    tailles.truncate(nombre);
    tailles
}

/// Point d'entrée du module : renvoie les constats et les mesures (le score est calculé ensuite).
pub fn scan() -> Disque {
    let disques = lister_disques();
    let mut constats: Vec<String> = disques
        .iter()
        .map(|d| format!("Disque {} {} libres sur {} ({:.0} % utilisé).", d.disque.trim_end_matches('\\'),
                         taille_lisible(d.libre), taille_lisible(d.total), d.pourcentage))
        .collect();
    let hdd = disque_dur(&systeme::variable("SystemDrive").unwrap_or_else(|| "C:".into()));
    if let Some(hdd) = hdd {
        constats.push(if hdd { "Windows est installé sur un disque dur classique (HDD)." }
                      else { "Windows est installé sur un SSD (disque rapide)." }.into());
    }
    Disque {
        constats,
        disques,
        systeme_hdd: hdd,
        // Le dossier personnel est sur C: dans une installation standard.
        gros_dossiers: gros_dossiers(&systeme::maison(), NB_GROS_DOSSIERS),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn creer_fichier(chemin: &Path, octets: usize) {
        fs::create_dir_all(chemin.parent().unwrap()).unwrap();
        fs::write(chemin, vec![b'x'; octets]).unwrap();
    }

    #[test]
    fn unites() {
        assert_eq!(taille_lisible(500), "500 octets");
        assert_eq!(taille_lisible(1536), "1,5 Ko");
        assert_eq!(taille_lisible(3 * 1024_i64.pow(3)), "3,0 Go");
        assert_eq!(taille_lisible(2 * 1024_i64.pow(4)), "2,0 To");
    }

    #[test]
    fn dossiers() {
        let temporaire = tempfile::tempdir().unwrap();
        let racine = temporaire.path();
        creer_fichier(&racine.join("petit").join("a.txt"), 10);
        creer_fichier(&racine.join("gros").join("b.txt"), 300);
        creer_fichier(&racine.join("gros").join("sous").join("c.txt"), 200);
        creer_fichier(&racine.join("moyen").join("d.txt"), 100);
        creer_fichier(&racine.join("fichier_racine.txt"), 9999); // pas un dossier : ignoré
        assert_eq!(taille_dossier(racine.join("gros").to_str().unwrap()), 500);
        assert_eq!(taille_dossier(racine.join("absent").to_str().unwrap()), 0);
        let resultat = gros_dossiers(racine, 2);
        let noms: Vec<&str> = resultat.iter().map(|d| systeme::nom_fichier(&d.chemin)).collect();
        assert_eq!(noms, ["gros", "moyen"]);
        assert_eq!(resultat.iter().map(|d| d.taille).collect::<Vec<_>>(), [500, 100]);
    }

    #[test]
    fn disques_reels() {
        let disques = lister_disques();
        assert!(disques.iter().any(|d| d.disque.to_uppercase().starts_with("C:")));
        for d in disques {
            assert_eq!(d.total, d.utilise + d.libre);
        }
    }

    #[test]
    fn type_du_disque() {
        assert!(disque_dur(&systeme::variable("SystemDrive").unwrap_or_else(|| "C:".into())).is_some());
        assert_eq!(disque_dur("Z:\\pas-un-lecteur"), None);
    }
}
