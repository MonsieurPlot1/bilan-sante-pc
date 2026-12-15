//! Module ménage : « Faire de la place » en un seul geste (onglet Stockage).
//!
//! `scan` mesure, en lecture seule, ce qui se refabrique tout seul : fichiers temporaires de plus d'un jour (sans ce
//! qui ressemble à un fichier personnel : Blender et d'autres y rangent leurs sauvegardes automatiques), caches des
//! navigateurs et des cartes graphiques, rapports de plantage, dossiers de compilation de Cargo (marqués par leur
//! `CACHEDIR.TAG` et reconnus à leur `.rustc_info.json`), Corbeille. Chacun est un « poste » : une ligne à cocher.
//!
//! `liberer` est la seule fonction qui efface, et seulement après la confirmation de la page. Elle ne fait confiance
//! à aucun chemin venu de l'interface : elle reçoit les postes choisis et recalcule elle-même leurs dossiers à partir
//! des emplacements du PC (`Lieux`). Elle ne suit jamais un lien ni une jonction (laissés en place, sans y entrer),
//! efface définitivement, fichier par fichier et sans rien afficher : ce qui est verrouillé ou refusé reste.
//! Pas ici : Windows.old, Windows\Temp, SoftwareDistribution (il faut les droits d'administrateur), ni les doublons,
//! ni Téléchargements.

use std::cmp::Reverse;
use std::fs::{self, File, Metadata};
use std::io::Read;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use windows_sys::Win32::Storage::FileSystem::SetFileAttributesW;

use crate::journal;
use crate::modules::disque::{fils_pour, taille_lisible};
use crate::modules::fichiers;
use crate::modules::score::DOSSIERS_A_TRIER;
use crate::modules::stockage::{self, Lieux};
use crate::systeme::{self, dossier_parent, joindre, nom_fichier, normcase};

/// Un fichier temporaire créé ou modifié depuis moins longtemps peut servir à une installation en cours : il reste.
const AGE_MIN_TEMPORAIRE: Duration = Duration::from_secs(24 * 3600);
const TAILLE_MIN_POSTE: i64 = 1024 * 1024; // en dessous de 1 Mo, un poste n'est pas montré
const TAILLE_MIN_COMPILATION: i64 = 100 * 1024 * 1024; // un dossier de compilation plus petit ne vaut pas sa recompilation
const PROFONDEUR_RECHERCHE: u32 = 5; // niveaux de dossiers parcourus pour trouver les dossiers de compilation

/// Norme « Cache Directory Tagging » (Cargo et d'autres outils) : le dossier contient ce fichier, qui commence par
/// cette signature. C'est l'outil lui-même qui dit « tout ceci se refabrique ».
const NOM_ETIQUETTE: &str = "CACHEDIR.TAG";
const SIGNATURE_CACHE: &[u8] = b"Signature: 8a477f597d28d172789f06886806bc55";
/// L'étiquette ne suffit pas : n'importe quel dossier peut en porter une (posée à la main pour l'exclure d'une
/// sauvegarde, venue d'une archive…). Il faut aussi ce fichier, que Cargo pose à la racine de son dossier de
/// compilation et nulle part ailleurs (son cache de téléchargements, `.cargo\registry`, ne l'a pas).
const MARQUE_CARGO: &str = ".rustc_info.json";
/// Ce qui reste en dernier dans un dossier de compilation vidé en partie : de quoi le retrouver la prochaine fois.
const MARQUES_CACHE: [&str; 2] = [NOM_ETIQUETTE, MARQUE_CARGO];
/// Un environnement Python porte parfois la même étiquette, mais il ne se refabrique pas tout seul : il n'est pas proposé.
const MARQUE_PYTHON: &str = "pyvenv.cfg";
/// Un dossier qui contient un dépôt git est un projet, pas un cache.
const MARQUE_PROJET: &str = ".git";
/// Noms qu'un dossier temporaire porte d'habitude (en minuscules).
const NOMS_TEMPORAIRES: [&str; 2] = ["temp", "tmp"];

/// Caches des cartes graphiques sous %LOCALAPPDATA% (shaders compilés : les jeux les recalculent).
const CACHES_GRAPHIQUES: [&str; 8] = [r"NVIDIA\DXCache", r"NVIDIA\GLCache", r"AMD\DxCache", r"AMD\DxcCache", r"AMD\GLCache",
                                      r"AMD\VkCache", "D3DSCache", r"Intel\ShaderCache"];
const CACHE_GRAPHIQUE_LOCALLOW: &str = r"NVIDIA\PerDriverVersion\DXCache"; // sous LocalLow, le frère de Local
const DOSSIER_PLANTAGES: &str = "CrashDumps";

/// Dossiers de premier niveau où la recherche des dossiers de compilation n'entre pas (noms en minuscules).
const HORS_RECHERCHE_DISQUE: &[&str] = &["windows", "program files", "program files (x86)", "programdata", "users",
                                         "$recycle.bin", "system volume information", "windows.old"];
const HORS_RECHERCHE_PROFIL: &[&str] = &["appdata"];

const DOSSIER_CORBEILLE: &str = "shell:RecycleBinFolder"; // ce que « Afficher » ouvre pour la Corbeille

// Attributs Windows d'un fichier.
const LECTURE_SEULE: u32 = 0x1;
const NORMAL: u32 = 0x80; // « aucun attribut »
const LIEN: u32 = 0x400; // REPARSE_POINT : lien symbolique, jonction, ou autre renvoi vers ailleurs
const SUR_INTERNET: u32 = 0x1000 | 0x40000 | 0x400000; // OFFLINE, RECALL_ON_OPEN, RECALL_ON_DATA_ACCESS : OneDrive « en ligne »

/// Ce que l'utilisateur peut cocher. C'est tout ce que la page transmet à `liberer`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Choix {
    Temporaires,
    Navigateurs,
    Graphique,
    Plantages,
    /// Un dossier de compilation, désigné par le chemin que `scan` a donné. `liberer` ne s'en sert que pour le
    /// retrouver parmi ceux qu'elle recherche elle-même.
    Compilation(String),
    Corbeille,
}

impl Choix {
    pub fn cle(&self) -> &'static str {
        match self {
            Choix::Temporaires => "temporaires",
            Choix::Navigateurs => "navigateurs",
            Choix::Graphique => "graphique",
            Choix::Plantages => "plantages",
            Choix::Compilation(_) => "compilation",
            Choix::Corbeille => "corbeille",
        }
    }

    fn nom(&self) -> String {
        match self {
            Choix::Temporaires => "Fichiers temporaires".to_string(),
            Choix::Navigateurs => "Cache des navigateurs".to_string(),
            Choix::Graphique => "Cache des cartes graphiques".to_string(),
            Choix::Plantages => "Rapports de plantage".to_string(),
            // « bilan-sante-pc › target » : le nom du dossier seul ne dit pas de quel projet il s'agit.
            Choix::Compilation(chemin) => format!("{} › {}", nom_fichier(dossier_parent(chemin)), nom_fichier(chemin)),
            Choix::Corbeille => "Corbeille".to_string(),
        }
    }

    fn explication(&self) -> &'static str {
        match self {
            Choix::Temporaires => "Les restes laissés par les programmes. Seuls ceux de plus d'un jour partent ; ce qui \
                                   ressemble à un document, une photo, une vidéo ou un projet reste.",
            Choix::Navigateurs => "Les pages se chargent un peu moins vite la première fois. Tes mots de passe et ton \
                                   historique ne bougent pas.",
            Choix::Graphique => "Les jeux les recalculent tout seuls : quelques saccades au premier lancement.",
            Choix::Plantages => "Les traces des programmes qui ont planté : elles ne servent qu'à chercher la panne.",
            Choix::Compilation(_) => "Dossier de compilation de Rust : il se refabrique tout seul, mais la prochaine \
                                      compilation sera longue.",
            Choix::Corbeille => "Ce que tu as jeté, sur tous les disques : vérifie qu'il n'y a rien à récupérer.",
        }
    }

    /// Coché d'avance : seulement ce qui part sans que tu le remarques.
    fn coche_d_avance(&self) -> bool {
        !matches!(self, Choix::Compilation(_) | Choix::Corbeille)
    }

    /// Ce qu'il faut savoir avant de confirmer, pour la confirmation de la page.
    pub fn avertissement(&self) -> Option<&'static str> {
        match self {
            Choix::Navigateurs => Some("Navigateur ouvert : une partie de son cache restera. Ferme-le avant pour tout libérer."),
            Choix::Compilation(_) => Some("Dossiers de compilation : la prochaine compilation de ces projets sera longue."),
            Choix::Corbeille => Some("Corbeille : ce qu'elle contient ne pourra plus être récupéré."),
            _ => None,
        }
    }

    /// Règle d'âge du poste : pour les fichiers temporaires, seul ce qui date d'avant cette limite part.
    fn limite(&self, maintenant: SystemTime) -> Limite {
        (*self == Choix::Temporaires).then(|| maintenant - AGE_MIN_TEMPORAIRE)
    }
}

/// Une ligne de la liste : ce qui peut partir, et la place que ça libère.
#[derive(Clone, Debug, PartialEq)]
pub struct Poste {
    pub choix: Choix,
    pub nom: String,
    pub explication: &'static str,
    pub taille: i64,
    pub fichiers: i64,
    /// Les dossiers mesurés, du plus gros au plus petit. Pour « Afficher » seulement : `liberer` ne les lit pas.
    pub chemins: Vec<String>,
    pub coche: bool,
}

impl Poste {
    fn nouveau(choix: Choix, taille: i64, fichiers: i64, chemins: Vec<String>) -> Poste {
        Poste { nom: choix.nom(), explication: choix.explication(), coche: choix.coche_d_avance(), choix, taille, fichiers,
                chemins }
    }

    /// Ce que « Afficher » ouvre dans l'Explorateur : le plus gros dossier du poste, ou la Corbeille.
    pub fn a_afficher(&self) -> Option<&str> {
        if self.choix == Choix::Corbeille { Some(DOSSIER_CORBEILLE) } else { self.chemins.first().map(String::as_str) }
    }
}

/// Ce qu'un poste a libéré, et ce qui n'a pas pu partir (fichiers en cours d'utilisation…), en octets.
#[derive(Clone, Debug, PartialEq)]
pub struct Libere {
    pub choix: Choix,
    pub libere: i64,
    pub reste: i64,
}

// --- Ce qui compte, ce qui part ---

/// None : tout le contenu part. Some(limite) : seulement ce qui n'a été ni créé ni modifié après `limite`.
type Limite = Option<SystemTime>;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Mesure {
    octets: i64,
    fichiers: i64,
}

/// Lien symbolique, jonction ou autre renvoi : on n'y entre pas, on ne le compte pas, on ne le supprime pas.
fn est_lien(infos: &Metadata) -> bool {
    infos.file_type().is_symlink() || infos.file_attributes() & LIEN != 0
}

/// Vrai si l'élément est assez ancien pour partir. La date de création compte aussi : un installateur pose
/// souvent dans le dossier temporaire des fichiers qui gardent une vieille date de modification.
fn assez_vieux(infos: &Metadata, limite: Limite) -> bool {
    let Some(limite) = limite else { return true };
    // Date illisible : dans le doute, il reste.
    matches!((infos.modified(), infos.created()), (Ok(modifie), Ok(cree)) if modifie <= limite && cree <= limite)
}

/// Vrai si ce fichier part. Avec une règle d'âge (le dossier temporaire), il doit être assez vieux et ne pas
/// ressembler à un fichier personnel : une sauvegarde automatique de Blender ou un document ouvert depuis un zip ne
/// se refabriquent pas.
fn fichier_part(nom: &std::ffi::OsStr, infos: &Metadata, limite: Limite) -> bool {
    assez_vieux(infos, limite) && (limite.is_none() || !stockage::semble_personnel(&nom.to_string_lossy()))
}

/// Ce que `vider` enlèverait de `dossier` : mêmes règles (liens laissés de côté, âge). `discret` : en priorité basse.
fn mesurer(dossier: &str, limite: Limite, discret: bool) -> Mesure {
    let parts = systeme::en_parallele(vec![PathBuf::from(dossier)], fils_pour(dossier), discret, Mesure::default,
                                      |courant, total: &mut Mesure, suivants| {
        let Ok(entrees) = fs::read_dir(&courant) else { return }; // dossier protégé ou disparu : on passe
        for entree in entrees.flatten() {
            let Ok(infos) = entree.metadata() else { continue };
            if est_lien(&infos) {
                continue;
            }
            if infos.is_dir() {
                suivants.push(entree.path());
            } else if fichier_part(&entree.file_name(), &infos, limite) {
                let chemin = entree.path().to_string_lossy().into_owned();
                total.octets += stockage::taille_sur_disque(&chemin, infos.file_attributes(), infos.file_size() as i64);
                total.fichiers += 1;
            }
        }
    }, &|| false, None);
    parts.into_iter().flatten().fold(Mesure::default(), |somme, part| {
        Mesure { octets: somme.octets + part.octets, fichiers: somme.fichiers + part.fichiers }
    })
}

/// Efface un fichier, ou retire un dossier vide ; vrai si c'est fait. Verrouillé, refusé, dossier pas vide : il
/// reste, sans rien dire.
fn retirer(chemin: &Path, dossier: bool, attributs: u32) -> bool {
    let essai = || if dossier { fs::remove_dir(chemin).is_ok() } else { fs::remove_file(chemin).is_ok() };
    if essai() {
        return true;
    }
    if attributs & LECTURE_SEULE == 0 {
        return false;
    }
    // Lecture seule : on retire l'attribut puis on réessaie. S'il reste quand même, on le lui rend.
    let large = systeme::large(chemin);
    let sans = match attributs & !LECTURE_SEULE { 0 => NORMAL, autres => autres };
    if unsafe { SetFileAttributesW(large.as_ptr(), sans) } == 0 {
        return false;
    }
    if essai() {
        return true;
    }
    unsafe { SetFileAttributesW(large.as_ptr(), attributs) };
    false
}

/// Vide `dossier`, qui reste lui-même en place. Les liens et les jonctions ne sont ni suivis ni supprimés. Un
/// sous-dossier n'est retiré que s'il est vide après coup (Windows refuse sinon) et, avec une règle d'âge, s'il
/// était lui-même ancien. `garde` : noms des fichiers de ce niveau à laisser.
fn vider(dossier: &Path, limite: Limite, garde: &[&str]) {
    let Ok(entrees) = fs::read_dir(dossier) else { return };
    for entree in entrees.flatten() {
        let Ok(infos) = entree.metadata() else { continue };
        let nom = entree.file_name();
        if est_lien(&infos) || garde.iter().any(|garde| nom.eq_ignore_ascii_case(garde)) {
            continue;
        }
        let chemin = entree.path();
        if infos.is_dir() {
            vider(&chemin, limite, &[]);
        }
        let part = if infos.is_dir() { assez_vieux(&infos, limite) } else { fichier_part(&nom, &infos, limite) };
        if part {
            retirer(&chemin, infos.is_dir(), infos.file_attributes());
        }
    }
}

fn attributs_de(chemin: &Path) -> u32 {
    fs::symlink_metadata(chemin).map_or(0, |infos| infos.file_attributes())
}

/// Supprime un dossier de compilation. Ses marques partent en dernier, et seulement si tout le reste est parti : s'il
/// reste des fichiers (programme en cours…), le dossier les garde et sera retrouvé la prochaine fois.
fn supprimer_cache(dossier: &Path) {
    vider(dossier, None, &MARQUES_CACHE);
    let que_les_marques = |entrees: fs::ReadDir| {
        entrees.flatten().all(|entree| MARQUES_CACHE.iter().any(|marque| entree.file_name().eq_ignore_ascii_case(marque)))
    };
    if fs::read_dir(dossier).is_ok_and(que_les_marques) {
        for marque in MARQUES_CACHE {
            let fichier = dossier.join(marque);
            retirer(&fichier, false, attributs_de(&fichier));
        }
        retirer(dossier, true, attributs_de(dossier));
    }
}

// --- Où agir : tout est recalculé à partir des emplacements du PC ---

/// Le chemin tel que Windows le résout (noms courts du genre « PROGRA~1 » et liens traversés développés). None s'il
/// est illisible ou sur le réseau.
fn chemin_reel(chemin: &str) -> Option<String> {
    let reel = fs::canonicalize(chemin).ok()?.to_string_lossy().into_owned();
    let local = reel.strip_prefix(r"\\?\")?;
    (!local.starts_with(r"UNC\")).then(|| local.to_string())
}

/// Vrai si on peut toucher à `dossier` : un chemin complet, un vrai dossier (ni lien ni jonction), et rien de ce que
/// `stockage::supprimable` protège (un disque entier, Windows, le profil et ses dossiers, les emplacements des
/// logiciels…), que le chemin soit écrit tel quel ou tel que Windows le résout.
fn racine_sure(dossier: &str, regles: &Lieux) -> bool {
    Path::new(dossier).is_absolute()
        && fs::symlink_metadata(dossier).is_ok_and(|infos| infos.is_dir() && !est_lien(&infos))
        && stockage::supprimable(Some(dossier), regles)
        && chemin_reel(dossier).is_some_and(|reel| stockage::supprimable(Some(&reel), regles))
}

/// Les règles de `supprimable` pour un poste. Elles protègent le dossier temporaire, qu'on ne supprime jamais : pour
/// le vider, on les applique sans cette protection-là. Un dossier temporaire réglé sur le profil, un disque entier ou
/// Windows reste donc refusé.
fn regles_pour(choix: &Choix, lieux: &Lieux) -> Lieux {
    let mut regles = lieux.clone();
    if *choix == Choix::Temporaires {
        regles.temporaire = String::new();
    }
    regles
}

/// Vrai si `dossier` ressemble vraiment à un dossier temporaire : il s'appelle « Temp » ou « Tmp », ou il est rangé
/// dans celui du profil (%LOCALAPPDATA%\Temp), et il n'est dans aucun dossier personnel (Bureau, Documents,
/// OneDrive…). Une variable TEMP réglée par erreur sur un dossier de travail ne fait donc rien effacer.
fn temporaire_reconnu(dossier: &str, lieux: &Lieux) -> bool {
    let Some(reel) = chemin_reel(dossier) else { return false };
    let cle = normcase(reel.trim_end_matches('\\'));
    let du_profil = chemin_reel(&joindre(&lieux.local, "Temp")).map(|chemin| normcase(chemin.trim_end_matches('\\')));
    let personnel = DOSSIERS_A_TRIER.iter().any(|(nom, _)| stockage::dans(&cle, &normcase(&joindre(&lieux.maison, nom))))
        || cle.split('\\').any(|partie| partie.starts_with("onedrive"));
    let reconnu = NOMS_TEMPORAIRES.contains(&nom_fichier(&cle)) || du_profil.is_some_and(|profil| stockage::dans(&cle, &profil));
    reconnu && !personnel
}

/// Les dossiers à vider d'un poste (ils restent en place, eux), parmi ceux qui existent et qu'on peut toucher.
fn dossiers_a_vider(choix: &Choix, lieux: &Lieux) -> Vec<String> {
    let candidats: Vec<String> = match choix {
        Choix::Temporaires => [lieux.temporaire.clone()].into_iter().filter(|dossier| temporaire_reconnu(dossier, lieux)).collect(),
        Choix::Navigateurs => fichiers::dossiers_caches_navigateurs(Path::new(&lieux.local)).iter()
            .map(|dossier| dossier.to_string_lossy().into_owned()).collect(),
        Choix::Graphique => {
            let local_bas = joindre(dossier_parent(&lieux.local), "LocalLow");
            CACHES_GRAPHIQUES.iter().map(|nom| joindre(&lieux.local, nom))
                .chain([joindre(&local_bas, CACHE_GRAPHIQUE_LOCALLOW)]).collect()
        }
        Choix::Plantages => vec![joindre(&lieux.local, DOSSIER_PLANTAGES)],
        Choix::Compilation(_) | Choix::Corbeille => Vec::new(), // pas des dossiers à vider : voir liberer_cache et liberer
    };
    let regles = regles_pour(choix, lieux);
    candidats.into_iter().filter(|dossier| racine_sure(dossier, &regles)).collect()
}

/// Vrai si `dossier` contient une étiquette de cache valide : un vrai fichier (pas un lien), présent sur le PC, qui
/// commence par la signature.
fn etiquette_valide(dossier: &Path) -> bool {
    let etiquette = dossier.join(NOM_ETIQUETTE);
    // Un fichier OneDrive « en ligne » n'est pas ouvert : le lire le ferait télécharger.
    let lisible = |infos: Metadata| infos.is_file() && !est_lien(&infos) && infos.file_attributes() & SUR_INTERNET == 0;
    if !fs::symlink_metadata(&etiquette).is_ok_and(lisible) {
        return false;
    }
    let mut debut = [0u8; SIGNATURE_CACHE.len()];
    File::open(&etiquette).and_then(|mut fichier| fichier.read_exact(&mut debut)).is_ok() && debut == SIGNATURE_CACHE
}

/// Vrai si `dossier` est un dossier de compilation qu'on peut supprimer : étiqueté par son outil, reconnu comme celui
/// de Cargo, ni un environnement Python ni un projet (dépôt git), et rien de protégé.
fn cache_valide(dossier: &str, lieux: &Lieux) -> bool {
    let chemin = Path::new(dossier);
    racine_sure(dossier, lieux) && etiquette_valide(chemin) && chemin.join(MARQUE_CARGO).is_file()
        && !chemin.join(MARQUE_PYTHON).exists() && !chemin.join(MARQUE_PROJET).exists()
}

/// Un dossier à explorer : (chemin, niveau depuis le départ, noms à ne pas explorer au premier niveau).
type Etape = (PathBuf, u32, &'static [&'static str]);

/// Explore un dossier : s'il porte l'étiquette, il est retenu (s'il est valide) et on n'y descend pas ; sinon ses
/// sous-dossiers sont à explorer, jusqu'à la profondeur limite. Jamais dans un lien ni une jonction.
fn explorer((dossier, niveau, exclus): Etape, lieux: &Lieux, trouves: &mut Vec<String>, suivants: &mut Vec<Etape>) {
    if niveau > 0 && etiquette_valide(&dossier) {
        let chemin = dossier.to_string_lossy().into_owned();
        if cache_valide(&chemin, lieux) {
            trouves.push(chemin);
        }
        return;
    }
    if niveau == PROFONDEUR_RECHERCHE {
        return;
    }
    let Ok(entrees) = fs::read_dir(&dossier) else { return };
    let profil = normcase(lieux.maison.trim_end_matches('\\'));
    for entree in entrees.flatten() {
        let Ok(infos) = entree.metadata() else { continue };
        if est_lien(&infos) || !infos.is_dir() {
            continue;
        }
        let nom = entree.file_name().to_string_lossy().to_lowercase();
        let enfant = entree.path();
        // Le profil a sa propre recherche (sans AppData), où qu'il soit rangé.
        if (niveau == 0 && exclus.contains(&nom.as_str())) || normcase(&enfant.to_string_lossy()) == profil {
            continue;
        }
        suivants.push((enfant, niveau + 1, exclus));
    }
}

/// Les dossiers de compilation de ce PC : cherchés depuis le profil (sans AppData) et depuis la racine du disque de
/// Windows (sans Windows, les logiciels ni les profils), sur quelques niveaux seulement.
fn caches_etiquetes(lieux: &Lieux, disque: &str) -> Vec<String> {
    let depart: Vec<Etape> = vec![(PathBuf::from(&lieux.maison), 0, HORS_RECHERCHE_PROFIL),
                                  (PathBuf::from(disque), 0, HORS_RECHERCHE_DISQUE)];
    let parts = systeme::en_parallele(depart, fils_pour(disque), true, Vec::new,
                                      |etape, trouves: &mut Vec<String>, suivants| explorer(etape, lieux, trouves, suivants),
                                      &|| false, None);
    let mut trouves: Vec<String> = parts.into_iter().flatten().flatten().collect();
    trouves.sort_by_key(|chemin| normcase(chemin));
    trouves.dedup_by_key(|chemin| normcase(chemin));
    trouves
}

// --- Mesure : lecture seule ---

/// Le poste d'un choix dont on vide les dossiers, None s'il n'y a pas 1 Mo à libérer.
fn poste_a_vider(choix: Choix, lieux: &Lieux, maintenant: SystemTime) -> Option<Poste> {
    let limite = choix.limite(maintenant);
    let mut mesures: Vec<(String, Mesure)> = dossiers_a_vider(&choix, lieux).into_iter()
        .map(|dossier| { let mesure = mesurer(&dossier, limite, true); (dossier, mesure) })
        .filter(|(_, mesure)| mesure.fichiers != 0)
        .collect();
    mesures.sort_by_key(|(_, mesure)| Reverse(mesure.octets));
    let taille: i64 = mesures.iter().map(|(_, mesure)| mesure.octets).sum();
    let fichiers = mesures.iter().map(|(_, mesure)| mesure.fichiers).sum();
    (taille >= TAILLE_MIN_POSTE).then(|| Poste::nouveau(choix, taille, fichiers, mesures.into_iter().map(|(d, _)| d).collect()))
}

/// Un poste par dossier de compilation d'au moins 100 Mo, du plus gros au plus petit.
fn postes_compilation(lieux: &Lieux, disque: &str) -> Vec<Poste> {
    let mut postes: Vec<Poste> = caches_etiquetes(lieux, disque).into_iter()
        .filter_map(|dossier| {
            let mesure = mesurer(&dossier, None, true);
            (mesure.octets >= TAILLE_MIN_COMPILATION)
                .then(|| Poste::nouveau(Choix::Compilation(dossier.clone()), mesure.octets, mesure.fichiers, vec![dossier]))
        })
        .collect();
    postes.sort_by_key(|poste| Reverse(poste.taille));
    postes
}

/// Point d'entrée du module (hors score) : ce qui peut partir sur ce PC, dans l'ordre de la liste. Lecture seule ;
/// quelques secondes, sans parcourir tout le disque.
pub fn scan() -> Vec<Poste> {
    scan_avec(&Lieux::reels(), &stockage::disque_systeme(), fichiers::corbeille(None).unwrap_or(0), SystemTime::now())
}

fn scan_avec(lieux: &Lieux, disque: &str, dans_corbeille: i64, maintenant: SystemTime) -> Vec<Poste> {
    let mut postes: Vec<Poste> = [Choix::Temporaires, Choix::Navigateurs, Choix::Graphique, Choix::Plantages].into_iter()
        .filter_map(|choix| poste_a_vider(choix, lieux, maintenant))
        .collect();
    postes.extend(postes_compilation(lieux, disque));
    if dans_corbeille >= TAILLE_MIN_POSTE {
        // La Corbeille est mesurée par Windows : ni dossier à parcourir, ni nombre de fichiers.
        postes.push(Poste::nouveau(Choix::Corbeille, dans_corbeille, 0, Vec::new()));
    }
    postes
}

// --- Libération : seulement après la confirmation de la page ---

/// Vide les dossiers d'un poste, retrouvés à partir des emplacements du PC.
fn liberer_dossiers(choix: &Choix, lieux: &Lieux, maintenant: SystemTime) -> Libere {
    let limite = choix.limite(maintenant);
    let (mut avant, mut reste) = (0, 0);
    for dossier in dossiers_a_vider(choix, lieux) {
        avant += mesurer(&dossier, limite, false).octets;
        vider(Path::new(&dossier), limite, &[]);
        reste += mesurer(&dossier, limite, false).octets;
    }
    Libere { choix: choix.clone(), libere: (avant - reste).max(0), reste }
}

/// Supprime un dossier de compilation, s'il fait partie de ceux que la recherche vient de retrouver (`connus`) et s'il
/// est toujours valide juste avant d'effacer. Sinon rien n'est touché.
fn liberer_cache(chemin: &str, connus: &[String], lieux: &Lieux) -> Libere {
    let choix = Choix::Compilation(chemin.to_string());
    let Some(dossier) = connus.iter().find(|connu| normcase(connu) == normcase(chemin)).filter(|connu| cache_valide(connu, lieux))
    else {
        journal::avertissement("menage", &format!("Dossier de compilation refusé, rien n'est effacé : {chemin}"));
        return Libere { choix, libere: 0, reste: 0 };
    };
    let avant = mesurer(dossier, None, false).octets;
    supprimer_cache(Path::new(dossier));
    let reste = mesurer(dossier, None, false).octets;
    Libere { choix, libere: (avant - reste).max(0), reste }
}

/// Libère les dossiers des postes choisis, chacun une seule fois (la Corbeille, elle, est vidée par `liberer`).
fn liberer_avec(choix: &[Choix], lieux: &Lieux, disque: &str, maintenant: SystemTime) -> Vec<Libere> {
    let mut connus: Option<Vec<String>> = None; // dossiers de compilation, recherchés au plus une fois
    let mut faits: Vec<Libere> = Vec::new();
    for poste in choix {
        if faits.iter().any(|fait| fait.choix == *poste) {
            continue;
        }
        match poste {
            Choix::Corbeille => {}
            Choix::Compilation(chemin) => {
                let connus = connus.get_or_insert_with(|| caches_etiquetes(lieux, disque));
                faits.push(liberer_cache(chemin, connus, lieux));
            }
            _ => faits.push(liberer_dossiers(poste, lieux, maintenant)),
        }
    }
    faits
}

/// Vide la Corbeille : `mesurer` donne sa taille, avant puis après ; `vider` la vide.
fn liberer_corbeille(mesurer: &dyn Fn() -> i64, vider: &dyn Fn()) -> Libere {
    let avant = mesurer();
    vider();
    let reste = mesurer();
    Libere { choix: Choix::Corbeille, libere: (avant - reste).max(0), reste }
}

/// La ligne du journal : ce qui a été libéré, poste par poste (sa clé, et le dossier pour un dossier de compilation).
fn resume(faits: &[Libere]) -> String {
    let detail: Vec<String> = faits.iter().map(|fait| {
        let dossier = if let Choix::Compilation(chemin) = &fait.choix { format!(" {chemin}") } else { String::new() };
        let reste = if fait.reste > 0 { format!(", {} restés", taille_lisible(fait.reste)) } else { String::new() };
        format!("{}{dossier} {}{reste}", fait.choix.cle(), taille_lisible(fait.libere))
    }).collect();
    format!("Faire de la place : {} libérés ({}).", taille_lisible(faits.iter().map(|fait| fait.libere).sum()), detail.join(" ; "))
}

/// Libère les postes choisis : suppression définitive, sans passer par la Corbeille. À n'appeler qu'après la
/// confirmation de la page. Renvoie, par poste, ce qui est parti et ce qui est resté, et l'écrit dans le journal.
#[cfg(not(test))]
pub fn liberer(choix: &[Choix]) -> Vec<Libere> {
    let mut faits = liberer_avec(choix, &Lieux::reels(), &stockage::disque_systeme(), SystemTime::now());
    if choix.contains(&Choix::Corbeille) {
        faits.push(liberer_corbeille(&|| fichiers::corbeille(None).unwrap_or(0), &fichiers::vider_corbeille_sans_question));
    }
    journal::info("menage", &resume(&faits));
    faits
}

/// Aucun test n'efface quoi que ce soit sur le vrai PC : les tests passent par `liberer_avec`, sur un faux disque.
#[cfg(test)]
pub fn liberer(_choix: &[Choix]) -> Vec<Libere> {
    panic!("un test a tenté de faire de la place sur le vrai PC")
}

#[cfg(test)]
mod tests {
    use std::fs::{FileTimes, OpenOptions};
    use std::os::windows::fs::{FileTimesExt, OpenOptionsExt};
    use std::process::Command;

    use super::*;
    use crate::modules::stockage::tests::lieux_de;

    const MO: u64 = 1024 * 1024;
    const LIRE_SEULEMENT: u32 = 1; // FILE_SHARE_READ : ni écriture ni suppression tant que le fichier est ouvert

    fn texte(chemin: &Path) -> String {
        chemin.to_string_lossy().into_owned()
    }

    /// `chemin` dans `racine`, écrit avec des `\` comme les chemins que le module renvoie.
    fn sous(racine: &Path, chemin: &str) -> PathBuf {
        chemin.split(['/', '\\']).fold(racine.to_path_buf(), |dossier, partie| dossier.join(partie))
    }

    /// Un fichier de `taille` octets, sans écrire son contenu sur le disque (même 100 Mo se créent d'un coup).
    fn fichier(racine: &Path, chemin: &str, taille: u64) -> PathBuf {
        let cible = sous(racine, chemin);
        fs::create_dir_all(cible.parent().unwrap()).unwrap();
        File::create(&cible).unwrap().set_len(taille).unwrap();
        cible
    }

    /// Recule les dates de création et de modification d'un fichier ou d'un dossier.
    fn vieillir(chemin: &Path, heures: u64) {
        let quand = SystemTime::now() - Duration::from_secs(heures * 3600);
        // Droit de changer les attributs seulement ; le second drapeau permet d'ouvrir aussi un dossier.
        let ouvert = OpenOptions::new().access_mode(0x100).custom_flags(0x0200_0000).open(chemin).unwrap();
        ouvert.set_times(FileTimes::new().set_modified(quand).set_created(quand)).unwrap();
    }

    /// Pose l'étiquette de cache seule : pas encore un dossier de compilation reconnu.
    fn etiqueter_seulement(dossier: &Path) {
        fs::create_dir_all(dossier).unwrap();
        fs::write(dossier.join(NOM_ETIQUETTE), [SIGNATURE_CACHE, b"\n# Cree par un outil de test.\n"].concat()).unwrap();
    }

    /// Les deux marques d'un dossier de compilation de Cargo : l'étiquette de cache et son `.rustc_info.json`.
    fn etiqueter(dossier: &Path) {
        etiqueter_seulement(dossier);
        fs::write(dossier.join(MARQUE_CARGO), "{}").unwrap();
    }

    /// La place prise par les deux marques, comptées avec le reste du dossier.
    fn marques(dossier: &Path) -> i64 {
        MARQUES_CACHE.iter().map(|marque| fs::metadata(dossier.join(marque)).unwrap().len() as i64).sum()
    }

    fn jonction(lien: &Path, cible: &Path) {
        assert!(Command::new("cmd").args(["/c", "mklink", "/J", &texte(lien), &texte(cible)]).output().unwrap().status.success());
    }

    /// Faux disque : un profil, ses caches, et à côté de quoi vérifier que rien d'autre ne part.
    struct Faux {
        _dossier: tempfile::TempDir,
        racine: PathBuf,
        local: PathBuf,
        lieux: Lieux,
    }

    impl Faux {
        fn nouveau() -> Faux {
            let dossier = tempfile::tempdir().unwrap();
            let racine = dossier.path().join("disque");
            let lieux = lieux_de(&racine);
            let local = PathBuf::from(&lieux.local);
            fs::create_dir_all(local.join("Temp")).unwrap();
            fs::create_dir_all(racine.join("Windows")).unwrap();
            Faux { _dossier: dossier, racine, local, lieux }
        }

        fn scan(&self, dans_corbeille: i64) -> Vec<Poste> {
            scan_avec(&self.lieux, &texte(&self.racine), dans_corbeille, SystemTime::now())
        }

        fn liberer(&self, choix: &[Choix]) -> Vec<Libere> {
            liberer_avec(choix, &self.lieux, &texte(&self.racine), SystemTime::now())
        }

        /// Un dossier de compilation étiqueté, avec un fichier de `taille` octets.
        fn compilation(&self, chemin: &str, taille: u64) -> PathBuf {
            let dossier = sous(&self.racine, chemin);
            etiqueter(&dossier);
            fichier(&dossier, "debug/appli.exe", taille);
            dossier
        }
    }

    const CHROME: &str = r"Google\Chrome\User Data\Default\Cache";
    const FIREFOX: &str = r"Mozilla\Firefox\Profiles\abc.default\cache2";

    #[test]
    fn classement_et_tailles() {
        let faux = Faux::nouveau();
        let mo = MO as i64;
        vieillir(&fichier(&faux.local, "Temp/vieux.tmp", 2 * MO), 48);
        fichier(&faux.local, "Temp/recent.tmp", 3 * MO); // moins d'un jour : pas compté
        fichier(&faux.local, &format!("{CHROME}/Cache_Data/f"), 2 * MO);
        fichier(&faux.local, &format!("{FIREFOX}/entries/f"), MO);
        fichier(&faux.local, "NVIDIA/DXCache/a.bin", MO);
        fichier(&faux.local, "D3DSCache/b.bin", MO);
        fichier(&faux.local.parent().unwrap().join("LocalLow"), "NVIDIA/PerDriverVersion/DXCache/c.bin", 2 * MO);
        fichier(&faux.local, "CrashDumps/appli.dmp", MO);
        let grand = faux.compilation("Users/moi/Projets/appli/target", 150 * MO);
        let moyen = faux.compilation("Dev/outil/target", 100 * MO);
        let postes = faux.scan(5 * mo);
        let etiquette = marques(&grand);
        let resume: Vec<(&str, &str, i64, i64, bool)> = postes.iter()
            .map(|p| (p.choix.cle(), p.nom.as_str(), p.taille, p.fichiers, p.coche)).collect();
        assert_eq!(resume, [("temporaires", "Fichiers temporaires", 2 * mo, 1, true),
                            ("navigateurs", "Cache des navigateurs", 3 * mo, 2, true),
                            ("graphique", "Cache des cartes graphiques", 4 * mo, 3, true),
                            ("plantages", "Rapports de plantage", mo, 1, true),
                            ("compilation", "appli › target", 150 * mo + etiquette, 3, false),
                            ("compilation", "outil › target", 100 * mo + etiquette, 3, false),
                            ("corbeille", "Corbeille", 5 * mo, 0, false)]);
        // « Afficher » ouvre le plus gros dossier du poste, ou la Corbeille.
        assert_eq!(postes[1].chemins, [texte(&faux.local.join(CHROME)), texte(&faux.local.join(FIREFOX))]);
        assert!(postes[2].a_afficher().unwrap().ends_with(r"LocalLow\NVIDIA\PerDriverVersion\DXCache"));
        assert_eq!(postes[4].choix, Choix::Compilation(texte(&grand)));
        assert_eq!(postes[5].chemins, [texte(&moyen)]);
        assert_eq!(postes[6].a_afficher(), Some("shell:RecycleBinFolder"));
        assert!(postes.iter().all(|p| !p.explication.is_empty()));
    }

    #[test]
    fn petits_postes_caches() {
        let faux = Faux::nouveau();
        fichier(&faux.local, "CrashDumps/appli.dmp", MO - 1); // moins de 1 Mo
        faux.compilation("Dev/petit/target", 99 * MO); // moins de 100 Mo
        assert!(faux.scan(MO as i64 - 1).is_empty());
        fichier(&faux.local, "CrashDumps/autre.dmp", 1);
        assert_eq!(faux.scan(0).iter().map(|p| p.choix.clone()).collect::<Vec<_>>(), [Choix::Plantages]);
    }

    #[test]
    fn regle_des_24_heures() {
        let faux = Faux::nouveau();
        let temp = faux.local.join("Temp");
        let vieux = fichier(&temp, "vieux.tmp", MO);
        let recent = fichier(&temp, "recent.tmp", MO);
        let vieux_dans_dossier = fichier(&temp, "ancien/sous/vieux.bin", MO);
        let recent_dans_dossier = fichier(&temp, "installation/fichier.bin", MO);
        let vieux_voisin = fichier(&temp, "installation/vieux.bin", MO);
        // Fichier tout juste posé par un installateur, avec une vieille date de modification : il reste.
        let pose = fichier(&temp, "pose.bin", MO);
        File::options().write(true).open(&pose).unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(72 * 3600)).unwrap();
        fs::create_dir_all(temp.join("vide recent")).unwrap();
        fs::create_dir_all(temp.join("vide ancien")).unwrap();
        for chemin in [&vieux, &vieux_dans_dossier, &vieux_voisin] {
            vieillir(chemin, 25);
        }
        for dossier in ["ancien/sous", "ancien", "vide ancien"] {
            vieillir(&sous(&temp, dossier), 25);
        }
        assert_eq!(faux.scan(0)[0].taille, 3 * MO as i64);
        let faits = faux.liberer(&[Choix::Temporaires]);
        assert_eq!(faits, [Libere { choix: Choix::Temporaires, libere: 3 * MO as i64, reste: 0 }]);
        assert!(!vieux.exists() && !vieux_dans_dossier.exists() && !vieux_voisin.exists());
        assert!(recent.exists() && recent_dans_dossier.exists() && pose.exists());
        // Un sous-dossier ne part que vide, et seulement s'il était ancien ; le dossier temporaire reste.
        assert!(!temp.join("ancien").exists() && !temp.join("vide ancien").exists());
        assert!(temp.join("vide recent").exists() && temp.join("installation").exists() && temp.exists());
    }

    #[test]
    fn fichiers_personnels_laisses_dans_le_dossier_temporaire() {
        // Blender range ses sauvegardes automatiques dans le dossier temporaire ; un document ouvert depuis un zip y est
        // enregistré. Même vieux, ils restent, et ne sont pas comptés.
        let faux = Faux::nouveau();
        let temp = faux.local.join("Temp");
        let gardes = [fichier(&temp, "Decor_Paliers_10280_autosave.blend", 3 * MO), fichier(&temp, "quit.blend", MO),
                      fichier(&temp, "Temp1_envoi.zip/lettre.docx", MO), fichier(&temp, "capture/clip.mp4", 2 * MO)];
        let parti = fichier(&temp, "Temp1_envoi.zip/reste.tmp", 2 * MO);
        for chemin in gardes.iter().chain([&parti]) {
            vieillir(chemin, 24 * 30);
        }
        let postes = faux.scan(0);
        assert_eq!((postes[0].taille, postes[0].fichiers), (2 * MO as i64, 1));
        let faits = faux.liberer(&[Choix::Temporaires]);
        assert_eq!(faits, [Libere { choix: Choix::Temporaires, libere: 2 * MO as i64, reste: 0 }]);
        assert!(!parti.exists() && gardes.iter().all(|chemin| chemin.exists()));
        // Dans un cache (pas de règle d'âge), tout part : ce ne sont pas des fichiers personnels.
        let image = fichier(&faux.local, "CrashDumps/capture.png", MO);
        faux.liberer(&[Choix::Plantages]);
        assert!(!image.exists());
    }

    #[test]
    fn dossier_temporaire_reconnu_seulement() {
        // TEMP réglé sur un dossier de travail ou de données : rien n'est proposé, rien ne part, même si rien ne le protège.
        let faux = Faux::nouveau();
        let dans_le_disque = |chemin: &str| texte(&sous(&faux.racine, chemin));
        let travail = fichier(&faux.racine, "Users/moi/Documents/Travail/rapport.bin", 2 * MO);
        let donnees = fichier(&faux.racine, "Donnees/base.bin", 2 * MO);
        let dans_documents = fichier(&faux.racine, "Users/moi/Documents/Temp/brouillon.bin", 2 * MO);
        let synchronise = fichier(&faux.racine, "Users/moi/OneDrive/Temp/note.bin", 2 * MO);
        for chemin in [&travail, &donnees, &dans_documents, &synchronise] {
            vieillir(chemin, 48);
        }
        for temporaire in ["Users/moi/Documents/Travail", "Donnees", "Users/moi/Documents/Temp", "Users/moi/OneDrive/Temp"] {
            let mut lieux = faux.lieux.clone();
            lieux.temporaire = dans_le_disque(temporaire);
            assert!(scan_avec(&lieux, &texte(&faux.racine), 0, SystemTime::now()).is_empty(), "{temporaire}");
            let faits = liberer_avec(&[Choix::Temporaires], &lieux, &texte(&faux.racine), SystemTime::now());
            assert_eq!(faits, [Libere { choix: Choix::Temporaires, libere: 0, reste: 0 }], "{temporaire}");
        }
        assert!(travail.exists() && donnees.exists() && dans_documents.exists() && synchronise.exists());
        // Reconnus : un dossier nommé Temp ou Tmp hors des dossiers personnels, et un sous-dossier de celui du profil
        // (Windows en crée un par session à distance : Temp\2).
        for temporaire in ["Tmp", "Outils/TEMP", "Users/moi/AppData/Local/Temp/2"] {
            let vieux = fichier(&sous(&faux.racine, temporaire), "vieux.tmp", 2 * MO);
            vieillir(&vieux, 48);
            let mut lieux = faux.lieux.clone();
            lieux.temporaire = dans_le_disque(temporaire);
            let faits = liberer_avec(&[Choix::Temporaires], &lieux, &texte(&faux.racine), SystemTime::now());
            assert_eq!(faits, [Libere { choix: Choix::Temporaires, libere: 2 * MO as i64, reste: 0 }], "{temporaire}");
            assert!(!vieux.exists());
        }
    }

    #[test]
    fn jonction_ni_suivie_ni_supprimee() {
        let faux = Faux::nouveau();
        let ailleurs = fichier(&faux.racine, "Donnees/precieux.bin", 5 * MO);
        fichier(&faux.local, "CrashDumps/appli.dmp", MO);
        let lien = faux.local.join("CrashDumps").join("lien");
        jonction(&lien, &faux.racine.join("Donnees"));
        let cache = faux.compilation("Dev/outil/target", 100 * MO);
        jonction(&cache.join("lien"), &faux.racine.join("Donnees"));
        // Sa cible n'est pas comptée…
        assert_eq!(faux.scan(0)[0].taille, MO as i64);
        let faits = faux.liberer(&[Choix::Plantages, Choix::Compilation(texte(&cache))]);
        assert_eq!((faits[0].libere, faits[0].reste), (MO as i64, 0));
        // … ni vidée, et le lien lui-même reste : le dossier qui le contient reste donc aussi, avec son étiquette.
        assert!(ailleurs.exists() && fs::symlink_metadata(&lien).is_ok());
        assert!(!faux.local.join("CrashDumps").join("appli.dmp").exists());
        assert!(fs::symlink_metadata(cache.join("lien")).is_ok() && etiquette_valide(&cache));
        assert!(!cache.join("debug").exists());
    }

    #[test]
    fn dossier_devenu_jonction_refuse() {
        // Le dossier à vider est lui-même une jonction : on n'y touche pas, sa cible non plus.
        let faux = Faux::nouveau();
        let ailleurs = fichier(&faux.racine, "Donnees/precieux.bin", 5 * MO);
        jonction(&faux.local.join("CrashDumps"), &faux.racine.join("Donnees"));
        let vrai = faux.compilation("Dev/vrai", 100 * MO);
        let faux_cache = faux.racine.join("Dev").join("outil");
        jonction(&faux_cache, &vrai);
        assert_eq!(faux.scan(0).iter().map(|p| p.choix.clone()).collect::<Vec<_>>(), [Choix::Compilation(texte(&vrai))]);
        let faits = faux.liberer(&[Choix::Plantages, Choix::Compilation(texte(&faux_cache))]);
        assert!(faits.iter().all(|fait| fait.libere == 0 && fait.reste == 0));
        assert!(ailleurs.exists() && vrai.join("debug").join("appli.exe").exists());
    }

    #[test]
    fn fichier_verrouille_laisse() {
        let faux = Faux::nouveau();
        let libre = fichier(&faux.local, "CrashDumps/libre.dmp", MO);
        let pris = fichier(&faux.local, "CrashDumps/sous/pris.dmp", 2 * MO);
        let cache = faux.compilation("Dev/outil/target", 100 * MO);
        let ouvert = OpenOptions::new().read(true).share_mode(LIRE_SEULEMENT).open(&pris).unwrap();
        let programme = OpenOptions::new().read(true).share_mode(LIRE_SEULEMENT).open(cache.join("debug").join("appli.exe")).unwrap();
        let faits = faux.liberer(&[Choix::Plantages, Choix::Compilation(texte(&cache))]);
        assert_eq!((faits[0].libere, faits[0].reste), (MO as i64, 2 * MO as i64));
        assert!(!libre.exists() && pris.exists());
        // Dossier de compilation en partie pris : il garde son étiquette, pour être retrouvé la prochaine fois.
        assert_eq!(faits[1].libere, 0);
        assert!(faits[1].reste >= 100 * MO as i64 && etiquette_valide(&cache));
        drop((ouvert, programme));
        let faits = faux.liberer(&[Choix::Plantages, Choix::Compilation(texte(&cache))]);
        assert_eq!((faits[0].libere, faits[0].reste), (2 * MO as i64, 0));
        assert!(faits[1].libere >= 100 * MO as i64 && faits[1].reste == 0);
        assert!(!pris.exists() && !cache.exists()); // le dossier de compilation part en entier
        assert!(faux.local.join("CrashDumps").exists()); // le dossier d'un poste « à vider » reste
    }

    #[test]
    fn lecture_seule_supprimee() {
        let faux = Faux::nouveau();
        let protege = fichier(&faux.local, "CrashDumps/sous/protege.dmp", MO);
        for chemin in [protege.as_path(), protege.parent().unwrap()] {
            assert_ne!(unsafe { SetFileAttributesW(systeme::large(chemin).as_ptr(), attributs_de(chemin) | LECTURE_SEULE) }, 0);
        }
        let faits = faux.liberer(&[Choix::Plantages]);
        assert_eq!((faits[0].libere, faits[0].reste), (MO as i64, 0));
        assert!(!protege.parent().unwrap().exists());
    }

    #[test]
    fn dossier_sans_etiquette_valide_refuse() {
        let faux = Faux::nouveau();
        let sans = fichier(&faux.racine, "Dev/sans/target/gros.bin", 100 * MO);
        let fausse = fichier(&faux.racine, "Dev/fausse/target/gros.bin", 100 * MO);
        fs::write(fausse.parent().unwrap().join(NOM_ETIQUETTE), "Signature: 00000000000000000000000000000000").unwrap();
        // Étiquette qui n'est qu'un lien vers une vraie : la norme la refuse.
        let vrai = faux.compilation("Dev/vrai", MO);
        let liee = fichier(&faux.racine, "Dev/liee/target/gros.bin", 100 * MO);
        std::os::windows::fs::symlink_file(vrai.join(NOM_ETIQUETTE), liee.parent().unwrap().join(NOM_ETIQUETTE)).ok();
        // Environnement Python étiqueté : il ne se refabrique pas tout seul.
        let python = faux.compilation("Dev/projet/.venv", 100 * MO);
        fs::write(python.join(MARQUE_PYTHON), "home = C:\\Python").unwrap();
        // Étiquette valide, mais rien qui dise « dossier de compilation de Cargo » : un dossier personnel étiqueté à la
        // main pour l'exclure d'une sauvegarde, ou le cache de téléchargements de Cargo.
        let personnel = fichier(&faux.racine, "Dev/MonProjet/sources.bin", 100 * MO);
        etiqueter_seulement(personnel.parent().unwrap());
        // Les deux marques, mais c'est un projet : il contient un dépôt git.
        let projet = faux.compilation("Dev/depot", 100 * MO);
        fs::create_dir_all(projet.join(MARQUE_PROJET)).unwrap();
        assert!(faux.scan(0).is_empty());
        let choix: Vec<Choix> = [sans.parent().unwrap(), fausse.parent().unwrap(), liee.parent().unwrap(), python.as_path(),
                                 personnel.parent().unwrap(), projet.as_path()]
            .iter().map(|dossier| Choix::Compilation(texte(dossier))).collect();
        assert!(faux.liberer(&choix).iter().all(|fait| fait.libere == 0 && fait.reste == 0));
        assert!(sans.exists() && fausse.exists() && liee.exists() && python.join("debug").join("appli.exe").exists());
        assert!(personnel.exists() && projet.join("debug").join("appli.exe").exists());
    }

    #[test]
    fn chemin_protege_refuse() {
        let faux = Faux::nouveau();
        // Étiquetés, mais protégés ou hors de la recherche : Windows, le profil, un dossier du profil, un logiciel,
        // un dossier trop profond, un dossier d'un autre disque.
        let ailleurs = tempfile::tempdir().unwrap();
        let dehors = ailleurs.path().join("projet").join("target");
        etiqueter(&dehors);
        fichier(&dehors, "gros.bin", 100 * MO);
        let proteges = ["Windows", "Windows/Temp", "Users/moi", "Users/moi/Documents", "Users/moi/AppData/Local/outil/cache",
                        "Program Files/Editeur/cache", "Dev/a/b/c/d/target"];
        for chemin in proteges {
            faux.compilation(chemin, 100 * MO);
        }
        let profond = faux.compilation("Dev/a/b/c/target", 100 * MO); // cinquième niveau : le dernier exploré
        assert_eq!(faux.scan(0).iter().map(|p| p.choix.clone()).collect::<Vec<_>>(), [Choix::Compilation(texte(&profond))]);
        let mut choix: Vec<Choix> = proteges.iter().map(|chemin| Choix::Compilation(texte(&sous(&faux.racine, chemin)))).collect();
        choix.extend([texte(&dehors), texte(&faux.racine), "C:\\".to_string(), r"Dev\a\b\c\target".to_string(), String::new(),
                      format!(r"{}\Dev\..\Users\moi", texte(&faux.racine))].map(Choix::Compilation));
        assert!(faux.liberer(&choix).iter().all(|fait| fait.libere == 0 && fait.reste == 0));
        for chemin in proteges {
            assert!(sous(&faux.racine, chemin).join("debug").join("appli.exe").exists(), "{chemin}");
        }
        assert!(dehors.join("gros.bin").exists() && profond.join("debug").join("appli.exe").exists());
        // La vérification faite juste avant d'effacer dit la même chose, même sans la recherche.
        assert!(cache_valide(&texte(&profond), &faux.lieux));
        for chemin in ["Windows", "Windows/Temp", "Users/moi", "Users/moi/Documents"] {
            assert!(!cache_valide(&texte(&sous(&faux.racine, chemin)), &faux.lieux), "{chemin}");
        }
        let detour = format!(r"{}\Dev\..\Users\moi\Documents", texte(&faux.racine)); // son chemin réel est protégé
        assert!(etiquette_valide(Path::new(&detour)) && !cache_valide(&detour, &faux.lieux));
    }

    #[test]
    fn dossier_temporaire_mal_regle_refuse() {
        // Un dossier temporaire réglé sur le profil, un disque entier ou Windows : rien n'est proposé, rien ne part.
        let faux = Faux::nouveau();
        let document = fichier(&faux.racine, "Users/moi/Documents/lettre.pdf", 2 * MO);
        let systeme = fichier(&faux.racine, "Windows/Temp/journal.log", 2 * MO);
        vieillir(&document, 48);
        vieillir(&systeme, 48);
        let dans_le_disque = |chemin: &str| texte(&sous(&faux.racine, chemin));
        for temporaire in [dans_le_disque("Users/moi"), dans_le_disque("Users/moi/Documents"), dans_le_disque("Users/moi/AppData/Local"),
                           dans_le_disque("Users"), dans_le_disque("Windows/Temp"), texte(&faux.racine)] {
            let mut lieux = faux.lieux.clone();
            lieux.temporaire = temporaire.clone();
            assert!(scan_avec(&lieux, &texte(&faux.racine), 0, SystemTime::now()).is_empty(), "{temporaire}");
            let faits = liberer_avec(&[Choix::Temporaires], &lieux, &texte(&faux.racine), SystemTime::now());
            assert_eq!(faits, [Libere { choix: Choix::Temporaires, libere: 0, reste: 0 }], "{temporaire}");
        }
        assert!(document.exists() && systeme.exists());
        // Hors du faux disque (la racine du vrai disque, un chemin relatif, rien) : on vérifie seulement le refus, sans
        // jamais lancer la libération.
        for temporaire in [faux.racine.ancestors().last().map(texte).unwrap(), ".".to_string(), "Temp".to_string(), String::new()] {
            let mut lieux = faux.lieux.clone();
            lieux.temporaire = temporaire.clone();
            assert!(dossiers_a_vider(&Choix::Temporaires, &lieux).is_empty(), "{temporaire}");
        }
    }

    #[test]
    fn rien_d_autre_ne_part() {
        let faux = Faux::nouveau();
        let temoins = [
            vieillir_et_rendre(fichier(&faux.local, "Temp/vieux.tmp", MO)),
            fichier(&faux.local, &format!("{CHROME}/Cache_Data/f"), MO),
            fichier(&faux.local, r"Google\Chrome\User Data\Default\Bookmarks", MO), // à côté du cache : pas un cache
            fichier(&faux.local, "NVIDIA/DXCache/a.bin", MO),
            fichier(&faux.local, "NVIDIA/reglages.json", MO),
            fichier(&faux.local, "Discord/app.dll", MO),
            fichier(&faux.racine, "Users/moi/Documents/lettre.pdf", MO),
            fichier(&faux.racine, "Dev/outil/src/main.rs", MO),
            faux.compilation("Dev/outil/target", 100 * MO).join("debug").join("appli.exe"),
        ];
        let parti = fichier(&faux.local, "CrashDumps/appli.dmp", MO);
        // La Corbeille n'est pas vidée ici (seul `liberer` le fait), et un poste demandé deux fois n'est fait qu'une fois.
        let faits = faux.liberer(&[Choix::Plantages, Choix::Corbeille, Choix::Plantages]);
        assert_eq!(faits, [Libere { choix: Choix::Plantages, libere: MO as i64, reste: 0 }]);
        assert!(!parti.exists());
        for temoin in &temoins {
            assert!(temoin.exists(), "{}", temoin.display());
        }
        // Puis tout le reste : seuls les caches partent.
        let cache = texte(&faux.racine.join("Dev").join("outil").join("target"));
        faux.liberer(&[Choix::Temporaires, Choix::Navigateurs, Choix::Graphique, Choix::Compilation(cache)]);
        let restes: Vec<bool> = temoins.iter().map(|temoin| temoin.exists()).collect();
        assert_eq!(restes, [false, false, true, false, true, true, true, true, false]);
        assert!(faux.local.join(CHROME).exists() && faux.local.join("NVIDIA").join("DXCache").exists()); // vidés, pas supprimés
    }

    fn vieillir_et_rendre(chemin: PathBuf) -> PathBuf {
        vieillir(&chemin, 48);
        chemin
    }

    #[test]
    fn corbeille_et_journal() {
        // La vraie Corbeille n'est jamais vidée par un test : ici, une fausse, qui garde 100 octets.
        let taille = std::cell::Cell::new(500);
        let fait = liberer_corbeille(&|| taille.get(), &|| taille.set(100));
        assert_eq!(fait, Libere { choix: Choix::Corbeille, libere: 400, reste: 100 });
        let faits = [fait, Libere { choix: Choix::Compilation(r"C:\Dev\outil\target".into()), libere: 2048, reste: 0 }];
        assert_eq!(resume(&faits),
                   r"Faire de la place : 2,4 Ko libérés (corbeille 400 octets, 100 octets restés ; compilation C:\Dev\outil\target 2,0 Ko).");
    }

    #[test]
    #[should_panic(expected = "vraie Corbeille")]
    fn la_vraie_corbeille_est_hors_d_atteinte() {
        fichiers::vider_corbeille_sans_question();
    }

    #[test]
    #[should_panic(expected = "vrai PC")]
    fn le_vrai_pc_est_hors_d_atteinte() {
        liberer(&[Choix::Plantages]);
    }

    #[test]
    fn choix_et_textes() {
        let tous = [Choix::Temporaires, Choix::Navigateurs, Choix::Graphique, Choix::Plantages,
                    Choix::Compilation(r"C:\target".into()), Choix::Corbeille];
        assert_eq!(tous.iter().map(Choix::cle).collect::<Vec<_>>(),
                   ["temporaires", "navigateurs", "graphique", "plantages", "compilation", "corbeille"]);
        assert_eq!(tous.iter().map(Choix::coche_d_avance).collect::<Vec<_>>(), [true, true, true, true, false, false]);
        assert!(Choix::Temporaires.explication().contains("plus d'un jour"));
        assert!(Choix::Corbeille.avertissement().is_some() && Choix::Plantages.avertissement().is_none());
        let maintenant = SystemTime::now();
        assert_eq!(Choix::Temporaires.limite(maintenant), Some(maintenant - AGE_MIN_TEMPORAIRE));
        assert!(tous[1..].iter().all(|choix| choix.limite(maintenant).is_none()));
    }

    #[test]
    fn scan_reel_en_lecture_seule() {
        // Sur le vrai PC, sans rien modifier : des postes cohérents, dans l'ordre de la liste.
        let postes = scan();
        let ordre =["temporaires", "navigateurs", "graphique", "plantages", "compilation", "corbeille"];
        let rangs: Vec<usize> = postes.iter().map(|p| ordre.iter().position(|cle| *cle == p.choix.cle()).unwrap()).collect();
        assert!(rangs.is_sorted());
        for poste in &postes {
            assert!(poste.taille >= TAILLE_MIN_POSTE && !poste.nom.is_empty(), "{poste:?}");
            assert!(poste.chemins.iter().all(|chemin| Path::new(chemin).is_absolute()), "{poste:?}");
            assert!(poste.a_afficher().is_some());
        }
    }
}
