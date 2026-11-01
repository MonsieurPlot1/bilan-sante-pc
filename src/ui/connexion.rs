//! Page Connexion : la liaison du PC avec la box, lue auprès de Windows, et un test de débit réel.
//!
//! Le test n'utilise le réseau que sur clic : il échange des données de test avec les serveurs de Cloudflare, rien
//! d'autre (voir modules/connexion.rs).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use dioxus::core::spawn_forever;
use dioxus::prelude::*;

use crate::modules::connexion::{self, Liaison, Test};
use crate::ui::widgets::{CarteConseil, CarteMessage, Icone, Pastille, PiedDePage, Progression, Tuile};
use crate::ui::{Etat, ONGLET_CONNEXION, en_fond, en_fond_avec};

const FRAICHEUR_LIAISON: f64 = 5.0; // secondes : en revenant sur l'onglet plus tard, la liaison est relue
const TEXTE_AVANT: &str = "Le test dure une vingtaine de secondes. Seules des données de test passent par internet.";
const TEXTE_AIDE: &str = "Le test mesure le ping, puis télécharge et envoie des données de test avec le serveur de Cloudflare le \
                          plus proche (speed.cloudflare.com). Seules ces données de test passent par internet : ni tes fichiers, \
                          ni le bilan de ton PC. Le test utilise d'autant plus de données que la connexion est rapide (jusqu'à \
                          350 Mo sur la fibre) : évite-le sur un forfait mobile limité. Pour un résultat juste, mets en pause \
                          les téléchargements en cours.";

/// Part de la barre de progression occupée par chaque étape du test : (début, fin), et le texte qui l'annonce.
pub fn etape(nom: &str) -> (f64, f64, &'static str) {
    match nom {
        "ping" => (0.0, 0.1, "Mesure du ping…"),
        "descendant" => (0.1, 0.55, "Mesure du téléchargement…"),
        _ => (0.55, 1.0, "Mesure de l'envoi…"),
    }
}

/// Une mesure du test : tuile d'icône et nom, la valeur en grand avec son unité, et ce qu'elle veut dire.
#[component]
fn Compteur(icone: &'static str, teinte: &'static str, nom: &'static str, unite: &'static str, sens: &'static str, valeur: String) -> Element {
    let accessible = if valeur == "–" { format!("{nom} : pas mesuré") } else { format!("{nom} : {valeur} {unite}") };
    rsx! {
        div { class: "compteur", "aria-label": "{accessible}",
            div { class: "ent",
                Tuile { nom: icone, teinte, taille: 24 }
                span { class: "t-fort", "{nom}" }
            }
            div { class: "val",
                span { class: "t-grand", "{valeur}" }
                span { class: "secondaire", "{unite}" }
            }
            div { class: "discret t-legende", "{sens}" }
        }
    }
}

/// Ligne d'une carte en liste : un texte à gauche (et sa précision dessous), une valeur à droite.
#[component]
fn LigneSimple(gauche: String, droite: String, #[props(default)] detail: String) -> Element {
    rsx! {
        div { class: "ligne-simple",
            div { class: "textes",
                span { "{gauche}" }
                if !detail.is_empty() {
                    span { class: "discret t-legende", "{detail}" }
                }
            }
            span { class: "t-fort", "{droite}" }
        }
    }
}

#[component]
pub fn PageConnexion() -> Element {
    let mut etat = use_context::<Etat>();
    let mut resultat = use_signal(|| None::<Test>);
    let mut erreur = use_signal(|| None::<String>);
    let mut liaison = use_signal(|| None::<Option<Liaison>>); // None : pas encore lue ; Some(None) : Windows n'a pas répondu
    let mut en_mesure = use_signal(|| None::<(String, f64, String)>); // étape, progression, texte
    let mut valeurs = use_signal(|| (None::<String>, None::<String>, None::<String>)); // pendant le test
    let mut arret = use_signal(|| None::<Arc<AtomicBool>>);
    let mut arret_demande = use_signal(|| false);
    let mut lue_a = use_signal(|| None::<Instant>);

    // Relit la liaison à chaque visite de l'onglet : le service Wi-Fi de Windows met quelques dizaines de ms à répondre.
    let onglet = *etat.onglet.read();
    use_effect(use_reactive!(|onglet| {
        if onglet != ONGLET_CONNEXION || *etat.connexion_occupee.peek()
            || lue_a.peek().is_some_and(|moment| moment.elapsed().as_secs_f64() <= FRAICHEUR_LIAISON)
        {
            return;
        }
        lue_a.set(Some(Instant::now()));
        spawn(async move {
            let lue = en_fond(connexion::liaison).await;
            if !*etat.connexion_occupee.peek() { // pendant un test, la carte montrera la liaison relevée par le test
                liaison.set(Some(lue));
            }
        });
    }));

    let lancer = move |_| {
        // Pendant le test, le même bouton l'arrête.
        if let Some(demande) = arret.peek().as_ref() {
            demande.store(true, Ordering::Relaxed);
            arret_demande.set(true);
            return;
        }
        let drapeau = Arc::new(AtomicBool::new(false));
        arret.set(Some(drapeau.clone()));
        etat.connexion_occupee.set(true);
        erreur.set(None);
        valeurs.set((None, None, None));
        en_mesure.set(Some(("ping".to_string(), 0.0, "Connexion au serveur de test…".to_string())));
        spawn_forever(async move {
            #[allow(clippy::result_large_err)]
            let fin = en_fond_avec(
                move |avance: &mut dyn FnMut((String, f64, Option<f64>))| {
                    connexion::scan_avec(&connexion::BancReel, &mut |etape, part, valeur| avance((etape.to_string(), part, valeur)),
                                         &|| drapeau.load(Ordering::Relaxed))
                },
                |(nom, part, valeur)| {
                    let (debut, fin, texte) = etape(&nom);
                    en_mesure.set(Some((nom.clone(), debut + (fin - debut) * part, texte.to_string())));
                    if let Some(valeur) = valeur {
                        let mut v = valeurs.write();
                        match nom.as_str() {
                            "ping" => v.2 = Some(format!("{valeur:.0}")),
                            "descendant" => v.0 = Some(connexion::nombre_debit(valeur)),
                            _ => v.1 = Some(connexion::nombre_debit(valeur)),
                        }
                    }
                },
            ).await;
            arret.set(None);
            arret_demande.set(false);
            etat.connexion_occupee.set(false);
            en_mesure.set(None);
            lue_a.set(Some(Instant::now()));
            match fin {
                Some(Ok(Some(test))) => {
                    liaison.set(Some(Some(test.liaison.clone())));
                    resultat.set(Some(test));
                }
                Some(Ok(None)) => etat.info("Test de connexion arrêté."), // on garde ce qui était affiché
                Some(Err(impossible)) => {
                    etat.annoncer("Le test de connexion n'a pas pu aboutir.", "erreur", 4500);
                    resultat.set(None);
                    erreur.set(Some(impossible.erreur));
                    liaison.set(Some(Some(impossible.liaison)));
                }
                None => {
                    etat.annoncer("Le test de connexion n'a pas pu aboutir.", "erreur", 4500);
                    resultat.set(None);
                    erreur.set(Some(format!("Le test de connexion n'a pas pu aboutir. {}", crate::analyse::aide())));
                }
            }
        });
    };

    let lu = resultat.read().clone();
    let mesure = en_mesure.read().clone();
    let en_cours = mesure.is_some();
    let probleme = erreur.read().clone();
    let (niveau, mot, phrase) = match (&lu, &probleme) {
        (_, _) if en_cours => ("gris", "Test en cours", lu.as_ref().map_or("Mesure la vitesse réelle de ta connexion internet.", |t| connexion::niveau(t).2)),
        (Some(test), _) => connexion::niveau(test),
        (None, Some(_)) => ("rouge", "Test impossible", "Mesure la vitesse réelle de ta connexion internet."),
        (None, None) => ("gris", "Pas encore testée", "Mesure la vitesse réelle de ta connexion internet."),
    };
    let tiret = || "–".to_string();
    let (descendant, montant, ping) = if en_cours {
        let v = valeurs.read().clone();
        (v.0.unwrap_or_else(tiret), v.1.unwrap_or_else(tiret), v.2.unwrap_or_else(tiret))
    } else if let Some(test) = &lu {
        (connexion::nombre_debit(test.descendant), connexion::nombre_debit(test.montant), format!("{:.0}", test.ping))
    } else {
        (tiret(), tiret(), tiret())
    };
    let info = if let Some((_, _, texte)) = &mesure {
        texte.clone()
    } else if let Some(test) = &lu {
        format!("Test du {} avec le serveur de Cloudflare le plus proche, en {:.0} s.", test.date.format("%d/%m/%Y à %H:%M"), test.duree)
    } else {
        probleme.clone().unwrap_or_else(|| TEXTE_AVANT.to_string())
    };
    let remarque = if en_cours { None } else { lu.as_ref().and_then(connexion::remarque) };
    let lignes_liaison = match &*liaison.read() {
        None => vec![("Connexion".to_string(), "…".to_string(), String::new())],
        Some(Some(lien)) => connexion::description(lien),
        Some(None) => vec![("Connexion".to_string(), "Inconnue".to_string(), "Windows n'a pas pu donner les informations.".to_string())],
    };
    let bouton = if *arret_demande.read() { "  Arrêt en cours…" } else if en_cours { "  Arrêter le test" } else if lu.is_some() { "  Relancer le test" } else { "  Lancer le test" };

    rsx! {
        div { class: "page",
            div { class: "lueur", div { class: "teinte teinte-neutre active immediate" } }
            div { class: "grain" }
            div { class: "bande" }
            div { class: "colonne",
                div { class: "verre r-26 heros-page",
                    Pastille { texte: mot, niveau }
                    div { class: "t-titre", "{phrase}" }
                    div { class: "compteurs",
                        Compteur { icone: "telechargement", teinte: "bleu", nom: "Téléchargement", unite: "Mbit/s", sens: "Ce que tu reçois : pages, vidéos, jeux", valeur: descendant }
                        Compteur { icone: "envoi", teinte: "violet", nom: "Envoi", unite: "Mbit/s", sens: "Ce que tu envoies : photos, appels vidéo", valeur: montant }
                        Compteur { icone: "ping", teinte: "aqua", nom: "Ping", unite: "ms", sens: "Temps de réaction de la connexion", valeur: ping }
                    }
                    div { class: if probleme.is_some() && lu.is_none() && !en_cours { "erreur" } else { "secondaire" }, style: "margin-top:6px", "{info}" }
                    if let Some(remarque) = remarque {
                        div { class: "secondaire t-legende", "{remarque}" }
                    }
                    button { class: "principal", disabled: *arret_demande.read(), onclick: lancer,
                        Icone { nom: "connexion", taille: 15 }
                        "{bouton}"
                    }
                    if let Some((_, part, _)) = mesure {
                        Progression { valeur: part }
                    }
                }
                if let Some(test) = lu.clone() {
                    div { class: "titre-section t-section", "Ce que ta connexion permet" }
                    div { class: "verre liste",
                        for (usage, possible) in test.usages.iter().copied() {
                            div { key: "{usage}", class: "ligne-simple",
                                div { class: "textes", span { "{usage}" } }
                                Pastille { texte: if possible { "Oui" } else { "Difficile" }, niveau: if possible { "vert" } else { "orange" } }
                            }
                        }
                    }
                    div { class: "titre-section t-section", "Conseils" }
                    div { class: "conseils",
                        for (position, (texte, lien)) in test.conseils.iter().cloned().enumerate() {
                            CarteConseil { key: "{position}", numero: position + 1, texte, lien, delai: position * 90,
                                           ouvrir: move |cible: String| etat.ouvrir(&cible) }
                        }
                        if test.conseils.is_empty() {
                            CarteMessage { texte: "Rien à signaler : rien ne freine ta connexion." }
                        }
                    }
                }
                div { class: "titre-section t-section", "Ta liaison avec la box" }
                div { class: "verre liste",
                    for (nom, valeur, detail) in lignes_liaison {
                        LigneSimple { key: "{nom}", gauche: nom, droite: valeur, detail }
                    }
                }
                div { class: "verre sans-ombre aide",
                    div { class: "secondaire", "{TEXTE_AIDE}" }
                    button { class: "lien", onclick: move |_| etat.ouvrir(connexion::LIEN_RESEAU.1),
                        Icone { nom: "ouvrir", taille: 12 }
                        " {connexion::LIEN_RESEAU.0}"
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
    fn etapes_du_test() {
        assert_eq!(etape("ping").0, 0.0);
        assert_eq!(etape("descendant"), (0.1, 0.55, "Mesure du téléchargement…"));
        assert_eq!(etape("montant").1, 1.0);
    }
}
