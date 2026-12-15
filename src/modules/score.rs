//! Calcul du score /100 et des conseils à partir des résultats des modules (calcul v4).
//!
//! Lecture seule : on ne fait que lire les résultats déjà collectés.

use std::path::Path;

use crate::config;
use crate::modules::disque::{Disque, GrosDossier, InfoDisque, taille_lisible};
use crate::modules::redemarrage::{Redemarrage, duree_lisible};
use crate::modules::ressources::Ressources;
use crate::modules::{alimentation, batterie::Batterie, fichiers::Fichiers, jeux, pilotes, EtatBatterie, Modules};
use crate::systeme;

/// Dossiers personnels qu'on peut conseiller de trier (noms affichés en français).
/// AppData et les dossiers techniques sont exclus : y faire le ménage à la main est risqué.
pub const DOSSIERS_A_TRIER: [(&str, &str); 6] = [("downloads", "Téléchargements"), ("desktop", "Bureau"),
                                                 ("documents", "Documents"), ("videos", "Vidéos"),
                                                 ("pictures", "Images"), ("music", "Musique")];

const IMPACT_MIN: f64 = 1.0; // un conseil qui ferait regagner moins d'un point n'est pas affiché

/// Bouton « Ouvrir » d'un conseil : (texte du bouton, cible). La cible s'ouvre comme un double-clic
/// (page des Paramètres, dossier ou outil de Windows) : elle montre où agir, sans rien modifier.
pub type Lien = Option<(String, String)>;

fn lien(texte: &str, cible: &str) -> Lien {
    Some((texte.to_string(), cible.to_string()))
}

const PARAMETRES: &str = "Ouvrir les Paramètres";

pub fn lien_demarrage() -> Lien { lien(PARAMETRES, "ms-settings:startupapps") }
pub fn lien_stockage() -> Lien { lien(PARAMETRES, "ms-settings:storagesense") }
pub fn lien_alimentation() -> Lien { lien(PARAMETRES, "ms-settings:powersleep") }
pub fn lien_options_alimentation() -> Lien { lien("Ouvrir les options d'alimentation", "powercfg.cpl") }
pub fn lien_gestionnaire() -> Lien { lien("Ouvrir le Gestionnaire des tâches", "taskmgr.exe") }
pub fn lien_mises_a_jour() -> Lien { lien("Ouvrir Windows Update", "ms-settings:windowsupdate") }
pub fn lien_ecran() -> Lien { lien(PARAMETRES, "ms-settings:display-advanced") }
pub fn lien_mode_jeu() -> Lien { lien(PARAMETRES, "ms-settings:gaming-gamemode") }
/// Seul bouton de conseil qui agit : il lance la mise à jour des pilotes, après confirmation (voir ui/bilan.rs).
pub const ACTION_PILOTES: &str = "bilan:mettre-a-jour-pilotes";
pub fn lien_pilotes() -> Lien { lien("Mettre à jour les pilotes", ACTION_PILOTES) }
/// Mène à la carte « Faire de la place » de l'onglet Stockage (voir ui/bilan.rs) : il n'efface rien lui-même.
pub const ACTION_MENAGE: &str = "bilan:faire-de-la-place";
pub fn lien_menage() -> Lien { lien("Faire de la place", ACTION_MENAGE) }

/// Application de chaque fabricant qui met à jour le pilote de la carte graphique.
fn appli_pilotes(fabricant: &str) -> &'static str {
    match fabricant {
        "NVIDIA" => "NVIDIA App",
        "AMD" => "AMD Software: Adrenalin Edition",
        _ => "Intel Driver & Support Assistant",
    }
}

/// Un conseil : (points qu'il peut faire regagner, texte, lien).
pub type Conseil = (f64, String, Lien);

/// 1 jusqu'au seuil `ok`, puis baisse régulière jusqu'à 0 au seuil `zero`.
pub fn lineaire(valeur: f64, ok: f64, zero: f64) -> f64 {
    if valeur <= ok {
        1.0
    } else if valeur >= zero {
        0.0
    } else {
        (zero - valeur) / (zero - ok)
    }
}

/// Renvoie le disque où Windows est installé (C: en général), ou None.
pub fn disque_systeme(disques: &[InfoDisque]) -> Option<&InfoDisque> {
    let lecteur = systeme::lecteur_systeme();
    disques.iter().find(|d| d.disque.to_uppercase().starts_with(&lecteur))
}

// --- Santé de chaque module, de 0 (mauvais) à 1 (parfait) ---

fn sante_demarrage(nb_programmes: usize) -> f64 {
    lineaire(nb_programmes as f64, config::DEMARRAGE_NB_OK, config::DEMARRAGE_NB_ZERO)
}

fn sante_disque(disque: &Disque) -> f64 {
    // Disque système introuvable : on ne peut pas juger, on ne pénalise pas.
    disque_systeme(&disque.disques)
        .map_or(1.0, |systeme| lineaire(systeme.pourcentage, config::DISQUE_SEUIL_OK, config::DISQUE_SEUIL_ZERO))
}

fn sante_ram(ressources: &Ressources) -> f64 {
    lineaire(ressources.ram.pourcentage, config::RAM_SEUIL_OK, config::RAM_SEUIL_ZERO)
}

fn sante_cpu(ressources: &Ressources) -> f64 {
    lineaire(ressources.cpu, config::CPU_SEUIL_OK, config::CPU_SEUIL_ZERO)
}

fn sante_ressources(ressources: &Ressources) -> f64 {
    (sante_ram(ressources) + sante_cpu(ressources)) / 2.0
}

fn sante_redemarrage(redemarrage: &Redemarrage) -> f64 {
    let sante = lineaire(redemarrage.jours, config::REDEMARRAGE_JOURS_OK, config::REDEMARRAGE_JOURS_ZERO);
    if redemarrage.en_attente { sante.min(config::REDEMARRAGE_EN_ATTENTE_MAX) } else { sante }
}

fn sante_batterie(sante: f64) -> f64 {
    lineaire((1.0 - sante) * 100.0, config::BATTERIE_USURE_OK, config::BATTERIE_USURE_ZERO)
}

// --- Textes des conseils ---

fn conseil_demarrage(nb_programmes: usize) -> String {
    format!("{nb_programmes} programmes se lancent en même temps que Windows : c'est beaucoup, \
             et ça ralentit l'allumage du PC. Dans Paramètres > Applications > Démarrage, \
             tu peux couper ceux dont tu n'as pas besoin dès l'allumage. \
             Attention : certains sont utiles (antivirus, pilotes de la carte graphique, du son, \
             de la souris ou du clavier). En cas de doute, laisse-les.")
}

fn conseil_disque(disque: &InfoDisque) -> String {
    let effet = if disque.pourcentage >= config::DISQUE_PRESQUE_PLEIN {
        "Un disque presque plein ralentit Windows."
    } else {
        "Plus il se remplit, plus Windows ralentit : mieux vaut garder de la marge."
    };
    format!("Ton disque {} est plein à {:.0} % (il reste {}). {effet} L'onglet Stockage montre ce qui prend le plus de \
             place, et sa carte « Faire de la place » libère d'un seul geste ce qui se refabrique tout seul.",
            disque.disque.trim_end_matches('\\'), disque.pourcentage, taille_lisible(disque.libre))
}

/// Conseille de trier le plus gros dossier personnel, s'il dépasse le seuil (avec un lien pour l'ouvrir).
fn conseil_dossier(dossiers: &[GrosDossier]) -> Option<(String, Lien)> {
    for dossier in dossiers {
        // Déjà triés du plus gros au plus petit.
        let cle = systeme::nom_fichier(&dossier.chemin).to_lowercase();
        let nom = DOSSIERS_A_TRIER.iter().find(|(anglais, _)| *anglais == cle).map(|(_, francais)| *francais);
        if let Some(nom) = nom
            && dossier.taille >= config::GROS_DOSSIER_SEUIL
        {
            return Some((format!("Ton dossier « {nom} » occupe {}. Trie-le : il contient souvent de vieux fichiers \
                                  oubliés. Pense à sauvegarder ce que tu veux garder avant d'effacer quoi que ce soit.",
                                 taille_lisible(dossier.taille)),
                         lien("Ouvrir le dossier", &dossier.chemin)));
        }
    }
    None
}

fn conseil_ram(ressources: &Ressources) -> String {
    let noms: Vec<String> = ressources.processus.iter().take(3).map(|p| {
        let nom = Path::new(&p.nom).file_stem().map_or_else(|| p.nom.clone(), |tige| tige.to_string_lossy().into_owned());
        format!("{nom} ({})", taille_lisible(p.octets))
    }).collect();
    let gros = if noms.is_empty() { String::new() }
               else { format!("Ceux qui en prennent le plus en ce moment : {}. ", noms.join(", ")) };
    format!("La mémoire vive est utilisée à {:.0} % : quand elle est pleine, tout ralentit. {gros}\
             Fermer les programmes et les onglets dont tu ne te sers pas libère de la mémoire. \
             Attention : certains doivent rester ouverts (antivirus, programmes de Windows). \
             En cas de doute, laisse-les. Si c'est toujours le cas, ajouter de la mémoire au PC peut aider.",
            ressources.ram.pourcentage)
}

fn conseil_cpu(cpu: f64) -> String {
    format!("Le processeur était occupé à {cpu:.0} % pendant la mesure : un programme travaille peut-être \
             en arrière-plan. Le Gestionnaire des tâches (Ctrl + Maj + Échap) montre lequel. \
             Une mise à jour de Windows ou une analyse de l'antivirus, c'est normal : laisse-les finir.")
}

fn conseil_redemarrage(redemarrage: &Redemarrage) -> String {
    let mut raisons = Vec::new();
    if redemarrage.en_attente {
        raisons.push("Une mise à jour de Windows attend un redémarrage pour s'installer.".to_string());
    }
    if redemarrage.jours > config::REDEMARRAGE_JOURS_OK {
        raisons.push(format!("Ton PC n'a pas redémarré depuis {} : avec le temps, Windows s'encombre et ralentit.",
                             duree_lisible(redemarrage.jours)));
    }
    format!("{} Enregistre ton travail, puis choisis Démarrer > Marche/Arrêt > Redémarrer. « Arrêter » ne suffit pas : \
             avec le démarrage rapide, Windows ne repart pas vraiment de zéro.", raisons.join(" "))
}

fn conseil_fichiers(fichiers: &Fichiers) -> String {
    let caches: i64 = fichiers.navigateurs.iter().map(|(_, taille)| taille).sum();
    let mut morceaux = Vec::new();
    if fichiers.corbeille != 0 {
        morceaux.push(format!("la Corbeille contient {}", taille_lisible(fichiers.corbeille)));
    }
    morceaux.push(format!("les fichiers temporaires occupent {}", taille_lisible(fichiers.temporaires)));
    if caches != 0 {
        morceaux.push(format!("le cache des navigateurs {}", taille_lisible(caches)));
    }
    if fichiers.ancien_windows != 0 {
        morceaux.push(format!("l'ancienne version de Windows environ {}", taille_lisible(fichiers.ancien_windows)));
    }
    let (dernier, autres) = morceaux.split_last().expect("au moins les fichiers temporaires");
    let debut = if autres.is_empty() { dernier.clone() } else { format!("{} et {dernier}", autres.join(", ")) };
    let mut lettres = debut.chars();
    let premiere = lettres.next().map(|c| c.to_uppercase().to_string()).unwrap_or_default();
    let mut texte = format!("{premiere}{} : c'est de la place facile à récupérer sur un disque bien rempli. \
                             Ouvre la Corbeille pour vérifier qu'elle ne contient rien d'important, puis fais un clic droit \
                             dessus > Vider la Corbeille (c'est définitif). Pour les fichiers temporaires : \
                             Paramètres > Système > Stockage > Fichiers temporaires.", lettres.as_str());
    if fichiers.ancien_windows != 0 {
        texte += " L'ancienne version de Windows, gardée après une grosse mise à jour, se supprime au même endroit \
                  (« Installation(s) précédente(s) de Windows ») : tu ne pourras plus revenir en arrière, et \
                  Windows l'efface normalement de lui-même au bout de 10 jours.";
    }
    if caches != 0 {
        texte += " Pour le cache : dans chaque navigateur, « Effacer les données de navigation », en ne cochant que \
                  « Images et fichiers en cache » (tu restes connecté à tes sites, et le cache se reconstitue \
                  peu à peu).";
    }
    texte
}

/// Conseil (et lien) si Windows bride le PC pour économiser l'énergie, sinon None.
fn conseil_alimentation(resultat: &alimentation::Alimentation) -> Option<(String, Lien)> {
    if resultat.mode == Some(alimentation::ECONOMISEUR) {
        return Some(("L'économiseur d'énergie est activé : Windows ralentit le PC pour consommer moins. \
                      C'est utile sur batterie, loin d'une prise. Quand tu as besoin de vitesse, coupe-le dans \
                      Paramètres > Système > Alimentation et batterie (« Alimentation » sur un PC fixe) \
                      > Économiseur d'énergie.".to_string(), lien_alimentation()));
    }
    if resultat.plan_economies {
        return Some(("Le PC utilise le mode de gestion « Économies d'énergie » : Windows bride le processeur \
                      pour consommer moins. Pour retrouver de la vitesse, tape « mode de gestion de l'alimentation » \
                      dans le menu Démarrer et choisis « Utilisation normale ».".to_string(),
                     lien_options_alimentation()));
    }
    if resultat.mode == Some(alimentation::EFFICACITE) {
        return Some(("Le mode d'alimentation est réglé sur « Meilleure efficacité énergétique » : Windows bride \
                      le PC pour consommer moins. Pour plus de vitesse, choisis « Équilibré » dans Paramètres > \
                      Système > Alimentation et batterie (« Alimentation » sur un PC fixe) > Mode d'alimentation."
                         .to_string(), lien_alimentation()));
    }
    None
}

fn conseil_ecran(ecran: &jeux::Ecran, nom: &str, sur_batterie: bool) -> String {
    let batterie = if sur_batterie {
        " Sur batterie, une fréquence plus basse économise de l'énergie : ce réglage compte surtout quand le PC est branché."
    } else {
        ""
    };
    format!("{nom} affiche {} images par seconde (Hz), alors qu'il peut aller jusqu'à {} Hz : la souris, le défilement et \
             les jeux seraient bien plus fluides. Choisis la fréquence la plus haute dans Paramètres > Système > Écran > \
             Paramètres d'affichage avancés.{batterie}", ecran.frequence, ecran.maximum)
}

fn conseil_pilote(carte: &jeux::Carte) -> String {
    let mois = carte.age.unwrap_or(0).div_euclid(30);
    let depuis = if mois >= 24 { format!("plus de {} ans", mois / 12) } else { format!("{mois} mois") };
    let date = carte.date.map_or(String::new(), |date| date.format("%d/%m/%Y").to_string());
    format!("Le pilote de ta carte graphique ({}) date du {date}, il y a {depuis}. Les pilotes récents corrigent des bugs \
             et rendent les jeux récents plus fluides. Mets-le à jour avec l'application du fabricant ({}) ; sur un PC \
             portable, le site de la marque du PC propose aussi le bon pilote.", carte.nom, appli_pilotes(&carte.fabricant))
}

pub fn conseil_pilotes(resultat: &pilotes::Pilotes) -> String {
    let nvidia = resultat.nvidia.as_ref();
    let a_installer = pilotes::nvidia_a_installer(nvidia);
    let mises_a_jour = resultat.mises_a_jour.as_deref().unwrap_or(&[]);
    let mut phrases = Vec::new();
    if a_installer {
        let carte = nvidia.expect("vérifié");
        phrases.push(format!("Une nouvelle version du pilote de ta carte graphique NVIDIA est sortie ({}, tu as la {}) : \
                              les pilotes récents corrigent des bugs et rendent les jeux récents plus fluides.",
                             carte.derniere.as_ref().expect("vérifié").version,
                             carte.installee.as_deref().unwrap_or("")));
    }
    if !mises_a_jour.is_empty() {
        let nombre = format!("{} pilote{}", mises_a_jour.len(), if mises_a_jour.len() > 1 { "s" } else { "" });
        let noms: Vec<&str> = mises_a_jour.iter().take(3).map(|m| m.nom.as_str()).collect();
        phrases.push(format!("Windows Update propose {}{nombre} ({}).", if phrases.is_empty() { "" } else { "aussi " },
                             noms.join(", ")));
    }
    let clignote = if a_installer { " et l'écran peut clignoter un instant" } else { "" };
    let tout = if resultat.a_installer > 1 { "tout d'un coup" } else { "ce pilote" };
    phrases.push(format!("Le bouton installe {tout} : Windows te demandera l'autorisation{clignote}."));
    phrases.join(" ")
}

fn conseil_pilotes_anciens(resultat: &pilotes::Pilotes) -> (String, Lien) {
    let anciens = &resultat.anciens;
    let mut categories: Vec<String> = Vec::new();
    for ancien in anciens {
        let categorie = ancien.categorie.to_lowercase();
        if !categories.contains(&categorie) {
            categories.push(categorie);
        }
    }
    let plusieurs = anciens.len() > 1;
    let liste: Vec<&str> = categories.iter().take(3).map(String::as_str).collect();
    let debut = format!("{} pilote{} de ton PC ({}{}) {} plus de 2 ans.", anciens.len(), if plusieurs { "s" } else { "" },
                        liste.join(", "), if categories.len() > 3 { "…" } else { "" }, if plusieurs { "ont" } else { "a" });
    if let Some(outil) = &resultat.outil {
        return (format!("{debut} {}, l'application du fabricant installée sur ce PC, propose les versions prévues \
                         pour ton modèle : regarde s'il y en a de plus récentes.", outil.nom),
                lien(&format!("Ouvrir {}", outil.nom), &outil.cible));
    }
    let marque = if resultat.fabricant.is_empty() { String::new() } else { format!(" ({})", resultat.fabricant) };
    (format!("{debut} Le site du fabricant de ton PC{marque}, à la page d'assistance de ton modèle, propose les \
              versions prévues pour ton PC : regarde s'il y en a de plus récentes."), None)
}

fn conseil_mode_jeu() -> String {
    "Le Mode jeu de Windows est désactivé. Si tu joues sur ce PC, active-le dans Paramètres > Jeux > \
     Mode jeu : pendant une partie, Windows donne la priorité au jeu, et Windows Update n'installe pas de \
     pilote et ne demande pas de redémarrer.".to_string()
}

fn conseil_disque_dur() -> String {
    "Windows est installé sur un disque dur classique (HDD) : c'est souvent la première cause d'un PC lent \
     (allumage, ouverture des programmes). Le remplacer par un SSD est l'amélioration la plus efficace, \
     même sur un vieux PC. Un réparateur peut s'en charger en recopiant tout à l'identique.".to_string()
}

fn conseil_memoire_installee(octets: i64) -> String {
    format!("Ce PC n'a que {:.0} Go de mémoire vive : c'est peu pour Windows 11 aujourd'hui, \
             surtout avec un navigateur et plusieurs programmes ouverts (8 Go est un minimum confortable). \
             Sur beaucoup de PC, on peut en ajouter : un réparateur peut te dire si c'est possible sur le tien.",
            octets as f64 / 1024_f64.powi(3))
}

fn conseil_batterie(sante: f64) -> String {
    format!("La batterie ne garde plus que {:.0} % de sa capacité d'origine : c'est l'usure \
             normale avec le temps, et c'est pour ça que l'autonomie baisse. Si ça te gêne, \
             un réparateur peut la remplacer.", sante * 100.0)
}

// --- Conseils de chaque module ---

fn conseils_demarrage(nb_programmes: usize, points: f64) -> Vec<Conseil> {
    vec![(points * (1.0 - sante_demarrage(nb_programmes)), conseil_demarrage(nb_programmes), lien_demarrage())]
}

fn conseils_disque(disque: &Disque, points: f64) -> Vec<Conseil> {
    let Some(systeme) = disque_systeme(&disque.disques) else { return Vec::new() };
    let impact = points * (1.0 - sante_disque(disque));
    let mut conseils = vec![(impact, conseil_disque(systeme), lien_menage())];
    if let Some((texte, lien)) = conseil_dossier(&disque.gros_dossiers) {
        conseils.push((impact, texte, lien)); // tri stable : reste après le conseil disque
    }
    conseils
}

fn conseils_ressources(ressources: &Ressources, points: f64) -> Vec<Conseil> {
    // RAM et processeur comptent chacun pour la moitié des points du module.
    vec![(points / 2.0 * (1.0 - sante_ram(ressources)), conseil_ram(ressources), lien_gestionnaire()),
         (points / 2.0 * (1.0 - sante_cpu(ressources)), conseil_cpu(ressources.cpu), lien_gestionnaire())]
}

fn conseils_redemarrage(redemarrage: &Redemarrage, points: f64) -> Vec<Conseil> {
    // Redémarrer se fait depuis le menu Démarrer : un lien seulement si une mise à jour attend.
    vec![(points * (1.0 - sante_redemarrage(redemarrage)), conseil_redemarrage(redemarrage),
          if redemarrage.en_attente { lien_mises_a_jour() } else { None })]
}

/// Hors score : le conseil vaut les points que le disque regagnerait une fois cette place libérée.
fn conseils_fichiers(fichiers: &Fichiers, disque: &Disque, points: f64) -> Vec<Conseil> {
    let Some(systeme) = disque_systeme(&disque.disques).filter(|systeme| systeme.total != 0) else { return Vec::new() };
    let apres = systeme.pourcentage - fichiers.recuperable_systeme as f64 / systeme.total as f64 * 100.0;
    let gain = points * (lineaire(apres, config::DISQUE_SEUIL_OK, config::DISQUE_SEUIL_ZERO)
                         - lineaire(systeme.pourcentage, config::DISQUE_SEUIL_OK, config::DISQUE_SEUIL_ZERO));
    vec![(gain, conseil_fichiers(fichiers), lien_stockage())]
}

fn conseils_batterie(batterie: &Batterie, points: f64) -> Vec<Conseil> {
    let sante = batterie.sante.unwrap_or(1.0);
    vec![(points * (1.0 - sante_batterie(sante)), conseil_batterie(sante), None)]
}

/// Hors score : chaque réglage a un poids fixe parmi les conseils (voir config), comme l'alimentation.
///
/// Pilote de la carte des jeux : seulement d'après son âge, quand la partie Pilotes n'a pas pu vérifier mieux.
pub fn conseils_jeux(resultat: &jeux::Jeux, pilotes: Option<&pilotes::Pilotes>) -> Vec<Conseil> {
    let mut conseils = Vec::new();
    for (position, ecran) in resultat.ecrans.iter().enumerate() {
        if (ecran.frequence as f64) < ecran.maximum as f64 * config::ECRAN_FREQUENCE_PART_MIN {
            let nom = if resultat.ecrans.len() == 1 { "Ton écran".to_string() } else { format!("Ton écran {}", position + 1) };
            conseils.push((config::ECRAN_FREQUENCE_IMPACT, conseil_ecran(ecran, &nom, resultat.sur_batterie), lien_ecran()));
            break; // un seul conseil, même si plusieurs écrans sont concernés : le réglage se fait au même endroit
        }
    }
    if let Some(carte) = &resultat.carte_jeux {
        let nvidia = pilotes.and_then(|pilotes| pilotes.nvidia.as_ref());
        let verifiee = nvidia.is_some_and(|nvidia| nvidia.derniere.is_some() && nvidia.carte == carte.nom);
        if carte.age.is_some_and(|age| age > config::PILOTE_GRAPHIQUE_AGE_MAX) && !verifiee {
            conseils.push((config::PILOTE_GRAPHIQUE_IMPACT, conseil_pilote(carte), None));
        }
    }
    if !resultat.mode_jeu {
        conseils.push((config::MODE_JEU_IMPACT, conseil_mode_jeu(), lien_mode_jeu()));
    }
    conseils
}

/// Hors score : poids fixes (voir config). Ce qui s'installe d'un clic d'abord, puis ce qui est à vérifier.
pub fn conseils_pilotes(resultat: &pilotes::Pilotes) -> Vec<Conseil> {
    let mut conseils = Vec::new();
    if resultat.a_installer > 0 {
        let impact = if pilotes::nvidia_a_installer(resultat.nvidia.as_ref()) { config::PILOTES_IMPACT }
                     else { config::PILOTES_WINDOWS_UPDATE_IMPACT };
        conseils.push((impact, conseil_pilotes(resultat), lien_pilotes()));
    }
    if !resultat.anciens.is_empty() {
        let (texte, lien) = conseil_pilotes_anciens(resultat);
        conseils.push((config::PILOTES_ANCIENS_IMPACT, texte, lien));
    }
    conseils
}

// --- Le bilan ---

/// Score global, score par module et conseils (les plus utiles d'abord).
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Bilan {
    /// None si un module manque ou est en erreur (il serait trompeur).
    pub score: Option<i64>,
    #[serde(deserialize_with = "crate::dernier_bilan::lire_points")]
    pub scores: Vec<(&'static str, i64)>,
    #[serde(deserialize_with = "crate::dernier_bilan::lire_points")]
    pub bareme: Vec<(&'static str, i64)>,
    pub conseils: Vec<String>,
    /// Même ordre que les conseils, None si pas de bouton.
    pub liens: Vec<Lien>,
    pub version: i64,
}

impl Bilan {
    pub fn points(&self, cle: &str) -> Option<i64> {
        self.scores.iter().find(|(nom, _)| *nom == cle).map(|(_, points)| *points)
    }

    pub fn maximum(&self, cle: &str) -> Option<i64> {
        self.bareme.iter().find(|(nom, _)| *nom == cle).map(|(_, points)| *points)
    }
}

/// Points de chaque module : la batterie compte si elle est là et que son usure est mesurable.
fn bareme(batterie: &EtatBatterie) -> Vec<(&'static str, i64)> {
    let avec = match batterie {
        EtatBatterie::Absente => false,
        EtatBatterie::Erreur => true, // module en erreur : on ne sait pas, le score global sera incomplet
        EtatBatterie::Presente(batterie) => batterie.sante.is_some(),
    };
    if avec { config::POINTS_AVEC_BATTERIE.to_vec() } else { config::POINTS_SANS_BATTERIE.to_vec() }
}

/// Arrondi au plus proche, comme Python (une moitié va vers le nombre pair).
fn arrondi(valeur: f64) -> i64 {
    valeur.round_ties_even() as i64
}

pub fn calculer(modules: &Modules) -> Bilan {
    let points = bareme(&modules.batterie);
    let mut scores = Vec::new();
    let mut conseils: Vec<Conseil> = Vec::new();
    for &(cle, maximum) in &points {
        let m = maximum as f64;
        let calcul: Option<(f64, Vec<Conseil>)> = match cle {
            "demarrage" => modules.demarrage.as_ref().map(|d| {
                (sante_demarrage(d.programmes.len()), conseils_demarrage(d.programmes.len(), m))
            }),
            "disque" => modules.disque.as_ref().map(|d| (sante_disque(d), conseils_disque(d, m))),
            "ressources" => modules.ressources.as_ref().map(|r| (sante_ressources(r), conseils_ressources(r, m))),
            "redemarrage" => modules.redemarrage.as_ref().map(|r| (sante_redemarrage(r), conseils_redemarrage(r, m))),
            "batterie" => match &modules.batterie {
                EtatBatterie::Presente(b) => {
                    Some((sante_batterie(b.sante.unwrap_or(1.0)), conseils_batterie(b, m)))
                }
                _ => None,
            },
            _ => None,
        };
        if let Some((sante, conseils_module)) = calcul {
            scores.push((cle, arrondi(sante * m)));
            conseils.extend(conseils_module.into_iter().filter(|conseil| conseil.0 >= IMPACT_MIN));
        }
    }
    let points_disque = points.iter().find(|(cle, _)| *cle == "disque").map_or(0.0, |(_, p)| *p as f64);
    if let (Some(fichiers), Some(disque)) = (&modules.fichiers, &modules.disque) {
        conseils.extend(conseils_fichiers(fichiers, disque, points_disque).into_iter()
            .filter(|conseil| conseil.0 >= IMPACT_MIN));
    }
    if let Some((texte, lien)) = modules.alimentation.as_ref().and_then(conseil_alimentation) {
        conseils.push((config::ALIMENTATION_IMPACT, texte, lien)); // hors score : poids fixe
    }
    if let Some(jeux) = &modules.jeux {
        conseils.extend(conseils_jeux(jeux, modules.pilotes.as_ref()));
    }
    if let Some(pilotes) = &modules.pilotes {
        conseils.extend(conseils_pilotes(pilotes));
    }
    if modules.disque.as_ref().is_some_and(|disque| disque.systeme_hdd == Some(true)) {
        conseils.push((config::DISQUE_DUR_IMPACT, conseil_disque_dur(), None));
    }
    if let Some(installee) = modules.ressources.as_ref().and_then(|r| r.installee)
        && installee > 0 && installee < config::RAM_INSTALLEE_MIN
    {
        conseils.push((config::RAM_INSTALLEE_IMPACT, conseil_memoire_installee(installee), None));
    }
    conseils.sort_by(|a, b| b.0.total_cmp(&a.0)); // tri stable : à égalité, l'ordre ci-dessus
    conseils.truncate(config::NB_CONSEILS_MAX);
    let total = (scores.len() == points.len()).then(|| scores.iter().map(|(_, valeur)| valeur).sum());
    let (textes, liens) = conseils.into_iter().map(|(_, texte, lien)| (texte, lien)).unzip();
    Bilan { score: total, scores, bareme: points, conseils: textes, liens, version: config::SCORE_VERSION }
}

#[cfg(test)]
pub mod tests {
    use chrono::NaiveDate;

    use super::*;
    use crate::modules::demarrage::{Demarrage, Programme};
    use crate::modules::jeux::{Carte, Ecran, Jeux};
    use crate::modules::pilotes::{Derniere, MiseAJour, Nvidia, Outil, Pilote, Pilotes};
    use crate::modules::ressources::{Processus, Ram};

    pub const GO: i64 = 1024 * 1024 * 1024;

    pub fn demarrage(nb: usize) -> Demarrage {
        Demarrage { constats: Vec::new(), nb_desactives: 0, programmes: (0..nb).map(|i| Programme {
            nom: format!("p{i}"), editeur: None, chemin: format!(r"C:\p{i}.exe"), source: "Registre".into(), actif: true,
        }).collect() }
    }

    pub fn disque(pourcentage: f64) -> Disque {
        disque_avec(pourcentage, Vec::new())
    }

    pub fn disque_avec(pourcentage: f64, gros_dossiers: Vec<GrosDossier>) -> Disque {
        let lecteur = format!("{}\\", systeme::lecteur_systeme());
        Disque { disques: vec![InfoDisque { disque: lecteur, total: 100 * GO, utilise: (pourcentage * GO as f64) as i64,
                                            libre: ((100.0 - pourcentage) * GO as f64) as i64, pourcentage }],
                 gros_dossiers, ..Default::default() }
    }

    pub fn ressources(ram: f64, cpu: f64) -> Ressources {
        Ressources { ram: Ram { total: 16 * GO, utilise: (16.0 * GO as f64 * ram / 100.0) as i64, pourcentage: ram }, cpu,
                     processus: vec![Processus { nom: "chrome.exe".into(), octets: 3 * GO },
                                     Processus { nom: "Code.exe".into(), octets: 2 * GO }],
                     ..Default::default() }
    }

    /// Tailles en Go, toutes sur le disque de Windows.
    pub fn fichiers(corbeille: f64, temporaires: f64, caches: f64, ancien_windows: f64) -> Fichiers {
        let go = |valeur: f64| (valeur * GO as f64) as i64;
        Fichiers { corbeille: go(corbeille), temporaires: go(temporaires),
                   navigateurs: if caches != 0.0 { vec![("Chrome".into(), go(caches))] } else { Vec::new() },
                   ancien_windows: go(ancien_windows),
                   recuperable_systeme: go(corbeille + temporaires + caches + ancien_windows), ..Default::default() }
    }

    pub fn redemarrage(jours: f64, en_attente: bool) -> Redemarrage {
        Redemarrage { jours, en_attente, ..Default::default() }
    }

    /// Mode 2 : équilibré.
    pub fn alimentation(mode: Option<i32>, plan_economies: bool) -> alimentation::Alimentation {
        alimentation::Alimentation { mode, plan_economies, ..Default::default() }
    }

    pub fn batterie(sante: Option<f64>) -> EtatBatterie {
        EtatBatterie::Presente(Batterie { niveau: 80.0, branche: true, sante, ..Default::default() })
    }

    /// Par défaut : écran à sa fréquence maximale, pilote d'un mois, Mode jeu activé.
    pub fn jeux(frequence: u32, maximum: u32, age: Option<i64>, mode_jeu: bool, sur_batterie: bool) -> Jeux {
        let carte = Carte { nom: "NVIDIA GeForce RTX 3060".into(), fabricant: "NVIDIA".into(), age,
                            memoire: 6 * GO as u64,
                            date: age.map(|age| NaiveDate::from_ymd_opt(2026, 10, 25).unwrap() - chrono::Days::new(age as u64)) };
        Jeux { ecrans: vec![Ecran { principal: true, largeur: 1920, hauteur: 1080, frequence, maximum }],
               cartes: vec![carte.clone()], carte_jeux: Some(carte), mode_jeu, sur_batterie, ..Default::default() }
    }

    pub fn nvidia(installee: &str, derniere: Option<&str>) -> Nvidia {
        // La carte de jeux() (NVIDIA GeForce RTX 3060), vérifiée auprès de NVIDIA.
        Nvidia { carte: "NVIDIA GeForce RTX 3060".into(), installee: Some(installee.into()),
                 derniere: derniere.map(|version| Derniere { version: version.into(),
                     date: NaiveDate::from_ymd_opt(2026, 10, 21), url: String::new(), taille: 0 }) }
    }

    /// Par défaut : rien à mettre à jour, rien de vieux.
    pub fn pilotes(nvidia: Option<Nvidia>, mises_a_jour: Vec<MiseAJour>, anciens: usize, outil: Option<Outil>) -> Pilotes {
        let vieux: Vec<Pilote> = ["Réseau", "Son", "Carte mère et processeur", "Bluetooth"].iter().take(anciens).enumerate()
            .map(|(i, categorie)| Pilote { nom: format!("Pilote {i}"), categorie: categorie.to_string(),
                                           fournisseur: "Realtek".into(), version: "1.0".into(),
                                           date: NaiveDate::from_ymd_opt(2022, 5, 16), age: Some(1624) }).collect();
        let a_jour = nvidia.as_ref().is_none_or(|n| n.derniere.as_ref().is_none_or(|d| Some(&d.version) == n.installee.as_ref()));
        Pilotes { a_installer: mises_a_jour.len() + !a_jour as usize, nvidia, mises_a_jour: Some(mises_a_jour),
                  anciens: vieux.clone(), pilotes: vieux, outil, fabricant: "ASUSTeK COMPUTER INC.".into(),
                  ..Default::default() }
    }

    /// Résultats d'un PC en forme, sans batterie, où l'on remplace certains modules.
    pub fn pc() -> Modules {
        Modules { demarrage: Some(demarrage(5)), disque: Some(disque(40.0)), ressources: Some(ressources(40.0, 10.0)),
                  redemarrage: Some(redemarrage(1.0, false)), ..Default::default() }
    }

    fn garmin() -> Vec<MiseAJour> {
        vec![MiseAJour { id: "x".into(), nom: "Garmin USB GPS".into(), ..Default::default() }]
    }

    #[test]
    fn test_lineaire() {
        assert_eq!(lineaire(50.0, 70.0, 95.0), 1.0);
        assert_eq!(lineaire(70.0, 70.0, 95.0), 1.0);
        assert_eq!(lineaire(82.5, 70.0, 95.0), 0.5);
        assert_eq!(lineaire(95.0, 70.0, 95.0), 0.0);
        assert_eq!(lineaire(100.0, 70.0, 95.0), 0.0);
    }

    #[test]
    fn total_100_et_version() {
        assert_eq!(config::POINTS_AVEC_BATTERIE.iter().map(|(_, p)| p).sum::<i64>(), 100);
        assert_eq!(config::POINTS_SANS_BATTERIE.iter().map(|(_, p)| p).sum::<i64>(), 100);
        assert_eq!(calculer(&pc()).version, config::SCORE_VERSION);
    }

    #[test]
    fn pas_de_batterie() {
        let r = calculer(&pc());
        assert_eq!(r.bareme, config::POINTS_SANS_BATTERIE.to_vec());
        assert_eq!(r.score, Some(100));
        assert_eq!(r.points("batterie"), None);
    }

    #[test]
    fn batterie_saine() {
        let r = calculer(&Modules { batterie: batterie(Some(0.9)), ..pc() });
        assert_eq!(r.bareme, config::POINTS_AVEC_BATTERIE.to_vec());
        assert_eq!(r.score, Some(100));
    }

    #[test]
    fn usure_non_mesurable_hors_score() {
        let r = calculer(&Modules { batterie: batterie(None), ..pc() });
        assert_eq!(r.bareme, config::POINTS_SANS_BATTERIE.to_vec());
        assert_eq!(r.score, Some(100));
    }

    #[test]
    fn batterie_usee() {
        // Usure 50 % : entre 20 et 60 % -> 1/4 des 15 points (3,75 arrondi à 4).
        let r = calculer(&Modules { batterie: batterie(Some(0.5)), ..pc() });
        assert_eq!(r.points("batterie"), Some(4));
        assert_eq!(r.score, Some(25 + 25 + 20 + 15 + 4));
        assert!(r.conseils[0].contains("50 % de sa capacité"));
    }

    #[test]
    fn seuils_du_redemarrage() {
        let points = |jours| calculer(&Modules { redemarrage: Some(redemarrage(jours, false)), ..pc() }).points("redemarrage");
        assert_eq!(points(7.0), Some(15));
        assert_eq!(points(18.5), Some(8)); // à mi-chemin entre 7 et 30 jours : 7,5 arrondi
        assert_eq!(points(30.0), Some(0));
    }

    #[test]
    fn mise_a_jour_en_attente() {
        let r = calculer(&Modules { redemarrage: Some(redemarrage(1.0, true)), ..pc() });
        assert_eq!(r.points("redemarrage"), Some(8)); // plafonné à la moitié des 15 points
        assert!(r.conseils[0].contains("mise à jour") && r.conseils[0].contains("Redémarrer"));
        assert!(!r.conseils[0].contains("n'a pas redémarré depuis")); // redémarré hier : on n'en parle pas
    }

    #[test]
    fn longtemps_sans_redemarrer() {
        let r = calculer(&Modules { redemarrage: Some(redemarrage(20.0, false)), ..pc() });
        assert!(r.conseils[0].contains("depuis 20 jours") && r.conseils[0].contains("« Arrêter » ne suffit pas"));
        assert!(!r.conseils[0].contains("mise à jour"));
    }

    fn avec_fichiers(pourcentage: f64, lus: Fichiers) -> Bilan {
        calculer(&Modules { disque: Some(disque(pourcentage)), fichiers: Some(lus), ..pc() })
    }

    #[test]
    fn fichiers_hors_score() {
        let r = avec_fichiers(40.0, fichiers(50.0, 5.0, 0.0, 0.0));
        assert_eq!(r.score, Some(100));
        assert_eq!(r.points("fichiers"), None);
        assert!(r.conseils.is_empty()); // disque à 40 % : rien à gagner, pas de conseil
    }

    #[test]
    fn conseil_quand_le_disque_est_plein() {
        // Disque à 90 % de 100 Go : libérer 10 Go le ramène à 80 % -> 30 x (0,6 - 0,2) = 12 points regagnés.
        let conseil = &avec_fichiers(90.0, fichiers(8.0, 2.0, 0.0, 0.0)).conseils[1]; // après le conseil disque (24 points)
        assert!(conseil.starts_with("La Corbeille contient 8,0 Go et les fichiers temporaires occupent 2,0 Go"));
        assert!(conseil.contains("rien d'important")); // prudence : vider la Corbeille est définitif
    }

    #[test]
    fn cache_des_navigateurs() {
        let conseil = &avec_fichiers(90.0, fichiers(8.0, 2.0, 1.0, 0.0)).conseils[1];
        assert!(conseil.starts_with("La Corbeille contient 8,0 Go, les fichiers temporaires occupent 2,0 Go \
                                     et le cache des navigateurs 1,0 Go"));
        assert!(conseil.contains("« Images et fichiers en cache »")); // pas les mots de passe ni l'historique
        assert!(!conseil.contains("ancienne version de Windows"));
    }

    #[test]
    fn ancienne_version_de_windows() {
        let conseil = &avec_fichiers(90.0, fichiers(0.0, 2.0, 0.0, 20.0)).conseils[1];
        assert!(conseil.starts_with("Les fichiers temporaires occupent 2,0 Go et l'ancienne version de Windows environ 20,0 Go"));
        assert!(conseil.contains("tu ne pourras plus revenir en arrière")); // prudence : c'est définitif
    }

    #[test]
    fn corbeille_vide() {
        assert!(avec_fichiers(90.0, fichiers(0.0, 10.0, 0.0, 0.0)).conseils[1].starts_with("Les fichiers temporaires occupent 10,0 Go"));
    }

    #[test]
    fn trop_peu_pour_un_conseil() {
        // 100 Mo sur 100 Go : moins d'un point à regagner.
        assert_eq!(avec_fichiers(90.0, fichiers(0.0, 0.1, 0.0, 0.0)).conseils.len(), 1);
    }

    fn avec_alimentation(mode: Option<i32>, plan: bool) -> Bilan {
        calculer(&Modules { alimentation: Some(alimentation(mode, plan)), ..pc() })
    }

    #[test]
    fn alimentation_hors_score() {
        let r = avec_alimentation(Some(2), false);
        assert_eq!(r.score, Some(100));
        assert_eq!(r.points("alimentation"), None);
        assert!(r.conseils.is_empty());
        assert!(avec_alimentation(None, false).conseils.is_empty()); // mode illisible
    }

    #[test]
    fn economiseur() {
        let r = avec_alimentation(Some(0), false);
        assert_eq!(r.score, Some(100)); // hors score : le conseil n'enlève aucun point
        assert!(r.conseils[0].contains("L'économiseur d'énergie est activé"));
        assert!(r.conseils[0].contains("utile sur batterie")); // pas un réglage à couper à tout prix
    }

    #[test]
    fn plan_et_efficacite() {
        assert!(avec_alimentation(Some(2), true).conseils[0].contains("« Utilisation normale »"));
        assert!(avec_alimentation(Some(1), false).conseils[0].contains("choisis « Équilibré »"));
        let conseils = avec_alimentation(Some(0), true).conseils; // l'économiseur avant le plan
        assert_eq!(conseils.len(), 1);
        assert!(conseils[0].contains("économiseur"));
    }

    #[test]
    fn alimentation_parmi_les_conseils() {
        // Disque à 90 % : 24 points à regagner, avant l'alimentation (10).
        let c = calculer(&Modules { disque: Some(disque(90.0)), alimentation: Some(alimentation(Some(1), false)), ..pc() }).conseils;
        assert!(c[0].contains("Ton disque") && c[1].contains("efficacité énergétique"));
    }

    #[test]
    fn disque_dur_hdd() {
        let hdd = |valeur| Disque { systeme_hdd: valeur, ..disque(40.0) };
        let r = calculer(&Modules { disque: Some(hdd(Some(true))), alimentation: Some(alimentation(Some(1), false)), ..pc() });
        assert_eq!(r.score, Some(100)); // hors score
        assert!(r.conseils[0].contains("disque dur classique (HDD)")); // avant l'alimentation (10)
        assert!(r.conseils[1].contains("efficacité énergétique"));
        for valeur in [Some(false), None] { // SSD ou inconnu
            assert!(calculer(&Modules { disque: Some(hdd(valeur)), ..pc() }).conseils.is_empty());
        }
    }

    #[test]
    fn memoire_installee() {
        let avec = |installee| calculer(&Modules { ressources: Some(Ressources { installee, ..ressources(40.0, 10.0) }), ..pc() });
        let r = avec(Some(4 * GO));
        assert_eq!(r.score, Some(100)); // hors score
        assert!(r.conseils[0].contains("n'a que 4 Go de mémoire vive"));
        assert!(avec(Some(8 * GO)).conseils.is_empty()); // 8 Go suffisent
        assert!(avec(None).conseils.is_empty()); // inconnue
    }

    #[test]
    fn ram_a_95() {
        let r = calculer(&Modules { ressources: Some(ressources(95.0, 10.0)), ..pc() });
        assert_eq!(r.points("ressources"), Some(12)); // RAM à 0, processeur au maximum : 12,5 arrondi
        assert_eq!(r.score, Some(30 + 30 + 12 + 15));
        assert!(r.conseils[0].contains("95 %") && r.conseils[0].contains("chrome (3,0 Go)"));
        assert!(r.conseils[0].contains("antivirus")); // prudence : certains programmes doivent rester ouverts
    }

    #[test]
    fn ram_pleine_sans_processus_lisible() {
        let sans = Ressources { processus: Vec::new(), ..ressources(95.0, 10.0) };
        assert!(!calculer(&Modules { ressources: Some(sans), ..pc() }).conseils[0].contains("Ceux qui en prennent le plus"));
    }

    #[test]
    fn processeur_occupe() {
        let r = calculer(&Modules { ressources: Some(ressources(40.0, 100.0)), ..pc() });
        assert_eq!(r.points("ressources"), Some(12));
        assert!(r.conseils[0].contains("Gestionnaire des tâches"));
    }

    #[test]
    fn disque_plein_a_99() {
        let r = calculer(&Modules { disque: Some(disque(99.0)), ..pc() });
        assert_eq!((r.points("disque"), r.score), (Some(0), Some(70)));
        assert!(r.conseils[0].contains("plein à 99 %") && r.conseils[0].contains("Un disque presque plein ralentit Windows."));
    }

    #[test]
    fn disque_bien_rempli_mais_pas_presque_plein() {
        let c = &calculer(&Modules { disque: Some(disque(80.0)), ..pc() }).conseils[0];
        assert!(c.contains("plein à 80 %") && !c.contains("presque plein")); // à 80 %, il reste de la marge : pas d'alarme
        assert!(c.contains("mieux vaut garder de la marge") && c.contains("L'onglet Stockage"));
    }

    #[test]
    fn quarante_programmes() {
        let r = calculer(&Modules { demarrage: Some(demarrage(40)), ..pc() });
        assert_eq!(r.points("demarrage"), Some(0)); // plancher : jamais négatif
        assert!(r.conseils[0].contains("40 programmes"));
    }

    #[test]
    fn tout_au_pire() {
        let gros = vec![GrosDossier { chemin: r"C:\Users\moi\Videos".into(), taille: 200 * GO }];
        let r = calculer(&Modules { demarrage: Some(demarrage(40)), disque: Some(disque_avec(99.0, gros)),
                                    ressources: Some(ressources(99.0, 100.0)), redemarrage: Some(redemarrage(40.0, true)),
                                    batterie: batterie(Some(0.3)), ..Default::default() });
        assert_eq!(r.score, Some(0));
        assert_eq!(r.conseils.len(), config::NB_CONSEILS_MAX);
    }

    #[test]
    fn aucune_donnee() {
        let r = calculer(&Modules { demarrage: Some(Demarrage::default()), disque: Some(Disque::default()),
                                    ressources: Some(Ressources { processus: Vec::new(), ..ressources(0.0, 0.0) }),
                                    redemarrage: Some(redemarrage(0.0, false)), ..Default::default() });
        assert_eq!(r.score, Some(100));
        assert!(r.conseils.is_empty());
    }

    #[test]
    fn tous_modules_en_erreur() {
        let r = calculer(&Modules { batterie: EtatBatterie::Erreur, ..Default::default() });
        assert_eq!(r.score, None);
        assert!(r.scores.is_empty() && r.conseils.is_empty());
    }

    #[test]
    fn un_module_en_erreur() {
        let r = calculer(&Modules { disque: None, demarrage: Some(demarrage(40)), ..pc() });
        assert_eq!(r.score, None); // score global trompeur sans le disque
        assert_eq!(r.scores, [("demarrage", 0), ("ressources", 25), ("redemarrage", 15)]);
        assert!(r.conseils[0].contains("40 programmes"));
    }

    #[test]
    fn module_manquant() {
        assert_eq!(calculer(&Modules::default()).score, None);
    }

    #[test]
    fn conseils_tries_par_impact() {
        // Démarrage : -3,5 points ; disque à 90 % : -24 points -> le disque passe en premier.
        let gros = vec![GrosDossier { chemin: r"C:\Users\moi\AppData".into(), taille: 80 * GO },
                        GrosDossier { chemin: r"C:\Users\moi\Downloads".into(), taille: 30 * GO }];
        let r = calculer(&Modules { demarrage: Some(demarrage(12)), disque: Some(disque_avec(90.0, gros)), ..pc() });
        assert_eq!(r.score, Some(26 + 6 + 25 + 15));
        assert_eq!(r.conseils.len(), 3);
        assert!(r.conseils[0].contains("plein à 90 %"));
        assert!(r.conseils[1].contains("Téléchargements")); // AppData n'est jamais proposé
        assert!(r.conseils[2].contains("12 programmes"));
        // Un bouton « Ouvrir » par conseil, dans le même ordre.
        assert_eq!(r.liens, [lien_menage(), lien("Ouvrir le dossier", r"C:\Users\moi\Downloads"), lien_demarrage()]);
    }

    #[test]
    fn liens_selon_le_cas() {
        let premier = |modules: Modules| calculer(&modules).liens[0].clone();
        assert_eq!(premier(Modules { redemarrage: Some(redemarrage(20.0, false)), ..pc() }), None); // depuis le menu Démarrer
        assert_eq!(premier(Modules { redemarrage: Some(redemarrage(1.0, true)), ..pc() }), lien_mises_a_jour());
        assert_eq!(premier(Modules { ressources: Some(ressources(95.0, 10.0)), ..pc() }), lien_gestionnaire());
        assert_eq!(premier(Modules { alimentation: Some(alimentation(Some(2), true)), ..pc() }), lien_options_alimentation());
        assert_eq!(premier(Modules { alimentation: Some(alimentation(Some(0), false)), ..pc() }), lien_alimentation());
        assert_eq!(premier(Modules { batterie: batterie(Some(0.3)), ..pc() }), None);
    }

    #[test]
    fn demarrage_prudent() {
        let c = &calculer(&Modules { demarrage: Some(demarrage(20)), ..pc() }).conseils[0];
        assert!(c.contains("antivirus") && c.contains("pilotes"));
    }

    #[test]
    fn gros_dossier_sous_le_seuil() {
        let petit = vec![GrosDossier { chemin: r"C:\Users\moi\Downloads".into(), taille: 4 * GO }];
        // Seul le conseil disque, pas celui du dossier.
        assert_eq!(calculer(&Modules { disque: Some(disque_avec(90.0, petit)), ..pc() }).conseils.len(), 1);
    }

    #[test]
    fn petite_perte_sans_conseil() {
        // RAM à 71 % : moins d'un point perdu, pas de quoi déranger avec un conseil.
        assert!(calculer(&Modules { ressources: Some(ressources(71.0, 10.0)), ..pc() }).conseils.is_empty());
    }

    #[test]
    fn disque_systeme_absent() {
        assert_eq!(calculer(&Modules { disque: Some(Disque::default()), ..pc() }).points("disque"), Some(30));
    }

    fn jeux_normaux() -> Jeux {
        jeux(144, 144, Some(30), true, false)
    }

    #[test]
    fn jeux_rien_a_regler() {
        let r = calculer(&Modules { jeux: Some(jeux_normaux()), ..pc() });
        assert_eq!((r.score, r.conseils.len()), (Some(100), 0));
        assert_eq!(r.points("jeux"), None); // hors score
    }

    #[test]
    fn ecran_sous_sa_frequence() {
        let r = calculer(&Modules { jeux: Some(jeux(60, 144, Some(30), true, false)), ..pc() });
        assert_eq!(r.score, Some(100)); // le score ne bouge pas
        assert!(r.conseils[0].contains("Ton écran affiche 60 images par seconde (Hz), alors qu'il peut aller jusqu'à 144 Hz"));
        assert_eq!(r.liens, [lien_ecran()]);
        assert!(!r.conseils[0].contains("batterie"));
    }

    #[test]
    fn ecran_presque_a_son_maximum() {
        for (frequence, maximum) in [(59, 60), (144, 165)] { // arrondi de 59,94 Hz ; écart trop faible
            assert!(conseils_jeux(&jeux(frequence, maximum, Some(30), true, false), None).is_empty());
        }
    }

    #[test]
    fn ecran_sur_batterie() {
        let c = conseils_jeux(&jeux(60, 165, Some(30), true, true), None);
        assert!(c[0].1.contains("Sur batterie, une fréquence plus basse économise de l'énergie"));
    }

    #[test]
    fn deuxieme_ecran() {
        let ecrans = vec![Ecran { principal: true, largeur: 2560, hauteur: 1440, frequence: 165, maximum: 165 },
                          Ecran { principal: false, largeur: 1920, hauteur: 1080, frequence: 60, maximum: 144 },
                          Ecran { principal: false, largeur: 1920, hauteur: 1080, frequence: 60, maximum: 75 }];
        let c = conseils_jeux(&Jeux { ecrans, ..jeux_normaux() }, None);
        assert_eq!(c.len(), 1); // un seul conseil d'écran
        assert!(c[0].1.starts_with("Ton écran 2 affiche 60"));
    }

    #[test]
    fn vieux_pilote() {
        let avec = |age| conseils_jeux(&jeux(144, 144, age, true, false), None);
        assert!(avec(Some(config::PILOTE_GRAPHIQUE_AGE_MAX)).is_empty());
        let c = &avec(Some(400))[0];
        assert_eq!(c.0, config::PILOTE_GRAPHIQUE_IMPACT);
        assert!(c.1.contains("il y a 13 mois") && c.1.contains("NVIDIA App"));
        assert!(avec(Some(1488))[0].1.contains("il y a plus de 4 ans"));
        assert!(avec(None).is_empty()); // date du pilote inconnue : rien à dire
    }

    #[test]
    fn mode_jeu_coupe() {
        let c = conseils_jeux(&jeux(144, 144, Some(30), false, false), None);
        assert_eq!(c.iter().map(|(impact, _, lien)| (*impact, lien.clone())).collect::<Vec<_>>(),
                   [(config::MODE_JEU_IMPACT, lien_mode_jeu())]);
    }

    #[test]
    fn jeux_parmi_les_autres_conseils() {
        let r = calculer(&Modules { jeux: Some(jeux(60, 144, Some(400), false, false)),
                                    alimentation: Some(alimentation(Some(1), false)), ..pc() });
        assert_eq!(r.conseils.len(), config::NB_CONSEILS_MAX);
        assert_eq!(r.liens, [lien_alimentation(), lien_ecran(), None]); // 10, 9, puis 5
    }

    #[test]
    fn pilotes_rien_a_faire() {
        let r = calculer(&Modules { pilotes: Some(pilotes(Some(nvidia("617.14", Some("617.14"))), Vec::new(), 0, None)), ..pc() });
        assert_eq!((r.score, r.conseils.len()), (Some(100), 0));
        assert_eq!(r.points("pilotes"), None); // hors score
    }

    #[test]
    fn nvidia_et_windows_update() {
        let r = calculer(&Modules { pilotes: Some(pilotes(Some(nvidia("617.14", Some("621.01"))), garmin(), 0, None)), ..pc() });
        assert_eq!(r.score, Some(100));
        assert_eq!(r.liens, [lien_pilotes()]);
        assert_eq!(r.conseils[0],
                   "Une nouvelle version du pilote de ta carte graphique NVIDIA est sortie (621.01, tu as la \
                    617.14) : les pilotes récents corrigent des bugs et rendent les jeux récents plus fluides. \
                    Windows Update propose aussi 1 pilote (Garmin USB GPS). Le bouton installe tout d'un coup : \
                    Windows te demandera l'autorisation et l'écran peut clignoter un instant.");
    }

    #[test]
    fn windows_update_seul_passe_apres_les_vrais_freins() {
        let r = calculer(&Modules { pilotes: Some(pilotes(None, garmin(), 0, None)), ressources: Some(ressources(85.0, 10.0)), ..pc() });
        assert_eq!(r.liens, [lien_gestionnaire(), lien_pilotes()]); // la mémoire d'abord
        let c = conseils_pilotes(&pilotes(None, garmin(), 0, None));
        assert_eq!((c.len(), c[0].0, c[0].2.clone()), (1, config::PILOTES_WINDOWS_UPDATE_IMPACT, lien_pilotes()));
        let c = conseils_pilotes(&pilotes(Some(nvidia("617.14", Some("621.01"))), garmin(), 0, None));
        assert_eq!(c[0].0, config::PILOTES_IMPACT); // une nouvelle version NVIDIA reste prioritaire
    }

    #[test]
    fn un_seul_pilote() {
        assert_eq!(conseil_pilotes(&pilotes(None, garmin(), 0, None)),
                   "Windows Update propose 1 pilote (Garmin USB GPS). Le bouton installe ce pilote : \
                    Windows te demandera l'autorisation.");
    }

    #[test]
    fn windows_update_seul() {
        let deux = vec![MiseAJour { id: "x".into(), nom: "A".into(), ..Default::default() },
                        MiseAJour { id: "y".into(), nom: "B".into(), ..Default::default() }];
        assert_eq!(conseil_pilotes(&pilotes(None, deux, 0, None)),
                   "Windows Update propose 2 pilotes (A, B). Le bouton installe tout d'un coup : \
                    Windows te demandera l'autorisation.");
    }

    #[test]
    fn vieux_pilotes() {
        let myasus = Outil { nom: "MyASUS".into(), cible: r"shell:AppsFolder\B9ECED6F.ASUSPCAssistant_qmba6cd70vzyy!App".into() };
        let c = conseils_pilotes(&pilotes(None, Vec::new(), 4, Some(myasus.clone())));
        assert_eq!((c.len(), c[0].0, c[0].2.clone()), (1, config::PILOTES_ANCIENS_IMPACT, lien("Ouvrir MyASUS", &myasus.cible)));
        assert!(c[0].1.starts_with("4 pilotes de ton PC (réseau, son, carte mère et processeur…) ont plus de \
                                    2 ans. MyASUS, l'application du fabricant"));
        let c = conseils_pilotes(&pilotes(None, Vec::new(), 1, None));
        assert_eq!(c[0].2, None); // pas d'application du fabricant : son site
        assert!(c[0].1.starts_with("1 pilote de ton PC (réseau) a plus de 2 ans. Le site du fabricant de ton PC \
                                    (ASUSTeK COMPUTER INC.), à la page d'assistance de ton modèle"));
    }

    #[test]
    fn l_age_du_pilote_ne_compte_plus_si_nvidia_a_repondu() {
        let vieux = jeux(144, 144, Some(400), true, false);
        let lu = |n| pilotes(n, Vec::new(), 0, None);
        assert_eq!(conseils_jeux(&vieux, Some(&lu(Some(nvidia("617.14", Some("621.01")))))).len(), 0);
        assert_eq!(conseils_jeux(&vieux, Some(&lu(Some(nvidia("617.14", None))))).len(), 1); // hors ligne
        assert_eq!(conseils_jeux(&vieux, Some(&lu(None))).len(), 1); // pas une carte NVIDIA
    }

    #[test]
    fn pilotes_parmi_les_autres_conseils() {
        let r = calculer(&Modules { pilotes: Some(pilotes(Some(nvidia("617.14", Some("621.01"))), Vec::new(), 2, None)),
                                    alimentation: Some(alimentation(Some(1), false)), ..pc() });
        assert_eq!(&r.liens[..2], [lien_alimentation(), lien_pilotes()]);
    }
}
