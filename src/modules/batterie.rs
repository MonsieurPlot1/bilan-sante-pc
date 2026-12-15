//! Module batterie : niveau de charge, branchement et usure de la batterie.
//!
//! Lecture seule : on interroge le pilote de batterie de Windows (IOCTL_BATTERY_QUERY_INFORMATION,
//! API publique et documentée), en ouvrant le périphérique en lecture uniquement.

use std::ffi::c_void;

use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    SP_DEVICE_INTERFACE_DATA, SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW,
    SetupDiGetDeviceInterfaceDetailW,
};
use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{CreateFileW, OPEN_EXISTING};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::core::GUID;

use crate::systeme;

const GUID_BATTERIE: GUID = GUID::from_u128(0x72631e54_78a4_11d0_bcf7_00aa00b7b32a); // GUID_DEVCLASS_BATTERY
const DIGCF_PRESENT_INTERFACE: u32 = 0x12;
const GENERIC_READ: u32 = 0x8000_0000;
const IOCTL_TAG: u32 = 0x294040; // IOCTL_BATTERY_QUERY_TAG
const IOCTL_INFORMATION: u32 = 0x294044; // IOCTL_BATTERY_QUERY_INFORMATION
const BATTERIE_SYSTEME: u32 = 0x8000_0000; // BATTERY_SYSTEM_BATTERY : exclut les onduleurs
const CAPACITE_RELATIVE: u32 = 0x4000_0000; // BATTERY_CAPACITY_RELATIVE : valeurs sans unité, inutilisables
const CAPACITE_INCONNUE: u32 = 0xFFFF_FFFF;

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Batterie {
    pub constats: Vec<String>,
    pub niveau: f64,
    pub branche: bool,
    pub sante: Option<f64>,
    pub capacites: Option<(u64, u64)>,
}

#[repr(C)]
#[derive(Default)]
struct Requete {
    // BATTERY_QUERY_INFORMATION
    tag: u32,
    niveau: i32,
    parametre: i32,
}

#[repr(C)]
#[derive(Default)]
struct Information {
    // BATTERY_INFORMATION
    capacites: u32,
    technologie: u8,
    reserve: [u8; 3],
    chimie: [u8; 4],
    origine: u32,
    actuelle: u32,
    alerte1: u32,
    alerte2: u32,
    critique: u32,
    cycles: u32,
}

/// Chemins des périphériques batterie présents (souvent un seul).
fn chemins_batteries() -> Vec<String> {
    let liste = unsafe { SetupDiGetClassDevsW(&GUID_BATTERIE, std::ptr::null(), std::ptr::null_mut(),
                                              DIGCF_PRESENT_INTERFACE) };
    if liste == 0 || liste == -1 {
        return Vec::new();
    }
    let mut chemins = Vec::new();
    let mut index = 0;
    loop {
        let mut interface: SP_DEVICE_INTERFACE_DATA = unsafe { std::mem::zeroed() };
        interface.cbSize = size_of::<SP_DEVICE_INTERFACE_DATA>() as u32;
        if unsafe { SetupDiEnumDeviceInterfaces(liste, std::ptr::null(), &GUID_BATTERIE, index, &mut interface) } == 0 {
            break;
        }
        index += 1;
        let mut taille = 0u32;
        unsafe { SetupDiGetDeviceInterfaceDetailW(liste, &interface, std::ptr::null_mut(), 0, &mut taille,
                                                  std::ptr::null_mut()) };
        if taille < 8 {
            continue;
        }
        let mut tampon = vec![0u64; taille as usize / 8 + 1];
        // cbSize de SP_DEVICE_INTERFACE_DETAIL_DATA_W : 8 en 64 bits.
        unsafe { *(tampon.as_mut_ptr() as *mut u32) = 8 };
        if unsafe { SetupDiGetDeviceInterfaceDetailW(liste, &interface, tampon.as_mut_ptr() as *mut _, taille,
                                                     std::ptr::null_mut(), std::ptr::null_mut()) } != 0 {
            let lettres = unsafe {
                std::slice::from_raw_parts((tampon.as_ptr() as *const u8).add(4) as *const u16, (taille as usize - 4) / 2)
            };
            chemins.push(systeme::depuis_large(lettres));
        }
    }
    unsafe { SetupDiDestroyDeviceInfoList(liste) };
    chemins
}

/// Lit BATTERY_INFORMATION d'une batterie, en lecture seule.
fn information(chemin: &str) -> Option<Information> {
    let chemin = systeme::large(chemin);
    let poignee = unsafe {
        CreateFileW(chemin.as_ptr(), GENERIC_READ, 3, std::ptr::null(), OPEN_EXISTING, 0, std::ptr::null_mut())
    };
    if poignee == INVALID_HANDLE_VALUE {
        return None;
    }
    let (attente, mut tag, mut lus) = (0u32, 0u32, 0u32);
    let lu = unsafe {
        DeviceIoControl(poignee, IOCTL_TAG, &attente as *const _ as *const c_void, 4, &mut tag as *mut _ as *mut c_void,
                        4, &mut lus, std::ptr::null_mut())
    };
    let mut resultat = None;
    if lu != 0 && tag != 0 {
        let requete = Requete { tag, niveau: 0, parametre: 0 }; // niveau 0 : BatteryInformation
        let mut information = Information::default();
        let lue = unsafe {
            DeviceIoControl(poignee, IOCTL_INFORMATION, &requete as *const _ as *const c_void,
                            size_of::<Requete>() as u32, &mut information as *mut _ as *mut c_void,
                            size_of::<Information>() as u32, &mut lus, std::ptr::null_mut())
        };
        if lue != 0 {
            resultat = Some(information);
        }
    }
    unsafe { CloseHandle(poignee) };
    resultat
}

/// (capacité d'origine, capacité actuelle) en mWh, toutes batteries cumulées, ou None.
pub fn capacites() -> Option<(u64, u64)> {
    let valides: Vec<Information> = chemins_batteries()
        .iter()
        .filter_map(|chemin| information(chemin))
        .filter(|i| i.capacites & BATTERIE_SYSTEME != 0 && i.capacites & CAPACITE_RELATIVE == 0
                    && i.origine != CAPACITE_INCONNUE && i.actuelle != CAPACITE_INCONNUE)
        .collect();
    if valides.is_empty() {
        return None;
    }
    Some((valides.iter().map(|i| i.origine as u64).sum(), valides.iter().map(|i| i.actuelle as u64).sum()))
}

/// Part de la capacité d'origine encore disponible (0 à 1), ou None si les chiffres sont incohérents.
pub fn sante(origine: u64, actuelle: u64) -> Option<f64> {
    if origine == 0 || actuelle == 0 || actuelle as f64 > origine as f64 * 1.5 {
        return None;
    }
    Some((actuelle as f64 / origine as f64).min(1.0)) // une batterie neuve dépasse parfois un peu sa capacité nominale
}

fn resultat(niveau: f64, branche: bool, capacite: Option<(u64, u64)>) -> Batterie {
    let branchement = if branche { "branchée sur le secteur" } else { "sur batterie" };
    let mut constats = vec![format!("Batterie chargée à {niveau:.0} %, {branchement}.")];
    let part = capacite.and_then(|(origine, actuelle)| sante(origine, actuelle));
    constats.push(match part {
        None => "Usure non mesurable sur ce PC.".to_string(),
        Some(part) => format!("La batterie garde {:.0} % de sa capacité d'origine (usure : {:.0} %).", part * 100.0,
                              (1.0 - part) * 100.0),
    });
    Batterie { constats, niveau, branche, sante: part, capacites: capacite }
}

/// Point d'entrée du module. Sans batterie (PC fixe), le module est « non applicable » : None.
pub fn scan() -> Option<Batterie> {
    let (niveau, branche) = systeme::etat_batterie()?;
    Some(resultat(niveau, branche, capacites()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usure_mesuree() {
        let lu = resultat(80.0, true, Some((90000, 60000)));
        assert!((lu.sante.unwrap() - 2.0 / 3.0).abs() < 1e-9);
        assert!(lu.constats[1].contains("garde 67 %") && lu.constats[1].contains("usure : 33 %"));
    }

    #[test]
    fn usure_non_mesurable() {
        let lu = resultat(80.0, false, None);
        assert_eq!(lu.sante, None);
        assert_eq!(lu.constats, ["Batterie chargée à 80 %, sur batterie.", "Usure non mesurable sur ce PC."]);
    }

    #[test]
    fn calcul_de_la_sante() {
        assert_eq!(sante(100, 80), Some(0.8));
        assert_eq!(sante(100, 105), Some(1.0));
        assert_eq!(sante(0, 50), None);
        assert_eq!(sante(100, 0), None);
        assert_eq!(sante(100, 200), None);
    }

    #[test]
    fn capacites_reelles() {
        // Sur un PC sans batterie ou dont le pilote ne donne rien : None, sans planter.
        assert!(capacites().is_none_or(|(origine, actuelle)| origine > 0 && actuelle > 0));
    }
}
