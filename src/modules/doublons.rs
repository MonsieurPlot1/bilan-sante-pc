//! Module doublons : fichiers et dossiers en double parmi les fichiers personnels.
//!
//! Lecture seule : on lit le contenu des fichiers pour le comparer, sans rien modifier ni supprimer.
//! On ne cherche que dans les fichiers personnels (ceux que la page Stockage classe par extension) :
//! dans Windows, les logiciels et les jeux, des fichiers identiques sont normaux et nécessaires.
//!
//! Deux fichiers sont en double s'ils ont exactement le même contenu : même taille, puis même début
//! et même fin, puis même empreinte calculée sur tout le fichier. Deux dossiers sont en double s'ils
//! contiennent les mêmes fichiers, aux mêmes endroits, avec le même contenu.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::hash::Hash;
use std::io::{Read, Seek, SeekFrom};
use std::time::Instant;

use blake2::digest::consts::U16;
use blake2::{Blake2b, Digest};
use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, GetFileInformationByHandle, OPEN_EXISTING,
};

use crate::modules::stockage::{Personnels, dans};
use crate::systeme::{self, dossier_parent, joindre, nom_fichier};

/// Seuils de la recherche (les tests les réduisent : leurs fichiers restent minuscules).
#[derive(Clone, Copy, Debug)]
pub struct Seuils {
    pub fichier: i64,   // un doublon plus petit ne vaut pas la peine d'être montré
    pub dossier: i64,
    pub echantillon: u64, // lu au début et à la fin d'un fichier pour la comparaison rapide
    pub bloc: usize,    // lecture du contenu complet, morceau par morceau
}

const SEUILS: Seuils = Seuils { fichier: 1024 * 1024, dossier: 10 * 1024 * 1024, echantillon: 64 * 1024, bloc: 1024 * 1024 };
const NB_GROUPES: usize = 30; // groupes montrés, ceux qui libéreraient le plus de place
const INTERVALLE_PROGRESSION: f64 = 0.1; // secondes entre deux nouvelles de la progression
/// Bibliothèques de logiciels : leurs copies sont normales (chaque logiciel a les siennes) et les supprimer
/// casse des programmes. Elles ne sont pas montrées seules, seulement avec un dossier en double.
const TECHNIQUES: [&str; 5] = [".dll", ".pyd", ".sys", ".ocx", ".drv"];

pub type Empreinte = [u8; 16];
type Calcul = Blake2b<U16>;

/// L'utilisateur a arrêté la recherche.
struct Arret;

#[derive(Clone, Debug, PartialEq)]
pub struct Groupe {
    pub dossier: bool,
    pub nom: String,
    pub taille: i64,
    pub copies: Vec<String>,
    pub en_trop: i64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Doublons {
    pub groupes: Vec<Groupe>,
    pub nombre: usize,
    pub en_trop: i64,
    pub duree: f64,
}

fn fini(calcul: Calcul) -> Empreinte {
    calcul.finalize().into()
}

/// Empreinte du début et de la fin d'un fichier : écarte vite la plupart des fichiers de même taille.
pub fn empreinte_rapide(chemin: &str, taille: i64, echantillon: u64) -> std::io::Result<Empreinte> {
    let mut calcul = Calcul::new();
    let mut fichier = File::open(chemin)?;
    let mut tampon = Vec::new();
    if taille as u64 <= 2 * echantillon {
        fichier.read_to_end(&mut tampon)?;
        calcul.update(&tampon);
    } else {
        (&mut fichier).take(echantillon).read_to_end(&mut tampon)?;
        calcul.update(&tampon);
        tampon.clear();
        fichier.seek(SeekFrom::Start(taille as u64 - echantillon))?;
        (&mut fichier).take(echantillon).read_to_end(&mut tampon)?;
        calcul.update(&tampon);
    }
    Ok(fini(calcul))
}

/// Empreinte de tout le contenu d'un fichier. `lus(n)` est appelée après chaque morceau lu.
fn empreinte_complete(chemin: &str, bloc: usize, lus: &mut dyn FnMut(i64), arret: &dyn Fn() -> bool)
                      -> Result<Option<Empreinte>, Arret> {
    let Ok(mut fichier) = File::open(chemin) else { return Ok(None) };
    let mut calcul = Calcul::new();
    let mut tampon = vec![0u8; bloc];
    loop {
        // Fichier ouvert par un autre programme, supprimé entre-temps… : pas comparé.
        let Ok(nombre) = fichier.read(&mut tampon) else { return Ok(None) };
        if nombre == 0 {
            return Ok(Some(fini(calcul)));
        }
        if arret() {
            return Err(Arret);
        }
        calcul.update(&tampon[..nombre]);
        lus(nombre as i64);
    }
}

/// Empreintes déjà calculées (un fichier n'est lu qu'une fois), avec la progression de la lecture.
struct Empreintes<'a> {
    progression: &'a mut dyn FnMut(&str, i64, i64),
    arret: &'a dyn Fn() -> bool,
    seuils: Seuils,
    rapides: HashMap<String, Option<Empreinte>>,
    completes: HashMap<String, Option<Empreinte>>,
    derniere: Option<Instant>,
}

impl Empreintes<'_> {
    /// Donne des nouvelles de temps en temps (toujours à la fin d'une étape).
    fn signaler(&mut self, etape: &str, fait: i64, total: i64) {
        if fait >= total || self.derniere.is_none_or(|moment| moment.elapsed().as_secs_f64() >= INTERVALLE_PROGRESSION) {
            self.derniere = Some(Instant::now());
            (self.progression)(etape, fait, total);
        }
    }

    fn calculer_rapides(&mut self, fichiers: &HashMap<String, i64>) -> Result<(), Arret> {
        let a_faire: Vec<&String> = fichiers.keys().filter(|chemin| !self.rapides.contains_key(*chemin)).collect();
        let total = a_faire.len() as i64;
        for (numero, chemin) in a_faire.into_iter().enumerate() {
            if (self.arret)() {
                return Err(Arret);
            }
            // Fichier ouvert par un autre programme, supprimé entre-temps… : pas comparé.
            self.rapides.insert(chemin.clone(), empreinte_rapide(chemin, fichiers[chemin], self.seuils.echantillon).ok());
            self.signaler("rapide", numero as i64 + 1, total);
        }
        Ok(())
    }

    fn calculer_completes(&mut self, fichiers: &HashMap<String, i64>) -> Result<(), Arret> {
        let a_faire: Vec<&String> = fichiers.keys().filter(|chemin| !self.completes.contains_key(*chemin)).collect();
        let total: i64 = a_faire.iter().map(|chemin| fichiers[*chemin]).sum();
        let mut lus = 0;
        for chemin in a_faire {
            let arret = self.arret;
            let bloc = self.seuils.bloc;
            let empreinte = empreinte_complete(chemin, bloc, &mut |octets| {
                lus += octets;
                self.signaler("contenu", lus, total);
            }, arret)?;
            self.completes.insert(chemin.clone(), empreinte);
        }
        Ok(())
    }
}

/// Chemins regroupés par clé identique (les clés None ne comptent pas), groupes d'au moins deux.
fn groupes_de<K: Hash + Eq>(cles: impl IntoIterator<Item = (String, Option<K>)>) -> Vec<Vec<String>> {
    let mut par_cle: HashMap<K, Vec<String>> = HashMap::new();
    for (chemin, cle) in cles {
        if let Some(cle) = cle {
            par_cle.entry(cle).or_default().push(chemin);
        }
    }
    par_cle.into_values()
        .filter(|chemins| chemins.len() > 1)
        .map(|mut chemins| {
            chemins.sort();
            chemins
        })
        .collect()
}

/// Identité d'un fichier sur son disque : deux noms pour le même fichier (lien physique) ont la même.
fn identite(chemin: &str) -> Option<(u32, u64)> {
    let large = systeme::large(chemin);
    let poignee = unsafe {
        CreateFileW(large.as_ptr(), 0, 7, std::ptr::null(), OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS, std::ptr::null_mut())
    };
    if poignee == INVALID_HANDLE_VALUE {
        return None;
    }
    let mut infos: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    let lu = unsafe { GetFileInformationByHandle(poignee, &mut infos) };
    unsafe { CloseHandle(poignee) };
    (lu != 0).then_some((infos.dwVolumeSerialNumber, ((infos.nFileIndexHigh as u64) << 32) | infos.nFileIndexLow as u64))
}

/// Deux noms pour le même fichier (lien physique) ne prennent qu'une fois la place : un seul est gardé.
fn sans_liens_physiques(chemins: Vec<String>) -> Vec<String> {
    let mut vus = HashSet::new();
    chemins.into_iter().filter(|chemin| identite(chemin).is_some_and(|id| vus.insert(id))).collect()
}

/// Dossiers personnels : contenu de chacun, en descendant dans les sous-dossiers.
struct Arbre<'a> {
    fichiers: &'a HashMap<String, Vec<(String, i64)>>,
    parents: &'a HashMap<String, String>,
    enfants: HashMap<&'a str, Vec<&'a str>>,
    ordre: Vec<&'a str>,
    complet: HashMap<&'a str, bool>,
    total: HashMap<&'a str, i64>,
    forme: HashMap<&'a str, Empreinte>,
}

impl<'a> Arbre<'a> {
    fn nouveau(personnels: &'a Personnels) -> Self {
        let mut enfants: HashMap<&str, Vec<&str>> = HashMap::new();
        for (dossier, parent) in &personnels.parents {
            enfants.entry(parent).or_default().push(dossier);
        }
        let mut tous: HashSet<&str> = personnels.fichiers.keys().map(String::as_str).collect();
        tous.extend(personnels.parents.keys().map(String::as_str));
        tous.extend(personnels.parents.values().map(String::as_str));
        // Du plus profond au moins profond : chaque dossier passe après ses sous-dossiers.
        let mut ordre: Vec<&str> = tous.into_iter().collect();
        ordre.sort_by_key(|dossier| Reverse(dossier.trim_end_matches('\\').matches('\\').count()));
        let mut complet: HashMap<&str, bool> = HashMap::new();
        let mut total: HashMap<&str, i64> = HashMap::new();
        let mut forme: HashMap<&str, Empreinte> = HashMap::new();
        for dossier in &ordre {
            let dossier: &str = dossier;
            // Forme : les noms et les tailles de tout ce qu'il contient (sans lire les fichiers).
            let mut entrees: Vec<(char, String, Vec<u8>)> = Vec::new();
            let mut est_complet = !personnels.incomplets.contains(dossier);
            let mut somme = 0;
            for (nom, taille) in personnels.fichiers.get(dossier).into_iter().flatten() {
                somme += taille;
                entrees.push(('f', nom.clone(), taille.to_le_bytes().to_vec()));
            }
            for enfant in enfants.get(dossier).into_iter().flatten() {
                est_complet = est_complet && complet[enfant];
                somme += total[enfant];
                entrees.push(('d', nom_fichier(enfant).to_string(), forme[enfant].to_vec()));
            }
            entrees.sort();
            complet.insert(dossier, est_complet);
            total.insert(dossier, somme);
            let mut calcul = Calcul::new();
            calcul.update(format!("{entrees:?}").as_bytes());
            forme.insert(dossier, fini(calcul));
        }
        Arbre { fichiers: &personnels.fichiers, parents: &personnels.parents, enfants, ordre, complet, total, forme }
    }

    /// Tous les fichiers du dossier et de ses sous-dossiers : (chemin relatif, chemin, taille).
    fn contenu(&self, dossier: &str) -> Vec<(String, String, i64)> {
        let mut resultat = Vec::new();
        let mut pile = vec![(dossier.to_string(), String::new())];
        while let Some((courant, relatif)) = pile.pop() {
            for (nom, taille) in self.fichiers.get(&courant).into_iter().flatten() {
                resultat.push((joindre(&relatif, nom), joindre(&courant, nom), *taille));
            }
            for enfant in self.enfants.get(courant.as_str()).into_iter().flatten() {
                pile.push((enfant.to_string(), joindre(&relatif, nom_fichier(enfant))));
            }
        }
        resultat.sort();
        resultat
    }

    /// Vrai si `chemin` est à l'intérieur de l'un des `dossiers`.
    fn dans_dossiers(&self, chemin: &str, dossiers: &HashSet<String>) -> bool {
        let mut parent: Option<&str> = Some(self.parents.get(chemin).map_or_else(|| dossier_parent(chemin), String::as_str));
        while let Some(courant) = parent {
            if courant.is_empty() {
                return false;
            }
            if dossiers.contains(courant) {
                return true;
            }
            parent = self.parents.get(courant).map(String::as_str).filter(|suivant| *suivant != courant);
        }
        false
    }
}

type Contenus = HashMap<String, Vec<(String, String, i64)>>;

/// Tous les fichiers à lire : ceux des dossiers candidats et les fichiers candidats.
fn a_lire(dossiers: &[Vec<String>], fichiers: &[Vec<String>], contenus: &Contenus, tailles: &HashMap<String, i64>)
          -> HashMap<String, i64> {
    dossiers.iter().flatten().flat_map(|d| contenus[d].iter().map(|(_, chemin, _)| chemin))
        .chain(fichiers.iter().flatten())
        .map(|chemin| (chemin.clone(), tailles[chemin]))
        .collect()
}

/// Empreinte d'un dossier à partir de celles de ses fichiers ; None si l'un d'eux n'a pas pu être lu.
fn signature(contenu: &[(String, String, i64)], empreintes: &HashMap<String, Option<Empreinte>>) -> Option<Empreinte> {
    let mut calcul = Calcul::new();
    for (relatif, chemin, taille) in contenu {
        let empreinte = (*empreintes.get(chemin)?)?;
        calcul.update(format!("{relatif:?}{taille}").as_bytes());
        calcul.update(empreinte);
    }
    Some(fini(calcul))
}

/// Dossiers d'un même groupe re-répartis selon l'empreinte de leur contenu.
fn par_signature(groupes: Vec<Vec<String>>, contenus: &Contenus, empreintes: &HashMap<String, Option<Empreinte>>) -> Vec<Vec<String>> {
    groupes.into_iter()
        .flat_map(|groupe| groupes_de(groupe.into_iter().map(|d| {
            let cle = signature(&contenus[&d], empreintes);
            (d, cle)
        })))
        .collect()
}

/// Fichiers d'un même groupe re-répartis selon leur empreinte.
fn par_empreinte(groupes: Vec<Vec<String>>, tailles: &HashMap<String, i64>, empreintes: &HashMap<String, Option<Empreinte>>) -> Vec<Vec<String>> {
    groupes.into_iter()
        .flat_map(|groupe| groupes_de(groupe.into_iter().map(|chemin| {
            let cle = empreintes.get(&chemin).copied().flatten().map(|empreinte| (tailles[&chemin], empreinte));
            (chemin, cle)
        })))
        .collect()
}

/// Extension en minuscules d'un nom de fichier.
fn extension(nom: &str) -> String {
    let sans_points = nom.trim_start_matches('.');
    sans_points.rfind('.').map_or(String::new(), |position| sans_points[position..].to_lowercase())
}

/// Point d'entrée du module : les doublons parmi les fichiers personnels relevés par stockage::scan.
///
/// `progression(étape, fait, total)` : étape « rapide » (fichiers comparés par leur début et leur fin),
/// puis « contenu » (octets lus en entier). Renvoie None si `arret()` devient vrai avant la fin.
pub fn chercher(personnels: &Personnels, progression: &mut dyn FnMut(&str, i64, i64), arret: &dyn Fn() -> bool) -> Option<Doublons> {
    chercher_avec(personnels, SEUILS, progression, arret)
}

fn chercher_avec(personnels: &Personnels, seuils: Seuils, progression: &mut dyn FnMut(&str, i64, i64), arret: &dyn Fn() -> bool)
                 -> Option<Doublons> {
    let debut = Instant::now();
    let arbre = Arbre::nouveau(personnels);
    let mut empreintes = Empreintes { progression, arret, seuils, rapides: HashMap::new(), completes: HashMap::new(), derniere: None };

    // 1. Candidats, sans rien lire : dossiers de même forme (mêmes noms, mêmes tailles), fichiers de même taille.
    let dossiers = groupes_de(arbre.ordre.iter().map(|d| {
        let cle = (arbre.complet[d] && arbre.total[d] >= seuils.dossier).then(|| (arbre.forme[d], arbre.total[d]));
        (d.to_string(), cle)
    }));
    let contenus: Contenus = dossiers.iter().flatten().map(|d| (d.clone(), arbre.contenu(d))).collect();
    let mut tailles: HashMap<String, i64> = HashMap::new();
    for (dossier, liste) in arbre.fichiers {
        for (nom, taille) in liste {
            if *taille >= seuils.fichier && !TECHNIQUES.contains(&extension(nom).as_str()) {
                tailles.insert(joindre(dossier, nom), *taille);
            }
        }
    }
    let fichiers = groupes_de(tailles.iter().map(|(chemin, taille)| (chemin.clone(), Some(*taille))));
    for contenu in contenus.values() {
        for (_, chemin, taille) in contenu {
            tailles.insert(chemin.clone(), *taille);
        }
    }
    // 2. Comparaison rapide de tous les candidats : début et fin de chaque fichier.
    empreintes.calculer_rapides(&a_lire(&dossiers, &fichiers, &contenus, &tailles)).ok()?;
    let dossiers = par_signature(dossiers, &contenus, &empreintes.rapides);
    let fichiers = par_empreinte(fichiers, &tailles, &empreintes.rapides);
    // 3. Contenu complet de ceux qui se ressemblent encore, en une seule passe.
    empreintes.calculer_completes(&a_lire(&dossiers, &fichiers, &contenus, &tailles)).ok()?;
    let dossiers = par_signature(dossiers, &contenus, &empreintes.completes);
    let fichiers: Vec<Vec<String>> = par_empreinte(fichiers, &tailles, &empreintes.completes).into_iter()
        .map(sans_liens_physiques)
        .filter(|groupe| groupe.len() > 1)
        .collect();

    // Seulement les dossiers du haut : les sous-dossiers de deux copies sont forcément en double aussi.
    let tous: HashSet<String> = dossiers.iter().flatten().cloned().collect();
    let dossiers: Vec<Vec<String>> = dossiers.into_iter()
        .map(|groupe| groupe.into_iter().filter(|d| !arbre.dans_dossiers(d, &tous)).collect::<Vec<_>>())
        .filter(|groupe| groupe.len() > 1)
        .collect();
    // Les fichiers des dossiers en double sont déjà comptés avec leur dossier : on ne les remontre que
    // s'ils ont aussi une copie ailleurs, et seules les copies hors de ces dossiers sont « en trop ».
    let dans_doublons: HashSet<String> = dossiers.iter().flatten().cloned().collect();
    let mut groupes: Vec<Groupe> = dossiers.into_iter().map(|groupe| {
        let total = arbre.total[groupe[0].as_str()];
        Groupe { dossier: true, nom: nom_fichier(&groupe[0]).to_string(), taille: total,
                 en_trop: total * (groupe.len() as i64 - 1), copies: groupe }
    }).collect();
    for groupe in fichiers {
        let dehors = groupe.iter().filter(|chemin| !arbre.dans_dossiers(chemin, &dans_doublons)).count() as i64;
        if dehors == 0 {
            continue;
        }
        let taille = tailles[&groupe[0]];
        let nombre = groupe.len() as i64;
        groupes.push(Groupe { dossier: false, nom: nom_fichier(&groupe[0]).to_string(), taille, copies: groupe,
                              en_trop: taille * if dehors < nombre { dehors } else { nombre - 1 } });
    }
    groupes.sort_by(|a, b| b.en_trop.cmp(&a.en_trop).then_with(|| a.copies.cmp(&b.copies)));
    let (nombre, en_trop) = (groupes.len(), groupes.iter().map(|g| g.en_trop).sum());
    groupes.truncate(NB_GROUPES);
    Some(Doublons { groupes, nombre, en_trop, duree: debut.elapsed().as_secs_f64() })
}

/// Met à jour les doublons trouvés après la suppression de `chemin` (fichier ou dossier).
///
/// Une copie partie avec `chemin`, ou un dossier dont un fichier est parti (il n'est plus identique), ne
/// compte plus ; un groupe qui n'a plus qu'un exemplaire n'est plus en double. Les groupes qui n'étaient
/// pas montrés ne sont pas recalculés : « Relancer la recherche » le fait.
pub fn retirer(resultat: &mut Doublons, chemin: &str) {
    let copies_de_dossiers: Vec<String> = resultat.groupes.iter().filter(|g| g.dossier).flat_map(|g| g.copies.clone()).collect();
    let mut gardes = Vec::new();
    for mut groupe in std::mem::take(&mut resultat.groupes) {
        let avant = groupe.en_trop;
        let (parties, restes): (Vec<String>, Vec<String>) = std::mem::take(&mut groupe.copies).into_iter()
            .partition(|copie| dans(copie, chemin) || dans(chemin, copie));
        groupe.copies = restes;
        let reste = groupe.copies.len() as i64 - 1; // exemplaires en trop, au plus
        if reste < 1 {
            groupe.en_trop = 0;
            resultat.nombre -= 1;
        } else if groupe.dossier {
            groupe.en_trop = groupe.taille * reste;
        } else if !parties.is_empty() {
            // Seules les copies rangées hors des dossiers en double étaient comptées en trop.
            let dehors = parties.iter().filter(|copie| !copies_de_dossiers.iter().any(|d| dans(copie, d))).count() as i64;
            groupe.en_trop = (avant - groupe.taille * dehors).min(groupe.taille * reste).max(0);
        }
        resultat.en_trop -= avant - groupe.en_trop;
        if reste >= 1 {
            gardes.push(groupe);
        }
    }
    gardes.sort_by_key(|groupe| Reverse(groupe.en_trop));
    resultat.groupes = gardes;
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::windows::fs::OpenOptionsExt;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;
    use crate::modules::stockage::Lieux;

    // Petits seuils : les fichiers des tests restent minuscules.
    const PETITS: Seuils = Seuils { fichier: 1000, dossier: 5000, echantillon: 64, bloc: 256 };

    fn hasard(taille: usize) -> Vec<u8> {
        // Suffisant pour des fichiers tous différents : pas besoin de vrai hasard.
        static COMPTEUR: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let mut etat = COMPTEUR.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ^ SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos() as u64;
        (0..taille).map(|_| {
            etat ^= etat << 13;
            etat ^= etat >> 7;
            etat ^= etat << 17;
            etat as u8
        }).collect()
    }

    fn ecrire(racine: &Path, chemin: &str, contenu: &[u8]) -> PathBuf {
        let cible = racine.join(chemin);
        fs::create_dir_all(cible.parent().unwrap()).unwrap();
        fs::write(&cible, contenu).unwrap();
        cible
    }

    /// Relève les fichiers personnels d'un faux disque, comme le fait l'analyse du stockage.
    fn releve(racine: &Path) -> Personnels {
        let lieux = Lieux { maison: racine.join("profil-absent").to_string_lossy().into_owned(),
                            local: racine.join("local-absent").to_string_lossy().into_owned(),
                            windows: racine.join("Windows").to_string_lossy().into_owned(),
                            temporaire: racine.join("temp-absent").to_string_lossy().into_owned(), ..Default::default() };
        crate::modules::stockage::tests::fichier(racine, ".repere", 0);
        scan_faux(racine, &lieux)
    }

    fn scan_faux(racine: &Path, lieux: &Lieux) -> Personnels {
        crate::modules::stockage::tests_personnels(&racine.to_string_lossy(), lieux)
    }

    fn sans_progression() -> impl FnMut(&str, i64, i64) {
        |_, _, _| {}
    }

    fn disque() -> (tempfile::TempDir, PathBuf) {
        let dossier = tempfile::tempdir().unwrap();
        let racine = dossier.path().join("disque");
        let (film, autre, photo1, photo2, photo3) = (hasard(4000), hasard(4000), hasard(3000), hasard(3000), hasard(1000));
        let piege = [&film[..64], &hasard(4000 - 128)[..], &film[film.len() - 64..]].concat(); // même début et même fin que le film
        let presque = [&photo2[..64], &hasard(3000 - 128)[..], &photo2[photo2.len() - 64..]].concat();
        for (chemin, contenu) in [
            ("Downloads/film.rar", &film[..]), ("Downloads/film (1).rar", &film), ("Bureau/copie.rar", &film),
            ("Downloads/autre.rar", &autre), ("Downloads/piege.rar", &piege),
            ("Petits/a.txt", &[b'x'; 500][..]), ("Petits/b.txt", &[b'x'; 500]), // en double, mais trop petits pour compter
            ("Photos/Vacances/p1.jpg", &photo1), ("Photos/Vacances/p2.jpg", &photo2),
            ("Photos/Vacances/Jour1/p3.jpg", &photo3), ("Photos/Vacances/mini.txt", &[b'm'; 10]),
            ("Photos/note.txt", &[b'n'; 10]), // Photos n'est donc pas une copie de Sauvegarde : Vacances, si
            ("Sauvegarde/Vacances/p1.jpg", &photo1), ("Sauvegarde/Vacances/p2.jpg", &photo2),
            ("Sauvegarde/Vacances/Jour1/p3.jpg", &photo3), ("Sauvegarde/Vacances/mini.txt", &[b'm'; 10]),
            ("Ailleurs/p1.jpg", &photo1),
            // Même forme que Vacances, mais p2 change au milieu : pas une copie du dossier.
            ("Presque/Vacances/p1.jpg", &photo1), ("Presque/Vacances/p2.jpg", &presque),
            ("Presque/Vacances/Jour1/p3.jpg", &photo3), ("Presque/Vacances/mini.txt", &[b'm'; 10]),
        ] {
            ecrire(&racine, chemin, contenu);
        }
        (dossier, racine)
    }

    fn resume(resultat: &Doublons, racine: &Path) -> Vec<(bool, Vec<String>, i64)> {
        resultat.groupes.iter().map(|g| {
            let mut copies: Vec<String> = g.copies.iter()
                .map(|c| Path::new(c).strip_prefix(racine).unwrap().to_string_lossy().into_owned()).collect();
            copies.sort();
            (g.dossier, copies, g.en_trop)
        }).collect()
    }

    fn textes(liste: &[&str]) -> Vec<String> {
        liste.iter().map(|t| t.to_string()).collect()
    }

    fn chercher_petit(racine: &Path) -> Doublons {
        chercher_avec(&releve(racine), PETITS, &mut sans_progression(), &|| false).unwrap()
    }

    #[test]
    fn doublons_trouves() {
        let (_garde, racine) = disque();
        let mut etapes: HashMap<String, (i64, i64)> = HashMap::new();
        let r = chercher_avec(&releve(&racine), PETITS, &mut |etape, fait, total| {
            etapes.insert(etape.to_string(), (fait, total));
        }, &|| false).unwrap();
        assert_eq!(resume(&r, &racine), [
            (false, textes(&[r"Bureau\copie.rar", r"Downloads\film (1).rar", r"Downloads\film.rar"]), 8000),
            (true, textes(&[r"Photos\Vacances", r"Sauvegarde\Vacances"]), 7010), // le dossier du haut, pas Jour1
            // Les copies dans les dossiers en double sont comptées avec eux : seules celles d'ailleurs sont en trop.
            (false, textes(&[r"Ailleurs\p1.jpg", r"Photos\Vacances\p1.jpg", r"Presque\Vacances\p1.jpg", r"Sauvegarde\Vacances\p1.jpg"]), 6000),
            (false, textes(&[r"Photos\Vacances\Jour1\p3.jpg", r"Presque\Vacances\Jour1\p3.jpg", r"Sauvegarde\Vacances\Jour1\p3.jpg"]), 1000),
        ]);
        assert_eq!((r.nombre, r.en_trop), (4, 22010));
        assert_eq!(etapes["rapide"].0, etapes["rapide"].1);
        assert!(etapes["contenu"].0 == etapes["contenu"].1 && etapes["contenu"].0 > 0);
    }

    fn texte(chemin: PathBuf) -> String {
        chemin.to_string_lossy().into_owned()
    }

    #[test]
    fn retirer_une_copie() {
        // Après la suppression d'une copie ou d'un dossier, les groupes et la place en trop suivent.
        let (_garde, racine) = disque();
        let mut r = chercher_petit(&racine);
        retirer(&mut r, &texte(racine.join(r"Ailleurs\p1.jpg")));
        retirer(&mut r, &texte(racine.join(r"Bureau\copie.rar")));
        assert_eq!(resume(&r, &racine), [
            (true, textes(&[r"Photos\Vacances", r"Sauvegarde\Vacances"]), 7010),
            (false, textes(&[r"Downloads\film (1).rar", r"Downloads\film.rar"]), 4000),
            (false, textes(&[r"Photos\Vacances\p1.jpg", r"Presque\Vacances\p1.jpg", r"Sauvegarde\Vacances\p1.jpg"]), 3000),
            (false, textes(&[r"Photos\Vacances\Jour1\p3.jpg", r"Presque\Vacances\Jour1\p3.jpg", r"Sauvegarde\Vacances\Jour1\p3.jpg"]), 1000),
        ]);
        assert_eq!((r.nombre, r.en_trop), (4, 15010));
        // Un des deux dossiers identiques : plus de dossier en double, ses fichiers ne comptent plus.
        retirer(&mut r, &texte(racine.join(r"Sauvegarde\Vacances")));
        // Un des deux derniers films : il n'est plus en double.
        retirer(&mut r, &texte(racine.join(r"Downloads\film.rar")));
        assert_eq!(resume(&r, &racine), [
            (false, textes(&[r"Photos\Vacances\p1.jpg", r"Presque\Vacances\p1.jpg"]), 3000),
            (false, textes(&[r"Photos\Vacances\Jour1\p3.jpg", r"Presque\Vacances\Jour1\p3.jpg"]), 1000),
        ]);
        assert_eq!((r.nombre, r.en_trop), (2, 4000));
    }

    #[test]
    fn fichier_change_dans_un_dossier_en_double() {
        // Un fichier enlevé d'un des dossiers identiques : ce dossier n'est plus une copie de l'autre.
        let (_garde, racine) = disque();
        let mut r = chercher_petit(&racine);
        retirer(&mut r, &texte(racine.join(r"Photos\Vacances\p2.jpg")));
        assert!(!r.groupes.iter().any(|g| g.dossier));
    }

    #[test]
    fn lien_physique() {
        // Deux noms pour le même fichier : il n'y a rien en trop sur le disque.
        let dossier = tempfile::tempdir().unwrap();
        let racine = dossier.path().join("disque");
        let original = ecrire(&racine, "Docs/rapport.pdf", &hasard(2000));
        fs::hard_link(original, racine.join(r"Docs\rapport-lien.pdf")).unwrap();
        assert!(chercher_petit(&racine).groupes.is_empty());
    }

    #[test]
    fn dossier_incomplet() {
        // Un dossier dont une partie n'a pas été lue (ici une jonction) n'est pas comparé en entier.
        let dossier = tempfile::tempdir().unwrap();
        let racine = dossier.path().join("disque");
        for album in ["A/Album", "B/Album"] {
            for nom in ["1.jpg", "2.jpg"] {
                ecrire(&racine, &format!("{album}/{nom}"), &nom.as_bytes().repeat(3000));
            }
        }
        assert!(Command::new("cmd").args(["/c", "mklink", "/J", &texte(racine.join(r"B\Album\lien")), &texte(racine.join("A"))])
            .output().unwrap().status.success());
        let groupes = chercher_petit(&racine).groupes;
        assert!(!groupes.iter().any(|g| g.dossier));
        assert_eq!(groupes.len(), 2); // les fichiers, eux, restent comparés un par un
    }

    #[test]
    fn bibliotheques_pas_montrees_seules() {
        let dossier = tempfile::tempdir().unwrap();
        let racine = dossier.path().join("disque");
        let contenu = hasard(2000);
        for chemin in ["Jeu1/moteur.dll", "Jeu2/moteur.dll"] {
            ecrire(&racine, chemin, &contenu);
        }
        assert!(chercher_petit(&racine).groupes.is_empty());
    }

    #[test]
    fn arret() {
        let (_garde, racine) = disque();
        assert_eq!(chercher_avec(&releve(&racine), PETITS, &mut sans_progression(), &|| true), None);
    }

    #[test]
    fn fichier_illisible() {
        // Un fichier qui ne s'ouvre pas (utilisé par un autre programme…) n'est simplement pas comparé.
        let (_garde, racine) = disque();
        let _bloque = fs::OpenOptions::new().read(true).share_mode(0).open(racine.join(r"Bureau\copie.rar")).unwrap();
        let film = chercher_petit(&racine).groupes.into_iter().find(|g| g.nom.starts_with("film")).unwrap();
        assert_eq!(film.copies.len(), 2);
    }

    #[test]
    fn empreintes() {
        let dossier = tempfile::tempdir().unwrap();
        let a = texte(ecrire(dossier.path(), "a", b"debut-MILIEU1-fin"));
        let b = texte(ecrire(dossier.path(), "b", b"debut-MILIEU2-fin"));
        assert_eq!(empreinte_rapide(&a, 17, 4).unwrap(), empreinte_rapide(&b, 17, 4).unwrap());
        let complete = |chemin: &str| empreinte_complete(chemin, 256, &mut |_| {}, &|| false).ok().flatten().unwrap();
        assert_ne!(complete(&a), complete(&b));
    }
}
