//! Page Stockage : ce qui prend de la place sur un disque, classé en 12 catégories, et les doublons.
//!
//! Les boutons « Afficher » ouvrent seulement l'Explorateur. Seule action qui modifie le PC : « Supprimer »,
//! sur un fichier ou un dossier de l'analyse, le supprime définitivement après confirmation (jamais ce qui
//! casserait Windows ou le profil, voir stockage::supprimable).

use std::collections::HashMap;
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
const TEXTE_AIDE: &str = "Pour faire de la place sans risque, commence par les fichiers temporaires et la Corbeille, \
                          puis trie Téléchargements. Pour enlever un jeu ou un logiciel, désinstalle-le depuis les \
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
    if !etat.demander(feuille).await {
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
}
