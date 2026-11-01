//! Journal local : fichier texte dans %LOCALAPPDATA%\BilanSantePC. Rien n'est envoyé ailleurs.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use chrono::Local;

use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};

use crate::config;
use crate::systeme;

// 3 fichiers de 1 Mo au plus : le journal ne grossit pas sans fin.
const TAILLE_MAX: u64 = 1024 * 1024;
const NB_ANCIENS: u32 = 2;

static FICHIER: Mutex<Option<PathBuf>> = Mutex::new(None);
static AVEC_FENETRE: AtomicBool = AtomicBool::new(false);

/// À partir de maintenant, un plantage de la fenêtre est dit à l'utilisateur (en mode --cli, il reste dans le journal).
pub fn prevenir_des_plantages() {
    AVEC_FENETRE.store(true, Ordering::Relaxed);
}

pub fn dossier_par_defaut() -> PathBuf {
    systeme::variable("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(systeme::maison).join("BilanSantePC")
}

/// Écrit le journal dans `dossier`/bilan.log ; renvoie le chemin, ou None si impossible.
pub fn configurer(dossier: Option<&Path>) -> Option<PathBuf> {
    let dossier = dossier.map(Path::to_path_buf).unwrap_or_else(dossier_par_defaut);
    let fichier = dossier.join("bilan.log");
    // Les plantages non prévus finissent aussi dans le journal (le .exe n'a pas de console).
    std::panic::set_hook(Box::new(|plantage| {
        critique("plantage", &format!("Erreur non gérée : {plantage}"));
        // Dans la fenêtre, l'application va se fermer : mieux vaut le dire. Ailleurs, la partie concernée le signale.
        if AVEC_FENETRE.load(Ordering::Relaxed) && std::thread::current().name() == Some("main") {
            prevenir();
        }
    }));
    // Pas de journal plutôt qu'une application qui ne démarre pas.
    fs::create_dir_all(&dossier).ok()?;
    OpenOptions::new().append(true).create(true).open(&fichier).ok()?;
    *FICHIER.lock().unwrap_or_else(|erreur| erreur.into_inner()) = Some(fichier.clone());
    info("journal", &format!("Bilan santé PC v{} démarré", config::VERSION));
    Some(fichier)
}

/// Dit à l'utilisateur que l'application doit se fermer, et où trouver les détails.
fn prevenir() {
    message_erreur(&format!("Bilan santé PC a rencontré un problème et doit se fermer.\n\n\
                             Les détails sont dans le journal : {}", dossier_par_defaut().join("bilan.log").display()));
}

/// Message de Windows pour ce que la fenêtre de l'application ne peut pas afficher elle-même.
pub fn message_erreur(texte: &str) {
    let (texte, titre) = (systeme::large(texte), systeme::large("Bilan santé PC"));
    unsafe { MessageBoxW(std::ptr::null_mut(), texte.as_ptr(), titre.as_ptr(), MB_OK | MB_ICONERROR) };
}

fn tourner(fichier: &Path) {
    for numero in (1..=NB_ANCIENS).rev() {
        let ancien = fichier.with_extension(format!("log.{numero}"));
        let source = if numero == 1 { fichier.to_path_buf() } else { fichier.with_extension(format!("log.{}", numero - 1)) };
        if numero == NB_ANCIENS {
            let _ = fs::remove_file(&ancien);
        }
        let _ = fs::rename(source, ancien);
    }
}

fn ecrire(niveau: &str, nom: &str, message: &str) {
    let garde = FICHIER.lock().unwrap_or_else(|erreur| erreur.into_inner());
    let Some(fichier) = garde.as_ref() else { return };
    let ligne = format!("{} {niveau} {nom} : {message}\n", Local::now().format("%Y-%m-%d %H:%M:%S,%3f"));
    if fs::metadata(fichier).is_ok_and(|infos| infos.len() + ligne.len() as u64 > TAILLE_MAX) {
        tourner(fichier);
    }
    if let Ok(mut sortie) = OpenOptions::new().append(true).create(true).open(fichier) {
        let _ = sortie.write_all(ligne.as_bytes());
    }
}

pub fn info(nom: &str, message: &str) {
    ecrire("INFO", nom, message);
}

pub fn avertissement(nom: &str, message: &str) {
    ecrire("WARNING", nom, message);
}

pub fn erreur(nom: &str, message: &str) {
    ecrire("ERROR", nom, message);
}

pub fn critique(nom: &str, message: &str) {
    ecrire("CRITICAL", nom, message);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn journal_ecrit_dans_le_dossier() {
        let dossier = tempfile::tempdir().unwrap();
        let fichier = configurer(Some(dossier.path())).unwrap();
        info("test", "bonjour");
        assert_eq!(fichier, dossier.path().join("bilan.log"));
        let contenu = fs::read_to_string(&fichier).unwrap();
        assert!(contenu.contains("bonjour") && contenu.contains(" INFO test : "));
    }

    #[test]
    fn un_journal_trop_gros_est_tourne() {
        let dossier = tempfile::tempdir().unwrap();
        let fichier = dossier.path().join("bilan.log");
        fs::write(&fichier, "ancien").unwrap();
        tourner(&fichier);
        assert!(!fichier.exists());
        assert_eq!(fs::read_to_string(dossier.path().join("bilan.log.1")).unwrap(), "ancien");
    }
}
