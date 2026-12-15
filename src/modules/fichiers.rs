//! Module fichiers inutiles : taille de la Corbeille, des fichiers temporaires, du cache des navigateurs
//! et de l'ancienne version de Windows (Windows.old).
//!
//! Le scan est en lecture seule. Seules exceptions de toute l'application, uniquement sur clic :
//! `vider_corbeille`, lancée par le bouton « Vider la Corbeille » après la confirmation de Windows,
//! `supprimer`, lancée par un bouton « Supprimer » de l'onglet Stockage après confirmation, et
//! `vider_corbeille_sans_question`, lancée par « Faire de la place » (module menage) après sa confirmation.

use std::fs;
use std::path::{Path, PathBuf};

use windows_sys::Win32::UI::Shell::{
    FO_DELETE, FOF_NOCONFIRMATION, SHEmptyRecycleBinW, SHFILEOPSTRUCTW, SHFileOperationW, SHQUERYRBINFO,
    SHQueryRecycleBinW,
};

use crate::modules::disque::{taille_dossier, taille_lisible};
use crate::systeme;

/// Dossiers de cache sous %LOCALAPPDATA% (« * » : un dossier par profil). Ce que le navigateur
/// efface avec « Images et fichiers en cache », sans toucher aux mots de passe ni à l'historique.
const CACHES_NAVIGATEURS: [(&str, &[(&str, &str)]); 3] = [
    ("Chrome", &[(r"Google\Chrome\User Data", "Cache"), (r"Google\Chrome\User Data", "Code Cache")]),
    ("Edge", &[(r"Microsoft\Edge\User Data", "Cache"), (r"Microsoft\Edge\User Data", "Code Cache")]),
    ("Firefox", &[(r"Mozilla\Firefox\Profiles", "cache2")]),
];

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Fichiers {
    pub constats: Vec<String>,
    pub corbeille: i64,
    pub temporaires: i64,
    pub navigateurs: Vec<(String, i64)>,
    pub ancien_windows: i64,
    pub recuperable_systeme: i64,
}

/// Taille de la Corbeille en octets : celle du disque `racine` (ex. « C:\ »), ou de tous les disques.
pub fn corbeille(racine: Option<&str>) -> Result<i64, String> {
    let racine = racine.map(systeme::large);
    let mut info: SHQUERYRBINFO = unsafe { std::mem::zeroed() };
    info.cbSize = size_of::<SHQUERYRBINFO>() as u32;
    let erreur = unsafe {
        SHQueryRecycleBinW(racine.as_ref().map_or(std::ptr::null(), |r| r.as_ptr()), &mut info)
    };
    if erreur != 0 {
        return Err(format!("SHQueryRecycleBinW : erreur 0x{:08X}", erreur as u32));
    }
    Ok(info.i64Size)
}

/// Vide la Corbeille de tous les disques, après la demande de confirmation de Windows.
///
/// Aucun drapeau : Windows affiche sa confirmation, sa progression et son son habituels. Si
/// l'utilisateur refuse, rien n'est supprimé ; l'appelant le constate en remesurant la Corbeille.
/// `fenetre` : identifiant de la fenêtre parente, pour que la confirmation s'affiche par-dessus.
pub fn vider_corbeille(fenetre: isize) {
    unsafe { SHEmptyRecycleBinW(fenetre as _, std::ptr::null(), 0) };
}

/// Supprime définitivement un fichier ou un dossier, sans passer par la Corbeille.
///
/// Windows montre sa progression et ses erreurs (fichier ouvert dans un programme…). L'appelant vérifie
/// ensuite ce qui a vraiment disparu. `fenetre` : identifiant de la fenêtre parente, pour que Windows
/// s'affiche par-dessus.
pub fn supprimer(chemin: &str, fenetre: isize) -> Result<(), String> {
    // Un seul élément, désigné en entier : pas de chemin relatif, pas de joker, pas la racine d'un disque.
    if !Path::new(chemin).is_absolute() || chemin.contains(['*', '?']) || systeme::dossier_parent(chemin) == chemin {
        return Err(format!("Chemin refusé : {chemin:?}"));
    }
    let mut liste = systeme::large(chemin); // liste de chemins terminée par deux zéros
    liste.push(0);
    let mut operation: SHFILEOPSTRUCTW = unsafe { std::mem::zeroed() };
    operation.hwnd = fenetre as _;
    operation.wFunc = FO_DELETE;
    operation.pFrom = liste.as_ptr();
    operation.fFlags = FOF_NOCONFIRMATION as u16;
    unsafe { SHFileOperationW(&mut operation) };
    Ok(())
}

/// Vide la Corbeille de tous les disques sans rien demander ni montrer : ni confirmation, ni progression, ni son.
///
/// Pour « Faire de la place » (module menage), dont la confirmation a déjà listé la Corbeille. L'appelant
/// constate ce qui est parti en remesurant la Corbeille.
#[cfg(not(test))]
pub fn vider_corbeille_sans_question() {
    use windows_sys::Win32::UI::Shell::{SHERB_NOCONFIRMATION, SHERB_NOPROGRESSUI, SHERB_NOSOUND};
    let drapeaux = SHERB_NOCONFIRMATION | SHERB_NOPROGRESSUI | SHERB_NOSOUND;
    unsafe { SHEmptyRecycleBinW(std::ptr::null_mut(), std::ptr::null(), drapeaux) };
}

/// Aucun test ne vide la vraie Corbeille.
#[cfg(test)]
pub fn vider_corbeille_sans_question() {
    panic!("un test a tenté de vider la vraie Corbeille")
}

/// Dossiers « parent\*\nom » qui existent, un par profil de navigateur.
fn dossiers_profil(parent: &Path, nom: &str) -> Vec<PathBuf> {
    let Ok(entrees) = fs::read_dir(parent) else { return Vec::new() };
    entrees.flatten().map(|profil| profil.path().join(nom)).filter(|dossier| dossier.is_dir()).collect()
}

/// Les dossiers de cache des navigateurs présents, un par profil : ce que « Faire de la place » (module menage) vide.
pub fn dossiers_caches_navigateurs(local: &Path) -> Vec<PathBuf> {
    CACHES_NAVIGATEURS.iter()
        .flat_map(|(_, motifs)| motifs.iter())
        .flat_map(|(parent, nom)| dossiers_profil(&local.join(parent), nom))
        .collect()
}

/// Taille du cache de chaque navigateur présent (tous profils confondus), en octets.
pub fn caches_navigateurs(local: &Path) -> Vec<(String, i64)> {
    let mut tailles = Vec::new();
    for (navigateur, motifs) in CACHES_NAVIGATEURS {
        let dossiers: Vec<PathBuf> = motifs
            .iter()
            .flat_map(|(parent, nom)| dossiers_profil(&local.join(parent), nom))
            .collect();
        if !dossiers.is_empty() {
            let total = dossiers.iter().map(|d| taille_dossier(&d.to_string_lossy())).sum();
            tailles.push((navigateur.to_string(), total));
        }
    }
    tailles
}

/// Le dossier des fichiers temporaires de Windows, comme tempfile.gettempdir.
pub fn dossier_temporaire() -> String {
    std::env::temp_dir().to_string_lossy().trim_end_matches('\\').to_string()
}

/// Résultat à partir des mesures : tailles `taille_temporaires`, `navigateurs`, `ancien_windows`.
fn resultat(taille_corbeille: i64, corbeille_systeme: i64, taille_temporaires: i64, navigateurs: Vec<(String, i64)>,
            ancien_windows: i64) -> Fichiers {
    let lecteur = systeme::lecteur_systeme();
    // Ce qui libérerait de la place sur le disque de Windows, le seul qui compte dans le score.
    let mut sur_systeme = corbeille_systeme + ancien_windows;
    if dossier_temporaire().to_uppercase().starts_with(&lecteur) {
        sur_systeme += taille_temporaires;
    }
    if systeme::dossier_local().to_string_lossy().to_uppercase().starts_with(&lecteur) {
        sur_systeme += navigateurs.iter().map(|(_, taille)| taille).sum::<i64>();
    }
    let mut constats = vec![
        if taille_corbeille != 0 { format!("Corbeille : {}.", taille_lisible(taille_corbeille)) }
        else { "La Corbeille est vide.".to_string() },
        format!("Fichiers temporaires : {}.", taille_lisible(taille_temporaires)),
    ];
    if !navigateurs.is_empty() {
        let detail: Vec<String> =
            navigateurs.iter().map(|(nom, taille)| format!("{nom} {}", taille_lisible(*taille))).collect();
        let total: i64 = navigateurs.iter().map(|(_, taille)| taille).sum();
        constats.push(format!("Cache des navigateurs : {} ({}).", taille_lisible(total), detail.join(", ")));
    }
    if ancien_windows != 0 {
        constats.push(format!("Ancienne version de Windows (Windows.old) : environ {}.", taille_lisible(ancien_windows)));
    }
    Fichiers { constats, corbeille: taille_corbeille, temporaires: taille_temporaires, navigateurs, ancien_windows,
               recuperable_systeme: sur_systeme }
}

/// Point d'entrée du module (hors score) : renvoie les tailles et les constats.
///
/// `precedent` : résultat d'une analyse précédente, pour ne remesurer que la Corbeille (après l'avoir
/// vidée) : parcourir les fichiers temporaires, les caches et Windows.old peut prendre plusieurs secondes.
pub fn scan(precedent: Option<&Fichiers>) -> Result<Fichiers, String> {
    let lecteur = systeme::lecteur_systeme();
    let (temporaires, navigateurs, ancien_windows) = match precedent {
        Some(p) => (p.temporaires, p.navigateurs.clone(), p.ancien_windows),
        None => (
            taille_dossier(&dossier_temporaire()),
            caches_navigateurs(&systeme::dossier_local()),
            // Gardée après une grosse mise à jour de Windows ; 0 si le dossier n'existe pas. Les fichiers à plusieurs
            // liens (WinSxS) comptent une fois par lien, d'où « environ ».
            taille_dossier(&format!("{lecteur}\\Windows.old")),
        ),
    };
    let systeme_corbeille = corbeille(Some(&format!("{lecteur}\\")))?;
    Ok(resultat(corbeille(None)?, systeme_corbeille, temporaires, navigateurs, ancien_windows))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corbeille_reelle() {
        let toutes = corbeille(None).unwrap();
        let systeme_seul = corbeille(Some(&format!("{}\\", systeme::lecteur_systeme()))).unwrap();
        assert!(0 <= systeme_seul && systeme_seul <= toutes);
    }

    #[test]
    fn scan_sans_remesurer() {
        let precedent = Fichiers { temporaires: 1234, navigateurs: vec![("Edge".into(), 2048)], ancien_windows: 4096,
                                   ..Default::default() };
        let lu = scan(Some(&precedent)).unwrap();
        assert_eq!((lu.temporaires, lu.ancien_windows), (1234, 4096));
        assert_eq!(lu.navigateurs, [("Edge".to_string(), 2048)]);
        assert_eq!(&lu.constats[1..], ["Fichiers temporaires : 1,2 Ko.", "Cache des navigateurs : 2,0 Ko (Edge 2,0 Ko).",
                                       "Ancienne version de Windows (Windows.old) : environ 4,0 Ko."]);
    }

    #[test]
    fn ancien_windows_compte_dans_la_place_recuperable() {
        let go = 1024_i64.pow(3);
        let lu = resultat(0, 0, 0, Vec::new(), 20 * go);
        assert!(lu.recuperable_systeme >= 20 * go);
        assert!(lu.constats.contains(&"Ancienne version de Windows (Windows.old) : environ 20,0 Go.".to_string()));
    }

    #[test]
    fn caches_des_navigateurs() {
        let local = tempfile::tempdir().unwrap();
        for (dossier, octets) in [(r"Google\Chrome\User Data\Default\Cache\Cache_Data", 1000),
                                  (r"Google\Chrome\User Data\Profile 1\Code Cache\js", 500),
                                  (r"Mozilla\Firefox\Profiles\abc.default\cache2\entries", 300),
                                  (r"Google\Chrome\User Data\Default\Bookmarks", 0)] { // pas un cache : ignoré
            let chemin = local.path().join(dossier);
            fs::create_dir_all(&chemin).unwrap();
            fs::write(chemin.join("f"), vec![b'x'; octets]).unwrap();
        }
        // Edge absent : pas listé.
        assert_eq!(caches_navigateurs(local.path()), [("Chrome".to_string(), 1500), ("Firefox".to_string(), 300)]);
    }

    #[test]
    fn suppression_definitive() {
        // Pour de vrai, dans un dossier temporaire : un fichier, puis un dossier et son contenu.
        let temporaire = tempfile::tempdir().unwrap();
        let fichier = temporaire.path().join("a supprimer.txt");
        fs::write(&fichier, "x").unwrap();
        let dossier = temporaire.path().join("dossier à supprimer");
        fs::create_dir_all(dossier.join("sous")).unwrap();
        fs::write(dossier.join("sous").join("b.txt"), "y").unwrap();
        let temoin = temporaire.path().join("temoin.txt");
        fs::write(&temoin, "z").unwrap();
        supprimer(&fichier.to_string_lossy(), 0).unwrap();
        supprimer(&dossier.to_string_lossy(), 0).unwrap();
        assert!(!fichier.exists() && !dossier.exists());
        assert!(temoin.exists()); // rien d'autre ne part
    }

    #[test]
    fn chemins_refuses() {
        for chemin in ["relatif.txt", r"C:\dossier\*", r"C:\dossier\fichier?.txt", "C:\\"] {
            assert!(supprimer(chemin, 0).is_err(), "{chemin}");
        }
    }

    #[test]
    fn nombre_de_constats() {
        assert_eq!(resultat(0, 0, 0, Vec::new(), 0).constats.len(), 2);
        assert_eq!(resultat(5, 5, 0, vec![("Edge".into(), 1)], 7).constats.len(), 4);
    }
}
