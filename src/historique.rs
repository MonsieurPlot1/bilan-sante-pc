//! Historique des analyses : un fichier JSON local dans %LOCALAPPDATA%\BilanSantePC.
//!
//! Seulement des chiffres (date, scores, espace utilisé) : aucun nom de programme ni de fichier.
//! Rien n'est envoyé ailleurs.

use std::fs;
use std::path::{Path, PathBuf};

use chrono::{Datelike, NaiveDate, NaiveDateTime, TimeDelta};
use serde::Serialize;
use serde_json::{Map, Value};

use crate::analyse::Resultat;
use crate::config;
use crate::dernier_bilan;
use crate::journal;
use crate::modules::disque::taille_lisible;
use crate::modules::pilotes::MOIS;
use crate::modules::score::disque_systeme;

const NB_MAX_ENTREES: usize = 200; // le fichier ne grossit pas sans fin
const NB_POINTS_GRAPHIQUE: usize = 20;
const SEUIL_DISQUE: i64 = 500 * 1024 * 1024; // en dessous, la différence d'espace disque n'est pas signalée
// Évolution du disque sur le dernier mois : au moins une semaine de recul, signalée à partir de 1 Go.
const RECUL_MIN: TimeDelta = TimeDelta::days(7);
const RECUL_MAX: TimeDelta = TimeDelta::days(30);
const SEUIL_TENDANCE: i64 = 1024 * 1024 * 1024;
// Prévision « le disque sera plein » : pas au-delà de six mois (trop incertain), et « d'ici demain » en dessous de deux jours.
const PREVISION_JOURS_MAX: f64 = 180.0;
const PREVISION_JOURS_DEMAIN: f64 = 2.0;
const SECONDES_PAR_JOUR: f64 = 86_400.0;
const GO: f64 = 1024.0 * 1024.0 * 1024.0;

/// Une analyse enregistrée. Le JSON lu est gardé tel quel : les entrées déjà là sont réécrites sans changement.
#[derive(Clone, Debug, PartialEq)]
pub struct Entree {
    brut: Map<String, Value>,
    pub date: NaiveDateTime,
    pub score: f64,
    pub scores: Vec<(String, f64)>,
    pub disque_utilise: Option<f64>,
    pub score_version: Option<i64>,
}

/// Date telle que l'enregistre l'application, avec les autres formes ISO qu'on peut trouver dans un fichier.
fn lire_date(texte: &str) -> Option<NaiveDateTime> {
    ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%d %H:%M:%S%.f", "%Y-%m-%dT%H:%M"]
        .iter()
        .find_map(|format| NaiveDateTime::parse_from_str(texte, format).ok())
}

impl Entree {
    /// L'entrée si elle a les champs dont se servent la comparaison et le graphique, au bon format.
    fn lire(valeur: Value) -> Option<Entree> {
        let Value::Object(brut) = valeur else { return None };
        let date = lire_date(brut.get("date")?.as_str()?)?;
        let score = match brut.get("score")? {
            Value::Number(nombre) => nombre.as_f64()?,
            _ => return None,
        };
        let Value::Object(lus) = brut.get("scores")? else { return None };
        let scores = lus.iter().map(|(cle, points)| Some((cle.clone(), points.as_f64()?))).collect::<Option<Vec<_>>>()?;
        let disque_utilise = match brut.get("disque_utilise") {
            None | Some(Value::Null) => None,
            Some(Value::Number(nombre)) => Some(nombre.as_f64()?),
            Some(_) => return None,
        };
        let score_version = brut.get("score_version").and_then(Value::as_i64);
        Some(Entree { brut, date, score, scores, disque_utilise, score_version })
    }

    fn points(&self, cle: &str) -> Option<f64> {
        self.scores.iter().find(|(nom, _)| nom == cle).map(|(_, points)| *points)
    }
}

pub fn fichier(dossier: &Path) -> PathBuf {
    dossier.join("historique.json")
}

/// Entrées de l'historique, de la plus ancienne à la plus récente (sans celles qui sont abîmées).
pub fn charger(dossier: &Path) -> Vec<Entree> {
    let chemin = fichier(dossier);
    let contenu = match fs::read(&chemin) {
        Ok(contenu) => contenu,
        Err(erreur) if erreur.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
        Err(erreur) => return mettre_de_cote(&chemin, &erreur.to_string()),
    };
    let entrees = match serde_json::from_slice::<Value>(&contenu) {
        Ok(entrees) => entrees,
        Err(erreur) => return mettre_de_cote(&chemin, &erreur.to_string()),
    };
    let Value::Array(entrees) = entrees else { return Vec::new() };
    let total = entrees.len();
    let lisibles: Vec<Entree> = entrees.into_iter().filter_map(Entree::lire).collect();
    if lisibles.len() < total {
        // Une entrée abîmée ferait planter le graphique : elle est écartée.
        journal::avertissement("historique", &format!("{} entrée(s) abîmée(s) écartée(s) de l'historique",
                                                      total - lisibles.len()));
    }
    lisibles
}

/// Fichier abîmé : on le met de côté plutôt que de l'écraser, et on repart de zéro.
fn mettre_de_cote(chemin: &Path, erreur: &str) -> Vec<Entree> {
    journal::erreur("historique", &format!("Historique illisible, mis de côté : {erreur}"));
    let _ = fs::rename(chemin, chemin.with_extension("abime.json"));
    Vec::new()
}

/// Chiffres à garder d'une analyse, ou None si elle est incomplète (rien de fiable à comparer).
pub fn entree(resultat: &Resultat) -> Option<Entree> {
    let bilan = resultat.bilan.as_ref()?;
    let score = bilan.score?;
    let systeme = resultat.modules.disque.as_ref().and_then(|disque| disque_systeme(&disque.disques));
    let mut brut = Map::new();
    brut.insert("date".into(), resultat.date.format("%Y-%m-%dT%H:%M:%S").to_string().into());
    brut.insert("score_version".into(), bilan.version.into());
    brut.insert("score".into(), score.into());
    let scores: Map<String, Value> = bilan.scores.iter().map(|(cle, points)| (cle.to_string(), (*points).into())).collect();
    brut.insert("scores".into(), scores.into());
    brut.insert("disque_utilise".into(), systeme.map_or(Value::Null, |systeme| systeme.utilise.into()));
    Entree::lire(Value::Object(brut))
}

/// Ajoute l'analyse à l'historique et renvoie l'historique à jour.
pub fn enregistrer(resultat: &Resultat, dossier: &Path) -> Vec<Entree> {
    let mut entrees = charger(dossier);
    let Some(nouvelle) = entree(resultat) else { return entrees };
    entrees.push(nouvelle);
    if entrees.len() > NB_MAX_ENTREES {
        entrees.drain(..entrees.len() - NB_MAX_ENTREES);
    }
    if let Err(erreur) = ecrire(&entrees, dossier) {
        journal::erreur("historique", &format!("Impossible d'enregistrer l'historique : {erreur}"));
    }
    entrees
}

fn ecrire(entrees: &[Entree], dossier: &Path) -> std::io::Result<()> {
    let chemin = fichier(dossier);
    let temporaire = chemin.with_extension("tmp");
    fs::create_dir_all(dossier)?;
    let lignes: Vec<&Map<String, Value>> = entrees.iter().map(|entree| &entree.brut).collect();
    let mut sortie = Vec::new();
    let mut ecriture = serde_json::Serializer::with_formatter(&mut sortie, serde_json::ser::PrettyFormatter::with_indent(b" "));
    lignes.serialize(&mut ecriture)?;
    fs::write(&temporaire, sortie)?;
    fs::rename(temporaire, chemin) // remplacement d'un coup : jamais de fichier à moitié écrit
}

/// Efface tout ce que l'application a gardé des analyses : l'historique, et le dernier bilan réaffiché à l'ouverture.
pub fn effacer(dossier: &Path) -> std::io::Result<()> {
    match fs::remove_file(fichier(dossier)) {
        Err(erreur) if erreur.kind() != std::io::ErrorKind::NotFound => Err(erreur),
        _ => dernier_bilan::effacer(dossier),
    }
}

/// Les derniers scores calculés avec la version actuelle du calcul, pour le graphique.
pub fn serie(entrees: &[Entree]) -> Vec<Entree> {
    let gardees: Vec<&Entree> = entrees.iter().filter(|e| e.score_version == Some(config::SCORE_VERSION)).collect();
    gardees[gardees.len().saturating_sub(NB_POINTS_GRAPHIQUE)..].iter().map(|e| (*e).clone()).collect()
}

fn nombre(valeur: f64) -> String {
    if valeur.fract() == 0.0 { format!("{}", valeur as i64) } else { format!("{valeur}") }
}

fn ecart(valeur: f64) -> String {
    if valeur > 0.0 { format!("+{}", nombre(valeur)) } else if valeur == 0.0 { "=".to_string() } else { nombre(valeur) }
}

/// Les deux analyses entre lesquelles l'évolution du disque se mesure : (référence, dernière), ou None.
///
/// Référence : la plus ancienne analyse du dernier mois qui a au moins une semaine (sinon, pas assez de recul).
fn reference_disque(entrees: &[Entree]) -> Option<(&Entree, &Entree)> {
    let derniere = entrees.last()?;
    derniere.disque_utilise?;
    let reference = entrees.iter().find(|e| {
        let recul = derniere.date - e.date;
        e.disque_utilise.is_some() && RECUL_MIN <= recul && recul <= RECUL_MAX
    })?;
    Some((reference, derniere))
}

/// Évolution de l'espace utilisé sur le disque de Windows sur le dernier mois, ou None.
pub fn tendance_disque(entrees: &[Entree]) -> Option<String> {
    let (reference, derniere) = reference_disque(entrees)?;
    let difference = (derniere.disque_utilise? - reference.disque_utilise?) as i64;
    if difference.abs() < SEUIL_TENDANCE {
        return None;
    }
    let sens = if difference > 0 { "de plus" } else { "de moins" };
    Some(format!("Depuis le {} : {} {sens} utilisés sur le disque de Windows", reference.date.format("%d/%m"),
                 taille_lisible(difference.abs())))
}

/// « 0,7 Go » de plus par jour, ou « 35 Mo » quand c'est trop peu pour se compter en Go.
fn rythme_lisible(octets_par_jour: f64) -> String {
    let go = octets_par_jour / GO;
    if go < 0.05 { format!("{:.0} Mo", go * 1024.0) } else { format!("{go:.1} Go").replace('.', ",") }
}

/// « 3 janvier », avec l'année si ce n'est pas celle d'aujourd'hui.
fn jour_lisible(jour: NaiveDate, aujourd_hui: NaiveDate) -> String {
    let numero = if jour.day() == 1 { "1er".to_string() } else { jour.day().to_string() };
    let annee = if jour.year() == aujourd_hui.year() { String::new() } else { format!(" {}", jour.year()) };
    format!("{numero} {}{annee}", MOIS[jour.month0() as usize])
}

/// Quand le disque de Windows (de `total` octets) sera plein, s'il continue à se remplir au rythme du dernier mois.
///
/// Même référence que `tendance_disque`. None s'il n'y a rien à annoncer : pas assez de recul, moins de 1 Go de plus
/// sur la période (ou un disque qui se vide), disque déjà plein, ou plein dans plus de six mois.
pub fn prevision_disque(entrees: &[Entree], total: i64, maintenant: NaiveDateTime) -> Option<String> {
    let (reference, derniere) = reference_disque(entrees)?;
    let utilise = derniere.disque_utilise?;
    let (gagne, libre) = (utilise - reference.disque_utilise?, total as f64 - utilise);
    if gagne < SEUIL_TENDANCE as f64 || libre <= 0.0 {
        return None;
    }
    let jours = |duree: TimeDelta| duree.num_seconds() as f64 / SECONDES_PAR_JOUR;
    let rythme = gagne / jours(derniere.date - reference.date); // octets de plus par jour
    // Compté depuis maintenant : le dernier bilan peut dater (il est réaffiché à l'ouverture).
    let restants = libre / rythme - jours(maintenant - derniere.date);
    if restants > PREVISION_JOURS_MAX {
        return None;
    }
    let debut = format!("À ce rythme ({} de plus par jour depuis le {}), le disque de Windows",
                        rythme_lisible(rythme), reference.date.format("%d/%m"));
    Some(if restants <= 0.0 {
        format!("{debut} est sans doute déjà presque plein.") // jamais une date passée
    } else if restants < PREVISION_JOURS_DEMAIN {
        format!("{debut} sera plein d'ici demain.")
    } else {
        let plein = maintenant + TimeDelta::seconds((restants * SECONDES_PAR_JOUR) as i64);
        format!("{debut} sera plein vers le {}.", jour_lisible(plein.date(), maintenant.date()))
    })
}

/// La prévision pour le disque de Windows d'une analyse (sa taille vient de la partie Disque), ou None. Rien non plus
/// pour une analyse incomplète : elle n'est pas dans l'historique, qui s'arrête alors à une analyse plus ancienne.
pub fn prevision(resultat: &Resultat, entrees: &[Entree], maintenant: NaiveDateTime) -> Option<String> {
    resultat.bilan.as_ref()?.score?;
    let systeme = disque_systeme(&resultat.modules.disque.as_ref()?.disques)?;
    prevision_disque(entrees, systeme.total, maintenant)
}

/// Lignes « Depuis la dernière fois » entre les deux dernières analyses, puis l'évolution du disque.
pub fn comparer(entrees: &[Entree], noms: &[(&str, &str)]) -> Vec<String> {
    let [.., avant, apres] = entrees else {
        return vec!["Première analyse enregistrée : la comparaison sera possible la prochaine fois.".to_string()];
    };
    let tendance = tendance_disque(entrees);
    if avant.score_version != apres.score_version {
        // L'espace disque ne dépend pas du calcul du score : son évolution reste valable.
        let mut lignes = vec!["Nouvelle version du calcul, pas de comparaison possible.".to_string()];
        lignes.extend(tendance);
        return lignes;
    }
    let mut lignes = vec![format!("Score : {} ({})", nombre(apres.score), ecart(apres.score - avant.score))];
    for (cle, nom) in noms {
        if let (Some(maintenant), Some(alors)) = (apres.points(cle), avant.points(cle)) {
            lignes.push(format!("{nom} : {} ({})", nombre(maintenant), ecart(maintenant - alors)));
        }
    }
    if let (Some(alors), Some(maintenant)) = (avant.disque_utilise, apres.disque_utilise) {
        let difference = (maintenant - alors) as i64;
        if difference.abs() >= SEUIL_DISQUE {
            let sens = if difference > 0 { "de plus" } else { "de moins" };
            lignes.push(format!("Disque : {} {sens} utilisés", taille_lisible(difference.abs())));
        }
    }
    lignes.push(format!("(comparé à l'analyse du {})", avant.date.format("%d/%m/%Y à %H:%M")));
    lignes.extend(tendance);
    lignes
}

#[cfg(test)]
mod tests {
    use chrono::{Days, NaiveDate};
    use serde_json::json;

    use super::*;
    use crate::modules::disque::{Disque, GrosDossier, InfoDisque};
    use crate::modules::score::Bilan;
    use crate::modules::Modules;

    const GO: f64 = 1024.0 * 1024.0 * 1024.0;
    const NOMS: [(&str, &str); 2] = [("demarrage", "Démarrage"), ("disque", "Disque")];

    fn debut() -> NaiveDateTime {
        NaiveDate::from_ymd_opt(2026, 10, 1).unwrap().and_hms_opt(9, 0, 0).unwrap()
    }

    /// Résultat d'analyse minimal ; score None = analyse incomplète.
    fn resultat(score: Option<i64>, utilise: f64, jours: u64, version: i64) -> Resultat {
        let scores = match score {
            Some(score) => vec![("demarrage", 30), ("disque", score - 30)],
            None => vec![("demarrage", 30)],
        };
        let disque = Disque {
            disques: vec![InfoDisque { disque: "C:\\".into(), utilise: (utilise * GO) as i64, pourcentage: 50.0, ..Default::default() }],
            gros_dossiers: vec![GrosDossier { chemin: r"C:\Users\secret\Downloads".into(), taille: GO as i64 }],
            ..Default::default()
        };
        Resultat { date: debut() + Days::new(jours), modules: Modules { disque: Some(disque), ..Default::default() },
                   bilan: Some(Bilan { score, scores, version, ..Default::default() }), ..Default::default() }
    }

    fn r(score: i64, utilise: f64, jours: u64) -> Resultat {
        resultat(Some(score), utilise, jours, config::SCORE_VERSION)
    }

    #[test]
    fn enregistre_seulement_des_chiffres() {
        let dossier = tempfile::tempdir().unwrap();
        enregistrer(&r(70, 50.0, 0), dossier.path());
        let contenu = fs::read_to_string(fichier(dossier.path())).unwrap();
        assert!(!contenu.contains("secret") && !contenu.contains("Downloads"));
        assert_eq!(serde_json::from_str::<Value>(&contenu).unwrap(),
                   json!([{"date": "2026-10-01T09:00:00", "score_version": config::SCORE_VERSION, "score": 70,
                           "scores": {"demarrage": 30, "disque": 40}, "disque_utilise": (50.0 * GO) as i64}]));
    }

    #[test]
    fn analyse_incomplete_non_enregistree() {
        let dossier = tempfile::tempdir().unwrap();
        assert!(enregistrer(&resultat(None, 50.0, 0, config::SCORE_VERSION), dossier.path()).is_empty());
        assert!(!fichier(dossier.path()).exists());
    }

    #[test]
    fn comparaison() {
        let dossier = tempfile::tempdir().unwrap();
        enregistrer(&r(67, 53.0, 0), dossier.path());
        let entrees = enregistrer(&r(72, 50.0, 1), dossier.path());
        assert_eq!(comparer(&entrees, &NOMS), ["Score : 72 (+5)", "Démarrage : 30 (=)", "Disque : 42 (+5)",
                                               "Disque : 3,0 Go de moins utilisés",
                                               "(comparé à l'analyse du 01/10/2026 à 09:00)"]);
    }

    #[test]
    fn petite_difference_disque_ignoree() {
        let dossier = tempfile::tempdir().unwrap();
        enregistrer(&r(70, 50.0, 0), dossier.path());
        let entrees = enregistrer(&r(70, 50.1, 1), dossier.path());
        assert!(!comparer(&entrees, &NOMS).iter().any(|ligne| ligne.contains("utilisés")));
    }

    #[test]
    fn premiere_analyse() {
        let dossier = tempfile::tempdir().unwrap();
        let entrees = enregistrer(&r(70, 50.0, 0), dossier.path());
        assert!(comparer(&entrees, &NOMS)[0].contains("Première analyse"));
    }

    #[test]
    fn versions_differentes_pas_comparees() {
        let dossier = tempfile::tempdir().unwrap();
        enregistrer(&resultat(Some(90), 50.0, 0, 1), dossier.path());
        let entrees = enregistrer(&r(60, 50.0, 1), dossier.path());
        assert_eq!(comparer(&entrees, &NOMS), ["Nouvelle version du calcul, pas de comparaison possible."]);
        // La v1 n'est pas dans le graphique.
        assert_eq!(serie(&entrees).iter().map(|e| e.score).collect::<Vec<_>>(), [60.0]);
    }

    #[test]
    fn evolution_du_disque_sur_le_mois() {
        let dossier = tempfile::tempdir().unwrap();
        enregistrer(&r(70, 40.0, 0), dossier.path()); // plus d'un mois avant : ignorée
        enregistrer(&r(70, 50.0, 10), dossier.path()); // référence : la plus ancienne du mois
        enregistrer(&r(70, 60.0, 20), dossier.path());
        let entrees = enregistrer(&r(70, 62.0, 35), dossier.path());
        let lignes = comparer(&entrees, &NOMS);
        assert!(lignes[lignes.len() - 2].starts_with("(comparé à l'analyse du 21/10/2026"));
        assert_eq!(lignes.last().unwrap(), "Depuis le 11/10 : 12,0 Go de plus utilisés sur le disque de Windows");
    }

    #[test]
    fn pas_d_evolution_sans_assez_de_recul() {
        let dossier = tempfile::tempdir().unwrap();
        enregistrer(&r(70, 40.0, 0), dossier.path());
        let entrees = enregistrer(&r(70, 50.0, 6), dossier.path()); // moins d'une semaine
        assert_eq!(tendance_disque(&entrees), None);
        assert_eq!(tendance_disque(&[]), None);
    }

    #[test]
    fn evolution_meme_apres_changement_de_calcul() {
        let dossier = tempfile::tempdir().unwrap();
        enregistrer(&resultat(Some(90), 55.0, 0, 1), dossier.path());
        let entrees = enregistrer(&r(60, 50.0, 8), dossier.path());
        assert_eq!(comparer(&entrees, &NOMS), ["Nouvelle version du calcul, pas de comparaison possible.",
                                               "Depuis le 01/10 : 5,0 Go de moins utilisés sur le disque de Windows"]);
    }

    #[test]
    fn serie_limitee_a_20() {
        let dossier = tempfile::tempdir().unwrap();
        for jour in 0..25 {
            enregistrer(&r(50 + jour, 50.0, jour as u64), dossier.path());
        }
        let scores: Vec<i64> = serie(&charger(dossier.path())).iter().map(|e| e.score as i64).collect();
        assert_eq!(scores, (55..75).collect::<Vec<_>>());
    }

    #[test]
    fn test_effacer() {
        let dossier = tempfile::tempdir().unwrap();
        enregistrer(&r(70, 50.0, 0), dossier.path());
        effacer(dossier.path()).unwrap();
        assert!(charger(dossier.path()).is_empty());
        effacer(dossier.path()).unwrap(); // déjà effacé : pas d'erreur
    }

    #[test]
    fn fichier_abime_mis_de_cote() {
        let dossier = tempfile::tempdir().unwrap();
        fs::write(fichier(dossier.path()), "{pas du json").unwrap();
        assert!(charger(dossier.path()).is_empty());
        assert!(dossier.path().join("historique.abime.json").exists());
        assert_eq!(enregistrer(&r(70, 50.0, 0), dossier.path())[0].score, 70.0);
    }

    #[test]
    fn entrees_abimees_ecartees() {
        // Une entrée abîmée (modifiée à la main…) ferait planter le graphique : seules les bonnes sont gardées.
        let dossier = tempfile::tempdir().unwrap();
        let bonne = entree(&r(70, 50.0, 0)).unwrap();
        let date = bonne.brut["date"].clone();
        let tout = json!([{"date": "hier", "score": 50, "scores": {}}, {"date": date, "score": "70", "scores": {}},
                          {"date": date, "score": 70}, "texte", null, Value::Object(bonne.brut.clone())]);
        fs::write(fichier(dossier.path()), tout.to_string()).unwrap();
        assert_eq!(charger(dossier.path()), [bonne]);
    }

    #[test]
    fn historique_de_la_version_python_garde_tel_quel() {
        // Les entrées écrites par les anciennes versions se relisent et se réécrivent sans changement.
        let dossier = tempfile::tempdir().unwrap();
        let ancien = r#"[
 {
  "date": "2026-10-13T19:55:01",
  "score": 85.5,
  "scores": {"demarrage": 25, "disque": 20},
  "disque_utilise": 123456789012
 }
]"#;
        fs::write(fichier(dossier.path()), ancien).unwrap();
        let entrees = enregistrer(&r(70, 50.0, 0), dossier.path());
        assert_eq!(entrees.len(), 2);
        assert_eq!(entrees[0].score_version, None);
        let relu: Value = serde_json::from_slice(&fs::read(fichier(dossier.path())).unwrap()).unwrap();
        assert_eq!(relu[0], serde_json::from_str::<Value>(ancien).unwrap()[0]);
    }

    #[test]
    fn effacer_retire_aussi_le_dernier_bilan() {
        let dossier = tempfile::tempdir().unwrap();
        let analyse = r(70, 50.0, 0);
        enregistrer(&analyse, dossier.path());
        dernier_bilan::enregistrer(&analyse, dossier.path());
        assert!(dernier_bilan::charger(dossier.path()).is_some());
        effacer(dossier.path()).unwrap();
        assert!(charger(dossier.path()).is_empty() && dernier_bilan::charger(dossier.path()).is_none());
        assert!(!fichier(dossier.path()).exists() && !dernier_bilan::fichier(dossier.path()).exists());
        // Même sans historique (jamais écrit, ou mis de côté), le dernier bilan est effacé.
        dernier_bilan::enregistrer(&analyse, dossier.path());
        effacer(dossier.path()).unwrap();
        assert!(!dernier_bilan::fichier(dossier.path()).exists());
    }

    // --- Prévision du disque plein ---

    /// Entrées de l'historique, sans fichier : (Go utilisés, jours après le 1er octobre 2026 à 9 h).
    fn entrees(mesures: &[(f64, u64)]) -> Vec<Entree> {
        mesures.iter().map(|(utilise, jours)| entree(&r(70, *utilise, *jours)).unwrap()).collect()
    }

    fn jour(jours: u64) -> NaiveDateTime {
        debut() + Days::new(jours)
    }

    fn go(valeur: f64) -> i64 {
        (valeur * GO) as i64
    }

    /// 14 Go de plus en 20 jours (0,7 Go par jour), dernière analyse le 21 octobre.
    fn remplissage() -> Vec<Entree> {
        entrees(&[(50.0, 0), (64.0, 20)])
    }

    #[test]
    fn prevision_du_disque_plein() {
        // Disque de 100 Go : il en reste 36, pleins en 51 jours et demi, le 11 décembre.
        assert_eq!(prevision_disque(&remplissage(), go(100.0), jour(20)).unwrap(),
                   "À ce rythme (0,7 Go de plus par jour depuis le 01/10), le disque de Windows sera plein vers le 11 décembre.");
        // Bilan réaffiché dix jours plus tard : la date annoncée ne bouge pas.
        assert!(prevision_disque(&remplissage(), go(100.0), jour(30)).unwrap().ends_with("sera plein vers le 11 décembre."));
    }

    #[test]
    fn prevision_avec_l_annee_si_ce_n_est_pas_la_meme() {
        // 51,8 Go libres : pleins 74 jours après le 21 octobre, le 3 janvier 2027.
        assert!(prevision_disque(&remplissage(), go(115.8), jour(20)).unwrap().ends_with("sera plein vers le 3 janvier 2027."));
        let nouvel_an = NaiveDate::from_ymd_opt(2027, 1, 1).unwrap().and_hms_opt(0, 0, 0).unwrap();
        assert!(prevision_disque(&remplissage(), go(115.8), nouvel_an).unwrap().ends_with("sera plein vers le 3 janvier."));
        let mars = NaiveDate::from_ymd_opt(2027, 3, 1).unwrap();
        assert_eq!(jour_lisible(mars, mars), "1er mars");
        assert_eq!(jour_lisible(NaiveDate::from_ymd_opt(2026, 8, 31).unwrap(), mars), "31 août 2026");
    }

    #[test]
    fn prevision_avec_la_meme_reference_que_l_evolution() {
        // La plus ancienne analyse du dernier mois (le 11 octobre) : 12 Go de plus en 25 jours.
        let lues = entrees(&[(40.0, 0), (50.0, 10), (60.0, 20), (62.0, 35)]);
        assert!(tendance_disque(&lues).unwrap().starts_with("Depuis le 11/10 : 12,0 Go de plus"));
        assert!(prevision_disque(&lues, go(100.0), jour(35)).unwrap().starts_with("À ce rythme (0,5 Go de plus par jour depuis le 11/10)"));
    }

    #[test]
    fn pas_de_prevision_sans_raison() {
        let prevoir = |mesures: &[(f64, u64)], total: f64| prevision_disque(&entrees(mesures), go(total), jour(mesures.last().unwrap().1));
        assert_eq!(prevoir(&[(50.0, 0), (50.9, 20)], 55.0), None); // moins de 1 Go de plus sur la période
        assert_eq!(prevoir(&[(50.0, 0), (50.0, 20)], 55.0), None);
        assert_eq!(prevoir(&[(60.0, 0), (50.0, 20)], 55.0), None); // le disque se vide
        assert_eq!(prevoir(&[(50.0, 0), (64.0, 6)], 100.0), None); // pas assez de recul : moins d'une semaine
        assert_eq!(prevoir(&[(50.0, 0), (64.0, 31)], 100.0), None); // aucune analyse dans le dernier mois
        assert_eq!(prevoir(&[(64.0, 20)], 100.0), None); // une seule analyse
        assert_eq!(prevision_disque(&[], go(100.0), jour(0)), None);
        assert_eq!(prevoir(&[(50.0, 0), (64.0, 20)], 64.0), None); // déjà plein : rien à prévoir
        assert_eq!(prevoir(&[(50.0, 0), (64.0, 20)], 0.0), None); // taille du disque inconnue
    }

    #[test]
    fn pas_de_prevision_au_dela_de_six_mois() {
        // 0,5 Go par jour : 90,5 Go libres font 181 jours, 89,5 Go en font 179.
        let lues = entrees(&[(50.0, 0), (60.0, 20)]);
        assert_eq!(prevision_disque(&lues, go(150.5), jour(20)), None);
        assert!(prevision_disque(&lues, go(149.5), jour(20)).unwrap().contains("sera plein vers le 18 avril 2027."));
        // Compté depuis aujourd'hui : dix jours plus tard, 181 jours sont devenus 171.
        assert!(prevision_disque(&lues, go(150.5), jour(30)).is_some());
    }

    #[test]
    fn prevision_toute_proche_ou_deja_passee() {
        // 1 Go libre à 0,7 Go par jour : un jour et demi.
        assert_eq!(prevision_disque(&remplissage(), go(65.0), jour(20)).unwrap(),
                   "À ce rythme (0,7 Go de plus par jour depuis le 01/10), le disque de Windows sera plein d'ici demain.");
        // 1,5 Go libre : un peu plus de deux jours, la date est donnée.
        assert!(prevision_disque(&remplissage(), go(65.5), jour(20)).unwrap().ends_with("sera plein vers le 23 octobre."));
        // Bilan réaffiché 60 jours après, alors que le disque devait être plein au bout de 51 : pas de date passée.
        assert_eq!(prevision_disque(&remplissage(), go(100.0), jour(80)).unwrap(),
                   "À ce rythme (0,7 Go de plus par jour depuis le 01/10), le disque de Windows est sans doute déjà presque plein.");
    }

    #[test]
    fn rythme_en_go_ou_en_mo() {
        assert_eq!(rythme_lisible(0.7 * GO), "0,7 Go");
        assert_eq!(rythme_lisible(12.34 * GO), "12,3 Go");
        assert_eq!(rythme_lisible(0.034 * GO), "35 Mo"); // 1 Go en un mois : « 0,0 Go » ne dirait rien
        // Disque presque plein qui se remplit lentement : 1,02 Go en 30 jours, 3,98 Go libres.
        assert!(prevision_disque(&entrees(&[(50.0, 0), (51.02, 30)]), go(55.0), jour(30)).unwrap()
            .starts_with("À ce rythme (35 Mo de plus par jour depuis le 01/10)"));
    }

    #[test]
    fn prevision_d_une_analyse() {
        // La taille du disque de Windows vient de la partie Disque de l'analyse.
        let mut analyse = r(70, 64.0, 20);
        analyse.modules.disque.as_mut().unwrap().disques[0].total = go(100.0);
        assert_eq!(prevision(&analyse, &remplissage(), jour(20)), prevision_disque(&remplissage(), go(100.0), jour(20)));
        assert!(prevision(&analyse, &remplissage(), jour(20)).is_some());
        // Analyse incomplète (elle n'est pas dans l'historique) ou partie Disque en panne : rien.
        let mut incomplete = resultat(None, 64.0, 20, config::SCORE_VERSION);
        incomplete.modules.disque.as_mut().unwrap().disques[0].total = go(100.0);
        assert_eq!(prevision(&incomplete, &remplissage(), jour(20)), None);
        assert_eq!(prevision(&Resultat { modules: Modules::default(), ..analyse }, &remplissage(), jour(20)), None);
    }
}
