//! Page Stockage : ce qui prend de la place sur un disque, classé en 12 catégories, et les doublons.
//!
//! Les boutons « Afficher » ouvrent seulement l'Explorateur. Deux actions modifient le PC, chacune après
//! confirmation : « Supprimer », sur un fichier ou un dossier de l'analyse, le supprime définitivement (jamais ce
//! qui casserait Windows ou le profil, voir stockage::supprimable) ; « Libérer », dans la carte « Faire de la
//! place », efface d'un seul geste ce qui est coché parmi ce qui se refabrique tout seul (module menage).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use chrono::{Local, NaiveDateTime};
use dioxus::core::spawn_forever;
use dioxus::prelude::*;

use crate::config;
use crate::journal;
use crate::modules::connexion::chiffres_groupes;
use crate::modules::disque::{self, taille_lisible};
use crate::modules::doublons::{self, Doublons, Groupe};
use crate::modules::menage::{self, Choix, Libere, Poste};
use crate::modules::stockage::{self, Categorie, Element as ElementDisque, Lieux, Stockage};
use crate::modules::fichiers;
use crate::systeme::{self, ArrierePlan, Espace, dossier_parent};
use crate::ui::widgets::{BarreScore, Icone, Pastille, PiedDePage, Progression, TexteCoupe, Tuile};
use crate::ui::{Etat, Feuille, en_fond, en_fond_avec, identifiant_fenetre};

const SEPARATEUR: char = '\\';
const NB_PLUS_GROS: usize = 8; // éléments de « Ce qui prend le plus de place »
const NB_PAR_CATEGORIE: usize = 8; // éléments montrés quand une catégorie est dépliée

/// Parts de la barre du disque : des groupes de catégories, chacun avec sa teinte (toujours la même, dans cet ordre :
/// deux parts voisines restent distinctes, y compris pour les daltoniens).
const GROUPES: [(&str, &str, &[&str]); 6] = [
    ("Système", "gris", &["systeme"]),
    ("Applications", "bleu", &["applications"]),
    ("Jeux", "magenta", &["jeux"]),
    ("Photos, vidéos et musique", "violet", &["videos", "photos", "musique"]),
    ("Documents et archives", "aqua", &["documents", "archives"]),
    ("Temporaires et autres", "gris_clair", &["temporaires", "corbeille", "sauvegardes", "autres"]),
];

const TEXTE_DOUBLONS: &str = "Cherche les fichiers et les dossiers en double dans tes fichiers personnels (pas dans Windows, \
                              les logiciels ni les jeux, où des copies sont normales). La comparaison lit le contenu des \
                              fichiers sans rien modifier et peut prendre quelques minutes.";
const TEXTE_MENAGE: &str = "Fichiers temporaires, caches, rapports de plantage, Corbeille : ce qui se refabrique tout seul ou \
                            ne sert plus. Tu coches ce qui peut partir et tu confirmes une seule fois. La recherche, elle, \
                            ne modifie rien.";
const ANALYSE_A_RELANCER: &str = "De la place a été libérée depuis cette analyse : relance-la pour mettre les catégories à jour.";
const TEXTE_AIDE: &str = "Pour faire de la place sans risque, commence par la carte « Faire de la place » : elle vide d'un \
                          seul geste les fichiers temporaires, les caches et, si tu la coches, la Corbeille. Puis trie \
                          Téléchargements. Pour enlever un jeu ou un logiciel, désinstalle-le depuis les \
                          Paramètres ou son lanceur (Steam, Epic…) : supprimer son dossier à la main laisse des \
                          restes. Ici, « Supprimer » efface un dossier ou un fichier définitivement, sans passer par \
                          la Corbeille : vérifie avec « Afficher » avant. Windows et ton profil restent protégés.";

pub fn teinte_categorie(cle: &str) -> &'static str {
    GROUPES.iter().find(|(_, _, cles)| cles.contains(&cle)).map_or("gris", |(_, teinte, _)| teinte)
}

pub fn part_lisible(taille: i64, total: i64) -> String {
    let part = if total != 0 { 100.0 * taille as f64 / total as f64 } else { 0.0 };
    if 0.0 < part && part < 1.0 { "moins de 1 %".to_string() } else { format!("{part:.0} %") }
}

/// Mêmes seuils que le score et les conseils du disque : vert jusqu'à 70 %, rouge quand il est presque plein.
pub fn niveau_remplissage(pourcentage: f64) -> &'static str {
    if pourcentage < config::DISQUE_SEUIL_OK { "vert" } else if pourcentage < config::DISQUE_PRESQUE_PLEIN { "orange" } else { "rouge" }
}

fn mot_groupes(nombre: usize) -> &'static str {
    if nombre == 1 { "groupe" } else { "groupes" }
}

fn mot_remplissage(niveau: &str) -> &'static str {
    match niveau {
        "vert" => "Assez de place",
        "orange" => "Bien rempli",
        _ => "Presque plein",
    }
}

/// (nom, teinte, taille) de chaque groupe de catégories qui occupe de la place, dans l'ordre de la barre.
pub fn parts_du_disque(resultat: &Stockage) -> Vec<(&'static str, &'static str, i64)> {
    let tailles: HashMap<&str, i64> = resultat.categories.iter().map(|c| (c.cle, c.taille)).collect();
    GROUPES.iter()
        .map(|(nom, teinte, cles)| (*nom, *teinte, cles.iter().map(|cle| tailles.get(cle).copied().unwrap_or(0)).sum()))
        .filter(|groupe: &(&str, &str, i64)| groupe.2 > 0)
        .collect()
}

/// Le contenu d'un élément avant suppression.
type Avant = (HashMap<&'static str, i64>, i64);

/// État de la page, gardé tant que la fenêtre est ouverte.
#[derive(Clone, Copy)]
struct Page {
    lieux: Signal<Lieux>,
    resultat: Signal<Option<(Stockage, NaiveDateTime)>>,
    doublons: Signal<Option<Doublons>>,
    racine: Signal<String>,
    /// Espace du disque choisi, lu hors de l'interface : un disque USB endormi met plusieurs secondes à répondre.
    espace: Signal<Option<Espace>>,
    /// Message sous la barre du disque, et s'il dit une erreur.
    info: Signal<Option<(String, bool)>>,
    progression: Signal<Option<f64>>,
    arret: Signal<Option<Arc<AtomicBool>>>,
    arret_demande: Signal<bool>,
    doublons_en_cours: Signal<bool>,
    progression_doublons: Signal<f64>,
    info_doublons: Signal<Option<(String, bool)>>,
    /// « Faire de la place » : ce que la recherche a trouvé (None : pas encore cherché).
    menage: Signal<Option<Vec<Poste>>>,
    menage_coches: Signal<HashSet<Choix>>,
    /// Ce que la carte dit pendant qu'elle travaille (recherche ou libération).
    menage_en_cours: Signal<Option<&'static str>>,
    animer: Signal<u64>,
    etat: Etat,
}

impl Page {
    fn occuper(mut self, occupe: bool) {
        let mut etat = self.etat;
        etat.stockage_occupe.set(occupe);
        if !occupe {
            self.arret.set(None);
            self.arret_demande.set(false);
        }
    }
}

/// Lance l'analyse du disque choisi ; pendant l'analyse, le même bouton l'arrête.
fn lancer(mut page: Page) {
    if let Some(drapeau) = page.arret.peek().as_ref() {
        drapeau.store(true, Ordering::Relaxed);
        page.arret_demande.set(true);
        return;
    }
    let racine = page.racine.peek().clone();
    let utilise = page.espace.peek().map_or(0, |espace| espace.utilise); // inconnu : la barre reste au début, le texte avance
    let drapeau = Arc::new(AtomicBool::new(false));
    page.arret.set(Some(drapeau.clone()));
    page.occuper(true);
    page.progression.set(Some(0.0));
    page.info.set(Some(("Analyse en cours : lecture des dossiers, sans rien modifier…".to_string(), false)));
    spawn_forever(async move {
        let fin = en_fond_avec(
            move |avance: &mut dyn FnMut((i64, i64))| {
                let _priorite = ArrierePlan::commencer();
                stockage::scan(&racine, &mut |octets, nombre| avance((octets, nombre)), &|| drapeau.load(Ordering::Relaxed))
            },
            // Progression estimée : la part de l'espace utilisé déjà comptée (Système, lui, n'est pas parcouru).
            |(octets, nombre)| {
                page.progression.set(Some(if utilise > 0 { (octets as f64 / utilise as f64).min(0.99) } else { 0.0 }));
                page.info.set(Some((format!("Analyse en cours : {} fichiers parcourus, {} comptés…", chiffres_groupes(nombre), taille_lisible(octets)), false)));
            },
        ).await;
        page.occuper(false);
        page.progression.set(None);
        let erreur = "L'analyse du stockage n'a pas pu aboutir.";
        match fin {
            Some(Ok(Some(resultat))) => {
                page.doublons.set(None); // les fichiers ont pu changer depuis la dernière recherche
                page.resultat.set(Some((resultat, Local::now().naive_local())));
                page.info.set(None);
                page.animer += 1;
            }
            Some(Ok(None)) => { // arrêtée : on garde ce qui était affiché
                page.etat.info("Analyse du stockage arrêtée.");
                page.info.set(None);
            }
            autre => {
                journal::erreur("ui.stockage", &format!("{erreur} {:?}", autre.and_then(|r| r.err())));
                page.etat.annoncer(erreur, "erreur", 4500);
                page.resultat.set(None);
                page.doublons.set(None);
                page.info.set(Some((format!("{erreur} {}", crate::analyse::aide()), true)));
            }
        }
    });
}

/// Lance la recherche des doublons parmi les fichiers relevés ; pendant la recherche, le bouton l'arrête.
fn chercher_doublons(mut page: Page) {
    if let Some(drapeau) = page.arret.peek().as_ref() {
        drapeau.store(true, Ordering::Relaxed);
        page.arret_demande.set(true);
        return;
    }
    let Some(personnels) = page.resultat.peek().as_ref().map(|(r, _)| r.personnels.clone()) else { return };
    let drapeau = Arc::new(AtomicBool::new(false));
    page.arret.set(Some(drapeau.clone()));
    page.occuper(true);
    page.doublons_en_cours.set(true);
    page.progression_doublons.set(0.0);
    page.info_doublons.set(Some(("Recherche en cours : comparaison des fichiers, sans rien modifier…".to_string(), false)));
    spawn_forever(async move {
        let fin = en_fond_avec(
            move |avance: &mut dyn FnMut((String, i64, i64))| {
                let _priorite = ArrierePlan::commencer();
                doublons::chercher(&personnels, &mut |etape, fait, total| avance((etape.to_string(), fait, total)),
                                   &|| drapeau.load(Ordering::Relaxed))
            },
            |(etape, fait, total)| {
                // Comparaison rapide (le premier dixième de la barre), puis lecture du contenu (le reste).
                let part = if total > 0 { fait as f64 / total as f64 } else { 1.0 };
                if etape == "rapide" {
                    page.progression_doublons.set(0.1 * part);
                    page.info_doublons.set(Some((format!("Comparaison rapide : {} fichiers sur {}…", chiffres_groupes(fait), chiffres_groupes(total)), false)));
                } else {
                    page.progression_doublons.set(0.1 + 0.9 * part);
                    page.info_doublons.set(Some((format!("Lecture du contenu : {} sur {}…", taille_lisible(fait), taille_lisible(total)), false)));
                }
            },
        ).await;
        page.occuper(false);
        page.doublons_en_cours.set(false);
        match fin {
            Some(Some(trouves)) => {
                page.doublons.set(Some(trouves));
                page.info_doublons.set(None);
            }
            Some(None) => {
                page.etat.info("Recherche des doublons arrêtée.");
                page.info_doublons.set(None);
            }
            None => {
                let erreur = "La recherche des doublons n'a pas pu aboutir.";
                page.etat.annoncer(erreur, "erreur", 4500);
                page.info_doublons.set(Some((format!("{erreur} {}", crate::analyse::aide()), true)));
            }
        }
    });
}

/// Ouvre l'emplacement dans l'Explorateur : le dossier lui-même, ou celui du fichier, fichier sélectionné.
fn montrer(etat: Etat, chemin: &str, dossier: bool) {
    let lu = if dossier {
        systeme::ouvrir(chemin)
    } else {
        std::process::Command::new("explorer").arg("/select,").arg(chemin).spawn().map(|_| ()).map_err(|e| e.to_string())
    };
    if let Err(erreur) = lu {
        journal::erreur("ui.stockage", &format!("Impossible d'afficher {chemin} : {erreur}"));
        etat.annoncer("Cet emplacement n'a pas pu s'ouvrir.", "erreur", 4500);
    }
}

/// Le texte de la confirmation d'une suppression : (titre, texte, précision).
pub fn textes_suppression(chemin: &str, dossier: bool, taille: i64, nombre: i64, categorie: Option<&str>) -> (String, String, String) {
    let nom = systeme::nom_fichier(chemin);
    let quoi = if dossier {
        format!("Le dossier et tout son contenu ({} {}, {})", chiffres_groupes(nombre), if nombre <= 1 { "fichier" } else { "fichiers" }, taille_lisible(taille))
    } else {
        format!("Le fichier ({})", taille_lisible(taille))
    };
    let conseil = if matches!(categorie, Some("jeux" | "applications")) {
        "\n\nSi c'est un jeu ou un logiciel installé, mieux vaut le désinstaller (Paramètres ou son lanceur) : supprimer son dossier laisse des restes."
    } else {
        ""
    };
    (format!("Supprimer « {nom} » ?"),
     format!("{quoi} sera supprimé définitivement, sans passer par la Corbeille : impossible de le récupérer ensuite."),
     format!("Emplacement : {}{conseil}", dossier_parent(chemin)))
}

/// « Supprimer » : supprime définitivement un fichier ou un dossier de l'analyse, après confirmation, puis met les
/// chiffres à jour. Seule action de la page qui modifie le PC, et seulement sur ce clic.
async fn supprimer(mut page: Page, chemin: String, dossier: bool) {
    if *page.etat.stockage_occupe.peek() {
        return;
    }
    let etat = page.etat;
    let nom = systeme::nom_fichier(&chemin).to_string();
    let lieux = page.lieux.peek().clone();
    // Catégorie où l'analyse a rangé cet élément ; None pour une copie en double (fichiers personnels).
    let categorie = page.resultat.peek().as_ref().and_then(|(r, _)| {
        r.categories.iter().find(|c| c.elements.iter().any(|e| e.chemin.as_deref() == Some(chemin.as_str()))).map(|c| c.cle)
    });
    // Un gros dossier se mesure en quelques secondes.
    let mesure = {
        let (chemin, lieux) = (chemin.clone(), lieux.clone());
        en_fond(move || stockage::contenu(&chemin, categorie, &lieux).map_err(|e| e.to_string())).await
    };
    let Some(Ok((avant, nombre))) = mesure else {
        etat.annoncer(format!("« {nom} » est introuvable : il a peut-être déjà été déplacé ou supprimé."), "erreur", 4500);
        return;
    };
    let (titre, texte, details) = textes_suppression(&chemin, dossier, avant.values().sum(), nombre, categorie);
    let feuille = Feuille::nouvelle(titre, texte, details).confirmer("Supprimer définitivement").destructif().icone("corbeille");
    // L'onglet a pu se mettre au travail pendant la mesure ou la confirmation (« Faire de la place ») : on n'y touche pas.
    if !etat.demander(feuille).await || *etat.stockage_occupe.peek() {
        return;
    }
    page.occuper(true); // Windows peut montrer sa progression : rien d'autre ne se lance pendant ce temps
    let fenetre = identifiant_fenetre();
    let apres: Option<Result<Avant, String>> = {
        let (chemin, lieux) = (chemin.clone(), lieux.clone());
        en_fond(move || {
            fichiers::supprimer(&chemin, fenetre)?;
            if stockage::existe(&chemin) { stockage::contenu(&chemin, categorie, &lieux).map_err(|e| e.to_string()) }
            else { Ok((HashMap::new(), 0)) }
        }).await
    };
    page.occuper(false);
    let Some(Ok((apres, _))) = apres else {
        journal::erreur("ui.stockage", &format!("Impossible de supprimer {chemin}"));
        etat.annoncer(format!("« {nom} » n'a pas pu être supprimé."), "erreur", 4500);
        return;
    };
    let enleve: HashMap<&'static str, i64> = avant.iter()
        .filter_map(|(cle, octets)| {
            let reste = apres.get(cle).copied().unwrap_or(0);
            (*octets > reste).then_some((*cle, *octets - reste))
        })
        .collect();
    let reste = stockage::existe(&chemin);
    if reste && enleve.is_empty() {
        // Fichier ouvert dans un programme, accès refusé… (Windows l'a dit)
        etat.annoncer(format!("« {nom} » n'a pas été supprimé : il est peut-être ouvert dans un programme."), "erreur", 4500);
        return;
    }
    let racine = page.resultat.peek().as_ref().map(|(r, _)| r.racine.clone()).unwrap_or_default();
    match en_fond(move || systeme::espace_disque(&racine).map_err(|erreur| erreur.to_string())).await.unwrap_or_else(|| Err("lecture interrompue".to_string())) {
        Ok(usage) => {
            page.espace.set(Some(usage));
            if let Some((resultat, _)) = page.resultat.write().as_mut() {
                stockage::retirer(resultat, &chemin, dossier, &enleve, usage);
            }
            if let Some(trouves) = page.doublons.write().as_mut() {
                doublons::retirer(trouves, &chemin);
            }
        }
        Err(erreur) => journal::erreur("ui.stockage", &format!("Chiffres non mis à jour après la suppression de {chemin} : {erreur}")),
    }
    let libere = taille_lisible(enleve.values().sum());
    if reste {
        etat.annoncer(format!("« {nom} » n'a été supprimé qu'en partie ({libere} libérés) : un fichier est peut-être ouvert dans un programme."), "erreur", 4500);
    } else {
        etat.annoncer(format!("« {nom} » supprimé : {libere} libérés."), "valide", 4500);
    }
}

// --- « Faire de la place » : une liste à cocher, une seule confirmation ---

/// Ce qui est coché après une nouvelle recherche : les postes déjà montrés gardent le choix de l'utilisateur, un
/// nouveau poste prend son réglage d'avance.
pub fn coches_apres(nouveaux: &[Poste], anciens: Option<&[Poste]>, coches: &HashSet<Choix>) -> HashSet<Choix> {
    nouveaux.iter()
        .filter(|poste| {
            let deja_montre = anciens.is_some_and(|anciens| anciens.iter().any(|ancien| ancien.choix == poste.choix));
            if deja_montre { coches.contains(&poste.choix) } else { poste.coche }
        })
        .map(|poste| poste.choix.clone())
        .collect()
}

/// Le texte de la confirmation de « Libérer » : (titre, texte, précision).
pub fn textes_menage(postes: &[Poste]) -> (String, String, String) {
    let total: i64 = postes.iter().map(|poste| poste.taille).sum();
    // Un dossier de compilation est donné avec son chemin complet : c'est un dossier entier qui part.
    let lignes: Vec<String> = postes.iter().map(|poste| {
        let ou = if let Choix::Compilation(chemin) = &poste.choix { format!(" : {chemin}") } else { String::new() };
        format!("• {} ({}){ou}", poste.nom, taille_lisible(poste.taille))
    }).collect();
    let mut avertissements: Vec<&str> = Vec::new(); // un seul par sorte de poste, même avec plusieurs dossiers de compilation
    for avertissement in postes.iter().filter_map(|poste| poste.choix.avertissement()) {
        if !avertissements.contains(&avertissement) {
            avertissements.push(avertissement);
        }
    }
    let mut details = "Suppression définitive, sans passer par la Corbeille. Les fichiers en cours d'utilisation sont laissés.".to_string();
    if !avertissements.is_empty() {
        details += &format!("\n\n{}", avertissements.join("\n"));
    }
    (format!("Libérer {} ?", taille_lisible(total)), lignes.join("\n"), details)
}

/// Le message d'après la libération, et sa nature (« valide », « info » ou « erreur »).
pub fn annonce_menage(faits: &[Libere]) -> (String, &'static str) {
    let libere: i64 = faits.iter().map(|fait| fait.libere).sum();
    let reste: i64 = faits.iter().map(|fait| fait.reste).sum();
    let en_cours = "des fichiers sont en cours d'utilisation";
    match (libere > 0, reste > 0) {
        (true, false) => (format!("{} libérés.", taille_lisible(libere)), "valide"),
        (true, true) => (format!("{} libérés. {} n'ont pas pu partir : {en_cours}.", taille_lisible(libere), taille_lisible(reste)), "valide"),
        (false, true) => (format!("Rien n'a pu partir ({}) : {en_cours}.", taille_lisible(reste)), "erreur"),
        (false, false) => ("Il n'y avait plus rien à libérer.".to_string(), "info"),
    }
}

/// Mesure ce qui peut partir, en fond et en priorité basse, sans rien modifier ; puis montre la liste.
async fn mesurer_menage(mut page: Page) {
    page.menage_en_cours.set(Some("Recherche en cours…"));
    let trouves = en_fond(|| {
        let _priorite = ArrierePlan::commencer();
        menage::scan()
    }).await;
    page.menage_en_cours.set(None);
    let Some(postes) = trouves else {
        journal::erreur("ui.stockage", "La recherche de ce qui peut partir a planté");
        page.etat.annoncer(format!("La recherche n'a pas pu aboutir. {}", crate::analyse::aide()), "erreur", 4500);
        return;
    };
    let coches = coches_apres(&postes, page.menage.peek().as_deref(), &page.menage_coches.peek());
    page.menage_coches.set(coches);
    page.menage.set(Some(postes));
}

/// « Chercher ce qui peut partir » : rien d'autre ne se lance dans l'onglet pendant la recherche.
fn chercher_menage(page: Page) {
    if *page.etat.stockage_occupe.peek() {
        return;
    }
    page.occuper(true);
    spawn_forever(async move {
        mesurer_menage(page).await;
        page.occuper(false);
    });
}

/// Relit l'espace du disque montré en haut. L'analyse affichée, s'il y en a une, n'est pas refaite : ses catégories
/// datent d'avant, on le dit.
async fn relire_espace(mut page: Page) {
    let racine = page.racine.peek().clone();
    let cible = racine.clone();
    match en_fond(move || systeme::espace_disque(&cible).map_err(|erreur| erreur.to_string())).await {
        Some(Ok(usage)) => {
            page.espace.set(Some(usage));
            let mut analyse_montree = false;
            if let Some((resultat, _)) = page.resultat.write().as_mut() {
                (resultat.utilise, resultat.libre) = (usage.utilise, usage.libre);
                analyse_montree = true;
            }
            if analyse_montree {
                page.info.set(Some((ANALYSE_A_RELANCER.to_string(), false)));
            }
        }
        autre => journal::erreur("ui.stockage", &format!("Espace du disque {racine} non relu après la libération : {:?}",
                                                        autre.and_then(|lu| lu.err()))),
    }
}

/// « Libérer » : une seule confirmation pour tout ce qui est coché, puis suppression définitive, sans passer par la
/// Corbeille. Seulement sur ce clic. Ensuite la liste est remesurée et l'espace du disque relu.
async fn faire_de_la_place(mut page: Page) {
    let etat = page.etat;
    let coches = page.menage_coches.peek().clone();
    if *etat.stockage_occupe.peek() || coches.is_empty() {
        return;
    }
    // L'onglet reste occupé du clic à la fin. D'abord une nouvelle mesure : la confirmation donne les chiffres de
    // maintenant, pas ceux d'une recherche faite il y a une heure (la Corbeille a pu se remplir entre-temps).
    page.occuper(true);
    mesurer_menage(page).await;
    // Seulement ce que l'utilisateur avait coché lui-même : un poste apparu à l'instant ne part pas sans avoir été vu.
    let choisis: Vec<Poste> = page.menage.peek().iter().flatten().filter(|poste| coches.contains(&poste.choix)).cloned().collect();
    if choisis.is_empty() {
        page.occuper(false);
        etat.info("Il n'y a plus rien à libérer dans ce que tu avais coché.");
        return;
    }
    let (titre, texte, details) = textes_menage(&choisis);
    let total: i64 = choisis.iter().map(|poste| poste.taille).sum();
    let feuille = Feuille::nouvelle(titre, texte, details).confirmer(format!("Libérer {}", taille_lisible(total)))
        .destructif().icone("corbeille");
    if !etat.demander(feuille).await {
        page.occuper(false);
        return;
    }
    page.menage_en_cours.set(Some("Libération en cours…"));
    // Seuls les choix partent vers le module : c'est lui qui retrouve les dossiers, pas la page.
    let choix: Vec<Choix> = choisis.iter().map(|poste| poste.choix.clone()).collect();
    let libere = match en_fond(move || menage::liberer(&choix)).await {
        Some(faits) => {
            let (message, nature) = annonce_menage(&faits);
            etat.annoncer(message, nature, 6000);
            faits.iter().any(|fait| fait.libere > 0)
        }
        None => {
            journal::erreur("ui.stockage", "La libération de place a planté");
            etat.annoncer(format!("La libération n'a pas pu aboutir. {}", crate::analyse::aide()), "erreur", 6000);
            true // une partie a pu partir avant le plantage
        }
    };
    mesurer_menage(page).await;
    if libere {
        relire_espace(page).await;
    }
    page.occuper(false);
}

/// Coche ou décoche un poste (pas pendant une recherche ou une libération : la sélection ne bouge pas).
fn basculer(page: Page, choix: &Choix) {
    if *page.etat.stockage_occupe.peek() {
        return;
    }
    let mut signal = page.menage_coches;
    let mut coches = signal.write();
    if !coches.remove(choix) {
        coches.insert(choix.clone());
    }
}

/// Une ligne de « Faire de la place » : case à cocher, nom, explication, taille et « Afficher ». Un clic sur la ligne
/// coche ou décoche ; au clavier, Espace ou Entrée sur la case.
#[component]
fn LignePoste(poste: Poste) -> Element {
    let page = use_context::<Page>();
    let etat = page.etat;
    let coche = page.menage_coches.read().contains(&poste.choix);
    let occupe = *etat.stockage_occupe.read();
    let (choix_clic, choix_clavier) = (poste.choix.clone(), poste.choix.clone());
    let a_afficher = poste.a_afficher().map(str::to_string);
    let nom_accessible = format!("{} : {}", poste.nom, taille_lisible(poste.taille));
    // Le nombre de fichiers n'est écrit nulle part ailleurs (la Corbeille, mesurée par Windows, n'en donne pas).
    let nombre = (poste.fichiers > 0)
        .then(|| format!("{} {}", chiffres_groupes(poste.fichiers), if poste.fichiers == 1 { "fichier" } else { "fichiers" }));
    rsx! {
        div { class: if occupe { "ligne ligne-poste inactive" } else { "ligne ligne-poste" },
            onclick: move |_| basculer(page, &choix_clic),
            span { class: if coche { "case cochee" } else { "case" }, role: "checkbox", tabindex: "0", "aria-checked": "{coche}",
                "aria-disabled": "{occupe}", "aria-label": "{nom_accessible}",
                onkeydown: move |e: KeyboardEvent| {
                    if matches!(e.key(), Key::Enter) || e.key() == Key::Character(" ".to_string()) {
                        e.prevent_default(); // sinon Espace ferait défiler la page
                        basculer(page, &choix_clavier);
                    }
                },
                Icone { nom: "valide", taille: 12 }
            }
            div { class: "textes",
                span { class: "t-fort", "{poste.nom}" }
                span { class: "secondaire t-legende", "{poste.explication}" }
            }
            span { class: "taille t-chiffres", "data-bulle": nombre, "{taille_lisible(poste.taille)}" }
            if let Some(cible) = a_afficher {
                button { class: "lien",
                    onclick: move |e: MouseEvent| {
                        e.stop_propagation(); // « Afficher » ne coche pas la ligne
                        montrer(etat, &cible, true);
                    },
                    Icone { nom: "ouvrir", taille: 12 }
                    " Afficher"
                }
            }
        }
    }
}

/// La carte « Faire de la place » : utilisable sans avoir lancé l'analyse du disque.
#[component]
fn CarteMenage() -> Element {
    let page = use_context::<Page>();
    let occupe = *page.etat.stockage_occupe.read();
    let en_cours = *page.menage_en_cours.read();
    let postes = page.menage.read().clone();
    let coches = page.menage_coches.read().clone();
    let choisis: Vec<&Poste> = postes.iter().flatten().filter(|poste| coches.contains(&poste.choix)).collect();
    let selection = taille_lisible(choisis.iter().map(|poste| poste.taille).sum());
    let rien_de_coche = choisis.is_empty();
    let a_des_postes = postes.as_ref().is_some_and(|postes| !postes.is_empty());
    rsx! {
        div { class: "verre menage",
            div { class: "secondaire", "{TEXTE_MENAGE}" }
            match &postes {
                None => rsx! {},
                Some(postes) if postes.is_empty() => rsx! { div { class: "t-carte", "Rien à libérer pour l'instant." } },
                Some(postes) => rsx! {
                    div { class: "postes",
                        for poste in postes.iter().cloned() {
                            LignePoste { key: "{poste.choix:?}", poste }
                        }
                    }
                },
            }
            if let Some(message) = en_cours {
                div { class: "secondaire", role: "status", "{message}" }
            }
            div { class: "pied-menage",
                button { class: "secondaire", disabled: occupe, onclick: move |_| chercher_menage(page),
                    Icone { nom: "analyser", taille: 14 }
                    if postes.is_some() { " Chercher de nouveau" } else { " Chercher ce qui peut partir" }
                }
                if a_des_postes {
                    div { class: "selection",
                        span { class: "secondaire", "Sélection : " b { class: "t-chiffres", "{selection}" } }
                        button { class: "destructif", disabled: occupe || rien_de_coche,
                            onclick: move |_| { spawn_forever(faire_de_la_place(page)); },
                            Icone { nom: "corbeille", taille: 13 }
                            if rien_de_coche { " Libérer" } else { " Libérer {selection}" }
                        }
                    }
                }
            }
        }
    }
}

/// Un dossier ou un fichier : nom, emplacement, taille, « Afficher » pour le voir dans l'Explorateur, et « Supprimer »
/// si l'élément peut l'être (tout, sauf ce qui casserait Windows ou le profil).
#[component]
fn LigneElement(element: ElementDisque, categorie: Option<&'static str>) -> Element {
    let page = use_context::<Page>();
    let etat = page.etat;
    let peut_supprimer = stockage::supprimable(element.chemin.as_deref(), &page.lieux.read());
    let occupe = *etat.stockage_occupe.read();
    let dossier = element.dossier;
    let (chemin_a, chemin_s) = (element.chemin.clone(), element.chemin.clone());
    let nom_accessible = element.chemin.as_deref().map_or(String::new(), |c| format!("Supprimer {}", systeme::nom_fichier(c)));
    rsx! {
        div { class: "ligne ligne-element",
            Icone { nom: if dossier { "dossier" } else { "fichier" }, taille: 16, classe: "discret" }
            div { class: "textes",
                TexteCoupe { texte: element.nom.clone(), classe: "t-fort" }
                if let Some(chemin) = element.chemin.clone() {
                    TexteCoupe { texte: chemin, classe: "discret t-legende" }
                }
            }
            if let Some(cle) = categorie {
                span { class: "etiquette c-{teinte_categorie(cle)}",
                    span { class: "point-couleur", "●" }
                    "\u{a0}\u{a0}{stockage::nom_categorie(cle)}"
                }
            }
            span { class: "taille t-chiffres", "{taille_lisible(element.taille)}" }
            if let Some(chemin) = chemin_a {
                button { class: "lien", onclick: move |_| montrer(etat, &chemin, dossier),
                    Icone { nom: "ouvrir", taille: 12 }
                    " Afficher"
                }
            }
            if let (true, Some(chemin)) = (peut_supprimer, chemin_s) {
                button { class: "supprimer", disabled: occupe, "aria-label": "{nom_accessible}",
                    onclick: move |_| { spawn_forever(supprimer(page, chemin.clone(), dossier)); },
                    Icone { nom: "corbeille", taille: 12 }
                    " Supprimer"
                }
            }
        }
    }
}

/// Une catégorie : tuile, nom, explication, taille et part du disque ; un clic déplie ce qu'elle contient.
#[component]
fn LigneCategorie(categorie: Categorie, utilise: i64) -> Element {
    let page = use_context::<Page>();
    let etat = page.etat;
    let mut ouvert = use_signal(|| false);
    let est_ouvert = ouvert();
    let teinte = teinte_categorie(categorie.cle);
    let lieux: Vec<String> = categorie.surtout_dans.iter().map(|d| format!("{} ({})", d.nom, taille_lisible(d.taille))).collect();
    let ratio = if utilise != 0 { categorie.taille as f64 / utilise as f64 } else { 0.0 };
    let liste_lieux = lieux.join(", ");
    let nom_accessible = format!("{} : {}", categorie.nom, taille_lisible(categorie.taille));
    rsx! {
        div { class: "ligne depliable", tabindex: "0", role: "button", "aria-expanded": "{est_ouvert}", "aria-label": "{nom_accessible}",
            onclick: move |_| ouvert.toggle(),
            onkeydown: move |e: KeyboardEvent| {
                if matches!(e.key(), Key::Enter) || e.key() == Key::Character(" ".to_string()) {
                    ouvert.toggle();
                }
            },
            div { class: "entete",
                Tuile { nom: categorie.cle, teinte, taille: 34 }
                div { class: "textes-categorie",
                    span { class: "t-fort", "{categorie.nom}" }
                    span { class: "secondaire t-legende", "{categorie.description}" }
                    BarreScore { ratio, couleur: "var(--teinte-{teinte})" }
                }
                div { class: "colonne-chiffres",
                    span { class: "t-chiffres", "{taille_lisible(categorie.taille)}" }
                    span { class: "discret t-legende", "{part_lisible(categorie.taille, utilise)}" }
                }
                Icone { nom: if est_ouvert { "replier" } else { "deplier" }, taille: 12, classe: "chevron" }
            }
            div { class: if est_ouvert { "detail ouvert" } else { "detail" },
                div { class: "interieur", style: "padding-left:42px", onclick: move |e: MouseEvent| e.stop_propagation(),
                    onkeydown: move |e: KeyboardEvent| e.stop_propagation(),
                    if est_ouvert || !categorie.elements.is_empty() {
                        for element in categorie.elements.iter().take(NB_PAR_CATEGORIE).cloned() {
                            LigneElement { key: "{element.nom}-{element.chemin:?}", element, categorie: None }
                        }
                    }
                    if categorie.elements.is_empty() {
                        span { class: "secondaire", "Rien à montrer ici." }
                    }
                    if !lieux.is_empty() {
                        div { class: "surtout", "Surtout dans : {liste_lieux}" }
                    }
                    if let Some((libelle, cible)) = categorie.lien.clone() {
                        button { class: "lien", style: "align-self:flex-start", onclick: move |_| etat.ouvrir(&cible),
                            Icone { nom: "ouvrir", taille: 12 }
                            " {libelle}"
                        }
                    }
                }
            }
        }
    }
}

/// Un groupe de doublons : ce qui est en double, combien de fois, la place en trop ; un clic montre où.
#[component]
fn LigneDoublon(groupe: Groupe) -> Element {
    let page = use_context::<Page>();
    let mut ouvert = use_signal(|| false);
    let est_ouvert = ouvert();
    let nature = if groupe.dossier { "dossiers identiques" } else { "exemplaires" };
    let nombre = groupe.copies.len();
    let lieux = page.lieux.read().clone();
    let nom_accessible = format!("{} : {nombre} {nature}", groupe.nom);
    rsx! {
        div { class: "ligne depliable", tabindex: "0", role: "button", "aria-expanded": "{est_ouvert}", "aria-label": "{nom_accessible}",
            onclick: move |_| ouvert.toggle(),
            onkeydown: move |e: KeyboardEvent| {
                if matches!(e.key(), Key::Enter) || e.key() == Key::Character(" ".to_string()) {
                    ouvert.toggle();
                }
            },
            div { class: "entete",
                Icone { nom: if groupe.dossier { "dossier" } else { "fichier" }, taille: 16, classe: "discret" }
                div { class: "textes-categorie",
                    TexteCoupe { texte: groupe.nom.clone(), classe: "t-fort" }
                    span { class: "secondaire t-legende", "{nombre} {nature} de {taille_lisible(groupe.taille)}" }
                }
                div { class: "colonne-chiffres",
                    span { class: "t-chiffres", "{taille_lisible(groupe.en_trop)}" }
                    span { class: "discret t-legende", "en trop" }
                }
                Icone { nom: if est_ouvert { "replier" } else { "deplier" }, taille: 12, classe: "chevron" }
            }
            div { class: if est_ouvert { "detail ouvert" } else { "detail" },
                div { class: "interieur", style: "padding-left:16px", onclick: move |e: MouseEvent| e.stop_propagation(),
                    onkeydown: move |e: KeyboardEvent| e.stop_propagation(),
                    for copie in groupe.copies.iter().cloned() {
                        LigneElement { key: "{copie}", categorie: None, element: ElementDisque {
                            nom: format!("Dans {}", stockage::nom_element(dossier_parent(&copie), &lieux)),
                            taille: groupe.taille, dossier: groupe.dossier, chemin: Some(copie) } }
                    }
                }
            }
        }
    }
}

#[component]
pub fn PageStockage() -> Element {
    let etat = use_context::<Etat>();
    let mut disques = use_signal(Vec::new);
    use_hook(move || {
        spawn(async move {
            if let Some(lus) = en_fond(disque::lister_disques).await {
                disques.set(lus);
            }
        });
    });
    let page = use_context_provider(|| Page {
        lieux: Signal::new(Lieux::reels()),
        resultat: Signal::new(None),
        doublons: Signal::new(None),
        racine: Signal::new(stockage::disque_systeme()),
        espace: Signal::new(None),
        info: Signal::new(None),
        progression: Signal::new(None),
        arret: Signal::new(None),
        arret_demande: Signal::new(false),
        doublons_en_cours: Signal::new(false),
        progression_doublons: Signal::new(0.0),
        info_doublons: Signal::new(None),
        menage: Signal::new(None),
        menage_coches: Signal::new(HashSet::new()),
        menage_en_cours: Signal::new(None),
        animer: Signal::new(0),
        etat,
    });
    let mut racine = page.racine;
    let mut espace_lu = page.espace;
    // À l'ouverture et à chaque changement de disque : son remplissage, lu tout de suite mais hors de l'interface.
    use_effect(move || {
        let disque_choisi = racine();
        spawn(async move {
            let cible = disque_choisi.clone();
            let lu = en_fond(move || systeme::espace_disque(&cible).map_err(|erreur| erreur.to_string())).await;
            if *racine.peek() != disque_choisi {
                return; // un autre disque a été choisi entre-temps : sa lecture à lui décide
            }
            match lu {
                Some(Ok(espace)) => espace_lu.set(Some(espace)),
                Some(Err(erreur)) => journal::erreur("ui.stockage", &format!("Disque {disque_choisi} illisible : {erreur}")),
                None => {}
            }
        });
    });
    let mut lu_resultat = page.resultat;
    let mut lu_doublons = page.doublons;
    let mut info = page.info;
    let resultat = page.resultat.read().clone();
    let racine_actuelle = racine.read().clone();
    let occupe = *etat.stockage_occupe.read();
    let en_analyse = page.progression.read().is_some();
    let doublons_en_cours = *page.doublons_en_cours.read();
    let arret_demande = *page.arret_demande.read();
    let numero_animation = *page.animer.read();

    // En-tête : espace utilisé du disque, avec un mot et une couleur selon son remplissage.
    let espace = match &resultat {
        Some((r, _)) => Some(Espace { total: r.total, utilise: r.utilise, libre: r.libre }),
        None => *page.espace.read(),
    };
    let (utilise, total, libre) = espace.map_or((0, 0, 0), |e| (e.utilise, e.total, e.libre));
    let pourcentage = if total != 0 { 100.0 * utilise as f64 / total as f64 } else { 0.0 };
    let niveau = niveau_remplissage(pourcentage);
    let parts = resultat.as_ref().map(|(r, _)| parts_du_disque(r)).unwrap_or_default();

    let texte_info = match (&*info.read(), &resultat) {
        (Some(message), _) => message.clone(),
        (None, Some((r, date))) => (format!("Analyse du {} : {} fichiers parcourus en {:.0} s.", date.format("%d/%m/%Y à %H:%M"),
                                            chiffres_groupes(r.fichiers), r.duree), false),
        (None, None) => ("Lance l'analyse pour voir ce qui prend de la place. Elle lit les dossiers sans rien changer et peut prendre une ou deux minutes.".to_string(), false),
    };
    let bouton_analyse = if en_analyse { if arret_demande { "  Arrêt en cours…" } else { "  Arrêter l'analyse" } }
                         else if resultat.is_some() { "  Relancer l'analyse" } else { "  Analyser le stockage" };
    let bouton_analyse_inactif = (occupe && !en_analyse) || (en_analyse && arret_demande);

    // Ce qui prend le plus de place, toutes catégories confondues (sauf Système : rien à y faire).
    let plus_gros: Vec<(ElementDisque, &'static str)> = resultat.as_ref().map(|(r, _)| {
        let mut elements: Vec<(ElementDisque, &'static str)> = r.categories.iter().filter(|c| c.cle != "systeme")
            .flat_map(|c| c.elements.iter().map(|e| (e.clone(), c.cle))).collect();
        elements.sort_by_key(|(e, _)| std::cmp::Reverse(e.taille));
        elements.truncate(NB_PLUS_GROS);
        elements
    }).unwrap_or_default();
    // Les catégories vides ne sont pas montrées : une ligne « 0 octets » n'apprend rien.
    let categories: Vec<Categorie> = resultat.as_ref().map(|(r, _)| {
        let mut montrees: Vec<Categorie> = r.categories.iter().filter(|c| c.taille != 0).cloned().collect();
        montrees.sort_by_key(|c| std::cmp::Reverse(c.taille));
        montrees
    }).unwrap_or_default();
    let doublons_lus = page.doublons.read().clone();
    let bouton_doublons = if doublons_en_cours { if arret_demande { " Arrêt en cours…" } else { " Arrêter la recherche" } }
                          else if doublons_lus.is_some() { " Relancer la recherche" } else { " Chercher les doublons" };
    let info_doublons = page.info_doublons.read().clone();
    let disques_lus = disques.read().clone();

    rsx! {
        div { class: "page",
            div { class: "lueur", div { class: "teinte teinte-neutre active immediate" } }
            div { class: "grain" }
            div { class: "bande" }
            div { class: "colonne",
                div { class: "verre r-26 heros-page",
                    div { class: "haut",
                        if espace.is_some() {
                            Pastille { texte: mot_remplissage(niveau), niveau }
                        } else {
                            Pastille { texte: "Lecture du disque…", niveau: "gris" }
                        }
                        if disques_lus.len() >= 2 {
                            div { class: "segmente", role: "tablist", "aria-label": "Disque à analyser",
                                for d in disques_lus.iter().cloned() {
                                    button { key: "{d.disque}", disabled: occupe,
                                        class: if systeme::normcase(&d.disque) == systeme::normcase(&racine_actuelle) { "segment actif" } else { "segment" },
                                        onclick: move |_| {
                                            espace_lu.set(None);
                                            racine.set(d.disque.clone());
                                            lu_resultat.set(None);
                                            lu_doublons.set(None);
                                            info.set(None);
                                        },
                                        "Disque {d.disque.trim_end_matches(SEPARATEUR)}"
                                    }
                                }
                            }
                        }
                    }
                    div { class: "chiffres",
                        if espace.is_some() {
                            span { class: "t-grand", "{taille_lisible(utilise)} utilisés" }
                            span { class: "secondaire", "sur {taille_lisible(total)} · {taille_lisible(libre)} libres · {pourcentage:.0} % utilisés" }
                        } else {
                            span { class: "t-grand", "–" }
                        }
                    }
                    // Une liste d'un seul élément : sa clé change à chaque analyse, et la barre se dévoile de nouveau.
                    for numero in [numero_animation] {
                        div { key: "{numero}", class: "barre-disque anime",
                            if parts.is_empty() {
                                div { style: "width:{pourcentage}%;background:var(--vif-{niveau})" }
                            } else {
                                for (nom, teinte, taille) in parts.iter().copied() {
                                    div { key: "{nom}", style: "width:{100.0 * taille as f64 / total.max(1) as f64}%;background-color:var(--teinte-{teinte})" }
                                }
                            }
                        }
                    }
                    if !parts.is_empty() {
                        div { class: "legende",
                            for (nom, teinte, taille) in parts.iter().copied() {
                                span { key: "{nom}", class: "c-{teinte}", span { class: "puce" } "{nom} " b { "{taille_lisible(taille)}" } }
                            }
                            span { span { class: "puce libre" } "Libre " b { "{taille_lisible(libre)}" } }
                        }
                    }
                    div { class: if texte_info.1 { "erreur" } else { "secondaire" }, "{texte_info.0}" }
                    button { class: "principal", disabled: bouton_analyse_inactif, onclick: move |_| lancer(page),
                        Icone { nom: "analyser", taille: 15 }
                        "{bouton_analyse}"
                    }
                    if let Some(part) = *page.progression.read() {
                        Progression { valeur: part }
                    }
                }
                div { class: "titre-section t-section", "Faire de la place" }
                CarteMenage {}
                if resultat.is_some() {
                    if !plus_gros.is_empty() {
                        div { class: "titre-section t-section", "Ce qui prend le plus de place" }
                        div { class: "verre liste",
                            for (element, cle) in plus_gros {
                                LigneElement { key: "{element.chemin:?}-{element.nom}", element, categorie: Some(cle) }
                            }
                        }
                    }
                    div { class: "titre-section t-section", "En double" }
                    div { class: "verre bloc-doublons",
                        match &doublons_lus {
                            None => rsx! { div { class: "secondaire", "{TEXTE_DOUBLONS}" } },
                            Some(trouves) if trouves.nombre == 0 => rsx! { div { class: "t-carte", "Aucun doublon d'au moins 1 Mo dans tes fichiers personnels." } },
                            Some(trouves) => rsx! {
                                div { class: "t-carte", "{trouves.nombre} {mot_groupes(trouves.nombre)} en double : jusqu'à {taille_lisible(trouves.en_trop)} à récupérer" }
                                div { class: "secondaire",
                                    "En gardant un seul exemplaire de chacun. Clique sur un groupe pour voir où sont les copies : « Supprimer » en efface une définitivement, après confirmation."
                                    if trouves.nombre > trouves.groupes.len() { " Les {trouves.groupes.len()} qui prennent le plus de place sont montrés." }
                                }
                                div {
                                    for groupe in trouves.groupes.iter().cloned() {
                                        LigneDoublon { key: "{groupe.copies:?}", groupe }
                                    }
                                }
                            },
                        }
                        if let Some((message, en_erreur)) = info_doublons {
                            div { class: if en_erreur { "erreur" } else { "secondaire" }, "{message}" }
                        }
                        if doublons_en_cours {
                            Progression { valeur: *page.progression_doublons.read() }
                        }
                        button { class: "secondaire", disabled: (occupe && !doublons_en_cours) || (doublons_en_cours && arret_demande),
                            onclick: move |_| chercher_doublons(page),
                            Icone { nom: "copier", taille: 14 }
                            "{bouton_doublons}"
                        }
                    }
                    div { class: "titre-section t-section", "Par catégorie" }
                    div { class: "verre liste",
                        for categorie in categories {
                            LigneCategorie { key: "{categorie.cle}", categorie, utilise }
                        }
                    }
                }
                div { class: "verre sans-ombre aide",
                    div { class: "secondaire", "{TEXTE_AIDE}" }
                    button { class: "lien", onclick: move |_| etat.ouvrir(stockage::LIEN_STOCKAGE.1),
                        Icone { nom: "ouvrir", taille: 12 }
                        " {stockage::LIEN_STOCKAGE.0}"
                    }
                }
                PiedDePage {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nombres_et_parts() {
        assert_eq!(chiffres_groupes(584684), "584\u{202f}684");
        assert_eq!(part_lisible(5, 1000), "moins de 1 %");
        assert_eq!(part_lisible(250, 1000), "25 %");
        assert_eq!(part_lisible(0, 0), "0 %");
    }

    #[test]
    fn remplissage() {
        assert_eq!(niveau_remplissage(50.0), "vert");
        assert_eq!(niveau_remplissage(70.0), "orange");
        assert_eq!(niveau_remplissage(89.9), "orange");
        assert_eq!(niveau_remplissage(90.0), "rouge");
    }

    #[test]
    fn toutes_les_categories_ont_leur_teinte() {
        for (cle, _, _) in stockage::CATEGORIES {
            assert!(GROUPES.iter().any(|(_, _, cles)| cles.contains(&cle)), "{cle}");
        }
    }

    #[test]
    fn confirmation_de_suppression() {
        let (titre, texte, details) = textes_suppression(r"C:\Jeux\Mon jeu", true, 2048, 3, Some("jeux"));
        assert_eq!(titre, "Supprimer « Mon jeu » ?");
        assert!(texte.starts_with("Le dossier et tout son contenu (3 fichiers, 2,0 Ko) sera supprimé définitivement"));
        assert!(details.starts_with(r"Emplacement : C:\Jeux") && details.contains("mieux vaut le désinstaller"));
        let (_, texte, details) = textes_suppression(r"C:\Temp\film.mkv", false, 1024, 1, None);
        assert!(texte.starts_with("Le fichier (1,0 Ko) sera supprimé"));
        assert!(!details.contains("désinstaller"));
    }

    fn poste(choix: Choix, nom: &str, taille: i64, coche: bool) -> Poste {
        Poste { choix, nom: nom.to_string(), explication: "", taille, fichiers: 1, chemins: Vec::new(), coche }
    }

    #[test]
    fn confirmation_du_menage() {
        let go = 1024_i64.pow(3);
        let cache = |nom: &str| poste(Choix::Compilation(format!(r"C:\Dev\{nom}\target")), &format!("{nom} › target"), go, false);
        let postes = [poste(Choix::Temporaires, "Fichiers temporaires", 3 * go, true),
                      poste(Choix::Graphique, "Cache des cartes graphiques", 16 * go, true),
                      cache("appli"), cache("outil"), poste(Choix::Corbeille, "Corbeille", go / 2, false)];
        let (titre, texte, details) = textes_menage(&postes);
        assert_eq!(titre, "Libérer 21,5 Go ?");
        assert_eq!(texte.lines().collect::<Vec<_>>(),
                   ["• Fichiers temporaires (3,0 Go)", "• Cache des cartes graphiques (16,0 Go)",
                    r"• appli › target (1,0 Go) : C:\Dev\appli\target", r"• outil › target (1,0 Go) : C:\Dev\outil\target",
                    "• Corbeille (512,0 Mo)"]);
        assert!(details.starts_with("Suppression définitive, sans passer par la Corbeille. Les fichiers en cours d'utilisation sont laissés.\n\n"));
        // Un avertissement par sorte de poste coché : un seul pour les deux dossiers de compilation.
        assert_eq!(details.matches("prochaine compilation").count(), 1);
        assert!(details.contains("ne pourra plus être récupéré") && !details.contains("Navigateur"));
        // Rien de particulier à dire : la précision s'arrête à la règle commune.
        assert!(!textes_menage(&postes[..2]).2.contains('\n'));
    }

    #[test]
    fn annonces_du_menage() {
        let fait = |libere: i64, reste: i64| Libere { choix: Choix::Temporaires, libere, reste };
        let go = 1024_i64.pow(3);
        assert_eq!(annonce_menage(&[fait(20 * go, 0), fait(go, 0)]), ("21,0 Go libérés.".to_string(), "valide"));
        assert_eq!(annonce_menage(&[fait(20 * go, 0), fait(0, 2048)]),
                   ("20,0 Go libérés. 2,0 Ko n'ont pas pu partir : des fichiers sont en cours d'utilisation.".to_string(), "valide"));
        assert_eq!(annonce_menage(&[fait(0, 2048)]).1, "erreur");
        assert_eq!(annonce_menage(&[]).1, "info");
    }

    #[test]
    fn cases_gardees_apres_une_nouvelle_recherche() {
        let cache = Choix::Compilation(r"C:\Dev\appli\target".to_string());
        let anciens = [poste(Choix::Temporaires, "", 1, true), poste(Choix::Plantages, "", 1, true), poste(cache.clone(), "", 1, false)];
        // Première recherche : les réglages d'avance.
        assert_eq!(coches_apres(&anciens, None, &HashSet::new()), HashSet::from([Choix::Temporaires, Choix::Plantages]));
        // L'utilisateur décoche les plantages et coche le dossier de compilation ; la Corbeille apparaît ensuite.
        let choisis = HashSet::from([Choix::Temporaires, cache.clone()]);
        let nouveaux = [poste(Choix::Plantages, "", 1, true), poste(Choix::Graphique, "", 1, true), poste(cache.clone(), "", 1, false),
                        poste(Choix::Corbeille, "", 1, false)];
        assert_eq!(coches_apres(&nouveaux, Some(&anciens), &choisis), HashSet::from([Choix::Graphique, cache]));
    }
}
