//! Module stockage : ce qui occupe un disque, classé en 12 catégories (Système, Applications, Jeux…).
//!
//! Lecture seule : on additionne les tailles lues dans les dossiers, sans ouvrir ni modifier aucun fichier.
//! Hors du bilan de santé : parcourir tout un disque prend du temps, il a donc sa propre page.
//!
//! Un fichier est classé d'abord selon son emplacement (dossier d'un jeu, d'un logiciel, cache…), puis,
//! s'il n'est dans aucun emplacement connu, selon son extension : une vidéo d'un jeu compte dans Jeux.
//! « Système » n'est pas parcouru : c'est l'espace utilisé du disque moins tout le reste (Windows,
//! points de restauration, fichiers que l'application n'a pas le droit de lire).
//!
//! Seule action, sur un clic « Supprimer » de la page : `supprimable` dit quels éléments peuvent être
//! supprimés définitivement (fichiers::supprimer), `retirer` met ensuite l'analyse à jour.

use std::collections::{BinaryHeap, HashMap, HashSet};
use std::cmp::Reverse;
use std::fs;
use std::os::windows::fs::MetadataExt;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Instant;

use windows_sys::Win32::Foundation::GetLastError;
use windows_sys::Win32::Storage::FileSystem::GetCompressedFileSizeW;

use crate::modules::disque::{fils_pour, taille_lisible};
use crate::modules::fichiers::{corbeille, dossier_temporaire};
use crate::modules::score::{DOSSIERS_A_TRIER, Lien};
use crate::systeme::{self, Cle, Espace, HKEY_CURRENT_USER, Valeur, dossier_parent, joindre, nom_fichier, normcase};

/// (clé, nom, explication), dans l'ordre de la liste quand rien n'est encore mesuré.
pub const CATEGORIES: [(&str, &str, &str); 12] = [
    ("systeme", "Système", "Windows, la mémoire virtuelle et les fichiers protégés que l'application n'a pas \
                            le droit de lire (comme les applications du Microsoft Store). Indispensable : \
                            n'y touche pas à la main."),
    ("applications", "Applications", "Les logiciels installés et leurs données."),
    ("jeux", "Jeux", "Steam, Epic, Minecraft et les autres jeux, avec leurs sauvegardes de partie."),
    ("videos", "Vidéos", "Films et vidéos (.mp4, .mkv, .mov…)."),
    ("photos", "Photos", "Photos et images (.jpg, .png, .heic…)."),
    ("musique", "Musique", "Musique et sons (.mp3, .flac, .wav…)."),
    ("documents", "Documents", "PDF, Word, Excel, PowerPoint et fichiers texte."),
    ("archives", "Archives", "Fichiers ZIP, RAR et installateurs (.exe, .msi), souvent oubliés dans Téléchargements."),
    ("temporaires", "Fichiers temporaires", "Caches et fichiers temporaires : Windows sait les supprimer sans risque."),
    ("corbeille", "Corbeille", "Les fichiers supprimés, encore récupérables tant que la Corbeille n'est pas vidée."),
    ("sauvegardes", "Sauvegardes", "L'ancienne version de Windows et les sauvegardes de téléphone."),
    ("autres", "Autres", "Tout le reste."),
];

pub fn nom_categorie(cle: &str) -> &'static str {
    CATEGORIES.iter().find(|(c, _, _)| *c == cle).map_or("", |(_, nom, _)| nom)
}

// Où agir pour une catégorie : ça ouvre seulement la page ou le dossier, sans rien modifier.
pub const LIEN_STOCKAGE: (&str, &str) = ("Ouvrir les Paramètres de stockage", "ms-settings:storagesense");

fn lien_categorie(cle: &str, maison: &str) -> Lien {
    let (texte, cible) = match cle {
        "applications" | "jeux" => ("Ouvrir Applications installées", "ms-settings:appsfeatures".to_string()),
        "temporaires" | "sauvegardes" => (LIEN_STOCKAGE.0, LIEN_STOCKAGE.1.to_string()),
        "corbeille" => ("Ouvrir la Corbeille", "shell:RecycleBinFolder".to_string()),
        "archives" => ("Ouvrir Téléchargements", joindre(maison, "Downloads")),
        _ => return None,
    };
    Some((texte.to_string(), cible))
}

/// Classement par extension (en minuscules, point compris), pour les fichiers rangés hors des emplacements connus.
fn categorie_extension(extension: &str) -> &'static str {
    match extension {
        ".mp4" | ".mkv" | ".avi" | ".mov" | ".wmv" | ".webm" | ".m4v" | ".flv" | ".mpg" | ".mpeg" | ".m2ts" | ".mts"
        | ".3gp" | ".vob" => "videos",
        ".jpg" | ".jpeg" | ".jfif" | ".png" | ".gif" | ".bmp" | ".tif" | ".tiff" | ".webp" | ".heic" | ".heif" | ".avif"
        | ".raw" | ".cr2" | ".cr3" | ".nef" | ".arw" | ".dng" | ".orf" | ".rw2" | ".psd" => "photos",
        ".mp3" | ".flac" | ".wav" | ".aac" | ".m4a" | ".ogg" | ".oga" | ".wma" | ".opus" | ".aif" | ".aiff" | ".mid"
        | ".midi" => "musique",
        ".pdf" | ".doc" | ".docx" | ".odt" | ".rtf" | ".txt" | ".md" | ".xls" | ".xlsx" | ".xlsm" | ".ods" | ".csv"
        | ".ppt" | ".pptx" | ".odp" | ".epub" | ".one" | ".pub" => "documents",
        ".zip" | ".rar" | ".7z" | ".tar" | ".gz" | ".tgz" | ".bz2" | ".xz" | ".zst" | ".cab" | ".iso" | ".img" | ".exe"
        | ".msi" | ".msix" | ".msixbundle" | ".appx" | ".appxbundle" | ".apk" => "archives",
        ".tmp" | ".temp" | ".dmp" | ".crdownload" | ".partial" => "temporaires",
        ".bak" => "sauvegardes",
        _ => "autres",
    }
}

/// Extension d'un nom de fichier en minuscules, comme os.path.splitext (« .bashrc » n'en a pas).
fn extension(nom: &str) -> String {
    let sans_points = nom.trim_start_matches('.');
    sans_points.rfind('.').map_or(String::new(), |position| sans_points[position..].to_lowercase())
}

/// Projets de création et fichiers de récupération que le classement ci-dessus range dans « Autres ».
const PROJETS: [&str; 19] = [".blend", ".kra", ".xcf", ".ai", ".indd", ".aep", ".prproj", ".veg", ".drp", ".fla", ".max", ".ma",
                             ".mb", ".c4d", ".fbx", ".rbxl", ".rbxlx", ".asd", ".wbk"];

/// Vrai si ce nom de fichier ressemble à un fichier personnel : document, photo, vidéo, musique ou projet de création.
/// « Faire de la place » (module menage) laisse ces fichiers-là dans le dossier temporaire : des logiciels y rangent
/// leurs sauvegardes automatiques (Blender…), et un document ouvert depuis un zip ou un mail y est enregistré.
pub fn semble_personnel(nom: &str) -> bool {
    let extension = extension(nom);
    matches!(categorie_extension(&extension), "videos" | "photos" | "musique" | "documents")
        || PROJETS.contains(&extension.as_str())
        || extension.starts_with(".blend") // .blend1, .blend2… : les versions précédentes gardées par Blender
}

/// Fichiers de Windows à la racine du disque, montrés à part dans Système (souvent plusieurs Go).
fn fichier_systeme(nom: &str) -> Option<&'static str> {
    Some(match nom {
        "pagefile.sys" => "Mémoire virtuelle (pagefile.sys)",
        "hiberfil.sys" => "Mise en veille prolongée (hiberfil.sys)",
        "swapfile.sys" => "Fichier d'échange (swapfile.sys)",
        _ => return None,
    })
}

// Attributs Windows d'un fichier.
const SUR_INTERNET: u32 = 0x1000 | 0x40000 | 0x400000; // OFFLINE, RECALL_ON_OPEN, RECALL_ON_DATA_ACCESS : OneDrive « en ligne »
const REDUIT: u32 = 0x200 | 0x800; // SPARSE_FILE, COMPRESSED : la place prise est plus petite que la taille du fichier
const FICHIER_SYSTEME: u32 = 0x4; // SYSTEM : fichier de Windows (registre du profil, desktop.ini…)

const RESTE_WINDOWS: &str = "Windows et fichiers protégés"; // Système, sans les fichiers de Windows mesurés à part

const NB_ELEMENTS: usize = 12; // éléments montrés par catégorie
const NB_DOSSIERS: usize = 3; // dossiers « Surtout dans » des catégories classées par extension
const PAR_EXTENSION: [&str; 6] = ["videos", "photos", "musique", "documents", "archives", "autres"]; // sans emplacement à elles
pub const INTERVALLE_PROGRESSION: f64 = 0.1; // secondes entre deux nouvelles de la progression

/// Les emplacements de ce PC dont dépend le classement.
#[derive(Clone, Debug, Default)]
pub struct Lieux {
    pub maison: String,
    pub local: String,
    /// %SystemRoot%.
    pub windows: String,
    pub temporaire: String,
    /// Program Files (les trois), ProgramData, %APPDATA%.
    pub logiciels: Vec<String>,
    /// %PUBLIC%, OneDrive, et les dossiers connus là où Windows les range vraiment (Bureau déplacé dans OneDrive…).
    pub autres_proteges: Vec<String>,
}

const CLE_DOSSIERS_WINDOWS: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\User Shell Folders";

impl Lieux {
    pub fn reels() -> Lieux {
        let variables = |noms: &[&str]| -> Vec<String> { noms.iter().filter_map(|nom| systeme::variable(nom)).collect() };
        let mut autres_proteges = variables(&["PUBLIC", "OneDrive", "OneDriveConsumer", "OneDriveCommercial"]);
        if let Some(cle) = Cle::ouvrir(HKEY_CURRENT_USER, CLE_DOSSIERS_WINDOWS, 0) {
            autres_proteges.extend(cle.valeurs().into_iter().filter_map(|(_, valeur)| match valeur {
                Valeur::Texte(texte) if !texte.is_empty() => Some(systeme::developper_variables(&texte)),
                _ => None,
            }));
        }
        Lieux {
            maison: systeme::maison().to_string_lossy().into_owned(),
            local: systeme::dossier_local().to_string_lossy().into_owned(),
            windows: systeme::variable("SystemRoot").unwrap_or_else(|| r"C:\Windows".into()),
            temporaire: dossier_temporaire(),
            logiciels: variables(&["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432", "ProgramData", "APPDATA"]),
            autres_proteges,
        }
    }
}

/// Emplacement reconnu : tout ce qu'il contient va dans `categorie` (None : pas parcouru, compté
/// dans Système par différence).
///
/// `profondeur` : niveau des éléments montrés (0 : ce dossier, 1 : chacun de ses sous-dossiers,
/// ex. chaque logiciel de Program Files, 2 : un niveau plus bas, ex. chaque jeu de steamapps\common).
/// `dans` : catégories du dossier parent où la règle s'applique : un dossier « Steam » range un jeu,
/// mais pas dans l'ancienne version de Windows ; « Cache » n'est un cache que hors des jeux.
#[derive(Clone, Copy, Debug)]
struct Regle {
    categorie: Option<&'static str>,
    profondeur: u32,
    dans: &'static [Option<&'static str>],
}

const PAR_DEFAUT: &[Option<&str>] = &[None, Some("applications")];
const HORS_CLASSEMENT: &[Option<&str>] = &[None];
const PARTOUT_SAUF_COPIES: &[Option<&str>] = &[None, Some("applications"), Some("jeux")];

fn regle(categorie: &'static str, profondeur: u32) -> Regle {
    Regle { categorie: Some(categorie), profondeur, dans: PAR_DEFAUT }
}

/// Noms courants des dossiers de cache et de fichiers temporaires.
const NOMS_TEMPORAIRES: [&str; 13] = ["cache", "caches", "cache2", "code cache", "gpucache", "shadercache", "dxcache",
                                      "glcache", "d3dscache", "inetcache", "crashdumps", "temp", "tmp"];

/// Règles selon le nom d'un dossier (en minuscules), où qu'il soit.
fn regle_nom(nom: &str) -> Option<Regle> {
    Some(match nom {
        "program files" | "program files (x86)" | "programdata" => {
            Regle { dans: HORS_CLASSEMENT, ..regle("applications", 1) }
        }
        "appdata" => Regle { dans: HORS_CLASSEMENT, ..regle("applications", 2) },
        "steam" | "steamlibrary" | ".minecraft" | "battle.net" | "roblox" | "fivem" => regle("jeux", 0),
        "steamapps" => Regle { dans: PARTOUT_SAUF_COPIES, ..regle("jeux", 2) }, // chaque jeu de steamapps\common
        "epic games" | "riot games" | "xboxgames" | "gog galaxy" | "gog games" | "ea games" | "origin games"
        | "rockstar games" | "saved games" | "my games" | "itch" => regle("jeux", 1),
        "ubisoft game launcher" => regle("jeux", 2),
        "games" => Regle { dans: HORS_CLASSEMENT, ..regle("jeux", 1) },
        "ankama" => regle("jeux", 1), // Dofus, Wakfu
        "curseforge" | "modrinthapp" | "prismlauncher" => regle("jeux", 1), // mods de Minecraft
        "r2modmanplus-local" | "thunderstore mod manager" => regle("jeux", 1), // mods de jeux Steam
        "hoyoplay" => regle("jeux", 1), // Genshin Impact, Honkai
        // Outils de programmation : des logiciels installés dans un projet (des copies de fichiers y sont normales).
        ".venv" | "venv" | "node_modules" | "site-packages" | "__pycache__" | ".git" => regle("applications", 0),
        "windows.old" | "$windows.~bt" | "$windows.~ws" => regle("sauvegardes", 0),
        "mobilesync" => regle("sauvegardes", 2), // chaque sauvegarde d'iPhone ou d'iPad (iTunes)
        "smartswitch" | "filehistory" => regle("sauvegardes", 0), // sauvegardes de téléphone Samsung, historique
        _ if NOMS_TEMPORAIRES.contains(&nom) => regle("temporaires", 0),
        _ => return None,
    })
}

/// Noms qui ne disent pas de quel logiciel il s'agit : « Chrome › Cache » plutôt que « Cache ».
fn nom_vague(nom: &str) -> bool {
    NOMS_TEMPORAIRES.contains(&nom)
        || matches!(nom, "appdata" | "local" | "locallow" | "roaming" | "user data" | "default" | "localcache" | "programs"
                         | "data" | "ac")
}

/// Sans le suffixe d'éditeur des applications du Microsoft Store (« _8wekyb3d8bbwe »).
fn sans_suffixe_paquet(nom: &str) -> &str {
    let lettres: Vec<(usize, char)> = nom.char_indices().collect();
    if lettres.len() >= 14 {
        let (position, tiret) = lettres[lettres.len() - 14];
        if tiret == '_' && lettres[lettres.len() - 13..].iter().all(|(_, c)| c.is_ascii_lowercase() || c.is_ascii_digit()) {
            return &nom[..position];
        }
    }
    nom
}

/// Règles pour des chemins précis de ce disque et de ce PC (clés : normcase).
fn regles_emplacements(racine: &str, lieux: &Lieux) -> HashMap<String, Regle> {
    let mut regles = HashMap::new();
    let mut ajouter = |chemin: String, regle: Regle| {
        regles.insert(normcase(&chemin), regle);
    };
    ajouter(lieux.windows.clone(), Regle { categorie: None, profondeur: 0, dans: PAR_DEFAUT }); // compté dans Système par différence
    ajouter(lieux.temporaire.clone(), regle("temporaires", 0));
    ajouter(joindre(&lieux.local, "Packages"), regle("applications", 1)); // applications du Microsoft Store
    ajouter(joindre(&lieux.local, "Programs"), regle("applications", 1)); // logiciels installés pour toi seul
    for nom in ["$Recycle.Bin", "System Volume Information", "Recovery", "$WinREAgent", "Config.Msi"] {
        // Corbeille mesurée à part ; le reste est à Windows.
        ajouter(joindre(racine, nom), Regle { categorie: None, profondeur: 0, dans: PAR_DEFAUT });
    }
    // Dossiers « .nom » du profil : données d'outils et de logiciels (.vscode, .ollama…), ou cache (.cache).
    if let Ok(entrees) = fs::read_dir(&lieux.maison) {
        for entree in entrees.flatten() {
            let nom = entree.file_name().to_string_lossy().into_owned();
            if nom.starts_with('.') && entree.path().is_dir() {
                ajouter(joindre(&lieux.maison, &nom),
                        regle(if nom == ".cache" { "temporaires" } else { "applications" }, 0));
            }
        }
    }
    regles
}

/// Fichiers temporaires rangés dans le dossier Windows, qui lui n'est pas parcouru.
fn dossiers_windows_temporaires(lieux: &Lieux) -> [String; 2] {
    [joindre(&lieux.windows, "Temp"), joindre(&joindre(&lieux.windows, "SoftwareDistribution"), "Download")]
}

/// Nom parlant d'un dossier ou d'un fichier montré dans la liste.
pub fn nom_element(chemin: &str, lieux: &Lieux) -> String {
    if normcase(chemin) == normcase(&lieux.temporaire) {
        return "Fichiers temporaires de Windows".to_string();
    }
    let parties: Vec<&str> = chemin.split(['\\', '/']).filter(|partie| !partie.is_empty()).collect();
    let dernier = parties.last().copied().unwrap_or(chemin);
    let nom = sans_suffixe_paquet(dernier);
    if normcase(dossier_parent(chemin)) == normcase(lieux.maison.trim_end_matches('\\')) {
        // « Téléchargements » comme dans l'Explorateur, pas « Downloads ».
        let cle = nom.to_lowercase();
        if let Some((_, francais)) = DOSSIERS_A_TRIER.iter().find(|(anglais, _)| *anglais == cle) {
            return francais.to_string();
        }
    }
    if parties.len() >= 3 {
        let deux = [parties[parties.len() - 3].to_lowercase(), parties[parties.len() - 2].to_lowercase()];
        if deux == ["mobilesync", "backup"] {
            return "Sauvegarde d'iPhone ou d'iPad".to_string();
        }
    }
    if nom_vague(&nom.to_lowercase()) {
        let parent = parties[..parties.len().saturating_sub(1)].iter().rev()
            .find(|partie| !nom_vague(&partie.to_lowercase()));
        if let Some(parent) = parent {
            return format!("{} › {nom}", sans_suffixe_paquet(parent));
        }
    }
    nom.to_string()
}

/// Place réellement prise sur le disque par un fichier.
pub fn taille_sur_disque(chemin: &str, attributs: u32, taille: i64) -> i64 {
    if attributs & SUR_INTERNET != 0 {
        return 0; // fichier OneDrive « disponible en ligne » : il n'est pas sur le PC
    }
    if attributs & REDUIT != 0 {
        let large = systeme::large(chemin);
        let mut haut = 0u32;
        let bas = unsafe { GetCompressedFileSizeW(large.as_ptr(), &mut haut) };
        if bas != u32::MAX || unsafe { GetLastError() } == 0 {
            // 0xFFFFFFFF peut aussi être une vraie taille.
            return ((haut as i64) << 32) | bas as i64;
        }
    }
    taille
}

/// Fichiers personnels (ceux classés par extension), pour la recherche de doublons : {dossier: [(nom, taille du
/// contenu)]}, {sous-dossier: dossier parent}, et les dossiers dont une partie n'est pas personnelle ou pas lisible (on
/// ne peut pas les comparer en entier).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Personnels {
    pub fichiers: HashMap<String, Vec<(String, i64)>>,
    pub parents: HashMap<String, String>,
    pub incomplets: HashSet<String>,
}

/// Ce que le parcours additionne, catégorie par catégorie (un par fil de lecture, réunis à la fin).
#[derive(Default)]
struct Comptage {
    tailles: HashMap<&'static str, i64>,
    /// Par catégorie : {dossier montré : octets}.
    elements: HashMap<&'static str, HashMap<String, i64>>,
    /// Par catégorie : {dossier du fichier : octets}.
    dossiers: HashMap<&'static str, HashMap<String, i64>>,
    /// Plus gros fichiers de chaque catégorie, en tas.
    fichiers: HashMap<&'static str, BinaryHeap<Reverse<(i64, String)>>>,
    speciaux: Vec<Element>, // fichiers de Windows à la racine
    octets: i64,
    nombre: i64,
    illisibles: i64,
    personnels: Personnels,
}

impl Comptage {
    fn ajouter(&mut self, categorie: &'static str, taille: i64) {
        *self.tailles.entry(categorie).or_default() += taille;
        self.octets += taille;
        self.nombre += 1;
    }

    /// Fichier rangé par son emplacement : il compte pour l'élément montré.
    fn ajouter_a_l_element(&mut self, categorie: &'static str, element: &str, taille: i64) {
        self.ajouter(categorie, taille);
        let elements = self.elements.entry(categorie).or_default();
        match elements.get_mut(element) {
            Some(total) => *total += taille,
            None => {
                elements.insert(element.to_string(), taille);
            }
        }
    }

    /// Fichier classé par son extension : il compte pour lui-même et pour son dossier.
    fn ajouter_fichier(&mut self, categorie: &'static str, chemin: String, dossier: &str, taille: i64) {
        self.ajouter(categorie, taille);
        let dossiers = self.dossiers.entry(categorie).or_default();
        match dossiers.get_mut(dossier) {
            Some(total) => *total += taille,
            None => {
                dossiers.insert(dossier.to_string(), taille);
            }
        }
        self.garder_si_gros(categorie, taille, chemin);
    }

    fn garder_si_gros(&mut self, categorie: &'static str, taille: i64, chemin: String) {
        let tas = self.fichiers.entry(categorie).or_default();
        if tas.len() < NB_ELEMENTS {
            tas.push(Reverse((taille, chemin)));
        } else if tas.peek().is_some_and(|Reverse((plus_petit, _))| taille > *plus_petit) {
            tas.pop();
            tas.push(Reverse((taille, chemin)));
        }
    }

    /// Ajoute ce qu'un autre fil de lecture a compté.
    fn fusionner(&mut self, autre: Comptage) {
        for (cle, taille) in autre.tailles {
            *self.tailles.entry(cle).or_default() += taille;
        }
        for (cle, elements) in autre.elements {
            let total = self.elements.entry(cle).or_default();
            for (chemin, taille) in elements {
                *total.entry(chemin).or_default() += taille;
            }
        }
        for (cle, dossiers) in autre.dossiers {
            let total = self.dossiers.entry(cle).or_default();
            for (chemin, taille) in dossiers {
                *total.entry(chemin).or_default() += taille;
            }
        }
        for (cle, tas) in autre.fichiers {
            for Reverse((taille, chemin)) in tas {
                self.garder_si_gros(cle, taille, chemin);
            }
        }
        self.speciaux.extend(autre.speciaux);
        self.octets += autre.octets;
        self.nombre += autre.nombre;
        self.illisibles += autre.illisibles;
        self.personnels.fichiers.extend(autre.personnels.fichiers);
        self.personnels.parents.extend(autre.personnels.parents);
        self.personnels.incomplets.extend(autre.personnels.incomplets);
    }
}

/// Un dossier en cours de parcours : (chemin, catégorie, dossier montré, niveaux restants).
type Contexte = (String, Option<&'static str>, Option<String>, u32);

/// Contexte d'un sous-dossier, None s'il est ignoré.
fn enfant(chemin: String, nom: &str, categorie: Option<&'static str>, element: &Option<String>, reste: u32,
          regles: &HashMap<String, Regle>) -> Option<Contexte> {
    let mut trouvee = regles.get(&normcase(&chemin)).copied();
    if trouvee.is_none() {
        trouvee = regle_nom(&nom.to_lowercase()).filter(|regle| regle.dans.contains(&categorie));
    }
    if let Some(regle) = trouvee {
        regle.categorie?;
        let montre = Some(chemin.clone());
        return Some((chemin, regle.categorie, montre, regle.profondeur));
    }
    let mut element = element.clone();
    let mut reste = reste;
    if reste > 0 {
        reste -= 1;
        if reste == 0 {
            element = Some(chemin.clone());
        }
    }
    Some((chemin, categorie, element, reste))
}

/// Parcourt le disque depuis `racine` (rangé dans `categorie`, None : à classer) ; faux si l'arrêt a été demandé.
/// Plusieurs dossiers sont lus en même temps (voir disque::fils_pour). `discret` : en priorité basse.
/// `nouvelles(octets, fichiers)` donne régulièrement le total du moment.
#[allow(clippy::too_many_arguments)]
fn parcourir(racine: &str, comptage: &mut Comptage, regles: &HashMap<String, Regle>, lieux: &Lieux,
             nouvelles: &mut dyn FnMut(i64, i64), arret: &(dyn Fn() -> bool + Sync), categorie: Option<&'static str>,
             discret: bool) -> bool {
    let mut depart: Vec<Contexte> = vec![(racine.to_string(), categorie, categorie.map(|_| racine.to_string()), 0)];
    for dossier in dossiers_windows_temporaires(lieux) {
        if normcase(&dossier).starts_with(&normcase(racine)) {
            let montre = Some(dossier.clone());
            depart.push((dossier, Some("temporaires"), montre, 0));
        }
    }
    let (octets, nombre) = (AtomicI64::new(comptage.octets), AtomicI64::new(comptage.nombre));
    let mut veille = || nouvelles(octets.load(Ordering::Relaxed), nombre.load(Ordering::Relaxed));
    let parts = systeme::en_parallele(depart, fils_pour(racine), discret, Comptage::default, |contexte, part: &mut Comptage, suivants| {
        let (octets_avant, nombre_avant) = (part.octets, part.nombre);
        lire_dossier(contexte, racine, part, regles, suivants);
        octets.fetch_add(part.octets - octets_avant, Ordering::Relaxed);
        nombre.fetch_add(part.nombre - nombre_avant, Ordering::Relaxed);
    }, arret, Some(&mut veille));
    let Some(parts) = parts else { return false };
    for part in parts {
        comptage.fusionner(part);
    }
    nouvelles(comptage.octets, comptage.nombre);
    true
}

/// Compte le contenu d'un dossier et ajoute ses sous-dossiers à `suivants`.
fn lire_dossier(contexte: Contexte, racine: &str, comptage: &mut Comptage, regles: &HashMap<String, Regle>, suivants: &mut Vec<Contexte>) {
    let (dossier, categorie, element, reste) = contexte;
    {
        let entrees = match fs::read_dir(&dossier) {
            Ok(entrees) => entrees,
            Err(_) => {
                // Dossier protégé : il reste dans Système.
                comptage.illisibles += 1;
                if categorie.is_none() {
                    comptage.personnels.incomplets.insert(dossier);
                }
                return;
            }
        };
        for entree in entrees {
            let lu = entree.ok().and_then(|entree| Some((entree.file_type().ok()?, entree.metadata().ok()?, entree)));
            let Some((genre, infos, entree)) = lu else {
                if categorie.is_none() {
                    comptage.personnels.incomplets.insert(dossier.clone());
                }
                continue;
            };
            let nom = entree.file_name().to_string_lossy().into_owned();
            // Jonctions et liens ignorés : ils pointent ailleurs (voire sur eux-mêmes).
            if genre.is_symlink() {
                if categorie.is_none() {
                    comptage.personnels.incomplets.insert(dossier.clone());
                }
                continue;
            }
            let chemin = joindre(&dossier, &nom);
            if genre.is_dir() {
                let suite = enfant(chemin.clone(), &nom, categorie, &element, reste, regles);
                if categorie.is_none() {
                    if suite.as_ref().is_none_or(|contexte| contexte.1.is_some()) {
                        comptage.personnels.incomplets.insert(dossier.clone()); // contient un dossier de logiciel, de jeu…
                    } else {
                        comptage.personnels.parents.insert(chemin, dossier.clone());
                    }
                }
                suivants.extend(suite);
                continue;
            }
            // Sous Windows, ces informations viennent de la lecture du dossier : pas d'accès au fichier.
            let attributs = infos.file_attributes();
            let taille = taille_sur_disque(&chemin, attributs, infos.file_size() as i64);
            if let Some(categorie) = categorie {
                comptage.ajouter_a_l_element(categorie, element.as_deref().unwrap_or(&dossier), taille);
            } else if let Some(nom_special) = (dossier == racine).then(|| fichier_systeme(&nom.to_lowercase())).flatten() {
                comptage.speciaux.push(Element { nom: nom_special.to_string(), chemin: None, taille, dossier: false });
            } else if attributs & FICHIER_SYSTEME != 0 {
                continue; // pas un fichier personnel : il reste dans Système (compté par différence)
            } else {
                comptage.ajouter_fichier(categorie_extension(&extension(&nom)), chemin, &dossier, taille);
                if attributs & SUR_INTERNET != 0 {
                    comptage.personnels.incomplets.insert(dossier.clone()); // le lire le téléchargerait : on ne le compare pas
                } else {
                    comptage.personnels.fichiers.entry(dossier.clone()).or_default().push((nom, infos.file_size() as i64));
                }
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Element {
    pub nom: String,
    pub chemin: Option<String>,
    pub taille: i64,
    pub dossier: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Lieu {
    pub nom: String,
    pub chemin: String,
    pub taille: i64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Categorie {
    pub cle: &'static str,
    pub nom: &'static str,
    pub description: &'static str,
    pub taille: i64,
    pub elements: Vec<Element>,
    pub surtout_dans: Vec<Lieu>,
    pub lien: Lien,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Stockage {
    pub constats: Vec<String>,
    pub racine: String,
    pub total: i64,
    pub utilise: i64,
    pub libre: i64,
    pub categories: Vec<Categorie>,
    pub fichiers: i64,
    pub illisibles: i64,
    pub personnels: Arc<Personnels>, // pour doublons::chercher (partagé : l'analyse s'affiche sans le recopier)
    pub duree: f64,
}

/// Ce qui prend le plus de place dans une catégorie, du plus gros au plus petit.
fn elements_de(comptage: &Comptage, cle: &str, lieux: &Lieux) -> Vec<Element> {
    let mut elements: Vec<Element> = comptage.elements.get(cle).into_iter().flatten()
        .filter(|(_, taille)| **taille != 0)
        .map(|(chemin, taille)| Element { nom: nom_element(chemin, lieux), chemin: Some(chemin.clone()), taille: *taille,
                                          dossier: true })
        .collect();
    elements.extend(comptage.fichiers.get(cle).into_iter().flatten()
        .filter(|Reverse((taille, _))| *taille != 0)
        .map(|Reverse((taille, chemin))| Element { nom: nom_fichier(chemin).to_string(), chemin: Some(chemin.clone()),
                                                   taille: *taille, dossier: false }));
    elements.sort_by(|a, b| b.taille.cmp(&a.taille).then_with(|| a.chemin.cmp(&b.chemin)));
    elements.truncate(NB_ELEMENTS);
    elements
}

/// Dossiers qui contiennent le plus de fichiers d'une catégorie classée par extension.
fn surtout_dans(comptage: &Comptage, cle: &str, lieux: &Lieux) -> Vec<Lieu> {
    if !PAR_EXTENSION.contains(&cle) {
        return Vec::new();
    }
    let mut dossiers: Vec<(&String, &i64)> = comptage.dossiers.get(cle).into_iter().flatten()
        .filter(|(_, taille)| **taille != 0).collect();
    dossiers.sort_by(|a, b| b.1.cmp(a.1).then_with(|| b.0.cmp(a.0)));
    dossiers.into_iter().take(NB_DOSSIERS)
        .map(|(chemin, taille)| Lieu { nom: nom_element(chemin, lieux), chemin: chemin.clone(), taille: *taille })
        .collect()
}

/// Système : ce que Windows dit utilisé, moins tout ce qui a été compté ailleurs ; et ses éléments.
///
/// Jamais moins que les fichiers de Windows mesurés (les copies de Windows.old peuvent être comptées en double).
fn partie_systeme(utilise: i64, hors_systeme: i64, speciaux: &[Element]) -> (i64, Vec<Element>) {
    let mesures: i64 = speciaux.iter().map(|e| e.taille).sum();
    let taille = mesures.max(utilise - hors_systeme);
    let mut elements = vec![Element { nom: RESTE_WINDOWS.to_string(), chemin: None, taille: taille - mesures, dossier: true }];
    elements.extend(speciaux.iter().cloned());
    elements.retain(|e| e.taille != 0);
    elements.sort_by_key(|e| Reverse(e.taille));
    (taille, elements)
}

pub fn disque_systeme() -> String {
    format!("{}\\", systeme::variable("SystemDrive").unwrap_or_else(|| "C:".into()))
}

/// Point d'entrée du module (hors score) : ce qui occupe le disque `racine` (ex. « D:\ »).
///
/// `progression(octets comptés, fichiers comptés)` est appelée régulièrement pendant le parcours.
/// Renvoie None si `arret()` devient vrai avant la fin.
pub fn scan(racine: &str, progression: &mut dyn FnMut(i64, i64), arret: &(dyn Fn() -> bool + Sync)) -> Result<Option<Stockage>, String> {
    let usage = systeme::espace_disque(racine).map_err(|erreur| erreur.to_string())?;
    // La Corbeille du disque est mesurée par Windows : son dossier n'est pas parcouru.
    let dans_corbeille = corbeille(Some(racine)).unwrap_or(0);
    Ok(scan_avec(racine, &Lieux::reels(), usage, dans_corbeille, INTERVALLE_PROGRESSION, progression, arret))
}

fn scan_avec(racine: &str, lieux: &Lieux, usage: Espace, dans_corbeille: i64, intervalle: f64,
             progression: &mut dyn FnMut(i64, i64), arret: &(dyn Fn() -> bool + Sync)) -> Option<Stockage> {
    let debut = Instant::now();
    let mut comptage = Comptage::default();
    comptage.tailles.insert("corbeille", dans_corbeille);
    comptage.octets += dans_corbeille;
    let mut derniere: Option<Instant> = None;
    let mut nouvelles = |octets: i64, nombre: i64| {
        if derniere.is_none_or(|moment| moment.elapsed().as_secs_f64() >= intervalle) {
            derniere = Some(Instant::now());
            progression(octets, nombre);
        }
    };
    if !parcourir(racine, &mut comptage, &regles_emplacements(racine, lieux), lieux, &mut nouvelles, arret, None, true) {
        return None;
    }
    let taille_de = |cle: &str, comptage: &Comptage| comptage.tailles.get(cle).copied().unwrap_or(0);
    let hors_systeme: i64 = comptage.tailles.iter().filter(|(cle, _)| **cle != "systeme").map(|(_, taille)| taille).sum();
    let (taille_systeme, elements_systeme) = partie_systeme(usage.utilise, hors_systeme, &comptage.speciaux);

    let mut categories = Vec::new();
    for (cle, nom, description) in CATEGORIES {
        let (taille, elements) = match cle {
            "systeme" => (taille_systeme, elements_systeme.clone()),
            "corbeille" => {
                let taille = taille_de("corbeille", &comptage);
                (taille, if taille != 0 {
                    vec![Element { nom: "Corbeille".to_string(), chemin: None, taille, dossier: true }]
                } else {
                    Vec::new()
                })
            }
            _ => (taille_de(cle, &comptage), elements_de(&comptage, cle, lieux)),
        };
        categories.push(Categorie { cle, nom, description, taille, elements, surtout_dans: surtout_dans(&comptage, cle, lieux),
                                    lien: lien_categorie(cle, &lieux.maison) });
    }
    let mut classees: Vec<&Categorie> = categories.iter().collect();
    classees.sort_by_key(|c| Reverse(c.taille));
    let principales: Vec<String> = classees.iter().take(3).filter(|c| c.taille != 0)
        .map(|c| format!("{} ({})", c.nom, taille_lisible(c.taille))).collect();
    let mut constats = vec![format!("Disque {} {} utilisés sur {} ({} libres).", racine.trim_end_matches('\\'),
                                    taille_lisible(usage.utilise), taille_lisible(usage.total), taille_lisible(usage.libre))];
    if !principales.is_empty() {
        constats.push(format!("Ce qui prend le plus de place : {}.", principales.join(", ")));
    }
    Some(Stockage { constats, racine: racine.to_string(), total: usage.total, utilise: usage.utilise, libre: usage.libre,
                    categories, fichiers: comptage.nombre, illisibles: comptage.illisibles,
                    personnels: Arc::new(comptage.personnels), duree: debut.elapsed().as_secs_f64() })
}

// --- Suppression : seulement sur un clic « Supprimer » de la page, après confirmation ---

/// Vrai si `chemin` est `dossier` lui-même ou se trouve à l'intérieur.
pub fn dans(chemin: &str, dossier: &str) -> bool {
    chemin == dossier || chemin.starts_with(&format!("{}\\", dossier.trim_end_matches('\\')))
}

/// Dossiers de Windows et de Microsoft rangés parmi les logiciels (Program Files, ProgramData, AppData…) :
/// les supprimer casse Windows. Aussi l'installateur des logiciels (Package Cache) et les anciens Windows.
const NOMS_WINDOWS: [&str; 6] = ["microsoft", "windows", "common files", "internet explorer", "package cache", "packages"];
const ANCIENS_WINDOWS: [&str; 3] = ["windows.old", "$windows.~bt", "$windows.~ws"]; // Paramètres > Stockage les supprime

/// Chemin comparable : normcase, sans `\` final (sauf à la racine d'un disque).
fn cle_chemin(chemin: &str) -> String {
    let cle = normcase(chemin);
    let sans = cle.trim_end_matches('\\');
    if sans.ends_with(':') { format!("{sans}\\") } else { sans.to_string() }
}

/// Où Windows range les logiciels et leurs données.
fn emplacements_logiciels(lieux: &Lieux) -> Vec<String> {
    let mut dossiers = vec![lieux.local.clone(), joindre(&lieux.local, "Packages"), joindre(&lieux.local, "Programs"),
                            joindre(dossier_parent(&lieux.local), "LocalLow")];
    dossiers.extend(lieux.logiciels.iter().cloned());
    dossiers.iter().map(|dossier| cle_chemin(dossier)).collect()
}

/// Dossiers à ne jamais supprimer, ni rien qui les contienne : Windows, les emplacements des logiciels,
/// les fichiers temporaires, le profil et ses dossiers (Bureau, Documents, Téléchargements…), OneDrive.
fn dossiers_proteges(lieux: &Lieux) -> Vec<String> {
    let mut dossiers = vec![lieux.maison.clone()];
    dossiers.extend(DOSSIERS_A_TRIER.iter().map(|(nom, _)| joindre(&lieux.maison, nom)));
    dossiers.push(lieux.temporaire.clone());
    dossiers.push(lieux.windows.clone());
    dossiers.extend(lieux.autres_proteges.iter().cloned());
    let mut cles: Vec<String> = dossiers.iter().map(|dossier| cle_chemin(dossier)).collect();
    cles.extend(emplacements_logiciels(lieux));
    cles
}

/// Vrai si « Supprimer » est proposé pour un élément montré par l'analyse.
///
/// Tout, sauf ce qui casserait Windows ou le profil : un disque entier, ce qui est dans le dossier Windows,
/// les anciens Windows (Windows.old), les dossiers de Windows et de Microsoft rangés parmi les logiciels,
/// les emplacements des logiciels eux-mêmes, le dossier des fichiers temporaires, le profil, Bureau,
/// Documents, Téléchargements… ni un dossier qui en contient un.
pub fn supprimable(chemin: Option<&str>, lieux: &Lieux) -> bool {
    let Some(chemin) = chemin else { return false };
    let cible = cle_chemin(chemin);
    let parent = dossier_parent(&cible).to_string();
    let nom = nom_fichier(&cible);
    if parent == cible || ANCIENS_WINDOWS.contains(&nom) {
        return false;
    }
    if dans(&cible, &cle_chemin(&lieux.windows)) {
        return false;
    }
    let racine = format!("{}\\", &cible[..cible.find('\\').unwrap_or(cible.len())]);
    if NOMS_WINDOWS.iter().any(|debut| nom.starts_with(debut))
        && (parent == racine || emplacements_logiciels(lieux).contains(&parent))
    {
        return false;
    }
    !dossiers_proteges(lieux).iter().any(|protege| dans(protege, &cible))
}

/// Place prise par catégorie et nombre de fichiers d'un fichier ou d'un dossier, classés comme pendant
/// l'analyse. `categorie` : celle où l'analyse l'a rangé (None, ou une catégorie classée par extension :
/// chaque fichier est classé selon son emplacement puis son extension).
///
/// Mesuré avant la suppression (pour la confirmation), puis après (ce qui n'a pas pu partir).
/// Err s'il n'existe plus.
pub fn contenu(chemin: &str, categorie: Option<&'static str>, lieux: &Lieux) -> std::io::Result<(HashMap<&'static str, i64>, i64)> {
    let contexte = categorie.filter(|cle| !PAR_EXTENSION.contains(cle));
    let mut comptage = Comptage::default();
    let infos = fs::symlink_metadata(chemin)?;
    if infos.is_dir() {
        let disque = format!("{}\\", &chemin[..chemin.find('\\').unwrap_or(chemin.len())]);
        parcourir(chemin, &mut comptage, &regles_emplacements(&disque, lieux), lieux, &mut |_, _| {}, &|| false, contexte, false);
    } else if let Some(contexte) = contexte {
        comptage.ajouter(contexte, taille_sur_disque(chemin, infos.file_attributes(), infos.file_size() as i64));
    } else if infos.file_attributes() & FICHIER_SYSTEME == 0 {
        // Un fichier de Windows reste dans Système.
        comptage.ajouter(categorie_extension(&extension(nom_fichier(chemin))),
                         taille_sur_disque(chemin, infos.file_attributes(), infos.file_size() as i64));
    }
    comptage.tailles.retain(|_, taille| *taille != 0);
    Ok((comptage.tailles, comptage.nombre))
}

/// Vrai si le chemin existe encore (même un lien dont la cible a disparu).
pub fn existe(chemin: &str) -> bool {
    Path::new(chemin).symlink_metadata().is_ok()
}

/// Met l'analyse à jour après la suppression de `chemin`.
///
/// `enleve` : place qui a vraiment quitté chaque catégorie (contenu() avant, moins après). `usage` : l'espace du disque
/// remesuré ; Système est recalculé comme pendant l'analyse, et ce qui a disparu n'est plus montré.
pub fn retirer(resultat: &mut Stockage, chemin: &str, dossier: bool, enleve: &HashMap<&'static str, i64>, usage: Espace) {
    resultat.utilise = usage.utilise;
    resultat.libre = usage.libre;
    for categorie in &mut resultat.categories {
        let part = enleve.get(categorie.cle).copied().unwrap_or(0);
        categorie.taille = (categorie.taille - part).max(0);
        categorie.elements.retain(|e| !e.chemin.as_ref().is_some_and(|c| dans(c, chemin) && !existe(c)));
        let mut lieux = Vec::new();
        for mut lieu in std::mem::take(&mut categorie.surtout_dans) {
            if dans(&lieu.chemin, chemin) && !existe(&lieu.chemin) {
                continue;
            }
            if !dossier && lieu.chemin == dossier_parent(chemin) {
                lieu.taille -= part; // le fichier était rangé là
            }
            if lieu.taille > 0 {
                lieux.push(lieu);
            }
        }
        lieux.sort_by_key(|lieu| Reverse(lieu.taille));
        categorie.surtout_dans = lieux;
    }
    let hors_systeme: i64 = resultat.categories.iter().filter(|c| c.cle != "systeme").map(|c| c.taille).sum();
    let systeme = resultat.categories.iter_mut().find(|c| c.cle == "systeme").expect("toujours là");
    let speciaux: Vec<Element> = systeme.elements.iter().filter(|e| e.nom != RESTE_WINDOWS).cloned().collect();
    (systeme.taille, systeme.elements) = partie_systeme(usage.utilise, hors_systeme, &speciaux);
}

/// Fichiers personnels d'un faux disque, pour les tests des doublons.
#[cfg(test)]
pub fn tests_personnels(racine: &str, lieux: &Lieux) -> Personnels {
    let espace = Espace { total: 1_000_000_000, utilise: 100_000_000, libre: 900_000_000 };
    let lu = scan_avec(racine, lieux, espace, 0, 0.0, &mut |_, _| {}, &|| false).expect("pas d'arrêt demandé");
    (*lu.personnels).clone()
}

#[cfg(test)]
pub mod tests {
    use std::path::PathBuf;
    use std::process::Command;

    use windows_sys::Win32::Storage::FileSystem::SetFileAttributesW;

    use super::*;

    const UTILISE: i64 = 10_000; // octets utilisés sur le faux disque

    fn usage(utilise: i64, libre: i64) -> Espace {
        Espace { total: utilise + libre, utilise, libre }
    }

    pub fn fichier(racine: &Path, chemin: &str, taille: usize) {
        let cible = racine.join(chemin);
        fs::create_dir_all(cible.parent().unwrap()).unwrap();
        fs::write(cible, vec![b'x'; taille]).unwrap();
    }

    fn texte(chemin: &Path) -> String {
        chemin.to_string_lossy().into_owned()
    }

    /// Emplacements d'un faux disque.
    pub fn lieux_de(racine: &Path) -> Lieux {
        let profil = racine.join("Users").join("moi");
        let local = profil.join("AppData").join("Local");
        Lieux { maison: texte(&profil), local: texte(&local), windows: texte(&racine.join("Windows")),
                temporaire: texte(&local.join("Temp")), ..Default::default() }
    }

    /// Faux disque : un profil, des logiciels, un jeu Steam, des caches, Windows et Windows.old.
    struct Faux {
        _dossier: tempfile::TempDir,
        racine: PathBuf,
        lieux: Lieux,
    }

    fn faux_disque() -> Faux {
        let dossier = tempfile::tempdir().unwrap();
        let racine = dossier.path().join("disque");
        for (chemin, taille) in [
            ("Program Files/Editeur/app.exe", 100),
            ("Program Files (x86)/Steam/steamapps/common/Jeu/data.pak", 500),
            ("Program Files (x86)/Steam/steamapps/common/Jeu/intro.mp4", 50), // vidéo d'un jeu : Jeux
            ("Users/moi/Videos/film.mkv", 300),
            ("Users/moi/Downloads/setup.exe", 200),
            ("Users/moi/Downloads/notes.pdf", 10),
            ("Users/moi/divers.xyz", 3),
            ("Users/moi/.ollama/modele", 30),
            ("Users/moi/AppData/Local/Discord/app.dll", 60),
            ("Users/moi/AppData/Local/Discord/Cache/donnees", 40),
            ("Users/moi/AppData/Local/Temp/f.tmp", 5),
            ("Windows/System32/noyau.dll", 999), // pas parcouru : compté dans Système par différence
            ("Windows/Temp/journal", 7),
            ("Windows.old/Program Files (x86)/Steam/ancien", 70), // copie de l'ancien Windows : Sauvegardes
            ("pagefile.sys", 1000),
        ] {
            fichier(&racine, chemin, taille);
        }
        let lieux = lieux_de(&racine);
        Faux { _dossier: dossier, racine, lieux }
    }

    impl Faux {
        fn analyser(&self, espace: Espace) -> Stockage {
            scan_avec(&texte(&self.racine), &self.lieux, espace, 25, 0.0, &mut |_, _| {}, &|| false).unwrap()
        }

        fn normal(&self) -> Stockage {
            self.analyser(usage(UTILISE, 10_000))
        }
    }

    fn partie<'a>(resultat: &'a Stockage, cle: &str) -> &'a Categorie {
        resultat.categories.iter().find(|c| c.cle == cle).unwrap()
    }

    #[test]
    fn classement() {
        let resultat = faux_disque().normal();
        for (cle, attendu) in [("applications", 100 + 30 + 60), ("jeux", 550), ("videos", 300), ("photos", 0),
                               ("musique", 0), ("documents", 10), ("archives", 200), ("temporaires", 40 + 5 + 7),
                               ("corbeille", 25), ("sauvegardes", 70), ("autres", 3), ("systeme", UTILISE - 1400)] {
            assert_eq!(partie(&resultat, cle).taille, attendu, "{cle}");
        }
        // Tout l'espace utilisé est expliqué.
        assert_eq!(resultat.categories.iter().map(|c| c.taille).sum::<i64>(), UTILISE);
        assert_eq!(resultat.fichiers, 13); // Windows\System32 n'est pas parcouru, pagefile.sys est à part
    }

    #[test]
    fn elements() {
        let r = faux_disque().normal();
        let resume = |cle: &str| -> Vec<(String, i64)> { partie(&r, cle).elements.iter().map(|e| (e.nom.clone(), e.taille)).collect() };
        assert_eq!(resume("jeux"), [("Jeu".to_string(), 550)]);
        assert!(partie(&r, "jeux").elements[0].dossier);
        assert_eq!(resume("applications"), [("Editeur".to_string(), 100), ("Discord".to_string(), 60), (".ollama".to_string(), 30)]);
        assert_eq!(partie(&r, "temporaires").elements.iter().map(|e| e.nom.as_str()).collect::<Vec<_>>(),
                   ["Discord › Cache", "Windows › Temp", "Fichiers temporaires de Windows"]);
        let archives = partie(&r, "archives");
        assert_eq!((archives.elements[0].nom.as_str(), archives.elements[0].taille, archives.elements[0].dossier), ("setup.exe", 200, false));
        assert_eq!(archives.surtout_dans.iter().map(|d| (d.nom.as_str(), d.taille)).collect::<Vec<_>>(), [("Téléchargements", 200)]);
        assert_eq!(resume("systeme"), [("Windows et fichiers protégés".to_string(), UTILISE - 1400 - 1000),
                                       ("Mémoire virtuelle (pagefile.sys)".to_string(), 1000)]);
        assert_eq!(partie(&r, "corbeille").elements[0].chemin, None); // rien à ouvrir dans l'Explorateur
        assert!(partie(&r, "temporaires").surtout_dans.is_empty()); // classés par emplacement : pas de « surtout dans »
    }

    #[test]
    fn jonction_non_comptee() {
        // Une jonction pointe vers un dossier déjà compté : la suivre le compterait deux fois.
        let faux = faux_disque();
        let moi = faux.racine.join("Users").join("moi");
        let lien = moi.join("raccourci");
        assert!(Command::new("cmd").args(["/c", "mklink", "/J", &texte(&lien), &texte(&moi.join("Videos"))])
            .output().unwrap().status.success());
        assert_eq!(partie(&faux.normal(), "videos").taille, 300);
    }

    #[test]
    fn progression_et_arret() {
        let faux = faux_disque();
        let mut appels = Vec::new();
        scan_avec(&texte(&faux.racine), &faux.lieux, usage(UTILISE, 10_000), 25, 0.0,
                  &mut |octets, nombre| appels.push((octets, nombre)), &|| false);
        assert_eq!(appels.last().unwrap().1, 13);
        assert!(appels.windows(2).all(|paire| paire[0] <= paire[1])); // ça ne fait qu'avancer
        assert!(scan_avec(&texte(&faux.racine), &faux.lieux, usage(UTILISE, 10_000), 25, 0.0, &mut |_, _| {}, &|| true).is_none());
    }

    #[test]
    fn espace_utilise_plus_petit_que_les_fichiers() {
        // Système garde au moins les fichiers de Windows mesurés, même si les fichiers comptés dépassent
        // l'espace annoncé (copies comptées en double).
        let r = faux_disque().analyser(usage(500, 19_500));
        let systeme = partie(&r, "systeme");
        assert_eq!(systeme.taille, 1000);
        assert_eq!(systeme.elements.iter().map(|e| (e.nom.as_str(), e.taille)).collect::<Vec<_>>(),
                   [("Mémoire virtuelle (pagefile.sys)", 1000)]);
    }

    #[test]
    fn tailles_sur_disque() {
        assert_eq!(taille_sur_disque("x", 0x20, 42), 42);
        assert_eq!(taille_sur_disque("x", 0x400000 | 0x20, 1_000_000_000), 0); // OneDrive « en ligne »
        let dossier = tempfile::tempdir().unwrap();
        let chemin = dossier.path().join("creux.bin");
        fs::write(&chemin, vec![0u8; 4096]).unwrap();
        assert_eq!(taille_sur_disque(&texte(&chemin), 0x200, 4096), 4096); // marqué « creux » : Windows donne la place réelle
    }

    #[test]
    fn noms_des_elements() {
        let lieux = Lieux { maison: r"C:\Users\moi".into(), temporaire: r"C:\Temp".into(), ..Default::default() };
        for (chemin, attendu) in [
            (r"C:\Users\moi\AppData\Local\Google\Chrome\User Data\Default\Cache", "Chrome › Cache"),
            (r"C:\Users\moi\AppData\Local\Packages\Microsoft.MinecraftUWP_8wekyb3d8bbwe", "Microsoft.MinecraftUWP"),
            (r"C:\Users\moi\AppData\Roaming\Apple Computer\MobileSync\Backup\00008110-001", "Sauvegarde d'iPhone ou d'iPad"),
            (r"C:\Program Files\Adobe", "Adobe"),
            (r"C:\Users\moi\Downloads", "Téléchargements"),
            (r"C:\Users\moi\Projets\Downloads", "Downloads"), // pas le dossier du profil
            (r"C:\Temp", "Fichiers temporaires de Windows"),
        ] {
            assert_eq!(nom_element(chemin, &lieux), attendu);
        }
    }

    #[test]
    fn fichiers_qui_semblent_personnels() {
        for nom in ["Decor_Paliers_10280_autosave.blend", "quit.blend", "scene.blend1", "lettre.DOCX", "photo.jpg", "clip.mp4",
                    "morceau.mp3", "notes.txt", "affiche.psd", "place.rbxl"] {
            assert!(semble_personnel(nom), "{nom}");
        }
        for nom in ["vieux.tmp", "journal.log", "installeur.exe", "paquet.cab", "archive.zip", "donnees.bin", "sans_extension"] {
            assert!(!semble_personnel(nom), "{nom}");
        }
    }

    #[test]
    fn extensions() {
        assert_eq!(extension("film.MKV"), ".mkv");
        assert_eq!(extension(".bashrc"), "");
        assert_eq!(extension("archive.tar.gz"), ".gz");
        assert_eq!(extension("sans"), "");
    }

    #[test]
    fn scan_reel_arrete_tout_de_suite() {
        // Sur le vrai PC, arrêté tout de suite : le module se lance sans erreur et n'invente rien.
        assert_eq!(scan(&disque_systeme(), &mut |_, _| {}, &|| true).unwrap(), None);
        assert!(disque_systeme().ends_with('\\'));
    }

    #[test]
    fn fichiers_personnels() {
        // Ce que la recherche de doublons pourra comparer : les fichiers classés par extension, et leurs dossiers.
        let faux = faux_disque();
        let personnels = faux.normal().personnels;
        let profil = texte(&faux.racine.join("Users").join("moi"));
        let videos = joindre(&profil, "Videos");
        assert_eq!(personnels.fichiers[&videos], [("film.mkv".to_string(), 300)]);
        assert_eq!(personnels.parents[&videos], profil);
        assert!(personnels.incomplets.contains(&profil)); // il contient AppData, qui n'est pas personnel
        assert!(!personnels.incomplets.contains(&videos));
        assert!(!personnels.fichiers.keys().any(|dossier| dossier.starts_with(&joindre(&profil, "AppData"))));
    }

    #[test]
    fn suppression_autorisee() {
        // « Supprimer » sur tout ce que l'analyse montre, sauf ce qui casserait Windows ou le profil.
        let dossier = tempfile::tempdir().unwrap();
        let disque = dossier.path().join("disque");
        let profil = disque.join("Users").join("moi");
        let local = profil.join("AppData").join("Local");
        let mut lieux = lieux_de(&disque);
        lieux.logiciels = vec![texte(&disque.join("Program Files")), texte(&disque.join("ProgramData")),
                               texte(&profil.join("AppData").join("Roaming"))];
        lieux.autres_proteges = vec![texte(&profil.join("OneDrive"))];
        for chemin in [profil.join("Videos").join("film.mkv"), profil.join("Videos").join("Vacances"), profil.join(".ollama"),
                       disque.join("Program Files").join("Editeur"), disque.join("Program Files (x86)").join("Steam").join("steamapps"),
                       local.join("Discord"), local.join("Discord").join("Cache"), disque.join("Donnees").join("film.mkv")] {
            assert!(supprimable(Some(&texte(&chemin)), &lieux), "{}", chemin.display());
        }
        for chemin in [disque.clone(), disque.join("Windows").join("Temp"), disque.join("Windows.old"), local.join("Temp"),
                       local.join("Microsoft"), disque.join("Program Files"), disque.join("Program Files").join("WindowsApps"),
                       disque.join("ProgramData").join("Microsoft"), disque.join("ProgramData").join("Package Cache"),
                       local.join("Packages").join("Microsoft.Photos_8wekyb3d8bbwe"), local.clone(), profil.join("AppData"),
                       profil.join("Videos"), profil.join("Downloads"), profil.join("OneDrive"), profil.clone(), disque.join("Users")] {
            assert!(!supprimable(Some(&texte(&chemin)), &lieux), "{}", chemin.display());
        }
        assert!(!supprimable(None, &lieux) && !supprimable(Some("C:\\"), &lieux));
    }

    fn attributs_systeme(chemin: &Path) {
        unsafe { SetFileAttributesW(systeme::large(chemin).as_ptr(), 0x4) }; // SYSTEM
    }

    #[test]
    fn contenu_d_un_dossier_personnel() {
        // Ce qui part avec un dossier personnel, classé comme pendant l'analyse (confirmation et chiffres).
        let temporaire = tempfile::tempdir().unwrap();
        let dossier = temporaire.path().join("Vacances");
        for (chemin, taille) in [("film.mp4", 300), ("Jour1/photo.jpg", 20), ("Jour1/notes.txt", 5), ("inconnu.xyz", 2), ("desktop.ini", 7)] {
            fichier(&dossier, chemin, taille);
        }
        attributs_systeme(&dossier.join("desktop.ini")); // reste dans Système
        let lieux = lieux_de(temporaire.path());
        let (tailles, nombre) = contenu(&texte(&dossier), None, &lieux).unwrap();
        assert_eq!(tailles, HashMap::from([("videos", 300), ("photos", 20), ("documents", 5), ("autres", 2)]));
        assert_eq!(nombre, 4);
        let (tailles, nombre) = contenu(&texte(&dossier.join("film.mp4")), Some("videos"), &lieux).unwrap();
        assert_eq!((tailles, nombre), (HashMap::from([("videos", 300)]), 1));
        assert!(contenu(&texte(&dossier.join("absent")), None, &lieux).is_err());
    }

    #[test]
    fn contenu_d_un_logiciel() {
        // Un dossier rangé par son emplacement : ce qu'il contient compte comme pendant l'analyse (son cache à part).
        let faux = faux_disque();
        let discord = faux.racine.join(r"Users\moi\AppData\Local\Discord");
        assert_eq!(contenu(&texte(&discord), Some("applications"), &faux.lieux).unwrap(),
                   (HashMap::from([("applications", 60), ("temporaires", 40)]), 2));
        let jeu = faux.racine.join(r"Program Files (x86)\Steam\steamapps\common\Jeu");
        assert_eq!(contenu(&texte(&jeu), Some("jeux"), &faux.lieux).unwrap(), (HashMap::from([("jeux", 550)]), 2)); // sa vidéo aussi
    }

    #[test]
    fn retirer_un_fichier() {
        // Un fichier supprimé : sa catégorie diminue, la place est libérée, Système ne bouge pas.
        let faux = faux_disque();
        let mut r = faux.normal();
        let film = faux.racine.join(r"Users\moi\Videos\film.mkv");
        fs::remove_file(&film).unwrap();
        retirer(&mut r, &texte(&film), false, &HashMap::from([("videos", 300)]), usage(UTILISE - 300, 10_300));
        let videos = partie(&r, "videos");
        assert_eq!(videos.taille, 0);
        assert!(videos.elements.is_empty() && videos.surtout_dans.is_empty());
        assert_eq!(partie(&r, "corbeille").taille, 25);
        assert_eq!(partie(&r, "systeme").taille, UTILISE - 1400);
        assert_eq!(r.categories.iter().map(|c| c.taille).sum::<i64>(), UTILISE - 300);
        assert_eq!(r.utilise, UTILISE - 300);
    }

    #[test]
    fn retirer_un_dossier() {
        let faux = faux_disque();
        fichier(&faux.racine, "Users/moi/Projet/clip.mp4", 100);
        fichier(&faux.racine, "Users/moi/Projet/Notes/plan.pdf", 10);
        let mut r = faux.normal();
        let systeme = partie(&r, "systeme").taille;
        let projet = faux.racine.join(r"Users\moi\Projet");
        fs::remove_dir_all(&projet).unwrap();
        retirer(&mut r, &texte(&projet), true, &HashMap::from([("videos", 100), ("documents", 10)]), usage(UTILISE - 110, 10_110));
        assert_eq!((partie(&r, "videos").taille, partie(&r, "documents").taille, partie(&r, "corbeille").taille), (300, 10, 25));
        assert_eq!(partie(&r, "systeme").taille, systeme); // Système ne bouge pas
        assert_eq!((r.utilise, r.libre), (UTILISE - 110, 10_110));
        assert_eq!(partie(&r, "videos").elements.iter().map(|e| e.nom.as_str()).collect::<Vec<_>>(), ["film.mkv"]);
        assert_eq!(partie(&r, "videos").surtout_dans.iter().map(|d| d.nom.as_str()).collect::<Vec<_>>(), ["Vidéos"]);
    }

    #[test]
    fn fichier_systeme_dans_systeme() {
        // Un fichier de Windows dans le profil (registre, desktop.ini…) n'est pas un fichier personnel.
        let faux = faux_disque();
        let moi = faux.racine.join("Users").join("moi");
        fichier(&moi, "NTUSER.DAT", 77);
        attributs_systeme(&moi.join("NTUSER.DAT"));
        let r = faux.normal();
        assert_eq!(partie(&r, "autres").taille, 3); // comme avant : il reste dans Système
        assert!(!r.personnels.fichiers[&texte(&moi)].contains(&("NTUSER.DAT".to_string(), 77)));
    }
}
