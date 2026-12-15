//! Réglages de l'application : version et seuils du barème.

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Version du calcul du score : les scores de versions différentes ne se comparent pas.
pub const SCORE_VERSION: i64 = 4;

/// Points de chaque module (total 100). Sans batterie, ou si son usure n'est pas mesurable,
/// ses points sont répartis sur les autres modules.
pub const POINTS_AVEC_BATTERIE: [(&str, i64); 5] =
    [("demarrage", 25), ("disque", 25), ("ressources", 20), ("redemarrage", 15), ("batterie", 15)];
pub const POINTS_SANS_BATTERIE: [(&str, i64); 4] =
    [("demarrage", 30), ("disque", 30), ("ressources", 25), ("redemarrage", 15)];

// Chaque mesure garde tous ses points jusqu'au seuil OK, puis en perd régulièrement
// jusqu'au seuil ZÉRO, où elle n'en a plus aucun.

// Disque système (C:) : % de remplissage.
pub const DISQUE_SEUIL_OK: f64 = 70.0;
pub const DISQUE_SEUIL_ZERO: f64 = 95.0;
/// À partir de là, le disque est dit « presque plein » (en dessous, au-delà du seuil OK : « bien rempli »).
pub const DISQUE_PRESQUE_PLEIN: f64 = 90.0;

// Démarrage : nombre de programmes lancés avec Windows.
pub const DEMARRAGE_NB_OK: f64 = 10.0;
pub const DEMARRAGE_NB_ZERO: f64 = 27.0;

// Ressources : moyenne de la mémoire vive (% utilisé) et du processeur (% occupé).
pub const RAM_SEUIL_OK: f64 = 70.0;
pub const RAM_SEUIL_ZERO: f64 = 95.0;
pub const CPU_SEUIL_OK: f64 = 50.0;
pub const CPU_SEUIL_ZERO: f64 = 95.0;

// Redémarrage : jours depuis le dernier redémarrage complet.
pub const REDEMARRAGE_JOURS_OK: f64 = 7.0;
pub const REDEMARRAGE_JOURS_ZERO: f64 = 30.0;
/// Mise à jour en attente d'un redémarrage : la partie garde au plus cette part de ses points.
pub const REDEMARRAGE_EN_ATTENTE_MAX: f64 = 0.5;

// Batterie : usure en % de la capacité d'origine perdue.
pub const BATTERIE_USURE_OK: f64 = 20.0;
pub const BATTERIE_USURE_ZERO: f64 = 60.0;

/// Mode d'alimentation (hors score) : place de son conseil parmi les autres, en points « regagnés ».
/// Un PC bridé est plus lent en tout, et se règle en quelques clics.
pub const ALIMENTATION_IMPACT: f64 = 10.0;

/// Windows sur un disque dur classique (HDD, hors score) : poids de son conseil, le plus fort des conseils
/// hors score, car c'est souvent la première cause de lenteur.
pub const DISQUE_DUR_IMPACT: f64 = 15.0;

/// Mémoire vive installée (hors score) : conseil en dessous de ce minimum, avec ce poids parmi les conseils
/// (moins que l'alimentation : en ajouter coûte de l'argent).
pub const RAM_INSTALLEE_MIN: i64 = 8 * 1024 * 1024 * 1024;
pub const RAM_INSTALLEE_IMPACT: f64 = 8.0;

// Jeux et affichage (hors score) : poids des conseils parmi les autres.
/// Écran utilisé nettement sous sa fréquence maximale : toute l'image est moins fluide (souris, défilement, jeux),
/// et ça se règle en deux clics. Conseil si la fréquence utilisée est sous cette part du maximum (60 Hz sur un
/// écran 75 Hz : oui ; 144 Hz sur un écran 165 Hz : non).
pub const ECRAN_FREQUENCE_IMPACT: f64 = 9.0;
pub const ECRAN_FREQUENCE_PART_MIN: f64 = 0.85;
/// Pilote de la carte des jeux plus vieux que ça (en jours) : moins de performances et plus de bugs dans les jeux
/// récents.
pub const PILOTE_GRAPHIQUE_AGE_MAX: i64 = 180;
pub const PILOTE_GRAPHIQUE_IMPACT: f64 = 5.0;
/// Mode jeu de Windows coupé : effet plus modeste, et seulement pendant une partie.
pub const MODE_JEU_IMPACT: f64 = 3.0;

// Pilotes (hors score) : une nouvelle version du pilote NVIDIA s'installe d'un clic depuis le conseil et rend les jeux
// plus fluides, d'où un poids assez fort. Les pilotes proposés par Windows Update seuls (souvent pour un accessoire)
// s'installent aussi d'un clic, mais ne freinent pas le PC : poids modeste, après les vrais freins (mémoire, disque).
// Les pilotes des composants du PC plus vieux que PILOTE_ANCIEN_AGE (jours) sont à vérifier avec l'application du
// fabricant du PC : conseil modeste aussi, une version plus récente n'existe pas toujours.
pub const PILOTES_IMPACT: f64 = 7.0;
pub const PILOTES_WINDOWS_UPDATE_IMPACT: f64 = 4.0;
pub const PILOTE_ANCIEN_AGE: i64 = 2 * 365;
pub const PILOTES_ANCIENS_IMPACT: f64 = 4.0;

// Conseils.
pub const NB_CONSEILS_MAX: usize = 3;
pub const GROS_DOSSIER_SEUIL: i64 = 5 * 1024 * 1024 * 1024; // un dossier personnel est signalé à partir de 5 Go

// Ouverture de l'application.
/// Le dernier bilan est réaffiché à l'ouverture. S'il a plus que ça (en heures), l'analyse repart toute seule.
pub const ANALYSE_AUTO_HEURES: i64 = 12;
