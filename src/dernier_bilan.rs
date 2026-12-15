//! Dernier bilan : le résultat complet de la dernière analyse, gardé dans %LOCALAPPDATA%\BilanSantePC pour que la page
//! le réaffiche à l'ouverture au lieu de repartir de zéro.
//!
//! Contrairement à l'historique (seulement des chiffres), ce fichier contient tout ce que montre la page : noms de
//! programmes, dossiers, pilotes… Il reste sur le PC : rien n'est envoyé ailleurs.

use std::fs;
use std::path::{Path, PathBuf};

use chrono::{NaiveDateTime, TimeDelta};
use serde::de::Error;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use crate::analyse::{self, Resultat};
use crate::config;
use crate::historique::{self, Entree};
use crate::journal;

/// Format du fichier : à augmenter quand ce qu'un résultat contient change de sens.
const FORMAT: i64 = 1;
/// Clé de l'erreur qui ne vient d'aucune partie (voir `analyse::echec`).
const CLE_SCORE: &str = "score";

/// Ce qui est écrit : le résultat, avec de quoi savoir s'il se relit encore.
#[derive(Serialize)]
struct AEcrire<'a> {
    format: i64,
    score_version: i64,
    resultat: &'a Resultat,
}

/// Ce qui est lu d'abord : le résultat n'est déchiffré que si le format et le calcul du score sont les bons.
#[derive(Deserialize)]
struct Lu {
    format: i64,
    score_version: i64,
    #[serde(default)]
    resultat: Value,
}

pub fn fichier(dossier: &Path) -> PathBuf {
    dossier.join("dernier_bilan.json")
}

/// Garde le résultat d'une analyse pour la prochaine ouverture. Une analyse qui n'a pas abouti (`analyse::echec`)
/// ne remplace pas le dernier bilan.
pub fn enregistrer(resultat: &Resultat, dossier: &Path) {
    let Some(bilan) = &resultat.bilan else { return };
    if let Err(erreur) = ecrire(&AEcrire { format: FORMAT, score_version: bilan.version, resultat }, dossier) {
        journal::erreur("dernier_bilan", &format!("Impossible d'enregistrer le dernier bilan : {erreur}"));
    }
}

fn ecrire(contenu: &AEcrire, dossier: &Path) -> std::io::Result<()> {
    let chemin = fichier(dossier);
    let temporaire = chemin.with_extension("tmp");
    fs::create_dir_all(dossier)?;
    fs::write(&temporaire, serde_json::to_vec_pretty(contenu)?)?;
    fs::rename(temporaire, chemin) // remplacement d'un coup : jamais de fichier à moitié écrit
}

/// Le dernier bilan enregistré. None : pas de fichier, fichier abîmé, ou écrit dans un autre format ou avec un autre
/// calcul du score. Rien de tout ça n'empêche l'application de s'ouvrir : la page attend alors une analyse.
///
/// Un nombre à virgule mesuré (pourcentage, durée…) peut revenir différent à sa toute dernière décimale : serde_json
/// les relit ainsi sans son option `float_roundtrip`. Rien de ce qui est affiché n'en dépend.
pub fn charger(dossier: &Path) -> Option<Resultat> {
    let contenu = match fs::read(fichier(dossier)) {
        Ok(contenu) => contenu,
        Err(erreur) if erreur.kind() == std::io::ErrorKind::NotFound => return None,
        Err(erreur) => return abime(&erreur.to_string()),
    };
    match lire(&contenu) {
        Ok(resultat) => resultat,
        Err(erreur) => abime(&erreur.to_string()),
    }
}

/// Le fichier n'est pas mis de côté : la prochaine analyse le remplace.
fn abime(erreur: &str) -> Option<Resultat> {
    journal::avertissement("dernier_bilan", &format!("Dernier bilan illisible, ignoré : {erreur}"));
    None
}

/// Ok(None) : le fichier est sain, mais d'un autre format ou d'un autre calcul du score.
fn lire(contenu: &[u8]) -> serde_json::Result<Option<Resultat>> {
    let lu: Lu = serde_json::from_slice(contenu)?;
    if lu.format != FORMAT || lu.score_version != config::SCORE_VERSION {
        journal::info("dernier_bilan", "Dernier bilan écrit par une autre version, ignoré");
        return Ok(None);
    }
    let resultat: Resultat = serde_json::from_value(lu.resultat)?;
    if resultat.bilan.is_none() {
        return Err(serde_json::Error::custom("bilan absent")); // jamais enregistré ainsi
    }
    Ok(Some(resultat))
}

pub fn effacer(dossier: &Path) -> std::io::Result<()> {
    match fs::remove_file(fichier(dossier)) {
        Err(erreur) if erreur.kind() != std::io::ErrorKind::NotFound => Err(erreur),
        _ => Ok(()),
    }
}

// --- Clés des parties : dans le programme, ce sont des textes fixes. À la relecture, chacune est retrouvée dans la
// --- liste connue ; une clé inconnue fait écarter tout le fichier.

fn partie<E: Error>(cle: &str) -> Result<&'static str, E> {
    analyse::NOMS.iter().map(|(connue, _)| *connue).find(|connue| *connue == cle)
        .ok_or_else(|| E::custom(format!("partie inconnue : « {cle} »")))
}

/// Pour `Resultat.presents`.
pub fn lire_parties<'de, D: Deserializer<'de>>(lecteur: D) -> Result<Vec<&'static str>, D::Error> {
    Vec::<String>::deserialize(lecteur)?.iter().map(|cle| partie(cle)).collect()
}

/// Pour `Bilan.scores` et `Bilan.bareme`.
pub fn lire_points<'de, D: Deserializer<'de>>(lecteur: D) -> Result<Vec<(&'static str, i64)>, D::Error> {
    Vec::<(String, i64)>::deserialize(lecteur)?.into_iter().map(|(cle, points)| Ok((partie(&cle)?, points))).collect()
}

/// Pour `Resultat.erreurs` : une partie, ou « score » pour l'erreur de toute l'analyse.
pub fn lire_erreurs<'de, D: Deserializer<'de>>(lecteur: D) -> Result<Vec<(&'static str, String)>, D::Error> {
    Vec::<(String, String)>::deserialize(lecteur)?.into_iter()
        .map(|(cle, message)| Ok((if cle == CLE_SCORE { CLE_SCORE } else { partie(&cle)? }, message)))
        .collect()
}

// --- À l'ouverture ---

/// Vrai si le dernier bilan est assez vieux pour que l'analyse reparte toute seule à l'ouverture. Une date dans le
/// futur (horloge du PC changée) compte comme périmée.
pub fn a_relancer(date: NaiveDateTime, maintenant: NaiveDateTime) -> bool {
    date > maintenant || maintenant - date > TimeDelta::hours(config::ANALYSE_AUTO_HEURES)
}

/// « il y a 3 heures », « hier », « il y a 21 jours »… Le jour même : en heures, ou en minutes. None pour une date
/// dans le futur (horloge du PC changée).
pub fn il_y_a(date: NaiveDateTime, maintenant: NaiveDateTime) -> Option<String> {
    if date > maintenant {
        return None;
    }
    let depuis = |nombre: i64, unite: &str| format!("il y a {nombre} {unite}{}", if nombre > 1 { "s" } else { "" });
    let ecart = maintenant - date;
    Some(match (maintenant.date() - date.date()).num_days() {
        0 if ecart.num_minutes() < 1 => "à l'instant".to_string(),
        0 if ecart.num_hours() < 1 => depuis(ecart.num_minutes(), "minute"),
        0 => depuis(ecart.num_hours(), "heure"),
        1 => "hier".to_string(),
        jours => depuis(jours, "jour"),
    })
}

/// Ligne sous le titre de la page tant qu'elle montre le bilan d'une ouverture précédente.
pub fn ligne_information(date: NaiveDateTime, maintenant: NaiveDateTime) -> String {
    let quand = il_y_a(date, maintenant).map_or(String::new(), |texte| format!(" ({texte})"));
    format!("Dernier bilan : le {}{quand}.", date.format("%d/%m/%Y à %H:%M"))
}

/// Bloc « Depuis la dernière fois » à l'ouverture, avant toute nouvelle analyse.
pub fn comparaison(dernier: Option<&Resultat>, entrees: &[Entree]) -> Vec<String> {
    let message = match dernier {
        None if entrees.is_empty() => "Aucune analyse enregistrée pour l'instant.",
        None => "Lance une analyse pour voir ce qui a changé depuis la dernière fois.",
        // Même phrase qu'après l'analyse (ui/bilan.rs) : l'historique s'arrête alors à une analyse plus ancienne.
        Some(resultat) if analyse::score_global(resultat).is_none() => {
            "Analyse incomplète : elle n'est pas enregistrée dans l'historique."
        }
        Some(_) => return historique::comparer(entrees, &analyse::NOMS),
    };
    vec![message.to_string()]
}

#[cfg(test)]
mod tests {
    use chrono::NaiveDate;
    use serde_json::json;

    use super::*;
    use crate::modules::disque::GrosDossier;
    use crate::modules::pilotes::{MiseAJour, Outil};
    use crate::modules::score::tests::{
        alimentation, batterie, demarrage, disque_avec, fichiers, jeux, nvidia, pilotes, redemarrage, ressources, GO,
    };
    use crate::modules::score::{self, lien_stockage};
    use crate::modules::{EtatBatterie, Modules};

    fn moment(jour: u32, heure: u32, minute: u32) -> NaiveDateTime {
        NaiveDate::from_ymd_opt(2026, 11, jour).unwrap().and_hms_opt(heure, minute, 0).unwrap()
    }

    /// Une analyse où chaque partie a quelque chose à dire : PC chargé, pilote NVIDIA à installer, batterie usée.
    fn resultat_rempli() -> Resultat {
        let gros = vec![GrosDossier { chemin: r"C:\Users\moi\Downloads".into(), taille: 30 * GO }];
        let garmin = MiseAJour { id: "x".into(), nom: "Garmin USB GPS".into(), taille: 3 * 1024 * 1024,
                                 date: NaiveDate::from_ymd_opt(2026, 3, 9), ..Default::default() };
        let myasus = Outil { nom: "MyASUS".into(), cible: r"shell:AppsFolder\B9ECED6F.ASUSPCAssistant!App".into() };
        let mut modules = Modules {
            demarrage: Some(demarrage(12)), disque: Some(disque_avec(90.0, gros)),
            fichiers: Some(fichiers(8.0, 2.0, 1.0, 20.0)), ressources: Some(ressources(71.5, 12.25)),
            redemarrage: Some(redemarrage(8.5, true)), alimentation: Some(alimentation(Some(1), false)),
            jeux: Some(jeux(60, 144, Some(400), false, true)),
            pilotes: Some(pilotes(Some(nvidia("617.14", Some("621.01"))), vec![garmin], 2, Some(myasus))),
            batterie: batterie(Some(0.5)),
        };
        modules.demarrage.as_mut().unwrap().constats = vec!["12 programmes : « c'est beaucoup »\nUn \"guillemet\".".into()];
        let bilan = score::calculer(&modules);
        Resultat { modules, presents: analyse::NOMS.iter().map(|(cle, _)| *cle).collect(), bilan: Some(bilan),
                   duree: 57.3, date: moment(24, 19, 41) + TimeDelta::microseconds(3_123_456), ..Default::default() }
    }

    /// La même analyse sur un PC fixe (pas de batterie), ou avec la partie Batterie en panne.
    fn avec_batterie(etat: EtatBatterie) -> Resultat {
        let mut resultat = resultat_rempli();
        resultat.modules.batterie = etat;
        resultat.bilan = Some(score::calculer(&resultat.modules));
        match resultat.modules.batterie {
            EtatBatterie::Absente => resultat.presents.retain(|cle| *cle != "batterie"),
            _ => resultat.erreurs = vec![("batterie", "L'analyse « Batterie » n'a pas pu aboutir.".into()),
                                         ("score", "Autre panne.".into())],
        }
        resultat
    }

    /// Le fichier enregistré pour `resultat`, modifié par `changer`, puis relu.
    fn relu_apres(resultat: &Resultat, changer: impl FnOnce(&mut Value)) -> Option<Resultat> {
        let dossier = tempfile::tempdir().unwrap();
        enregistrer(resultat, dossier.path());
        let mut contenu: Value = serde_json::from_slice(&fs::read(fichier(dossier.path())).unwrap()).unwrap();
        changer(&mut contenu);
        fs::write(fichier(dossier.path()), contenu.to_string()).unwrap();
        charger(dossier.path())
    }

    #[test]
    fn aller_retour_complet() {
        for resultat in [resultat_rempli(), avec_batterie(EtatBatterie::Absente), avec_batterie(EtatBatterie::Erreur)] {
            let dossier = tempfile::tempdir().unwrap();
            enregistrer(&resultat, dossier.path());
            assert_eq!(charger(dossier.path()), Some(resultat));
            assert!(!dossier.path().join("dernier_bilan.tmp").exists());
        }
    }

    #[test]
    fn le_resultat_rempli_couvre_tous_les_cas() {
        // Sans ça, l'aller-retour ne prouverait rien sur ce qui est vide.
        let r = resultat_rempli();
        let bilan = r.bilan.as_ref().unwrap();
        assert_eq!((bilan.conseils.len(), bilan.liens.len()), (config::NB_CONSEILS_MAX, config::NB_CONSEILS_MAX));
        assert!(bilan.liens.contains(&lien_stockage()) && bilan.points("batterie").is_some());
        let pilotes = r.modules.pilotes.as_ref().unwrap();
        assert!(pilotes.nvidia.as_ref().unwrap().derniere.is_some() && pilotes.outil.is_some());
        assert!(!pilotes.anciens.is_empty() && pilotes.mises_a_jour.as_ref().is_some_and(|m| !m.is_empty()));
        assert!(r.modules.jeux.as_ref().unwrap().carte_jeux.as_ref().unwrap().date.is_some());
        assert!(matches!(r.modules.batterie, EtatBatterie::Presente(_)));
        let en_panne = avec_batterie(EtatBatterie::Erreur);
        assert_eq!((en_panne.erreurs.len(), analyse::score_global(&en_panne)), (2, None));
        assert!(!avec_batterie(EtatBatterie::Absente).presents.contains(&"batterie"));
    }

    #[test]
    fn le_fichier_porte_son_format_et_la_version_du_calcul() {
        let dossier = tempfile::tempdir().unwrap();
        enregistrer(&resultat_rempli(), dossier.path());
        let contenu: Value = serde_json::from_slice(&fs::read(fichier(dossier.path())).unwrap()).unwrap();
        assert_eq!((&contenu["format"], &contenu["score_version"]), (&json!(FORMAT), &json!(config::SCORE_VERSION)));
        assert_eq!(contenu["resultat"]["presents"][0], "demarrage");
        // L'historique et la comparaison ne sont pas gardés ici : ils sont refaits à l'ouverture.
        assert!(contenu["resultat"].get("historique").is_none() && contenu["resultat"].get("comparaison").is_none());
    }

    #[test]
    fn pas_de_fichier() {
        assert_eq!(charger(tempfile::tempdir().unwrap().path()), None);
    }

    #[test]
    fn fichier_abime_ignore() {
        let dossier = tempfile::tempdir().unwrap();
        let sans_resultat = json!({"format": FORMAT, "score_version": config::SCORE_VERSION}).to_string();
        for abime in ["", "{pas du json", "[]", "null", r#"{"format": 1}"#, r#"{"format": "1", "score_version": 4}"#,
                      sans_resultat.as_str()] {
            fs::write(fichier(dossier.path()), abime).unwrap();
            assert_eq!(charger(dossier.path()), None, "{abime}");
        }
        // Un champ manquant, d'un autre type, ou un résultat sans bilan : tout le fichier est écarté.
        let complet = resultat_rempli();
        assert_eq!(relu_apres(&complet, |c| { c["resultat"]["modules"]["disque"]["disques"][0]["total"] = json!("gros"); }), None);
        assert_eq!(relu_apres(&complet, |c| { c["resultat"].as_object_mut().unwrap().remove("date"); }), None);
        assert_eq!(relu_apres(&complet, |c| { c["resultat"]["bilan"] = Value::Null; }), None);
        assert_eq!(relu_apres(&complet, |_| {}), Some(complet)); // sans rien changer, il se relit
    }

    #[test]
    fn autre_format_ou_autre_calcul_ignore() {
        let complet = resultat_rempli();
        assert_eq!(relu_apres(&complet, |c| { c["format"] = json!(FORMAT + 1); }), None);
        assert_eq!(relu_apres(&complet, |c| { c["score_version"] = json!(config::SCORE_VERSION - 1); }), None);
        // D'un autre format, ce qu'il contient n'est même pas regardé.
        assert_eq!(relu_apres(&complet, |c| { *c = json!({"format": 0, "score_version": 1, "resultat": "autre chose"}); }), None);
        // Un bilan calculé par une autre version s'enregistre avec sa version : il ne sera pas relu.
        let mut ancien = resultat_rempli();
        ancien.bilan.as_mut().unwrap().version = config::SCORE_VERSION + 1;
        assert_eq!(relu_apres(&ancien, |_| {}), None);
    }

    #[test]
    fn cle_inconnue_tout_le_fichier_est_ecarte() {
        let complet = avec_batterie(EtatBatterie::Erreur);
        assert_eq!(relu_apres(&complet, |c| { c["resultat"]["presents"][0] = json!("inconnue"); }), None);
        assert_eq!(relu_apres(&complet, |c| { c["resultat"]["presents"][0] = json!("score"); }), None); // pas une partie
        assert_eq!(relu_apres(&complet, |c| { c["resultat"]["erreurs"][0][0] = json!("inconnue"); }), None);
        assert_eq!(relu_apres(&complet, |c| { c["resultat"]["bilan"]["scores"][0][0] = json!("inconnue"); }), None);
        assert_eq!(relu_apres(&complet, |c| { c["resultat"]["bilan"]["bareme"][0][0] = json!("inconnue"); }), None);
    }

    #[test]
    fn analyse_en_echec_non_enregistree() {
        let dossier = tempfile::tempdir().unwrap();
        enregistrer(&analyse::echec(), dossier.path());
        assert!(!fichier(dossier.path()).exists());
        // Et elle ne remplace pas le dernier bilan réussi.
        let complet = resultat_rempli();
        enregistrer(&complet, dossier.path());
        enregistrer(&analyse::echec(), dossier.path());
        assert_eq!(charger(dossier.path()), Some(complet));
    }

    #[test]
    fn une_nouvelle_analyse_remplace_l_ancienne() {
        let dossier = tempfile::tempdir().unwrap();
        enregistrer(&resultat_rempli(), dossier.path());
        let fixe = avec_batterie(EtatBatterie::Absente);
        enregistrer(&fixe, dossier.path());
        assert_eq!(charger(dossier.path()), Some(fixe));
    }

    #[test]
    fn test_effacer() {
        let dossier = tempfile::tempdir().unwrap();
        enregistrer(&resultat_rempli(), dossier.path());
        effacer(dossier.path()).unwrap();
        assert_eq!(charger(dossier.path()), None);
        effacer(dossier.path()).unwrap(); // déjà effacé : pas d'erreur
    }

    #[test]
    fn anciennete_en_francais() {
        let de = |date| il_y_a(date, moment(24, 19, 41)).unwrap();
        assert_eq!(de(moment(24, 19, 41)), "à l'instant");
        assert_eq!(de(moment(24, 19, 40)), "il y a 1 minute");
        assert_eq!(de(moment(24, 18, 42)), "il y a 59 minutes");
        assert_eq!(de(moment(24, 18, 41)), "il y a 1 heure");
        assert_eq!(de(moment(24, 0, 5)), "il y a 19 heures");
        assert_eq!(de(moment(23, 23, 59)), "hier"); // la veille, même tard le soir
        assert_eq!(de(moment(23, 0, 0)), "hier");
        assert_eq!(de(moment(22, 23, 0)), "il y a 2 jours");
        assert_eq!(de(moment(3, 19, 41)), "il y a 21 jours");
        assert_eq!(il_y_a(moment(24, 19, 42), moment(24, 19, 41)), None); // horloge changée
    }

    #[test]
    fn ligne_sous_le_titre() {
        assert_eq!(ligne_information(moment(3, 19, 41), moment(24, 8, 0)), "Dernier bilan : le 03/11/2026 à 19:41 (il y a 21 jours).");
        assert_eq!(ligne_information(moment(24, 6, 0), moment(24, 8, 30)), "Dernier bilan : le 24/11/2026 à 06:00 (il y a 2 heures).");
        assert_eq!(ligne_information(moment(25, 6, 0), moment(24, 8, 0)), "Dernier bilan : le 25/11/2026 à 06:00.");
    }

    #[test]
    fn relance_apres_douze_heures() {
        let ouverture = moment(24, 19, 41);
        let heures = |nombre| ouverture - TimeDelta::hours(nombre);
        assert!(!a_relancer(ouverture, ouverture));
        assert!(!a_relancer(heures(11), ouverture));
        assert!(!a_relancer(heures(config::ANALYSE_AUTO_HEURES), ouverture)); // plus de 12 heures, pas 12 pile
        assert!(a_relancer(heures(13), ouverture));
        assert!(a_relancer(heures(21 * 24), ouverture));
        assert!(a_relancer(ouverture + TimeDelta::minutes(1), ouverture)); // dans le futur : horloge changée
    }

    #[test]
    fn comparaison_a_l_ouverture() {
        let dossier = tempfile::tempdir().unwrap();
        assert_eq!(comparaison(None, &[]), ["Aucune analyse enregistrée pour l'instant."]);
        let complet = avec_batterie(EtatBatterie::Absente);
        let entrees = historique::enregistrer(&complet, dossier.path());
        assert!(comparaison(None, &entrees)[0].starts_with("Lance une analyse")); // historique sans dernier bilan
        assert_eq!(comparaison(Some(&complet), &entrees), historique::comparer(&entrees, &analyse::NOMS));
        let plus_tard = Resultat { date: complet.date + TimeDelta::days(1), ..complet.clone() };
        let entrees = historique::enregistrer(&plus_tard, dossier.path());
        assert!(comparaison(Some(&plus_tard), &entrees)[0].starts_with("Score : "));
        assert_eq!(comparaison(Some(&avec_batterie(EtatBatterie::Erreur)), &entrees),
                   ["Analyse incomplète : elle n'est pas enregistrée dans l'historique."]);
    }
}
