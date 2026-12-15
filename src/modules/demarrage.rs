//! Module démarrage : liste les programmes lancés au démarrage de Windows.
//!
//! Lecture seule : on lit le registre et les dossiers Démarrage, on ne modifie rien.

use std::collections::HashSet;
use std::ffi::c_void;
use std::fs;
use std::path::Path;

use windows_sys::Win32::Globalization::{CP_ACP, MultiByteToWideChar};
use windows_sys::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
use windows_sys::Win32::System::Registry::HKEY;

use crate::systeme::{self, Cle, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_WOW64_32KEY, KEY_WOW64_64KEY, Valeur};

const CLE_RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// Où Windows note les programmes désactivés dans Paramètres > Applications > Démarrage.
const CLE_APPROUVES: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved";

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Programme {
    pub nom: String,
    pub chemin: String,
    pub editeur: Option<String>,
    pub source: String,
    pub actif: bool,
}

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Demarrage {
    pub constats: Vec<String>,
    pub programmes: Vec<Programme>,
    pub nb_desactives: usize,
}

/// Fin du premier « x.exe » suivi d'une limite de mot, sans tenir compte des majuscules.
fn fin_exe(commande: &str) -> Option<usize> {
    let minuscule = commande.to_ascii_lowercase();
    let mut depart = 0;
    while let Some(position) = minuscule[depart..].find(".exe") {
        let debut = depart + position;
        let fin = debut + 4;
        let limite = commande[fin..].chars().next().is_none_or(|c| !(c.is_alphanumeric() || c == '_'));
        if debut > 0 && limite {
            return Some(fin);
        }
        depart = fin;
    }
    None
}

/// Extrait le chemin de l'exécutable d'une ligne de commande du registre.
pub fn extraire_chemin(commande: &str) -> String {
    let commande = systeme::developper_variables(commande.trim());
    let chemin = if let Some(reste) = commande.strip_prefix('"') {
        reste.split('"').next().unwrap_or("").to_string()
    } else {
        // Chemin sans guillemets pouvant contenir des espaces : on coupe après « .exe ».
        match fin_exe(&commande) {
            Some(fin) => commande[..fin].to_string(),
            None => commande.split(' ').next().unwrap_or("").to_string(),
        }
    };
    // « rundll32.exe » seul : on cherche le fichier dans le PATH.
    if Path::new(&chemin).is_absolute() { chemin } else { systeme::chercher_programme(&chemin).unwrap_or(chemin) }
}

fn lire_u32(donnees: &[u8], position: usize) -> Option<u32> {
    let octets = donnees.get(position..position.checked_add(4)?)?;
    Some(u32::from_le_bytes(octets.try_into().ok()?))
}

fn lire_u16(donnees: &[u8], position: usize) -> Option<u16> {
    let octets = donnees.get(position..position.checked_add(2)?)?;
    Some(u16::from_le_bytes(octets.try_into().ok()?))
}

fn depuis_ansi(octets: &[u8]) -> String {
    if octets.is_empty() {
        return String::new();
    }
    let mut lettres = vec![0u16; octets.len() * 2];
    let nombre = unsafe {
        MultiByteToWideChar(CP_ACP, 0, octets.as_ptr(), octets.len() as i32, lettres.as_mut_ptr(), lettres.len() as i32)
    };
    String::from_utf16_lossy(&lettres[..nombre.max(0) as usize])
}

/// Lit une chaîne terminée par un zéro dans un fichier .lnk.
fn chaine(donnees: &[u8], debut: usize, unicode: bool) -> String {
    let reste = donnees.get(debut..).unwrap_or(&[]);
    if unicode {
        let lettres: Vec<u16> = reste
            .as_chunks::<2>().0.iter()
            .map(|m| u16::from_le_bytes(*m))
            .take_while(|&lettre| lettre != 0)
            .collect();
        String::from_utf16_lossy(&lettres)
    } else {
        depuis_ansi(reste.split(|&octet| octet == 0).next().unwrap_or(&[]))
    }
}

/// Renvoie la cible d'un raccourci .lnk (format MS-SHLLINK), ou None si introuvable.
pub fn cible_raccourci(donnees: &[u8]) -> Option<String> {
    let drapeaux = lire_u32(donnees, 0x14)?;
    let mut position = 0x4C; // fin de l'en-tête
    if drapeaux & 0x01 != 0 {
        // HasLinkTargetIDList : on saute la liste d'identifiants
        position += 2 + lire_u16(donnees, position)? as usize;
    }
    if drapeaux & 0x02 == 0 {
        return None; // pas de HasLinkInfo : cible non exprimée en chemin
    }
    let info = donnees.get(position..)?;
    let (taille_entete, drapeaux_info) = (lire_u32(info, 4)?, lire_u32(info, 8)?);
    if drapeaux_info & 0x01 == 0 {
        return None; // pas de chemin local (ex. partage réseau)
    }
    let cible = if taille_entete >= 0x24 {
        let (base, suffixe) = (lire_u32(info, 28)?, lire_u32(info, 32)?);
        chaine(info, base as usize, true) + &chaine(info, suffixe as usize, true)
    } else {
        // 4 octets ignorés : chemin réseau
        let (base, suffixe) = (lire_u32(info, 16)?, lire_u32(info, 24)?);
        chaine(info, base as usize, false) + &chaine(info, suffixe as usize, false)
    };
    Some(cible)
}

/// Renvoie l'éditeur (CompanyName) inscrit dans le fichier, ou None.
pub fn editeur(chemin: &str) -> Option<String> {
    if !Path::new(chemin).is_file() {
        return None;
    }
    let chemin = systeme::large(chemin);
    let taille = unsafe { GetFileVersionInfoSizeW(chemin.as_ptr(), std::ptr::null_mut()) };
    if taille == 0 {
        return None;
    }
    let mut tampon = vec![0u8; taille as usize];
    if unsafe { GetFileVersionInfoW(chemin.as_ptr(), 0, taille, tampon.as_mut_ptr() as *mut c_void) } == 0 {
        return None;
    }
    let lire = |cle: &str| -> Option<(*const c_void, u32)> {
        let cle = systeme::large(cle);
        let (mut pointeur, mut longueur): (*mut c_void, u32) = (std::ptr::null_mut(), 0);
        let lu = unsafe { VerQueryValueW(tampon.as_ptr() as *const c_void, cle.as_ptr(), &mut pointeur, &mut longueur) };
        (lu != 0 && longueur != 0).then_some((pointeur as *const c_void, longueur))
    };
    let (pointeur, longueur) = lire(r"\VarFileInfo\Translation")?;
    if longueur < 4 {
        return None;
    }
    let mots = unsafe { std::slice::from_raw_parts(pointeur as *const u8, 4) };
    let (langue, page) = (u16::from_le_bytes([mots[0], mots[1]]), u16::from_le_bytes([mots[2], mots[3]]));
    let (pointeur, _) = lire(&format!(r"\StringFileInfo\{langue:04x}{page:04x}\CompanyName"))?;
    // Lecture jusqu'au zéro final : la longueur renvoyée déborde chez certains éditeurs.
    let mut lettres = Vec::new();
    let mut courant = pointeur as *const u16;
    loop {
        let lettre = unsafe { courant.read_unaligned() };
        if lettre == 0 {
            break;
        }
        lettres.push(lettre);
        courant = unsafe { courant.add(1) };
    }
    let nom = String::from_utf16_lossy(&lettres);
    let nom = nom.trim();
    (!nom.is_empty()).then(|| nom.to_string())
}

/// Lit les valeurs (nom, commande) d'une clé Run, en lecture seule.
fn lire_run(racine: HKEY, vue: u32) -> Vec<(String, String)> {
    let Some(cle) = Cle::ouvrir(racine, CLE_RUN, vue) else { return Vec::new() }; // clé absente ou accès refusé
    cle.valeurs()
        .into_iter()
        .filter_map(|(nom, valeur)| match valeur {
            Valeur::Texte(commande) if !commande.trim().is_empty() => Some((nom, commande)),
            _ => None,
        })
        .collect()
}

/// Valeur StartupApproved : premier octet impair = désactivé (02 ou 06 = activé, 03 ou 07 = désactivé).
///
/// Format non documenté par Microsoft, mais stable depuis Windows 8 et repris par les outils de diagnostic.
pub fn est_desactive(donnees: &Valeur) -> bool {
    matches!(donnees, Valeur::Octets(octets) if octets.first().is_some_and(|premier| premier & 1 == 1))
}

/// Noms (en minuscules) des programmes désactivés dans les Paramètres, pour une source.
fn desactives(racine: HKEY, sous_cle: &str) -> HashSet<String> {
    let Some(cle) = Cle::ouvrir(racine, &format!(r"{CLE_APPROUVES}\{sous_cle}"), KEY_WOW64_64KEY) else {
        return HashSet::new(); // clé absente : rien n'a été désactivé
    };
    cle.valeurs()
        .into_iter()
        .filter(|(_, donnees)| est_desactive(donnees))
        .map(|(nom, _)| nom.to_lowercase())
        .collect()
}

/// Programmes d'un dossier Démarrage : raccourcis résolus, `lire` pouvant échouer (accès refusé).
fn programmes_du_dossier(dossier: &Path, source: &str, coupes: &HashSet<String>,
                         lire: &dyn Fn(&Path) -> std::io::Result<Vec<u8>>) -> Vec<Programme> {
    let Ok(entrees) = fs::read_dir(dossier) else { return Vec::new() }; // illisible : les autres sources restent listées
    let mut contenu: Vec<_> = entrees.flatten().map(|entree| entree.path()).collect();
    contenu.sort_by_key(|chemin| chemin.to_string_lossy().to_lowercase());
    let mut programmes = Vec::new();
    for fichier in contenu {
        let nom = fichier.file_name().unwrap_or_default().to_string_lossy().into_owned();
        if !fichier.is_file() || nom.eq_ignore_ascii_case("desktop.ini") {
            continue;
        }
        let mut chemin = fichier.to_string_lossy().into_owned();
        let raccourci = fichier.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("lnk"));
        if raccourci {
            // Raccourci illisible (accès refusé) : on montre le raccourci lui-même.
            if let Some(cible) = lire(&fichier).ok().and_then(|donnees| cible_raccourci(&donnees))
                && !cible.is_empty()
            {
                chemin = cible;
            }
        }
        programmes.push(Programme {
            nom: fichier.file_stem().unwrap_or_default().to_string_lossy().into_owned(),
            editeur: editeur(&chemin),
            chemin,
            source: source.to_string(),
            actif: !coupes.contains(&nom.to_lowercase()),
        });
    }
    programmes
}

/// Liste les programmes au démarrage : nom, chemin, éditeur, source et s'il est actif.
pub fn lister_programmes() -> Vec<Programme> {
    // HKLM existe en deux vues sur Windows 64 bits (programmes 64 et 32 bits).
    // Dernier élément : la sous-clé de CLE_APPROUVES qui correspond à la source.
    let sources = [
        (HKEY_CURRENT_USER, 0, "Registre (utilisateur)", "Run"),
        (HKEY_LOCAL_MACHINE, KEY_WOW64_64KEY, "Registre (tous les utilisateurs)", "Run"),
        (HKEY_LOCAL_MACHINE, KEY_WOW64_32KEY, "Registre (tous les utilisateurs, 32 bits)", "Run32"),
    ];
    let mut programmes = Vec::new();
    for (racine, vue, source, sous_cle) in sources {
        let coupes = desactives(racine, sous_cle);
        for (nom, commande) in lire_run(racine, vue) {
            let chemin = extraire_chemin(&commande);
            programmes.push(Programme { editeur: editeur(&chemin), chemin, source: source.to_string(),
                                        actif: !coupes.contains(&nom.to_lowercase()), nom });
        }
    }
    let dossiers = [
        (r"%APPDATA%\Microsoft\Windows\Start Menu\Programs\Startup", "Dossier Démarrage (utilisateur)", HKEY_CURRENT_USER),
        (r"%PROGRAMDATA%\Microsoft\Windows\Start Menu\Programs\Startup", "Dossier Démarrage (tous les utilisateurs)",
         HKEY_LOCAL_MACHINE),
    ];
    for (dossier, source, racine) in dossiers {
        let coupes = desactives(racine, "StartupFolder"); // noms de fichiers, extension comprise
        let dossier = systeme::developper_variables(dossier);
        programmes.extend(programmes_du_dossier(Path::new(&dossier), source, &coupes, &|chemin| fs::read(chemin)));
    }
    programmes
}

fn depuis_liste(tous: Vec<Programme>) -> Demarrage {
    let total = tous.len();
    let programmes: Vec<Programme> = tous.into_iter().filter(|p| p.actif).collect();
    let (nb, nb_desactives) = (programmes.len(), total - programmes.len());
    let phrase = if nb <= 1 { format!("{nb} programme se lance") } else { format!("{nb} programmes se lancent") };
    let s = if nb_desactives > 1 { "s" } else { "" };
    let precision = if nb_desactives > 0 {
        format!(" ({nb_desactives} autre{s} désactivé{s} dans les Paramètres)")
    } else {
        String::new()
    };
    Demarrage { constats: vec![format!("{phrase} au démarrage de Windows{precision}.")], programmes, nb_desactives }
}

/// Point d'entrée du module : renvoie les programmes actifs et les constats.
///
/// Les programmes désactivés dans les Paramètres ne se lancent pas : ils ne comptent pas.
pub fn scan() -> Demarrage {
    depuis_liste(lister_programmes())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Construit un .lnk minimal (en-tête + LinkInfo) pointant vers `chemin`.
    fn faux_raccourci(chemin: &str, unicode: bool) -> Vec<u8> {
        let mut entete = Vec::new();
        entete.extend(0x4C_u32.to_le_bytes());
        entete.extend([0u8; 16]);
        entete.extend(0x02_u32.to_le_bytes());
        entete.resize(0x4C, 0);
        let mut corps = Vec::new();
        let mut mots = |valeurs: &[u32]| {
            for valeur in valeurs {
                corps.extend(valeur.to_le_bytes());
            }
        };
        let texte: Vec<u8> = if unicode {
            let mut texte: Vec<u8> = chemin.encode_utf16().flat_map(u16::to_le_bytes).collect();
            texte.extend([0, 0]);
            mots(&[0x24, 1, 0, 0, 0, 0, 0x24, 0x24 + texte.len() as u32 - 2]);
            texte
        } else {
            let mut texte = chemin.as_bytes().to_vec();
            texte.push(0);
            mots(&[0x1C, 1, 0, 0x1C, 0, 0x1C + texte.len() as u32 - 1]);
            texte
        };
        corps.extend(texte);
        entete.extend((4 + corps.len() as u32).to_le_bytes());
        entete.extend(corps);
        entete
    }

    #[test]
    fn chemin_entre_guillemets() {
        assert_eq!(extraire_chemin(r#""C:\Program Files\App\app.exe" --cache"#), r"C:\Program Files\App\app.exe");
    }

    #[test]
    fn chemin_avec_espaces_sans_guillemets() {
        assert_eq!(extraire_chemin(r"C:\Program Files\App\app.EXE /min"), r"C:\Program Files\App\app.EXE");
    }

    #[test]
    fn variable_d_environnement() {
        assert_eq!(extraire_chemin(r"%WINDIR%\app.exe -x"), systeme::developper_variables(r"%WINDIR%\app.exe"));
    }

    #[test]
    fn exe_dans_le_path() {
        assert!(Path::new(&extraire_chemin("rundll32.exe shell32.dll,Truc")).is_absolute());
    }

    #[test]
    fn raccourcis() {
        assert_eq!(cible_raccourci(&faux_raccourci(r"C:\App\app.exe", false)).unwrap(), r"C:\App\app.exe");
        assert_eq!(cible_raccourci(&faux_raccourci(r"C:\Éditions\app.exe", true)).unwrap(), r"C:\Éditions\app.exe");
        assert_eq!(cible_raccourci(b"pas un raccourci"), None);
    }

    #[test]
    fn editeurs() {
        assert_eq!(editeur(&systeme::developper_variables(r"%WINDIR%\explorer.exe")).unwrap(), "Microsoft Corporation");
        assert_eq!(editeur(r"C:\nexiste\pas.exe"), None);
    }

    #[test]
    fn scan_reel() {
        let resultat = scan();
        assert_eq!(resultat.constats.len(), 1);
        assert!(resultat.programmes.iter().all(|p| p.actif)); // seuls les programmes actifs sont gardés
    }

    #[test]
    fn desactives_ignores() {
        let programme = |nom: &str, actif| Programme { nom: nom.into(), chemin: String::new(), editeur: None,
                                                       source: String::new(), actif };
        let resultat = depuis_liste(vec![programme("Steam", true), programme("Epic", false), programme("Riot", false)]);
        assert_eq!(resultat.programmes.iter().map(|p| p.nom.as_str()).collect::<Vec<_>>(), ["Steam"]);
        assert_eq!(resultat.nb_desactives, 2);
        assert_eq!(resultat.constats, ["1 programme se lance au démarrage de Windows (2 autres désactivés dans les Paramètres)."]);
    }

    #[test]
    fn raccourci_illisible() {
        // Un raccourci illisible (accès refusé) ne fait pas échouer toute la partie Démarrage.
        let dossier = tempfile::tempdir().unwrap();
        let chemin = dossier.path().join("Outil.lnk");
        fs::write(&chemin, faux_raccourci(r"C:\Outil\outil.exe", true)).unwrap();
        let refus = |_: &Path| -> std::io::Result<Vec<u8>> { Err(std::io::Error::other("Accès refusé")) };
        let programmes = programmes_du_dossier(dossier.path(), "Dossier Démarrage", &HashSet::new(), &refus);
        assert_eq!(programmes.iter().map(|p| (p.nom.as_str(), p.chemin.clone())).collect::<Vec<_>>(),
                   [("Outil", chemin.to_string_lossy().into_owned())]);
    }

    #[test]
    fn valeurs_startup_approved() {
        let octets = |premier: u8| Valeur::Octets([&[premier], &[0u8; 11][..]].concat());
        assert!(!est_desactive(&octets(0x02))); // activé
        assert!(!est_desactive(&octets(0x06)));
        assert!(est_desactive(&octets(0x03))); // désactivé par l'utilisateur
        assert!(est_desactive(&octets(0x01)));
        assert!(!est_desactive(&Valeur::Octets(Vec::new()))); // valeur vide ou d'un autre type : on ne sait pas, actif
        assert!(!est_desactive(&Valeur::Nombre(1)));
    }
}
