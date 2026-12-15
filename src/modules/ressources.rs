//! Module ressources : mémoire vive, charge du processeur et programmes les plus gourmands.
//!
//! Lecture seule : on mesure, on ne ferme ni ne modifie aucun programme.

use std::collections::HashMap;
use std::ffi::c_void;
use std::time::Duration;

use windows_sys::Wdk::System::SystemInformation::NtQuerySystemInformation;
use windows_sys::Win32::System::SystemInformation::GetPhysicallyInstalledSystemMemory;

use crate::modules::disque::taille_lisible;
use crate::systeme;

const DUREE_MESURE_CPU: u64 = 3; // secondes : une mesure instantanée serait trop bruitée
const NB_PROCESSUS: usize = 5;
const SYSTEM_PROCESS_INFORMATION: i32 = 5;
const STATUS_INFO_LENGTH_MISMATCH: u32 = 0xC000_0004;

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Ram {
    pub total: i64,
    pub utilise: i64,
    pub pourcentage: f64,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Processus {
    pub nom: String,
    pub octets: i64,
}

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Ressources {
    pub constats: Vec<String>,
    pub ram: Ram,
    pub installee: Option<i64>,
    pub cpu: f64,
    pub processus: Vec<Processus>,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Texte {
    // UNICODE_STRING
    longueur: u16,
    maximum: u16,
    tampon: *const u16,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct EnTete {
    // début de SYSTEM_PROCESS_INFORMATION (winternl.h)
    suivant: u32,
    nb_threads: u32,
    reserve1: [u8; 48],
    nom: Texte,
    priorite: i32,
    pid: *const c_void,
    reserve2: *const c_void,
    handles: u32,
    session: u32,
    reserve3: *const c_void,
    pic_virtuel: usize,
    virtuel: usize,
    reserve4: u32,
    pic_memoire: usize,
    memoire: usize,
}

/// (nom, mémoire vive utilisée) de chaque processus, en une seule photo du système.
///
/// Interroger chaque processus un par un coûte environ 1 s de processeur, contre quelques millisecondes ici.
pub fn memoire_par_processus() -> Result<Vec<(String, i64)>, String> {
    let mut taille = 1usize << 20;
    let tampon = loop {
        let mut tampon = vec![0u64; taille / 8 + 1]; // aligné comme la structure
        let mut necessaire = 0u32;
        let statut = unsafe {
            NtQuerySystemInformation(SYSTEM_PROCESS_INFORMATION, tampon.as_mut_ptr() as *mut c_void, taille as u32,
                                     &mut necessaire)
        } as u32;
        if statut == STATUS_INFO_LENGTH_MISMATCH {
            // Tampon trop petit : on recommence plus grand, avec une marge pour les processus nés entre-temps.
            taille = necessaire as usize + 65536;
        } else if statut != 0 {
            return Err(format!("NtQuerySystemInformation : erreur 0x{statut:08X}"));
        } else {
            break tampon;
        }
    };
    let mut processus = Vec::new();
    let mut position = 0usize;
    loop {
        let info = unsafe { ((tampon.as_ptr() as *const u8).add(position) as *const EnTete).read_unaligned() };
        let nom = if info.nom.tampon.is_null() {
            String::new()
        } else {
            let lettres = unsafe { std::slice::from_raw_parts(info.nom.tampon, info.nom.longueur as usize / 2) };
            String::from_utf16_lossy(lettres)
        };
        processus.push((nom, info.memoire as i64));
        if info.suivant == 0 {
            return Ok(processus);
        }
        position += info.suivant as usize;
    }
}

/// Mémoire vive installée sur la carte mère, en octets, ou None si Windows ne la donne pas.
///
/// `systeme::memoire_vive` donne la mémoire utilisable par Windows, un peu plus petite (une partie est réservée au
/// matériel).
pub fn memoire_installee() -> Option<i64> {
    let mut kilo_octets = 0u64;
    (unsafe { GetPhysicallyInstalledSystemMemory(&mut kilo_octets) } != 0).then_some(kilo_octets as i64 * 1024)
}

/// Part du processeur occupée (en %) entre deux relevés, sans compter le temps pris par l'application.
fn charge(total: f64, inactif: f64, application: f64) -> f64 {
    if total <= 0.0 {
        return 0.0;
    }
    (100.0 * (total - inactif - application) / total).clamp(0.0, 100.0)
}

/// Charge moyenne du processeur pendant `duree` (en %), sans compter l'application elle-même.
///
/// Les autres parties de l'analyse tournent pendant la mesure (lecture des dossiers) : leur travail n'est pas
/// ce qui ralentit le PC d'habitude, il fausserait le chiffre.
pub fn charge_processeur(duree: Duration) -> f64 {
    let (total_avant, inactif_avant) = systeme::temps_systeme();
    let application_avant = systeme::temps_application();
    std::thread::sleep(duree);
    let (total_apres, inactif_apres) = systeme::temps_systeme();
    let application_apres = systeme::temps_application();
    charge(total_apres - total_avant, inactif_apres - inactif_avant, application_apres - application_avant)
}

/// Les `nombre` programmes qui occupent le plus de mémoire, regroupés par nom.
///
/// Regroupés : un navigateur lance des dizaines de processus du même nom,
/// les lister un par un ne dirait rien d'utile.
pub fn plus_gourmands(processus: &[(String, i64)], nombre: usize) -> Vec<Processus> {
    let mut totaux: HashMap<&str, i64> = HashMap::new();
    for (nom, octets) in processus {
        if !nom.is_empty() {
            // Le processus inactif du système n'a pas de nom.
            *totaux.entry(nom).or_default() += octets;
        }
    }
    let mut tries: Vec<(&str, i64)> = totaux.into_iter().collect();
    tries.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    tries.into_iter().take(nombre).map(|(nom, octets)| Processus { nom: nom.to_string(), octets }).collect()
}

fn mesurer(duree: Duration) -> Result<Ressources, String> {
    let (total, disponible) = systeme::memoire_vive();
    let cpu = charge_processeur(duree);
    let utilise = total - disponible;
    let ram = Ram { total, utilise, pourcentage: systeme::arrondi_decimale(utilise as f64 * 100.0 / total as f64) };
    let installee = memoire_installee();
    let mut constats = vec![format!("Mémoire vive : {} utilisés sur {} ({:.0} %).", taille_lisible(ram.utilise),
                                    taille_lisible(ram.total), ram.pourcentage)];
    if let Some(octets) = installee {
        constats.push(format!("Mémoire vive installée : {:.0} Go.", octets as f64 / 1024_f64.powi(3)));
    }
    constats.push(format!("Processeur : occupé à {cpu:.0} % en moyenne pendant {DUREE_MESURE_CPU} secondes."));
    Ok(Ressources { constats, ram, installee, cpu, processus: plus_gourmands(&memoire_par_processus()?, NB_PROCESSUS) })
}

/// Point d'entrée du module : renvoie les mesures et les constats.
pub fn scan() -> Result<Ressources, String> {
    mesurer(Duration::from_secs(DUREE_MESURE_CPU))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MO: i64 = 1024 * 1024;

    fn proc(nom: &str, mo: i64) -> (String, i64) {
        (nom.to_string(), mo * MO)
    }

    #[test]
    fn regroupe_par_nom_et_trie() {
        let processus = [proc("chrome.exe", 300), proc("code.exe", 500), proc("chrome.exe", 400),
                         proc("explorer.exe", 100)];
        assert_eq!(plus_gourmands(&processus, 5), vec![
            Processus { nom: "chrome.exe".into(), octets: 700 * MO },
            Processus { nom: "code.exe".into(), octets: 500 * MO },
            Processus { nom: "explorer.exe".into(), octets: 100 * MO }]);
    }

    #[test]
    fn ignore_le_processus_sans_nom() {
        let processus = [proc("", 50), proc("notepad.exe", 20)];
        assert_eq!(plus_gourmands(&processus, 5), vec![Processus { nom: "notepad.exe".into(), octets: 20 * MO }]);
    }

    #[test]
    fn photo_du_systeme_reelle() {
        let processus = memoire_par_processus().unwrap();
        assert!(processus.iter().any(|(nom, _)| nom == "System"));
        assert!(processus.iter().any(|(nom, _)| nom.to_lowercase().starts_with("bilansantepc")));
    }

    #[test]
    fn garde_les_5_premiers() {
        let processus: Vec<_> = (1..9).map(|i| proc(&format!("p{i}.exe"), i)).collect();
        let noms: Vec<String> = plus_gourmands(&processus, 5).into_iter().map(|p| p.nom).collect();
        assert_eq!(noms, ["p8.exe", "p7.exe", "p6.exe", "p5.exe", "p4.exe"]);
    }

    #[test]
    fn scan_reel() {
        let resultat = mesurer(Duration::from_millis(100)).unwrap();
        assert!(0 < resultat.ram.utilise && resultat.ram.utilise <= resultat.ram.total);
        assert!((0.0..=100.0).contains(&resultat.cpu));
        assert!(!resultat.processus.is_empty() && resultat.processus.len() <= 5);
        assert!(resultat.installee.unwrap() >= resultat.ram.total); // une part est réservée au matériel
        assert_eq!(resultat.constats.len(), 3);
    }

    #[test]
    fn charge_sans_l_application() {
        // Le travail de l'application elle-même (analyse des dossiers en parallèle) n'est pas compté :
        // 100 s de processeur, dont 40 occupées, dont 10 par l'application.
        assert!((charge(100.0, 60.0, 10.0) - 30.0).abs() < 1e-9);
        assert_eq!(charge(0.0, 0.0, 0.0), 0.0);
    }
}
