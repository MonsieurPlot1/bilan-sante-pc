//! Bilan santé PC : lance l'interface, ou le mode terminal avec `BilanSantePC.exe --cli`.

#![cfg_attr(not(test), windows_subsystem = "windows")]
#![cfg_attr(test, allow(dead_code))] // ce qui utilise le réseau ou lance un programme n'existe pas dans les tests

mod analyse;
mod config;
mod dernier_bilan;
mod historique;
mod journal;
mod modules;
mod systeme;
mod ui;

use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};

use modules::disque::taille_lisible;

fn cli() {
    // L'application n'a pas de console à elle : elle écrit dans celle qui l'a lancée, s'il y en a une.
    unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
    println!("Analyse en cours, cela prend moins d'une minute...\n");
    let resultat = analyse::analyser(&mut |_, _, _| {});
    println!("{}", analyse::rapport_texte(&resultat));
    let dossier = journal::dossier_par_defaut();
    let entrees = historique::enregistrer(&resultat, &dossier);
    dernier_bilan::enregistrer(&resultat, &dossier); // la fenêtre le réaffichera à sa prochaine ouverture
    if analyse::score_global(&resultat).is_some() {
        println!("\nDepuis la dernière fois :");
        println!("{}", historique::comparer(&entrees, &analyse::NOMS).join("\n"));
        if let Some(prevision) = historique::prevision(&resultat, &entrees, chrono::Local::now().naive_local()) {
            println!("{prevision}");
        }
    }
    println!("\n=== Détails ===");
    if let Some(demarrage) = &resultat.modules.demarrage {
        println!("\nProgrammes lancés au démarrage :");
        for programme in &demarrage.programmes {
            println!("\n- {}", programme.nom);
            println!("    Chemin  : {}", programme.chemin);
            println!("    Éditeur : {}", programme.editeur.as_deref().unwrap_or("inconnu"));
            println!("    Source  : {}", programme.source);
        }
    }
    if let Some(disque) = &resultat.modules.disque {
        println!("\nPlus gros dossiers de ton profil :");
        for dossier in &disque.gros_dossiers {
            println!("  {:>10}  {}", taille_lisible(dossier.taille), dossier.chemin);
        }
    }
    if let Some(ressources) = &resultat.modules.ressources {
        println!("\nProgrammes qui occupent le plus de mémoire :");
        for programme in &ressources.processus {
            println!("  {:>10}  {}", taille_lisible(programme.octets), programme.nom);
        }
    }
}

fn main() {
    journal::configurer(None);
    if std::env::args().any(|argument| argument == "--cli") {
        cli();
        return;
    }
    ui::lancer_interface();
}
