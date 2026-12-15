//! Page Bilan : l'anneau du score, les conseils, l'historique et le détail par partie.

use std::path::PathBuf;

use chrono::Local;
use dioxus::core::spawn_forever;
use dioxus::prelude::*;
use windows_sys::Win32::Foundation::{GlobalFree, HGLOBAL};
use windows_sys::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
use windows_sys::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};

use crate::analyse::{self, Resultat};
use crate::dernier_bilan;
use crate::historique::{self, Entree};
use crate::journal;
use crate::modules::disque::taille_lisible;
use crate::modules::{fichiers, installation_pilotes, pilotes, score, EtatBatterie};
use crate::ui::widgets::{BarreScore, CarteConseil, CarteMessage, Graphique, Icone, Pastille, PiedDePage, Progression,
                         TexteCoupe, Tuile, teinte_tuile};
use crate::ui::{Etat, Feuille, ONGLET_STOCKAGE, attendre, base_pilotes, en_fond, en_fond_avec, identifiant_fenetre,
                lire_avancement_pilotes};

const ESSAIS_PRESSE_PAPIERS: u32 = 5; // un autre programme peut le tenir ouvert un court instant
const DELAI_ANALYSE_AUTO: u64 = 1000; // millisecondes après l'ouverture : la fenêtre se dessine d'abord

const CF_UNICODETEXT: u32 = 13;

/// L'état de la page, partagé avec la barre du haut.
#[derive(Clone, Copy)]
pub struct EtatBilan {
    pub resultat: Signal<Option<Resultat>>,
    pub avance: Signal<(usize, usize, String)>, // parties finies, total, nom d'une partie encore en cours
    pub comparaison: Signal<Vec<String>>,
    pub prevision: Signal<Option<String>>, // « le disque de Windows sera plein vers le… », s'il y a de quoi le dire
    pub serie: Signal<Vec<Entree>>,
    pub etat_pilotes: Signal<Option<String>>, // texte du bouton pendant l'installation
    pub numero: Signal<u64>,                  // change à chaque nouvelle analyse : les conseils réapparaissent en fondu
    pub copie: Signal<bool>,
    pub relu: Signal<bool>, // vrai tant que la page montre le bilan d'une ouverture précédente
}

impl EtatBilan {
    pub fn nouveau() -> Self {
        // Au lancement : le dernier bilan, s'il se relit, et le graphique des analyses précédentes, s'il y en a.
        let dossier = journal::dossier_par_defaut();
        let entrees = historique::charger(&dossier);
        let dernier = dernier_bilan::charger(&dossier);
        let comparaison = dernier_bilan::comparaison(dernier.as_ref(), &entrees);
        let prevision = dernier.as_ref().and_then(|r| historique::prevision(r, &entrees, Local::now().naive_local()));
        if let Some(resultat) = &dernier {
            journal::info("ui.fenetre", &format!("Dernier bilan réaffiché : celui du {}", resultat.date.format("%d/%m/%Y à %H:%M")));
        }
        EtatBilan { relu: Signal::new(dernier.is_some()), resultat: Signal::new(dernier),
                    avance: Signal::new((0, 0, String::new())), comparaison: Signal::new(comparaison),
                    prevision: Signal::new(prevision), serie: Signal::new(historique::serie(&entrees)),
                    etat_pilotes: Signal::new(None), numero: Signal::new(0), copie: Signal::new(false) }
    }
}

/// Copie un texte dans le presse-papiers de Windows (ouvert au nom de la fenêtre : sans elle, Windows refuse le dépôt).
fn copier_texte(fenetre: isize, texte: &str) -> bool {
    let large = crate::systeme::large(texte);
    unsafe {
        let mut essais = 1;
        while OpenClipboard(fenetre as _) == 0 {
            if essais == ESSAIS_PRESSE_PAPIERS {
                return false;
            }
            essais += 1;
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        EmptyClipboard();
        let memoire: HGLOBAL = GlobalAlloc(GMEM_MOVEABLE, large.len() * 2);
        let mut reussi = false;
        if !memoire.is_null() {
            let cible = GlobalLock(memoire) as *mut u16;
            if !cible.is_null() {
                std::ptr::copy_nonoverlapping(large.as_ptr(), cible, large.len());
                GlobalUnlock(memoire);
                reussi = !SetClipboardData(CF_UNICODETEXT, memoire as _).is_null();
            }
            if !reussi {
                GlobalFree(memoire);
            }
        }
        CloseClipboard();
        reussi
    }
}

/// Lance l'analyse hors de l'interface pour que la fenêtre ne gèle pas.
async fn lancer(mut etat: Etat) {
    let mut page = etat.bilan;
    etat.bilan_en_cours.set(true);
    page.avance.set((0, crate::analyse::NOMS.len(), String::new()));
    let resultat = en_fond_avec(
        |avance: &mut dyn FnMut((usize, usize, String))| {
            let mut resultat = analyse::analyser(&mut |finies, total, nom| avance((finies, total, nom.to_string())));
            // L'historique est un plus : s'il échoue, l'analyse s'affiche quand même. Le dernier bilan aussi.
            let dossier = journal::dossier_par_defaut();
            let entrees = historique::enregistrer(&resultat, &dossier);
            dernier_bilan::enregistrer(&resultat, &dossier);
            resultat.comparaison = historique::comparer(&entrees, &analyse::NOMS);
            resultat.historique = Some(entrees);
            resultat
        },
        |etape| page.avance.set(etape),
    ).await;
    // Panne imprévue : la fenêtre ne doit pas rester bloquée sur « Analyse en cours ».
    let resultat = resultat.unwrap_or_else(|| {
        journal::erreur("ui.fenetre", "Échec de l'analyse");
        analyse::echec()
    });
    afficher(etat, resultat);
}

/// À l'ouverture : si le dernier bilan a vieilli, l'analyse complète repart toute seule, une fois la fenêtre dessinée
/// (l'ancien bilan reste affiché en attendant). Sans dernier bilan, rien ne part : c'est l'utilisateur qui clique.
async fn relancer_si_perime(etat: Etat) {
    let Some(date) = etat.bilan.resultat.peek().as_ref().map(|resultat| resultat.date) else { return };
    if !dernier_bilan::a_relancer(date, Local::now().naive_local()) {
        return;
    }
    attendre(DELAI_ANALYSE_AUTO).await;
    if *etat.bilan_en_cours.peek() {
        return; // déjà lancée d'un clic
    }
    journal::info("ui.fenetre", "Dernier bilan trop ancien : l'analyse repart toute seule");
    lancer(etat).await;
}

/// Demande à la page de dessiner l'anneau du score (appli.js).
fn dessiner_jauge(note: Option<i64>, animer: bool) {
    let (niveau, _) = analyse::interpretation(note);
    let note_js = note.map_or("null".to_string(), |n| n.to_string());
    document::eval(&format!("Bilan.jauge({note_js}, '{niveau}', {animer})"));
}

fn afficher(mut etat: Etat, mut resultat: Resultat) {
    let mut page = etat.bilan;
    let note = analyse::score_global(&resultat);
    dessiner_jauge(note, true);
    // Sorti du résultat : la page garde seulement la série du graphique, pas tout l'historique.
    match resultat.historique.take() {
        None => {
            page.comparaison.set(vec![format!("L'historique n'a pas pu être lu ou enregistré. {}", analyse::aide())]);
            page.prevision.set(None);
        }
        Some(entrees) => {
            page.serie.set(historique::serie(&entrees));
            page.prevision.set(historique::prevision(&resultat, &entrees, Local::now().naive_local()));
            page.comparaison.set(if note.is_none() {
                vec!["Analyse incomplète : elle n'est pas enregistrée dans l'historique.".to_string()]
            } else {
                resultat.comparaison.clone()
            });
        }
    }
    page.numero += 1;
    page.relu.set(false);
    page.resultat.set(Some(resultat));
    etat.bilan_en_cours.set(false);
}

/// Écrit le rapport HTML uniquement à l'endroit choisi dans la boîte de dialogue.
async fn enregistrer_rapport(etat: Etat) {
    let Some(resultat) = etat.bilan.resultat.peek().clone() else { return };
    let nom = format!("bilan-sante-pc-{}.html", resultat.date.format("%Y-%m-%d"));
    let vue = dioxus::desktop::window();
    let choisi = rfd::AsyncFileDialog::new().set_title("Enregistrer le rapport").set_file_name(nom)
        .set_directory(dossier_documents()).add_filter("Page web", &["html"]).set_parent(&*vue.window).save_file().await;
    let Some(chemin) = choisi else { return }; // annulé : aucun fichier créé
    let page = analyse::rapport_html(&resultat); // avant d'ouvrir : jamais de fichier vide en cas d'échec
    if let Err(erreur) = std::fs::write(chemin.path(), page) {
        journal::erreur("ui.fenetre", &format!("Impossible d'enregistrer le rapport : {erreur}"));
        let feuille = Feuille::nouvelle("Rapport non enregistré", "Le rapport n'a pas pu être enregistré à cet endroit.",
                                        "Essaie un autre dossier.").annuler(None).icone("avertissement");
        etat.demander(feuille).await;
        return;
    }
    etat.annoncer("Rapport enregistré.", "valide", 4500);
}

/// Le dossier Documents, là où Windows le range vraiment.
fn dossier_documents() -> PathBuf {
    use crate::systeme::{Cle, HKEY_CURRENT_USER};
    Cle::ouvrir(HKEY_CURRENT_USER, r"Software\Microsoft\Windows\CurrentVersion\Explorer\User Shell Folders", 0)
        .and_then(|cle| cle.texte("Personal"))
        .map(|chemin| PathBuf::from(crate::systeme::developper_variables(&chemin)))
        .filter(|chemin| chemin.is_dir())
        .unwrap_or_else(|| crate::systeme::maison().join("Documents"))
}

/// Une des rares actions qui modifient le PC, seulement sur ce clic : Windows demande lui-même confirmation.
async fn vider_corbeille(etat: Etat) {
    let mut page = etat.bilan;
    let Some(precedent) = page.resultat.peek().as_ref().and_then(|r| r.modules.fichiers.clone()) else { return };
    let fenetre = identifiant_fenetre();
    let lu = en_fond(move || -> Result<(i64, fichiers::Fichiers), String> {
        let avant = fichiers::corbeille(None)?;
        fichiers::vider_corbeille(fenetre);
        // Fichiers temporaires et caches inchangés : les remesurer serait trop long.
        Ok((avant, fichiers::scan(Some(&precedent))?))
    }).await;
    let Some(Ok((avant, module))) = lu else {
        journal::erreur("ui.fenetre", "Impossible de vider la Corbeille");
        etat.annoncer("La Corbeille n'a pas pu être vidée.", "erreur", 4500);
        return;
    };
    let libere = avant - module.corbeille;
    if libere <= 0 {
        etat.info("La Corbeille n'a pas été vidée."); // confirmation refusée
        return;
    }
    if let Some(resultat) = page.resultat.write().as_mut() {
        resultat.modules.fichiers = Some(module);
    }
    etat.annoncer(format!("Corbeille vidée : {} libérés. Relance l'analyse pour mettre le score à jour.", taille_lisible(libere)),
                  "valide", 6000);
}

/// Les lignes de la confirmation, et ce qu'elle précise.
pub fn textes_confirmation(nvidia: Option<&pilotes::Nvidia>, mises_a_jour: &[pilotes::MiseAJour]) -> (String, String) {
    let mut lignes: Vec<String> = nvidia.and_then(|carte| carte.derniere.as_ref())
        .map(|derniere| format!("• Pilote NVIDIA {}, téléchargé depuis le site de NVIDIA ({})", derniere.version, taille_lisible(derniere.taille)))
        .into_iter().collect();
    lignes.extend(mises_a_jour.iter().map(|m| format!("• {}, par Windows Update", m.nom)));
    let details = format!("Windows va demander ton autorisation.{} Un redémarrage peut être demandé à la fin.",
                          if nvidia.is_some() { " Pendant l'installation du pilote NVIDIA, l'écran peut clignoter ou devenir noir quelques secondes." } else { "" });
    (lignes.join("\n"), details)
}

/// Bouton « Mettre à jour les pilotes » (carte Pilotes ou conseil) : après confirmation, télécharge le pilote NVIDIA,
/// puis installe tout en administrateur (Windows demande l'autorisation).
pub async fn mettre_a_jour_pilotes(mut etat: Etat) {
    let mut page = etat.bilan;
    let Some(module) = page.resultat.peek().as_ref().and_then(|r| r.modules.pilotes.clone()) else { return };
    if *etat.pilotes_en_cours.peek() {
        return;
    }
    if module.a_installer == 0 {
        etat.info("Les pilotes ont déjà été mis à jour : relance l'analyse pour vérifier.");
        return;
    }
    let nvidia = module.nvidia.clone().filter(|carte| pilotes::nvidia_a_installer(Some(carte)));
    let mises_a_jour = module.mises_a_jour.clone().unwrap_or_default();
    let (lignes, details) = textes_confirmation(nvidia.as_ref(), &mises_a_jour);
    let feuille = Feuille::nouvelle("Mettre à jour les pilotes ?", lignes, details).confirmer("Mettre à jour").icone("telechargement");
    if !etat.demander(feuille).await {
        return;
    }
    etat.pilotes_en_cours.set(true);
    let base = base_pilotes();
    let mut paquet = None;
    if let Some(derniere) = nvidia.as_ref().and_then(|carte| carte.derniere.clone()) {
        page.etat_pilotes.set(Some(" 0 %".to_string()));
        etat.info(format!("Téléchargement du pilote NVIDIA {}…", derniere.version));
        let base_travail = base.clone();
        let lu = en_fond_avec(
            move |avance: &mut dyn FnMut(f64)| {
                installation_pilotes::telecharger_nvidia(&derniere, &base_travail, &installation_pilotes::ouvrir_nvidia, avance, &|| false)
            },
            |part| page.etat_pilotes.set(Some(format!(" {} %", (part * 100.0).round() as u32))),
        ).await;
        match lu {
            Some(Ok(Some(chemin))) => paquet = Some(chemin),
            Some(Ok(None)) => {
                fin_pilotes(etat);
                return;
            }
            autre => {
                journal::erreur("ui.fenetre", &format!("Le pilote NVIDIA n'a pas pu être téléchargé. {:?}", autre.and_then(|r| r.err())));
                fin_pilotes(etat);
                etat.annoncer(format!("Le pilote NVIDIA n'a pas pu être téléchargé. {}", analyse::aide()), "erreur", 8000);
                return;
            }
        }
    }
    // Lance l'installation en administrateur, puis la suit toutes les demi-secondes.
    let ids: Vec<String> = mises_a_jour.iter().map(|m| m.id.clone()).collect();
    page.etat_pilotes.set(Some(" Autorisation…".to_string()));
    let fenetre = identifiant_fenetre();
    let base_travail = base.clone();
    let lance = en_fond(move || installation_pilotes::lancer(&ids, paquet.as_deref(), fenetre, &base_travail)).await;
    let processus = match lance {
        Some(Ok(processus)) => processus,
        Some(Err(installation_pilotes::Refus::Annulee)) => {
            fin_pilotes(etat);
            etat.info("Mise à jour des pilotes annulée : l'autorisation n'a pas été donnée.");
            return;
        }
        autre => {
            journal::erreur("ui.fenetre", &format!("Impossible de lancer l'installation des pilotes : {autre:?}"));
            fin_pilotes(etat);
            etat.annoncer(format!("L'installation des pilotes n'a pas pu démarrer. {}", analyse::aide()), "erreur", 8000);
            return;
        }
    };
    page.etat_pilotes.set(Some(" Installation…".to_string()));
    etat.annoncer("Installation des pilotes en cours : ça peut prendre quelques minutes.", "info", 8000);
    loop {
        attendre(500).await;
        if let Some(texte) = lire_avancement_pilotes(&base) {
            page.etat_pilotes.set(Some(texte.to_string()));
        }
        if installation_pilotes::termine(processus) {
            break;
        }
    }
    let final_ = installation_pilotes::lire_etat(&base);
    let bilan_ = en_fond({
        let (nvidia, mises_a_jour) = (nvidia.clone(), mises_a_jour.clone());
        move || installation_pilotes::bilan(&final_, &mises_a_jour, nvidia.as_ref(), &installation_pilotes::version_nvidia_installee)
    }).await.unwrap_or_default();
    installation_pilotes::nettoyer(&base);
    if !bilan_.installes.is_empty() && bilan_.echecs.is_empty()
        && let Some(module) = page.resultat.write().as_mut().and_then(|r| r.modules.pilotes.as_mut())
    {
        module.a_installer = 0; // à jour jusqu'à la prochaine analyse
    }
    fin_pilotes(etat);
    annoncer_pilotes(etat, bilan_).await;
}

async fn annoncer_pilotes(etat: Etat, resultat: installation_pilotes::Bilan) {
    let installes = resultat.installes.join(" et ");
    let echecs = resultat.echecs.join(" ");
    if !resultat.installes.is_empty() && resultat.redemarrage {
        let details = [resultat.echecs.clone(), vec!["Windows utilisera les nouveaux pilotes après le redémarrage.".to_string()]].concat().join(" ");
        etat.demander(Feuille::nouvelle("Redémarre le PC pour finir", format!("Installé : {installes}."), details)
            .annuler(None).icone("valide")).await;
    } else if !resultat.installes.is_empty() {
        etat.annoncer(format!("Installé : {installes}. {echecs} Relance l'analyse pour voir le résultat."), "valide", 8000);
    } else {
        etat.annoncer(format!("{echecs} {}", analyse::aide()), "erreur", 10000);
    }
}

fn fin_pilotes(mut etat: Etat) {
    let mut page = etat.bilan;
    etat.pilotes_en_cours.set(false);
    page.etat_pilotes.set(None);
}

/// Bouton d'un conseil : ouvre la page, le dossier ou l'outil. Deux exceptions : le conseil des pilotes, dont le bouton
/// lance leur mise à jour après confirmation, et celui du disque, qui mène à la carte « Faire de la place » de l'onglet
/// Stockage (rien n'est effacé ici).
fn ouvrir_conseil(etat: Etat, cible: String) {
    if cible == score::ACTION_PILOTES {
        spawn_forever(mettre_a_jour_pilotes(etat));
    } else if cible == score::ACTION_MENAGE {
        etat.changer_page(ONGLET_STOCKAGE);
    } else {
        etat.ouvrir(&cible);
    }
}

#[component]
pub fn PageBilan() -> Element {
    let etat = use_context::<Etat>();
    let page = etat.bilan;
    // Une seule fois, à l'ouverture de la fenêtre.
    use_hook(move || { spawn_forever(relancer_si_perime(etat)); });
    let resultat = page.resultat.read().clone();
    let en_cours = *etat.bilan_en_cours.read();
    let relu = *page.relu.read();
    let note = resultat.as_ref().and_then(analyse::score_global);
    let (niveau_lu, phrase_lue) = analyse::interpretation(note);

    let (pastille_texte, pastille_niveau, phrase, info) = if en_cours {
        let (finies, total, nom) = page.avance.read().clone();
        let info = if nom.is_empty() { "La mesure des dossiers peut prendre une minute.".to_string() }
                   else if finies > 0 { format!("En cours : {nom} ({finies} parties sur {total} finies)…") }
                   else { format!("En cours : {nom}…") };
        ("Analyse en cours", "gris", "Analyse de ton PC en cours…".to_string(), info)
    } else if let Some(r) = &resultat {
        // Bilan d'une ouverture précédente : on dit de quand il date, pas le temps qu'il avait pris.
        let info = if relu { dernier_bilan::ligne_information(r.date, Local::now().naive_local()) }
                   else { format!("Analyse du {}, terminée en {:.0} s.", r.date.format("%d/%m/%Y à %H:%M"), r.duree) };
        (analyse::etat(niveau_lu), niveau_lu, phrase_lue.to_string(), info)
    } else {
        ("Pas encore analysé", "gris", "Clique sur « Analyser mon PC » pour commencer.".to_string(),
         "L'analyse prend moins d'une minute. Elle lit ton PC sans rien changer.".to_string())
    };
    let (finies, total, _) = page.avance.read().clone();
    let teinte = if resultat.is_none() || note.is_none() { "neutre" } else { niveau_lu };
    let bouton_analyse = if en_cours { "  Analyse en cours…" } else if resultat.is_some() { "  Relancer l'analyse" } else { "  Analyser mon PC" };
    let comparaison = page.comparaison.read().clone();
    let prevision = page.prevision.read().clone();
    let serie = page.serie.read().clone();
    let copie = *page.copie.read();
    let numero = *page.numero.read();

    // Conseils : ce qu'il y a à faire se voit sans faire défiler.
    let conseils_vue: Vec<(String, score::Lien)> = resultat.as_ref().and_then(|r| r.bilan.as_ref())
        .map(|b| b.conseils.iter().cloned().zip(b.liens.iter().cloned()).collect()).unwrap_or_default();
    let message_conseils = match &resultat {
        None => Some("Les conseils s'afficheront après l'analyse.".to_string()),
        Some(r) if r.bilan.is_none() => r.erreur("score").map(str::to_string),
        Some(_) if !conseils_vue.is_empty() => None,
        Some(_) if note.is_none() => Some("Aucun conseil pour les parties vérifiées, mais l'analyse est incomplète.".to_string()),
        Some(_) => Some("Rien à signaler : ton PC est en bonne forme.".to_string()),
    };
    let toutes_cles: Vec<&'static str> = analyse::NOMS.iter().map(|(cle, _)| *cle).collect();
    let cartes: Vec<(usize, &'static str)> = toutes_cles.iter().enumerate().map(|(i, c)| (i, *c)).collect();

    rsx! {
        div { class: "page",
            div { class: "lueur",
                for t in ["neutre", "vert", "orange", "rouge"] {
                    div { key: "{t}", class: if t == teinte { "teinte teinte-{t} active" } else { "teinte teinte-{t}" } }
                }
            }
            div { class: "grain" }
            div { class: "bande" }
            div { class: "colonne",
                // Zone principale : l'anneau du score, son interprétation et le bouton d'analyse.
                div { class: "verre r-26 heros",
                    canvas { id: "jauge", role: "img", "aria-label": "Score : pas encore analysé",
                        // Dernier bilan réaffiché à l'ouverture : son anneau, dès que la page est montée. Sans
                        // animation : rien ne vient d'être mesuré.
                        onmounted: move |_| {
                            if let Some(resultat) = page.resultat.peek().as_ref() {
                                dessiner_jauge(analyse::score_global(resultat), false);
                            }
                        },
                    }
                    div { class: "droite",
                        Pastille { texte: pastille_texte, niveau: pastille_niveau }
                        div { class: "t-titre", style: "margin-top:2px", "{phrase}" }
                        div { class: "secondaire", "{info}" }
                        div { class: "bloc-action",
                            button { class: "principal", disabled: en_cours, onclick: move |_| { spawn_forever(lancer(etat)); },
                                Icone { nom: "analyser", taille: 15 }
                                "{bouton_analyse}"
                            }
                            if en_cours {
                                Progression { valeur: if total > 0 { finies as f64 / total as f64 } else { 0.0 } }
                            }
                        }
                    }
                }
                div { class: "titre-section t-section", "Conseils" }
                div { class: "conseils",
                    // La clé change à chaque analyse : les cartes réapparaissent en fondu, l'une après l'autre.
                    for (position, (texte, lien)) in conseils_vue.into_iter().enumerate() {
                        CarteConseil { key: "{numero}-{position}", numero: position + 1, texte, lien, delai: position * 90,
                                       ouvrir: move |cible: String| ouvrir_conseil(etat, cible) }
                    }
                    if let Some(message) = message_conseils {
                        CarteMessage { texte: message }
                    }
                }
                div { class: "entete-section",
                    span { class: "t-section", "Depuis la dernière fois" }
                    button { class: "discret-btn", onclick: move |_| { spawn_forever(effacer_historique(etat)); },
                        Icone { nom: "effacer", taille: 13 }
                        " Effacer l'historique"
                    }
                }
                div { class: "verre historique",
                    div { class: "comparaison",
                        // Une vraie comparaison : le score mis en avant, le reste plus discret. Un message seul : texte simple.
                        if comparaison.len() < 2 {
                            span { class: "secondaire", "{comparaison.concat()}" }
                        } else {
                            div { class: "tete", "{comparaison[0]}" }
                            for (i, ligne) in comparaison[1..].iter().enumerate() {
                                p { key: "{i}", "{ligne}" }
                            }
                        }
                        // Un peu plus en avant que les lignes de la comparaison : c'est ce qui se prépare à l'avance.
                        if let Some(prevision) = prevision {
                            div { class: "t-fort", style: "margin-top:10px", "{prevision}" }
                        }
                    }
                    Graphique { entrees: serie, animer: numero > 0 }
                }
                div { class: "titre-section t-section", "Détail par partie" }
                // Deux colonnes indépendantes : chaque carte garde la hauteur de son contenu.
                div { class: "colonnes",
                    for reste in [0usize, 1] {
                        div { key: "{reste}",
                            for (i, cle) in cartes.iter().copied() {
                                if i % 2 == reste {
                                    CartePartie { key: "{cle}", cle }
                                }
                            }
                        }
                    }
                }
                div { class: "actions",
                    button { class: "secondaire", disabled: resultat.is_none() || en_cours,
                        onclick: move |_| {
                            let Some(rapport) = etat.bilan.resultat.peek().as_ref().map(analyse::rapport_texte) else { return };
                            if !copier_texte(identifiant_fenetre(), &rapport) {
                                journal::avertissement("ui.fenetre", "Presse-papiers indisponible");
                                etat.annoncer("Le rapport n'a pas pu être copié : réessaie dans un instant.", "erreur", 4500);
                                return;
                            }
                            // Confirmation sur le bouton lui-même, le temps d'un coup d'œil.
                            let mut copie = etat.bilan.copie;
                            copie.set(true);
                            spawn_forever(async move {
                                attendre(1600).await;
                                copie.set(false);
                            });
                        },
                        if copie {
                            Icone { nom: "valide", taille: 14, classe: "pastille-valide" }
                            " Rapport copié"
                        } else {
                            Icone { nom: "copier", taille: 14 }
                            " Copier le rapport"
                        }
                    }
                    button { class: "secondaire", disabled: resultat.is_none() || en_cours,
                        onclick: move |_| { spawn_forever(enregistrer_rapport(etat)); },
                        Icone { nom: "enregistrer", taille: 14 }
                        " Enregistrer le rapport"
                    }
                }
                PiedDePage {}
            }
        }
    }
}

async fn effacer_historique(etat: Etat) {
    let mut page = etat.bilan;
    let feuille = Feuille::nouvelle("Effacer l'historique ?", "Toutes les analyses enregistrées seront effacées.",
                                    "Cette action est définitive.").confirmer("Effacer").destructif().icone("effacer");
    if !etat.demander(feuille).await {
        return;
    }
    if let Err(erreur) = historique::effacer(&journal::dossier_par_defaut()) {
        journal::erreur("ui.fenetre", &format!("Impossible d'effacer l'historique : {erreur}"));
        etat.annoncer("L'historique n'a pas pu être effacé.", "erreur", 4500);
        return;
    }
    // Le dernier bilan est effacé avec l'historique ; ce qui est à l'écran reste jusqu'à la fermeture.
    page.serie.set(Vec::new());
    page.comparaison.set(vec!["Historique effacé.".to_string()]);
    page.prevision.set(None);
    etat.annoncer("Historique effacé.", "valide", 4500);
}

/// Part des points gardés par une partie, None si elle n'en a pas (hors score, erreur).
fn ratio_points(resultat: &Resultat, cle: &str) -> Option<f64> {
    let bilan = resultat.bilan.as_ref()?;
    Some(bilan.points(cle)? as f64 / bilan.maximum(cle)? as f64)
}

/// Carte d'une partie du bilan : tuile d'icône, points, barre, résumé et détail dépliable.
#[component]
fn CartePartie(cle: &'static str) -> Element {
    let etat = use_context::<Etat>();
    let page = etat.bilan;
    let mut ouvert = use_signal(|| false);
    let resultat = page.resultat.read();
    let colonnes = analyse::colonnes(cle);
    let nom = analyse::nom(cle);
    let (visible, points, ratio, resume, erreur, lignes) = match resultat.as_ref() {
        // Avant l'analyse : affichée, sauf la batterie (seulement si une batterie est détectée).
        None => (cle != "batterie", "–".to_string(), None, "Pas encore analysé.".to_string(), None, Vec::new()),
        Some(r) => {
            let erreur = r.erreur(cle).map(str::to_string);
            let resume = r.modules.constats(cle).map(|constats| constats.join("\n")).unwrap_or_default();
            let lignes = if r.modules.constats(cle).is_some() { analyse::lignes_detail(cle, &r.modules) } else { Vec::new() };
            (r.presents.contains(&cle), analyse::points_module(r, cle), ratio_points(r, cle), resume, erreur, lignes)
        }
    };
    if !visible {
        return rsx! {};
    }
    let niveau = match (&erreur, ratio) {
        (Some(_), _) => "rouge",
        (None, Some(part)) => analyse::niveau_ratio(part),
        (None, None) => "gris",
    };
    let couleur_barre = format!("var(--vif-{})", ratio.map_or("gris", analyse::niveau_ratio));
    let peut_ouvrir = !lignes.is_empty();
    let est_ouvert = ouvert() && peut_ouvrir;
    // Colonnes du tableau : les premières à leur contenu (140 px au plus), la dernière prend la place qui reste.
    let gabarit = format!("repeat({}, fit-content(140px)) minmax(0, 1fr)", colonnes.len().saturating_sub(1));
    let texte = erreur.clone().unwrap_or(resume);
    // Boutons d'action des cartes : montrés seulement quand il y a quelque chose à faire.
    let corbeille_pleine = cle == "fichiers" && resultat.as_ref().and_then(|r| r.modules.fichiers.as_ref()).is_some_and(|f| f.corbeille != 0);
    let a_installer = cle == "pilotes" && resultat.as_ref().and_then(|r| r.modules.pilotes.as_ref()).is_some_and(|p| p.a_installer > 0);
    let pilotes_en_cours = *etat.pilotes_en_cours.read();
    let etat_pilotes = page.etat_pilotes.read().clone();
    let texte_pilotes = etat_pilotes.clone().unwrap_or_else(|| " Mettre à jour les pilotes".to_string());
    let analyse_en_cours = *etat.bilan_en_cours.read();
    let batterie_masquee = cle == "batterie" && matches!(resultat.as_ref().map(|r| &r.modules.batterie), Some(EtatBatterie::Absente));
    if batterie_masquee {
        return rsx! {};
    }
    rsx! {
        div { class: "verre carte",
            div { class: "entete",
                Tuile { nom: cle, teinte: teinte_tuile(cle), taille: 30 }
                span { class: "t-carte", "{nom}" }
                Pastille { texte: points, niveau }
            }
            if let Some(part) = ratio {
                BarreScore { ratio: part, couleur: couleur_barre }
            }
            div { class: if erreur.is_some() { "lignes erreur" } else { "lignes secondaire" }, "{texte}" }
            if peut_ouvrir {
                button { class: "lien", onclick: move |_| ouvert.toggle(),
                    Icone { nom: if est_ouvert { "replier" } else { "deplier" }, taille: 11 }
                    if est_ouvert { " Masquer le détail" } else { " Voir le détail" }
                }
                div { class: if est_ouvert { "detail ouvert" } else { "detail" },
                    div { class: "tableau", style: "--colonnes:{gabarit}",
                        div { class: "ligne-t entete-t",
                            for colonne in colonnes.iter() {
                                div { key: "{colonne}", "{colonne}" }
                            }
                        }
                        for (i, ligne) in lignes.iter().enumerate() {
                            div { key: "{i}", class: "ligne-t",
                                for (j, valeur) in ligne.iter().enumerate() {
                                    div { key: "{j}", TexteCoupe { texte: valeur.clone() } }
                                }
                            }
                        }
                    }
                }
            }
            if corbeille_pleine {
                button { class: "secondaire", disabled: analyse_en_cours, onclick: move |_| { spawn_forever(vider_corbeille(etat)); },
                    Icone { nom: "effacer", taille: 13 }
                    " Vider la Corbeille"
                }
            }
            if cle == "disque" {
                button { class: "lien", onclick: move |_| etat.changer_page(ONGLET_STOCKAGE),
                    Icone { nom: "stockage", taille: 12 }
                    " Voir ce qui prend de la place"
                }
            }
            // La carte « Faire de la place » de l'onglet Stockage vide tout ça d'un seul geste : ici, on y mène seulement.
            if cle == "fichiers" {
                button { class: "lien", onclick: move |_| etat.changer_page(ONGLET_STOCKAGE),
                    Icone { nom: "stockage", taille: 12 }
                    " Faire de la place"
                }
            }
            if a_installer || pilotes_en_cours && cle == "pilotes" {
                button { class: "secondaire", disabled: pilotes_en_cours || analyse_en_cours,
                    onclick: move |_| { spawn_forever(mettre_a_jour_pilotes(etat)); },
                    Icone { nom: "telechargement", taille: 13 }
                    "{texte_pilotes}"
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modules::score::tests::nvidia;

    #[test]
    fn confirmation_des_pilotes() {
        let carte = nvidia("617.14", Some("621.01"));
        let garmin = [pilotes::MiseAJour { nom: "Garmin USB GPS".into(), ..Default::default() }];
        let (lignes, details) = textes_confirmation(Some(&carte), &garmin);
        assert!(lignes.starts_with("• Pilote NVIDIA 621.01, téléchargé depuis le site de NVIDIA"));
        assert!(lignes.ends_with("• Garmin USB GPS, par Windows Update"));
        assert!(details.contains("l'écran peut clignoter") && details.ends_with("Un redémarrage peut être demandé à la fin."));
        let (lignes, details) = textes_confirmation(None, &garmin);
        assert_eq!(lignes, "• Garmin USB GPS, par Windows Update");
        assert!(!details.contains("clignoter"));
    }
}
