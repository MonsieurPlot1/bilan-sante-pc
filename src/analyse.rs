//! Lance les modules, calcule le score et prépare le rapport texte.
//!
//! Sans interface : ce code tourne dans le thread d'analyse et se teste sans fenêtre.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc;
use std::time::Instant;

use chrono::{Local, NaiveDateTime};
use windows_sys::Win32::System::Threading::{
    GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN, THREAD_MODE_BACKGROUND_END,
};

use crate::config;
use crate::historique::Entree;
use crate::journal;
use crate::modules::disque::taille_lisible;
use crate::modules::score::{self, Bilan};
use crate::modules::{
    alimentation, batterie, demarrage, disque, fichiers, jeux, pilotes, redemarrage, ressources, EtatBatterie, Modules,
};
use crate::systeme;

/// (clé, nom affiché), dans l'ordre d'affichage.
pub const NOMS: [(&str, &str); 9] = [
    ("demarrage", "Démarrage"),
    ("disque", "Disque"),
    ("fichiers", "Fichiers inutiles"),
    ("ressources", "Mémoire et processeur"),
    ("redemarrage", "Redémarrage"),
    ("alimentation", "Alimentation"),
    ("jeux", "Jeux et affichage"),
    ("pilotes", "Pilotes"),
    ("batterie", "Batterie"),
];

pub fn nom(cle: &str) -> &'static str {
    NOMS.iter().find(|(c, _)| *c == cle).map_or("", |(_, nom)| nom)
}

pub fn aide() -> String {
    format!("Les détails sont dans le journal : {}", journal::dossier_par_defaut().join("bilan.log").display())
}

/// Résultat d'une analyse.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Resultat {
    pub modules: Modules,
    /// Les parties montrées, dans l'ordre d'affichage : un module « non applicable » (batterie d'un PC fixe) n'y est pas.
    pub presents: Vec<&'static str>,
    pub bilan: Option<Bilan>,
    /// (clé, message), dans l'ordre où les pannes sont arrivées.
    pub erreurs: Vec<(&'static str, String)>,
    pub duree: f64,
    pub date: NaiveDateTime,
    /// Rempli après l'analyse (None : l'historique n'a pas pu être lu ou enregistré).
    pub historique: Option<Vec<Entree>>,
    pub comparaison: Vec<String>,
}

impl Resultat {
    pub fn erreur(&self, cle: &str) -> Option<&str> {
        self.erreurs.iter().find(|(c, _)| *c == cle).map(|(_, message)| message.as_str())
    }
}

/// Ce qu'une partie de l'analyse a mesuré.
pub enum Scanne {
    Demarrage(demarrage::Demarrage),
    Disque(disque::Disque),
    Fichiers(fichiers::Fichiers),
    Ressources(ressources::Ressources),
    Redemarrage(redemarrage::Redemarrage),
    Alimentation(alimentation::Alimentation),
    Jeux(jeux::Jeux),
    Pilotes(pilotes::Pilotes),
    /// None : PC sans batterie, partie non applicable.
    Batterie(Option<batterie::Batterie>),
}

/// Un module qui échoue renvoie Err, ou plante : les autres continuent.
pub type Scan = Box<dyn Fn() -> Result<Scanne, String> + Send + Sync>;

/// Les vrais modules, dans l'ordre de NOMS.
pub fn modules_reels() -> Vec<(&'static str, Scan)> {
    vec![
        ("demarrage", Box::new(|| Ok(Scanne::Demarrage(demarrage::scan())))),
        ("disque", Box::new(|| Ok(Scanne::Disque(disque::scan())))),
        ("fichiers", Box::new(|| fichiers::scan(None).map(Scanne::Fichiers))),
        ("ressources", Box::new(|| ressources::scan().map(Scanne::Ressources))),
        ("redemarrage", Box::new(|| Ok(Scanne::Redemarrage(redemarrage::scan())))),
        ("alimentation", Box::new(|| Ok(Scanne::Alimentation(alimentation::scan())))),
        ("jeux", Box::new(|| Ok(Scanne::Jeux(jeux::scan())))),
        ("pilotes", Box::new(|| Ok(Scanne::Pilotes(pilotes::scan())))),
        ("batterie", Box::new(|| Ok(Scanne::Batterie(batterie::scan())))),
    ]
}

/// Mode arrière-plan de Windows pour le thread courant : processeur, disque et mémoire en priorité basse, pour que
/// l'analyse ne ralentisse pas ce que l'utilisateur fait à côté. Il se termine avec cet objet.
pub struct ArrierePlan(bool);

impl ArrierePlan {
    pub fn commencer() -> Self {
        ArrierePlan(unsafe { SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN as i32) } != 0)
    }
}

impl Drop for ArrierePlan {
    fn drop(&mut self) {
        if self.0 {
            unsafe { SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_END as i32) };
        }
    }
}

pub fn analyser(progression: &mut dyn FnMut(usize, usize, &str)) -> Resultat {
    analyser_avec(modules_reels(), progression)
}

/// Lance les modules en même temps ; un module qui plante n'empêche pas les autres.
///
/// En même temps : la mesure du processeur (3 s d'attente) et les petites parties se font pendant la
/// mesure des dossiers, la plus longue, qui fixe seule la durée de l'analyse.
/// `progression(finies, total, nom)` : au départ puis à chaque partie finie, le nombre de parties finies et
/// le nom d'une partie encore en cours.
pub fn analyser_avec(scans: Vec<(&'static str, Scan)>, progression: &mut dyn FnMut(usize, usize, &str)) -> Resultat {
    let debut = Instant::now();
    let total = scans.len();
    let mut restants: Vec<&'static str> = scans.iter().map(|(cle, _)| *cle).collect();
    let ordre = restants.clone();
    let mut modules = Modules { batterie: EtatBatterie::Absente, ..Default::default() };
    let mut erreurs: Vec<(&'static str, String)> = Vec::new();
    let mut presents: Vec<&'static str> = Vec::new();
    progression(0, total, nom(restants[0]));
    std::thread::scope(|fils| {
        let (envoi, reception) = mpsc::channel();
        for (cle, scan) in &scans {
            let envoi = envoi.clone();
            let cle = *cle;
            fils.spawn(move || {
                let _priorite = ArrierePlan::commencer();
                // On veut isoler n'importe quelle panne du module.
                let lu = catch_unwind(AssertUnwindSafe(scan))
                    .unwrap_or_else(|_| Err("le module a planté".to_string()));
                let _ = envoi.send((cle, lu));
            });
        }
        drop(envoi);
        for (cle, lu) in reception {
            match lu {
                Ok(scanne) => {
                    let applicable = !matches!(scanne, Scanne::Batterie(None));
                    ranger(&mut modules, scanne);
                    if applicable {
                        presents.push(cle);
                    }
                }
                Err(erreur) => {
                    journal::erreur("ui.analyse", &format!("Échec du module {} : {erreur}", nom(cle)));
                    erreurs.push((cle, format!("L'analyse « {} » n'a pas pu aboutir. {}", nom(cle), aide())));
                    presents.push(cle);
                    if cle == "batterie" {
                        modules.batterie = EtatBatterie::Erreur;
                    }
                }
            }
            restants.retain(|restant| *restant != cle);
            if let Some(suivant) = restants.first() {
                progression(total - restants.len(), total, nom(suivant));
            }
        }
    });
    presents.sort_by_key(|cle| ordre.iter().position(|c| c == cle));
    let bilan = score::calculer(&modules);
    let duree = debut.elapsed().as_secs_f64();
    let pannes = if erreurs.is_empty() {
        "aucune".to_string()
    } else {
        format!("[{}]", erreurs.iter().map(|(cle, _)| format!("'{cle}'")).collect::<Vec<_>>().join(", "))
    };
    journal::info("ui.analyse", &format!("Analyse terminée en {duree:.1} s (erreurs : {pannes})"));
    Resultat { modules, presents, bilan: Some(bilan), erreurs, duree, date: maintenant(), ..Default::default() }
}

fn ranger(modules: &mut Modules, scanne: Scanne) {
    match scanne {
        Scanne::Demarrage(lu) => modules.demarrage = Some(lu),
        Scanne::Disque(lu) => modules.disque = Some(lu),
        Scanne::Fichiers(lu) => modules.fichiers = Some(lu),
        Scanne::Ressources(lu) => modules.ressources = Some(lu),
        Scanne::Redemarrage(lu) => modules.redemarrage = Some(lu),
        Scanne::Alimentation(lu) => modules.alimentation = Some(lu),
        Scanne::Jeux(lu) => modules.jeux = Some(lu),
        Scanne::Pilotes(lu) => modules.pilotes = Some(lu),
        Scanne::Batterie(Some(lu)) => modules.batterie = EtatBatterie::Presente(lu),
        Scanne::Batterie(None) => modules.batterie = EtatBatterie::Absente,
    }
}

fn maintenant() -> NaiveDateTime {
    Local::now().naive_local()
}

/// Résultat d'une analyse qui n'a pas pu aller au bout (panne imprévue en dehors des modules).
pub fn echec() -> Resultat {
    Resultat { erreurs: vec![("score", format!("L'analyse n'a pas pu aboutir. {}", aide()))], date: maintenant(),
               ..Default::default() }
}

/// Colonnes du détail dépliable de chaque carte, et des tableaux du rapport (sans colonnes : pas de détail).
pub fn colonnes(cle: &str) -> &'static [&'static str] {
    match cle {
        "demarrage" => &["Programme", "Éditeur", "Chemin"],
        "disque" => &["Élément", "Taille", "Détail"],
        "ressources" => &["Programme", "Mémoire"],
        "pilotes" => &["Appareil", "Pilote installé", "Mise à jour"],
        _ => &[],
    }
}

/// Lignes du détail dépliable d'une carte, et du tableau de cette partie dans le rapport.
pub fn lignes_detail(cle: &str, modules: &Modules) -> Vec<Vec<String>> {
    match cle {
        "demarrage" => modules.demarrage.iter().flat_map(|m| &m.programmes).map(|p| {
            vec![p.nom.clone(), p.editeur.clone().unwrap_or_else(|| "inconnu".to_string()), p.chemin.clone()]
        }).collect(),
        "pilotes" => modules.pilotes.as_ref().map_or_else(Vec::new, lignes_pilotes),
        "disque" => modules.disque.as_ref().map_or_else(Vec::new, |m| {
            let disques = m.disques.iter().map(|d| vec![
                format!("Disque {}", d.disque.trim_end_matches('\\')),
                format!("{} libres", taille_lisible(d.libre)),
                format!("{:.0} % utilisé sur {}", d.pourcentage, taille_lisible(d.total)),
            ]);
            let dossiers = m.gros_dossiers.iter().map(|d| {
                vec![d.chemin.clone(), taille_lisible(d.taille), "dossier du profil".to_string()]
            });
            disques.chain(dossiers).collect()
        }),
        "ressources" => modules.ressources.iter().flat_map(|m| &m.processus)
            .map(|p| vec![p.nom.clone(), taille_lisible(p.octets)]).collect(),
        _ => Vec::new(),
    }
}

/// Ce qui s'installe d'un clic d'abord, puis chaque pilote des composants du PC, du plus vieux au plus récent.
fn lignes_pilotes(module: &pilotes::Pilotes) -> Vec<Vec<String>> {
    let nvidia = module.nvidia.as_ref();
    let a_installer = pilotes::nvidia_a_installer(nvidia);
    let mut lignes = Vec::new();
    if a_installer {
        let carte = nvidia.expect("vérifié");
        lignes.push(vec![carte.carte.clone(), carte.installee.clone().unwrap_or_default(),
                         format!("{} disponible (NVIDIA)", carte.derniere.as_ref().expect("vérifié").version)]);
    }
    for mise_a_jour in module.mises_a_jour.as_deref().unwrap_or(&[]) {
        lignes.push(vec![mise_a_jour.nom.clone(), String::new(), "Windows Update".to_string()]);
    }
    let a_verifier = match &module.outil {
        Some(outil) => format!("à vérifier avec {}", outil.nom),
        None => "à vérifier chez le fabricant".to_string(),
    };
    for pilote in &module.pilotes {
        if !lignes.is_empty() && a_installer && Some(&pilote.nom) == nvidia.map(|carte| &carte.carte) {
            continue; // déjà en tête
        }
        let quand = pilote.date.map_or(String::new(), |date| format!(" du {}", date.format("%d/%m/%Y")));
        let ancien = module.anciens.contains(pilote);
        lignes.push(vec![pilote.nom.clone(), format!("{}{quand}", pilote.version),
                         if ancien { a_verifier.clone() } else { String::new() }]);
    }
    lignes
}

/// Score /100, ou None si une partie a planté (un score partiel serait trompeur).
pub fn score_global(resultat: &Resultat) -> Option<i64> {
    resultat.bilan.as_ref().and_then(|bilan| bilan.score)
}

/// « 21 / 30 » pour un module, « erreur », ou « hors score » (usure de batterie non mesurable).
pub fn points_module(resultat: &Resultat, cle: &str) -> String {
    let Some(bilan) = &resultat.bilan else { return "erreur".to_string() };
    if resultat.modules.constats(cle).is_none() {
        return "erreur".to_string();
    }
    match (bilan.points(cle), bilan.maximum(cle)) {
        (Some(points), Some(maximum)) => format!("{points} / {maximum}"),
        _ => "hors score".to_string(),
    }
}

/// Mot court affiché au-dessus de la phrase d'interprétation (la couleur n'est jamais seule).
pub fn etat(niveau: &str) -> &'static str {
    match niveau {
        "vert" => "Bon état",
        "orange" => "À surveiller",
        "rouge" => "À améliorer",
        _ => "Analyse incomplète",
    }
}

/// Niveau de couleur d'une partie selon la part de points gardés.
pub fn niveau_ratio(ratio: f64) -> &'static str {
    if ratio >= 0.8 { "vert" } else if ratio >= 0.5 { "orange" } else { "rouge" }
}

/// Niveau (vert, orange, rouge, gris) et phrase en français simple.
pub fn interpretation(note: Option<i64>) -> (&'static str, &'static str) {
    match note {
        None => ("gris", "Analyse incomplète : une partie n'a pas pu être vérifiée."),
        Some(80..) => ("vert", "Ton PC est en bonne forme."),
        Some(50..) => ("orange", "Ton PC va bien, mais quelques réglages l'aideraient à aller plus vite."),
        Some(_) => ("rouge", "Ton PC est encombré : les conseils ci-dessous peuvent vraiment l'aider."),
    }
}

pub fn conseils(resultat: &Resultat) -> &[String] {
    resultat.bilan.as_ref().map_or(&[], |bilan| bilan.conseils.as_slice())
}

/// Résumé texte à coller dans un message (bouton « Copier le rapport »).
pub fn rapport_texte(resultat: &Resultat) -> String {
    let note = score_global(resultat);
    let mut lignes = vec![
        format!("Bilan santé PC v{} - {}", config::VERSION, resultat.date.format("%d/%m/%Y %H:%M")),
        format!("Score : {} / 100 - {}", note.map_or("?".to_string(), |n| n.to_string()), interpretation(note).1),
    ];
    for cle in &resultat.presents {
        lignes.push(String::new());
        lignes.push(format!("{} : {}", nom(cle), points_module(resultat, cle)));
        match resultat.modules.constats(cle) {
            Some(constats) => lignes.extend(constats.iter().cloned()),
            None => lignes.push(resultat.erreur(cle).unwrap_or("").to_string()),
        }
    }
    if !conseils(resultat).is_empty() {
        lignes.push(String::new());
        lignes.push("Conseils :".to_string());
        lignes.extend(conseils(resultat).iter().enumerate().map(|(i, c)| format!("{}. {c}", i + 1)));
    }
    if let Some(erreur) = resultat.erreur("score") {
        lignes.push(String::new());
        lignes.push(erreur.to_string());
    }
    lignes.push(String::new());
    lignes.push(format!("Analyse faite en {:.0} s (calcul du score v{}).", resultat.duree, config::SCORE_VERSION));
    lignes.join("\n")
}

const STYLE_HTML: &str = r#"
:root { color-scheme: light dark; --fond: #f4f5f9; --carte: #ffffff; --texte: #1d1d1f; --texte-2: #5e5e64;
        --trait: #e3e6ee; --piste: #e8ebf3; --vert: #1e7b34; --orange: #c93400; --rouge: #d70015;
        --vif-vert: #34c759; --vif-orange: #ff9500; --vif-rouge: #ff3b30; --vif-gris: #8e8e93; }
@media (prefers-color-scheme: dark) {
  :root { --fond: #12151f; --carte: #1c2030; --texte: #f5f5f7; --texte-2: #ababb1; --trait: #2c3142;
          --piste: #2a2f40; --vert: #30d158; --orange: #ff9f0a; --rouge: #ff6961;
          --vif-vert: #30d158; --vif-orange: #ff9f0a; --vif-rouge: #ff453a; --vif-gris: #98989e; }
}
* { box-sizing: border-box; }
body { font-family: "Segoe UI Variable Text", "Segoe UI", Arial, sans-serif; max-width: 880px; margin: 0 auto;
       padding: 28px 16px 40px; color: var(--texte); background: var(--fond); line-height: 1.5; font-size: 15px; }
h1, h2, .phrase { font-family: "Segoe UI Variable Display", "Segoe UI", Arial, sans-serif; margin: 0; }
h1 { font-size: 24px; } h2 { font-size: 17px; }
.discret { color: var(--texte-2); font-size: 13px; margin: 2px 0 0; }
.carte { background: var(--carte); border: 1px solid var(--trait); border-radius: 20px; padding: 18px 22px;
         margin: 14px 0; box-shadow: 0 6px 18px rgba(29, 36, 64, .07); }
.tete { display: flex; gap: 28px; align-items: center; }
.anneau { flex: none; }
.phrase { font-size: 21px; font-weight: 700; margin: 8px 0 0; }
.pastille { display: inline-block; border-radius: 9px; padding: 2px 10px; font-size: 12.5px; font-weight: 600;
            white-space: nowrap; }
.pastille.vert { color: var(--vert); background: rgba(52, 199, 89, .16); }
.pastille.orange { color: var(--orange); background: rgba(255, 149, 0, .16); }
.pastille.rouge { color: var(--rouge); background: rgba(255, 59, 48, .14); }
.pastille.gris { color: var(--texte-2); background: rgba(128, 128, 140, .15); }
section header { display: flex; justify-content: space-between; align-items: center; gap: 12px; margin-bottom: 8px; }
section p { margin: 2px 0; color: var(--texte-2); }
p.erreur { color: var(--rouge); }
ol.conseils { margin: 10px 0 0; padding-left: 22px; } ol.conseils li { margin: 8px 0; padding-left: 4px; }
table { border-collapse: collapse; width: 100%; font-size: 13px; margin-top: 12px; }
th, td { text-align: left; padding: 6px 8px; border-bottom: 1px solid var(--trait); overflow-wrap: anywhere;
         vertical-align: top; }
th { color: var(--texte-2); font-weight: 600; }
footer { margin-top: 18px; }
@media print { body { background: #ffffff; } .carte { box-shadow: none; break-inside: avoid; } }
"#;

/// Échappe un texte pour une page HTML, comme html.escape.
pub fn echapper(texte: &str) -> String {
    texte.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#x27;")
}

/// Remplace `cherche` dans `texte`, sans tenir compte des majuscules.
fn remplacer_sans_casse(texte: &str, cherche: &str, par: &str) -> String {
    if cherche.is_empty() {
        return texte.to_string();
    }
    let mut sortie = String::with_capacity(texte.len());
    let mut reste = texte;
    'suite: while !reste.is_empty() {
        let mut lettres = reste.char_indices();
        let mut attendues = cherche.chars();
        loop {
            match attendues.next() {
                None => {
                    let fin = lettres.next().map_or(reste.len(), |(position, _)| position);
                    sortie.push_str(par);
                    reste = &reste[fin..];
                    continue 'suite;
                }
                Some(attendue) => match lettres.next() {
                    Some((_, lettre)) if lettre.to_lowercase().eq(attendue.to_lowercase()) => {}
                    _ => break,
                },
            }
        }
        let premiere = reste.chars().next().expect("reste non vide");
        sortie.push(premiere);
        reste = &reste[premiere.len_utf8()..];
    }
    sortie
}

/// Remplace le dossier personnel (qui contient le nom d'utilisateur) par %USERPROFILE%.
pub fn anonymiser(texte: &str) -> String {
    remplacer_sans_casse(texte, &systeme::maison().to_string_lossy(), "%USERPROFILE%")
}

fn tableau(cle: &str, lignes: &[Vec<String>]) -> String {
    if lignes.is_empty() {
        return String::new();
    }
    let entete: String = colonnes(cle).iter().map(|c| format!("<th>{}</th>", echapper(c))).collect();
    let corps: String = lignes.iter().map(|ligne| {
        let cellules: String = ligne.iter().map(|v| format!("<td>{}</td>", echapper(&anonymiser(v)))).collect();
        format!("<tr>{cellules}</tr>")
    }).collect();
    format!("<table><tr>{entete}</tr>{corps}</table>")
}

/// Le score en anneau, comme dans l'application (dessiné en SVG : rien d'externe).
fn anneau(note: Option<i64>, niveau: &str) -> String {
    let texte = note.map_or("?".to_string(), |n| n.to_string());
    let tour = 2.0 * std::f64::consts::PI * 52.0;
    let arc = match note {
        Some(note) if note != 0 => format!(
            "<circle cx='68' cy='68' r='52' fill='none' stroke='var(--vif-{niveau})' stroke-width='12' \
             stroke-linecap='round' stroke-dasharray='{:.1} {tour:.1}' transform='rotate(-90 68 68)'/>",
            tour * note as f64 / 100.0),
        _ => String::new(),
    };
    format!("<svg class='anneau' width='136' height='136' viewBox='0 0 136 136' role='img' \
             aria-label='Score : {texte} sur 100'>\
             <circle cx='68' cy='68' r='52' fill='none' stroke='var(--piste)' stroke-width='12'/>\
             {arc}<text x='68' y='78' text-anchor='middle' font-size='34' font-weight='700' fill='currentColor'>\
             {texte}</text><text x='68' y='98' text-anchor='middle' font-size='11' fill='var(--texte-2)'>sur 100</text>\
             </svg>")
}

/// Couleur de la pastille des points d'une partie : rouge en erreur, grise hors score.
pub fn niveau_points(resultat: &Resultat, cle: &str) -> &'static str {
    let Some(bilan) = &resultat.bilan else { return "rouge" };
    if resultat.modules.constats(cle).is_none() {
        return "rouge";
    }
    match (bilan.points(cle), bilan.maximum(cle)) {
        (Some(points), Some(maximum)) => niveau_ratio(points as f64 / maximum as f64),
        _ => "gris",
    }
}

/// Rapport autonome (un seul fichier, sans ressource externe), sans nom d'utilisateur, dans l'allure de
/// l'application (clair ou sombre comme le navigateur).
pub fn rapport_html(resultat: &Resultat) -> String {
    let note = score_global(resultat);
    let (niveau, phrase) = interpretation(note);
    let mut parties = vec![
        "<h1>Bilan santé PC</h1>".to_string(),
        format!("<p class='discret'>Analyse du {} · version {} (calcul du score v{})</p>",
                resultat.date.format("%d/%m/%Y à %H:%M"), config::VERSION, config::SCORE_VERSION),
        format!("<div class='carte tete'>{}<div><span class='pastille {niveau}'>{}</span><p class='phrase'>{}</p></div></div>",
                anneau(note, niveau), echapper(etat(niveau)), echapper(phrase)),
    ];
    if !conseils(resultat).is_empty() {
        let liste: String = conseils(resultat).iter().map(|c| format!("<li>{}</li>", echapper(&anonymiser(c)))).collect();
        parties.push(format!("<section class='carte'><h2>Conseils</h2><ol class='conseils'>{liste}</ol></section>"));
    }
    for cle in &resultat.presents {
        let constats = resultat.modules.constats(cle);
        let lignes: Vec<String> = match constats {
            Some(constats) => constats.to_vec(),
            None => vec![resultat.erreur(cle).unwrap_or("").to_string()],
        };
        let classe = if constats.is_none() { " class='erreur'" } else { "" };
        let paragraphes: String = lignes.iter().map(|l| format!("<p{classe}>{}</p>", echapper(&anonymiser(l)))).collect();
        let detail = if constats.is_some() { tableau(cle, &lignes_detail(cle, &resultat.modules)) } else { String::new() };
        parties.push(format!("<section class='carte'><header><h2>{}</h2><span class='pastille {}'>{}</span></header>{paragraphes}{detail}</section>",
                             echapper(nom(cle)), niveau_points(resultat, cle), echapper(&points_module(resultat, cle))));
    }
    if let Some(erreur) = resultat.erreur("score") {
        parties.push(format!("<p class='erreur'>{}</p>", echapper(&anonymiser(erreur))));
    }
    parties.push("<footer class='discret'>Rapport créé sur ce PC par Bilan santé PC. L'application ne modifie rien \
                  sans l'accord de l'utilisateur et n'envoie aucune donnée personnelle.</footer>".to_string());
    format!("<!doctype html>\n<html lang='fr'><head><meta charset='utf-8'>\
             <meta name='viewport' content='width=device-width, initial-scale=1'>\
             <title>Bilan santé PC - {}</title><style>{STYLE_HTML}</style></head><body>{}</body></html>\n",
            resultat.date.format("%d/%m/%Y"), parties.concat())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use windows_sys::Win32::System::Threading::GetThreadPriority;

    use super::*;
    use crate::modules::demarrage::{Demarrage, Programme};
    use crate::modules::disque::GrosDossier;
    use crate::modules::score::tests::{
        alimentation as fausse_alimentation, batterie as fausse_batterie, demarrage as faux_demarrage, disque as faux_disque,
        disque_avec, fichiers as faux_fichiers, jeux as faux_jeux, nvidia, pilotes as faux_pilotes,
        redemarrage as faux_redemarrage, ressources as fausses_ressources, GO,
    };

    /// Les scans des modules : par défaut un PC en forme sans batterie, où l'on remplace certaines parties.
    fn faux_modules(remplacements: Vec<(&'static str, Scan)>) -> Vec<(&'static str, Scan)> {
        let mut defaut: Vec<(&'static str, Scan)> = vec![
            ("demarrage", Box::new(|| Ok(Scanne::Demarrage(Demarrage { constats: vec!["constat démarrage".into()], ..faux_demarrage(5) })))),
            ("disque", Box::new(|| Ok(Scanne::Disque(disque::Disque { constats: vec!["constat disque".into()], ..faux_disque(40.0) })))),
            ("fichiers", Box::new(|| Ok(Scanne::Fichiers(faux_fichiers(0.0, 0.0, 0.0, 0.0))))),
            ("ressources", Box::new(|| Ok(Scanne::Ressources(fausses_ressources(40.0, 10.0))))),
            ("redemarrage", Box::new(|| Ok(Scanne::Redemarrage(faux_redemarrage(1.0, false))))),
            ("alimentation", Box::new(|| Ok(Scanne::Alimentation(fausse_alimentation(Some(2), false))))),
            ("jeux", Box::new(|| Ok(Scanne::Jeux(faux_jeux(144, 144, Some(30), true, false))))),
            ("pilotes", Box::new(|| Ok(Scanne::Pilotes(faux_pilotes(None, Vec::new(), 0, None))))),
            ("batterie", Box::new(|| Ok(Scanne::Batterie(None)))),
        ];
        for (cle, scan) in remplacements {
            let position = defaut.iter().position(|(c, _)| *c == cle).unwrap();
            defaut[position].1 = scan;
        }
        defaut
    }

    fn plante() -> Scan {
        Box::new(|| Err("Access is denied".to_string()))
    }

    fn lancer(remplacements: Vec<(&'static str, Scan)>) -> Resultat {
        analyser_avec(faux_modules(remplacements), &mut |_, _, _| {})
    }

    #[test]
    fn analyse_normale() {
        let r = lancer(Vec::new());
        assert!(r.erreurs.is_empty());
        assert_eq!(score_global(&r), Some(100));
        assert!(!r.presents.contains(&"batterie")); // PC fixe : la batterie n'apparaît pas
    }

    #[test]
    fn un_module_qui_plante_n_empeche_pas_les_autres() {
        let r = lancer(vec![("demarrage", plante()),
                            ("disque", Box::new(|| Ok(Scanne::Disque(faux_disque(90.0)))))]);
        assert_eq!(r.erreurs.len(), 1);
        assert!(r.erreur("demarrage").unwrap().contains("Démarrage"));
        assert_eq!(r.bilan.as_ref().unwrap().points("disque"), Some(6)); // le disque a quand même été évalué
        assert_eq!(score_global(&r), None); // pas de score global trompeur
        let rapport = rapport_texte(&r);
        assert!(rapport.contains("Démarrage : erreur") && rapport.contains("Disque : 6 / 30"));
    }

    #[test]
    fn un_module_qui_panique_est_isole() {
        let r = lancer(vec![("demarrage", Box::new(|| panic!("panne imprévue")))]);
        assert!(r.erreur("demarrage").is_some());
        assert!(r.modules.disque.is_some());
    }

    #[test]
    fn tous_les_modules_plantent() {
        let r = lancer(vec![("demarrage", plante()), ("disque", plante()), ("ressources", plante()), ("batterie", plante())]);
        assert_eq!(r.erreurs.len(), 4);
        assert_eq!(score_global(&r), None);
        assert!(conseils(&r).is_empty());
        assert_eq!(rapport_texte(&r).matches(": erreur").count(), 4);
    }

    #[test]
    fn batterie_hors_score() {
        let r = lancer(vec![("batterie", Box::new(|| {
            let EtatBatterie::Presente(batterie) = fausse_batterie(None) else { unreachable!() };
            Ok(Scanne::Batterie(Some(batterie::Batterie { constats: vec!["Usure non mesurable sur ce PC.".into()], ..batterie })))
        }))]);
        assert_eq!(points_module(&r, "batterie"), "hors score");
        assert_eq!(score_global(&r), Some(100));
    }

    #[test]
    fn niveaux_d_interpretation() {
        for (note, niveau) in [(Some(100), "vert"), (Some(80), "vert"), (Some(79), "orange"), (Some(50), "orange"),
                               (Some(49), "rouge"), (Some(0), "rouge"), (None, "gris")] {
            assert_eq!(interpretation(note).0, niveau);
        }
    }

    #[test]
    fn rapport_avec_conseils() {
        let rapport = rapport_texte(&lancer(vec![
            ("demarrage", Box::new(|| Ok(Scanne::Demarrage(faux_demarrage(40))))),
            ("disque", Box::new(|| Ok(Scanne::Disque(faux_disque(99.0))))),
        ]));
        assert!(rapport.contains("Score : 40 / 100"));
        assert!(rapport.contains("1. ") && rapport.contains("Conseils :"));
    }

    #[test]
    fn rapport_html_sans_nom_utilisateur() {
        let maison = systeme::maison().to_string_lossy().into_owned();
        let chemin_outil = format!(r"{maison}\AppData\outil.exe");
        let chemin_downloads = format!(r"{maison}\Downloads");
        let r = lancer(vec![
            ("demarrage", Box::new(move || {
                let programme = Programme { nom: "<script>alert(1)</script>".into(), chemin: chemin_outil.clone(),
                                            editeur: None, source: "Registre".into(), actif: true };
                Ok(Scanne::Demarrage(Demarrage { programmes: vec![programme; 12], ..Default::default() }))
            })),
            ("disque", Box::new(move || {
                let gros = vec![GrosDossier { chemin: chemin_downloads.clone(), taille: 9 * GO }];
                Ok(Scanne::Disque(disque_avec(90.0, gros)))
            })),
            ("ressources", plante()),
        ]);
        let page = rapport_html(&r);
        assert!(!page.to_lowercase().contains(&maison.to_lowercase())); // ni le profil, ni le chemin du journal
        assert!(page.contains(r"%USERPROFILE%\Downloads") && page.contains(r"%USERPROFILE%\AppData\outil.exe"));
        assert!(!page.contains("<script>") && page.contains("&lt;script&gt;")); // texte échappé
        assert!(!page.contains("src=") && !page.contains("<link")); // un seul fichier, sans ressource externe
        assert!(page.contains("Conseils")
                && page.contains("<h2>Mémoire et processeur</h2><span class='pastille rouge'>erreur</span>"));
        assert!(page.contains("aria-label='Score : ? sur 100'")); // analyse incomplète : pas de score
    }

    #[test]
    fn rapport_html_reprend_les_tableaux_de_l_application() {
        let r = lancer(vec![("pilotes", Box::new(|| {
            Ok(Scanne::Pilotes(faux_pilotes(Some(nvidia("617.14", Some("621.01"))), Vec::new(), 1, None)))
        }))]);
        let page = rapport_html(&r);
        assert!(page.contains("<th>Pilote installé</th>") && page.contains("621.01 disponible (NVIDIA)")); // comme la carte Pilotes
        assert!(page.contains("<th>Élément</th>") && page.contains("Disque C:"));
    }

    #[test]
    fn arriere_plan_baisse_puis_retablit_la_priorite() {
        let priorite = || unsafe { GetThreadPriority(GetCurrentThread()) };
        let avant = priorite();
        {
            let _priorite = ArrierePlan::commencer();
            assert!(priorite() < avant);
        }
        assert_eq!(priorite(), avant);
    }

    #[test]
    fn progression() {
        // Un module qui plante n'arrête pas la progression.
        let mut etapes: Vec<(usize, usize, String)> = Vec::new();
        analyser_avec(faux_modules(vec![("demarrage", plante())]),
                      &mut |finies, total, nom| etapes.push((finies, total, nom.to_string())));
        assert_eq!(etapes[0].0, 0); // au départ : aucune partie finie
        assert_eq!(etapes[0].2, "Démarrage");
        // Puis une de plus à chaque partie finie.
        assert_eq!(etapes.iter().map(|e| e.0).collect::<Vec<_>>(), (0..NOMS.len()).collect::<Vec<_>>());
        assert!(etapes.iter().all(|e| e.1 == NOMS.len() && NOMS.iter().any(|(_, nom)| *nom == e.2)));
    }

    #[test]
    fn modules_lances_en_meme_temps() {
        // La durée est celle du module le plus long, pas la somme ; les résultats restent dans l'ordre d'affichage.
        fn lent(lire: fn() -> Scanne) -> Scan {
            Box::new(move || {
                std::thread::sleep(Duration::from_millis(400));
                Ok(lire())
            })
        }
        let debut = Instant::now();
        let r = lancer(vec![("demarrage", lent(|| Scanne::Demarrage(faux_demarrage(5)))),
                            ("disque", lent(|| Scanne::Disque(faux_disque(40.0)))),
                            ("ressources", lent(|| Scanne::Ressources(fausses_ressources(40.0, 10.0))))]);
        assert!(debut.elapsed() < Duration::from_secs(1)); // trois modules de 0,4 s : 1,2 s l'un après l'autre
        assert_eq!(r.presents, NOMS.iter().map(|(cle, _)| *cle).filter(|cle| *cle != "batterie").collect::<Vec<_>>());
        assert_eq!(score_global(&r), Some(100));
    }

    #[test]
    fn resultat_d_une_analyse_en_echec() {
        let r = echec();
        assert_eq!(score_global(&r), None);
        assert!(conseils(&r).is_empty());
        assert!(rapport_texte(&r).contains("n'a pas pu aboutir"));
    }

    #[test]
    fn anonymisation_sans_tenir_compte_des_majuscules() {
        assert_eq!(remplacer_sans_casse(r"c:\USERS\Moi\x.txt et C:\users\moi", r"C:\Users\moi", "%U%"), r"%U%\x.txt et %U%");
    }

    #[test]
    fn echappement_comme_python() {
        assert_eq!(echapper(r#"<a href="x">l'été & co</a>"#), "&lt;a href=&quot;x&quot;&gt;l&#x27;été &amp; co&lt;/a&gt;");
    }
}
