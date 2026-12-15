//! Composants de l'interface : icônes, pastilles, cartes de conseil, graphique, sélecteur à segments, barres, lignes
//! dépliables, pied de page. L'aspect est dans style.css.

use dioxus::prelude::*;

use crate::config;
use crate::historique::Entree;
use crate::modules::score::Lien;

/// Codes des icônes (communs à Segoe Fluent Icons et Segoe MDL2 Assets).
pub fn code_icone(nom: &str) -> char {
    let code = match nom {
        "demarrage" => 0xE7E8,
        "disque" | "stockage" => 0xEDA2,
        "ressources" => 0xEEA1,
        "fichiers" | "effacer" | "corbeille" => 0xE74D,
        "redemarrage" => 0xE72C,
        "batterie" => 0xE83F,
        "alimentation" => 0xE945,
        "pilotes" => 0xE950,
        "bouclier" => 0xEA18,
        "conseil" => 0xEA80,
        "historique" => 0xE81C,
        "analyser" => 0xE721,
        "copier" => 0xE8C8,
        "enregistrer" => 0xE74E,
        "ouvrir" => 0xE8A7,
        "valide" => 0xE73E,
        "soleil" => 0xE706,
        "lune" => 0xE708,
        "deplier" => 0xE70D,
        "replier" => 0xE70E,
        "erreur" => 0xE783,
        "info" => 0xE946,
        "avertissement" => 0xE7BA,
        "bilan" => 0xE95E,
        "dossier" => 0xE8B7,
        "fichier" => 0xE7C3,
        "systeme" => 0xE770,
        "applications" => 0xECAA,
        "jeux" => 0xE7FC,
        "videos" => 0xE714,
        "photos" => 0xEB9F,
        "musique" => 0xE8D6,
        "documents" => 0xE8A5,
        "archives" => 0xF012,
        "temporaires" => 0xE823,
        "sauvegardes" => 0xE777,
        "autres" => 0xE712,
        "connexion" => 0xEC4A,
        "telechargement" => 0xE896,
        "envoi" => 0xE898,
        "ping" => 0xE916,
        _ => 0xE946,
    };
    char::from_u32(code).unwrap_or(' ')
}

/// Teinte de la tuile d'icône de chaque partie du bilan (jamais une couleur d'état).
pub fn teinte_tuile(cle: &str) -> &'static str {
    match cle {
        "demarrage" | "pilotes" => "violet",
        "disque" | "alimentation" | "historique" => "bleu",
        "fichiers" | "batterie" => "aqua",
        "ressources" | "jeux" => "magenta",
        _ => "gris",
    }
}

#[component]
pub fn Icone(nom: String, #[props(default = 14)] taille: u32, #[props(default)] classe: String) -> Element {
    rsx! { span { class: "icone {classe}", "aria-hidden": "true", style: "font-size:{taille}px", "{code_icone(&nom)}" } }
}

/// Icône blanche sur une tuile de couleur aux coins arrondis, comme dans les Réglages d'Apple.
#[component]
pub fn Tuile(nom: String, teinte: String, #[props(default = 32)] taille: u32) -> Element {
    let cote = (taille as f64 * 0.52).round() as u32;
    rsx! {
        div { class: "tuile c-{teinte}", style: "width:{taille}px;height:{taille}px",
            Icone { nom, taille: cote }
        }
    }
}

#[component]
pub fn Pastille(texte: String, niveau: String) -> Element {
    rsx! { span { class: "pastille {niveau}", "{texte}" } }
}

/// Fine barre en capsule : part des points gardés par une partie (ou part d'une catégorie).
#[component]
pub fn BarreScore(ratio: f64, couleur: String) -> Element {
    let part = (ratio.clamp(0.0, 1.0) * 100.0).round();
    rsx! { div { class: "barre-score", div { style: "width:{part}%;background:{couleur}" } } }
}

#[component]
pub fn Progression(valeur: f64) -> Element {
    let part = valeur.clamp(0.0, 1.0) * 100.0;
    rsx! { div { class: "progression", role: "progressbar", div { style: "width:{part}%" } } }
}

/// Texte sur une ligne, coupé au milieu s'il est trop long (« C:\Users\…\film.mkv »), complet au survol seulement s'il
/// est coupé (sinon, l'infobulle répéterait ce qui est déjà écrit).
#[component]
pub fn TexteCoupe(texte: String, #[props(default)] classe: String) -> Element {
    // Écrit par appli.js, seul à toucher ce texte : il dépend de la largeur disponible.
    rsx! { span { class: "coupe {classe}", "data-coupe": "{texte}" } }
}

/// Bas de chaque page : la promesse de l'application et sa version.
#[component]
pub fn PiedDePage() -> Element {
    rsx! {
        div { class: "pied",
            Icone { nom: "bouclier", taille: 14, classe: "bouclier" }
            span { "Tes données restent sur ton PC. L'application ne modifie rien sans ton accord." }
            span { class: "version", "Version {config::VERSION}" }
        }
    }
}

/// Un conseil : son rang dans un rond, le texte, et dessous un bouton « Ouvrir » s'il y a un endroit où agir.
#[component]
pub fn CarteConseil(numero: usize, texte: String, lien: Lien, ouvrir: EventHandler<String>, delai: usize) -> Element {
    rsx! {
        div { class: "verre r-18 conseil apparaitre", style: "animation-delay:{delai}ms",
            div { class: "rond", "{numero}" }
            div { class: "corps",
                div { class: "selectionnable", "{texte}" }
                if let Some((libelle, cible)) = lien {
                    button { class: "teinte-action", tabindex: "0", onclick: move |_| ouvrir.call(cible.clone()),
                        Icone { nom: icone_du_lien(&libelle), taille: 12 }
                        " {libelle}"
                    }
                }
            }
        }
    }
}

/// L'icône dit ce que fait le bouton : il installe, il mène à l'onglet Stockage, ou il ouvre une page de Windows.
fn icone_du_lien(libelle: &str) -> &'static str {
    match libelle {
        "Mettre à jour les pilotes" => "telechargement",
        "Faire de la place" => "stockage",
        _ => "ouvrir",
    }
}

/// Texte pour un message seul dans une carte.
#[component]
pub fn CarteMessage(texte: String) -> Element {
    rsx! { div { class: "verre r-18 message apparaitre", div { class: "secondaire", "{texte}" } } }
}

// --- Graphique ---

/// Courbe lisse qui passe par chaque point sans jamais dépasser ses voisins (interpolation monotone) :
/// pas de faux pic ni de creux inventé entre deux analyses. Renvoie le tracé SVG.
pub fn courbe_douce(points: &[(f64, f64)]) -> String {
    if points.len() < 2 {
        return String::new();
    }
    let pentes: Vec<f64> = points.windows(2).map(|p| (p[1].1 - p[0].1) / (p[1].0 - p[0].0).max(1e-6)).collect();
    let mut tangentes = vec![pentes[0]];
    for paire in pentes.windows(2) {
        tangentes.push(if paire[0] * paire[1] <= 0.0 { 0.0 } else { 2.0 / (1.0 / paire[0] + 1.0 / paire[1]) });
    }
    tangentes.push(*pentes.last().expect("au moins une pente"));
    let mut chemin = format!("M{:.3} {:.3}", points[0].0, points[0].1);
    for (i, p) in points.windows(2).enumerate() {
        let tiers = (p[1].0 - p[0].0) / 3.0;
        chemin += &format!(" C{:.3} {:.3} {:.3} {:.3} {:.3} {:.3}", p[0].0 + tiers, p[0].1 + tangentes[i] * tiers,
                           p[1].0 - tiers, p[1].1 - tangentes[i + 1] * tiers, p[1].0, p[1].1);
    }
    chemin
}

fn nombre(valeur: f64) -> String {
    if valeur.fract() == 0.0 { format!("{}", valeur as i64) } else { format!("{valeur}") }
}

/// Mini-graphique de l'évolution du score (une seule série : pas de légende).
#[component]
pub fn Graphique(entrees: Vec<Entree>, animer: bool) -> Element {
    let n = entrees.len();
    let description: Vec<String> = entrees.iter().map(|e| nombre(e.score)).collect();
    let description = format!("Évolution du score sur les dernières analyses : {}", description.join(", "));
    if n < 2 {
        return rsx! {
            div { class: "graphique", "aria-label": "{description}",
                div { class: "vide", "Le graphique apparaîtra après deux analyses." }
            }
        };
    }
    let points: Vec<(f64, f64)> = entrees.iter().enumerate()
        .map(|(i, e)| (100.0 * i as f64 / (n - 1) as f64, 100.0 - e.score))
        .collect();
    let courbe = courbe_douce(&points);
    let aire = format!("{courbe} L100 100 L0 100 Z");
    let pas = 100.0 / (n - 1) as f64;
    let (x_dernier, y_dernier) = points[n - 1];
    let cle = entrees.last().map_or(String::new(), |e| format!("{}-{n}", e.date));
    let animation = if animer { "" } else { "animation:none" };
    rsx! {
        div { class: "graphique", "aria-label": "{description}",
            div { class: "trace",
                // Repères discrets à 0, 50 et 100.
                for (valeur, tirets) in [(0, false), (50, true), (100, false)] {
                    div { class: if tirets { "repere tirets" } else { "repere" }, style: "top:{100 - valeur}%" }
                    span { class: "chiffre", style: "top:{100 - valeur}%", "{valeur}" }
                }
                // Courbe dévoilée de gauche à droite (les repères, eux, sont déjà là).
                // Une liste d'un seul élément : sa clé change avec la courbe, et l'animation repart.
                for cle in [cle.clone()] {
                    div { key: "{cle}", class: "devoile", style: "{animation}",
                        div { class: "dedans",
                            svg { view_box: "0 0 100 100", preserve_aspect_ratio: "none",
                                defs {
                                    linearGradient { id: "aire-graphique", x1: "0", y1: "0", x2: "0", y2: "1",
                                        stop { offset: "0", stop_color: "var(--accent-clair)", stop_opacity: ".26" }
                                        stop { offset: "1", stop_color: "var(--accent-clair)", stop_opacity: "0" }
                                    }
                                }
                                path { class: "aire", d: "{aire}" }
                                path { class: "ligne", d: "{courbe}" }
                            }
                        }
                    }
                }
                // Zone de survol plus large que le point : le plus proche horizontalement.
                for (i, e) in entrees.iter().enumerate() {
                    {
                        let (x, y) = points[i];
                        let bulle = format!("{} : {} sur 100", e.date.format("%d/%m/%Y à %H:%M"), nombre(e.score));
                        let gauche = x - pas / 2.0;
                        let classe = if i == n - 1 { "point dernier" } else { "point" };
                        rsx! {
                            div { key: "{i}", class: "zone", "data-bulle": "{bulle}", "data-immediat": "1",
                                style: "left:{gauche}%;width:{pas}%",
                                div { class: "fil" }
                                div { class: "{classe}", style: "top:calc(16px + (100% - 26px) * {y} / 100)" }
                            }
                        }
                    }
                }
                // Seule la dernière valeur est écrite (elle apparaît en fin de tracé).
                for cle in [cle.clone()] {
                    span { key: "{cle}-valeur", class: "valeur", style: "left:{x_dernier}%;top:{y_dernier}%;{animation}",
                           "{nombre(entrees[n - 1].score)}" }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn courbe_sans_faux_pic() {
        let chemin = courbe_douce(&[(0.0, 50.0), (50.0, 20.0), (100.0, 20.0)]);
        assert!(chemin.starts_with("M0.000 50.000 C"));
        // Entre les deux derniers points, égaux, la courbe reste plate : les points de contrôle aussi.
        let dernier = chemin.rsplit(" C").next().unwrap();
        let valeurs: Vec<f64> = dernier.split(' ').map(|v| v.parse().unwrap()).collect();
        assert_eq!((valeurs[1], valeurs[3], valeurs[5]), (20.0, 20.0, 20.0));
        assert_eq!(courbe_douce(&[(0.0, 0.0)]), "");
    }

    #[test]
    fn icones_connues() {
        assert_eq!(code_icone("disque"), '\u{EDA2}');
        assert_eq!(code_icone("archives"), '\u{F012}');
        assert_eq!(code_icone("corbeille"), code_icone("effacer"));
    }

    #[test]
    fn teintes_jamais_d_etat() {
        for cle in ["demarrage", "disque", "fichiers", "ressources", "redemarrage", "alimentation", "jeux", "pilotes", "batterie"] {
            assert!(!["vert", "orange", "rouge"].contains(&teinte_tuile(cle)));
        }
    }
}
