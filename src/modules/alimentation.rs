//! Module alimentation : le PC est-il bridé par un mode d'économie d'énergie ?
//!
//! Lecture seule : on demande à Windows le mode d'alimentation en vigueur, on ne change aucun réglage.

use std::ffi::c_void;
use std::sync::{Condvar, Mutex};
use std::time::Duration;

use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::core::GUID;

/// Mode d'alimentation en vigueur (EFFECTIVE_POWER_MODE de powrprof.h), en français.
pub fn nom_mode(mode: i32) -> Option<&'static str> {
    Some(match mode {
        0 => "économiseur d'énergie",
        1 => "meilleure efficacité énergétique",
        2 => "équilibré",
        3 => "performances élevées",
        4 => "performances maximales",
        5 => "mode jeu",
        6 => "réalité mixte",
        _ => return None,
    })
}

pub const ECONOMISEUR: i32 = 0;
pub const EFFICACITE: i32 = 1;
/// Mode de gestion « Économies d'énergie » : a1841308-3541-4fab-bc81-f71556f20b4a.
const PLAN_ECONOMIES: GUID = GUID::from_u128(0xa1841308_3541_4fab_bc81_f71556f20b4a);
const EFFECTIVE_POWER_MODE_V2: u32 = 2;

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Alimentation {
    pub constats: Vec<String>,
    pub mode: Option<i32>,
    pub plan_economies: bool,
}

windows_link::link!("powrprof.dll" "system" fn PowerRegisterForEffectivePowerModeNotifications(version: u32,
    rappel: unsafe extern "system" fn(i32, *const c_void), contexte: *const c_void, inscription: *mut *mut c_void) -> i32);
windows_link::link!("powrprof.dll" "system" fn PowerUnregisterFromEffectivePowerModeNotifications(
    inscription: *mut c_void) -> i32);
windows_link::link!("powrprof.dll" "system" fn PowerGetActiveScheme(racine: *mut c_void, guid: *mut *mut GUID) -> u32);

static RECU: (Mutex<Option<i32>>, Condvar) = (Mutex::new(None), Condvar::new());

// Windows l'appelle depuis un autre thread, et pourrait encore le faire juste après la désinscription : la fonction
// reste valable tant que l'application tourne.
unsafe extern "system" fn rappel(mode: i32, _contexte: *const c_void) {
    *RECU.0.lock().unwrap_or_else(|erreur| erreur.into_inner()) = Some(mode);
    RECU.1.notify_all();
}

/// Mode d'alimentation en vigueur (voir `nom_mode`), ou None si Windows ne répond pas.
///
/// Windows envoie le mode au rappel, depuis un autre thread, juste après l'inscription.
pub fn mode_effectif() -> Option<i32> {
    *RECU.0.lock().unwrap_or_else(|erreur| erreur.into_inner()) = None;
    let mut inscription: *mut c_void = std::ptr::null_mut();
    let code = unsafe {
        PowerRegisterForEffectivePowerModeNotifications(EFFECTIVE_POWER_MODE_V2, rappel, std::ptr::null(),
                                                        &mut inscription)
    };
    if code != 0 {
        return None;
    }
    let garde = RECU.0.lock().unwrap_or_else(|erreur| erreur.into_inner());
    let (garde, _delai) = RECU.1
        .wait_timeout_while(garde, Duration::from_secs(1), |mode| mode.is_none())
        .unwrap_or_else(|erreur| erreur.into_inner());
    let mode = *garde;
    drop(garde);
    unsafe { PowerUnregisterFromEffectivePowerModeNotifications(inscription) };
    mode
}

fn meme_guid(a: &GUID, b: &GUID) -> bool {
    (a.data1, a.data2, a.data3, a.data4) == (b.data1, b.data2, b.data3, b.data4)
}

/// Vrai si le mode de gestion de l'alimentation « Économies d'énergie » est choisi.
pub fn plan_economies() -> bool {
    let mut guid: *mut GUID = std::ptr::null_mut();
    if unsafe { PowerGetActiveScheme(std::ptr::null_mut(), &mut guid) } != 0 || guid.is_null() {
        return false;
    }
    let choisi = meme_guid(unsafe { &*guid }, &PLAN_ECONOMIES);
    unsafe { LocalFree(guid as *mut c_void) }; // mémoire allouée par Windows pour la réponse
    choisi
}

fn resultat(mode: Option<i32>, plan: bool) -> Alimentation {
    let mut constats = vec![match mode {
        Some(mode) => format!("Mode d'alimentation : {}.", nom_mode(mode).unwrap_or("inconnu")),
        None => "Mode d'alimentation non lisible sur ce PC.".to_string(),
    }];
    if plan {
        constats.push("Mode de gestion de l'alimentation : Économies d'énergie.".into());
    }
    Alimentation { constats, mode, plan_economies: plan }
}

/// Point d'entrée du module (hors score) : renvoie le mode et les constats.
pub fn scan() -> Alimentation {
    resultat(mode_effectif(), plan_economies())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_reel() {
        let lu = scan();
        assert!(lu.mode.is_none_or(|mode| nom_mode(mode).is_some()));
        assert!(lu.constats[0].starts_with("Mode d'alimentation"));
    }

    #[test]
    fn constats() {
        assert_eq!(resultat(Some(EFFICACITE), true).constats,
                   ["Mode d'alimentation : meilleure efficacité énergétique.",
                    "Mode de gestion de l'alimentation : Économies d'énergie."]);
    }

    #[test]
    fn mode_illisible() {
        assert_eq!(resultat(None, false).constats, ["Mode d'alimentation non lisible sur ce PC."]);
    }
}
