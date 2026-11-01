//! Ce que tous les modules demandent à Windows : registre, chemins, disques, mémoire, processeur, batterie.
//!
//! Lecture seule, sauf `ouvrir` (comme un double-clic). Tout passe par les fonctions publiques et documentées de
//! Windows.

use std::ffi::{OsStr, OsString, c_void};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use windows_sys::Win32::Foundation::{ERROR_SUCCESS, FILETIME};
use windows_sys::Win32::Storage::FileSystem::{
    GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDriveStringsW, GetVolumeInformationW,
};
use windows_sys::Win32::System::Environment::ExpandEnvironmentStringsW;
use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows_sys::Win32::System::Registry::{
    HKEY, KEY_READ, REG_BINARY, REG_DWORD, REG_EXPAND_SZ, REG_QWORD, REG_SZ, RegCloseKey, RegEnumValueW,
    RegOpenKeyExW, RegQueryValueExW,
};
use windows_sys::Win32::System::SystemInformation::{GetTickCount64, GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes, GetSystemTimes};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

pub use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_WOW64_32KEY, KEY_WOW64_64KEY};

/// Texte terminé par un zéro, pour les fonctions de Windows.
pub fn large(texte: impl AsRef<OsStr>) -> Vec<u16> {
    texte.as_ref().encode_wide().chain(std::iter::once(0)).collect()
}

/// Texte d'un tampon de Windows, jusqu'au premier zéro.
pub fn depuis_large(tampon: &[u16]) -> String {
    let fin = tampon.iter().position(|&c| c == 0).unwrap_or(tampon.len());
    OsString::from_wide(&tampon[..fin]).to_string_lossy().into_owned()
}

/// Comme os.path.normcase de Windows : minuscules, et des `\` partout.
pub fn normcase(chemin: &str) -> String {
    chemin.replace('/', "\\").to_lowercase()
}

/// Dernière partie d'un chemin (ce qui suit le dernier `\` ou `/`).
pub fn nom_fichier(chemin: &str) -> &str {
    chemin.trim_end_matches(['\\', '/']).rsplit(['\\', '/']).next().unwrap_or("")
}

/// Le dossier qui contient `chemin`, comme os.path.dirname de Windows (« C:\ » reste « C:\ »).
pub fn dossier_parent(chemin: &str) -> &str {
    match chemin.rfind(['\\', '/']) {
        Some(position) => {
            let tete = chemin[..=position].trim_end_matches(['\\', '/']);
            if tete.ends_with(':') { &chemin[..=position] } else if tete.is_empty() { &chemin[..=position] } else { tete }
        }
        None => "",
    }
}

/// Assemble un dossier et un nom, comme os.path.join.
pub fn joindre(dossier: &str, nom: &str) -> String {
    if dossier.is_empty() || dossier.ends_with(['\\', '/']) {
        format!("{dossier}{nom}")
    } else {
        format!("{dossier}\\{nom}")
    }
}

pub fn variable(nom: &str) -> Option<String> {
    std::env::var_os(nom).map(|valeur| valeur.to_string_lossy().into_owned())
}

/// Dossier personnel (%USERPROFILE%).
pub fn maison() -> PathBuf {
    variable("USERPROFILE").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Users\Public"))
}

/// %LOCALAPPDATA%, où les navigateurs rangent leur cache.
pub fn dossier_local() -> PathBuf {
    variable("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(|| maison().join("AppData").join("Local"))
}

/// Disque où Windows est installé, en majuscules (« C: »).
pub fn lecteur_systeme() -> String {
    variable("SystemDrive").unwrap_or_else(|| "C:".into()).to_uppercase()
}

/// Remplace les variables d'environnement (%WINDIR%…) d'un texte.
pub fn developper_variables(texte: &str) -> String {
    let source = large(texte);
    let mut tampon = vec![0u16; 32768];
    let longueur = unsafe { ExpandEnvironmentStringsW(source.as_ptr(), tampon.as_mut_ptr(), tampon.len() as u32) };
    if longueur == 0 || longueur as usize > tampon.len() {
        return texte.to_string();
    }
    depuis_large(&tampon)
}

/// Où Windows trouverait ce programme (dossier courant, puis PATH), comme shutil.which.
pub fn chercher_programme(nom: &str) -> Option<String> {
    let extensions: Vec<String> = variable("PATHEXT")
        .unwrap_or_else(|| ".COM;.EXE;.BAT;.CMD".into())
        .split(';')
        .filter(|extension| !extension.is_empty())
        .map(str::to_lowercase)
        .collect();
    let minuscule = nom.to_lowercase();
    let essais: Vec<String> = if extensions.iter().any(|extension| minuscule.ends_with(extension.as_str())) {
        vec![nom.to_string()]
    } else {
        extensions.iter().map(|extension| format!("{nom}{extension}")).collect()
    };
    if nom.contains(['\\', '/']) {
        return essais.into_iter().find(|essai| Path::new(essai).is_file());
    }
    let courant = std::env::current_dir().ok().map(|dossier| dossier.to_string_lossy().into_owned());
    let chemins = variable("PATH").unwrap_or_default();
    for dossier in courant.iter().map(String::as_str).chain(chemins.split(';')).filter(|d| !d.is_empty()) {
        for essai in &essais {
            let chemin = joindre(dossier, essai);
            if Path::new(&chemin).is_file() {
                return Some(chemin);
            }
        }
    }
    None
}

/// Ouvre une page des Paramètres, un dossier ou un outil de Windows, comme un double-clic.
pub fn ouvrir(cible: &str) -> Result<(), String> {
    let verbe = large("open");
    let fichier = large(cible);
    let code = unsafe {
        ShellExecuteW(std::ptr::null_mut(), verbe.as_ptr(), fichier.as_ptr(), std::ptr::null(), std::ptr::null(),
                      SW_SHOWNORMAL)
    };
    if code as isize > 32 { Ok(()) } else { Err(format!("ShellExecuteW : code {}", code as isize)) }
}

// --- Registre ---

/// Valeur lue dans le registre (REG_SZ et REG_EXPAND_SZ sont du texte, non développé).
#[derive(Clone, Debug, PartialEq)]
pub enum Valeur {
    Texte(String),
    Nombre(u64),
    Octets(Vec<u8>),
    Autre,
}

impl Valeur {
    fn lire(genre: u32, donnees: &[u8]) -> Self {
        match genre {
            REG_SZ | REG_EXPAND_SZ => {
                let mots: Vec<u16> = donnees.chunks_exact(2).map(|m| u16::from_le_bytes([m[0], m[1]])).collect();
                Valeur::Texte(depuis_large(&mots))
            }
            REG_DWORD if donnees.len() >= 4 => {
                Valeur::Nombre(u32::from_le_bytes([donnees[0], donnees[1], donnees[2], donnees[3]]) as u64)
            }
            REG_QWORD if donnees.len() >= 8 => {
                let mut octets = [0u8; 8];
                octets.copy_from_slice(&donnees[..8]);
                Valeur::Nombre(u64::from_le_bytes(octets))
            }
            REG_BINARY => Valeur::Octets(donnees.to_vec()),
            _ => Valeur::Autre,
        }
    }

    pub fn texte(self) -> Option<String> {
        if let Valeur::Texte(texte) = self { Some(texte) } else { None }
    }

    pub fn nombre(self) -> Option<u64> {
        if let Valeur::Nombre(nombre) = self { Some(nombre) } else { None }
    }
}

/// Clé du registre ouverte en lecture seule, refermée à la fin.
pub struct Cle(HKEY);

// La clé n'est utilisée que par le thread qui l'a ouverte.
impl Cle {
    /// `vue` : KEY_WOW64_64KEY, KEY_WOW64_32KEY, ou 0. None : clé absente ou accès refusé.
    pub fn ouvrir(racine: HKEY, chemin: &str, vue: u32) -> Option<Cle> {
        let mut cle: HKEY = std::ptr::null_mut();
        let chemin = large(chemin);
        let code = unsafe { RegOpenKeyExW(racine, chemin.as_ptr(), 0, KEY_READ | vue, &mut cle) };
        (code == ERROR_SUCCESS).then_some(Cle(cle))
    }

    /// La valeur `nom`, ou None si elle n'existe pas.
    pub fn valeur(&self, nom: &str) -> Option<Valeur> {
        let nom = large(nom);
        let (mut genre, mut taille) = (0u32, 0u32);
        let requete = |donnees: *mut u8, genre: &mut u32, taille: &mut u32| unsafe {
            RegQueryValueExW(self.0, nom.as_ptr(), std::ptr::null(), genre, donnees, taille)
        };
        if requete(std::ptr::null_mut(), &mut genre, &mut taille) != ERROR_SUCCESS {
            return None;
        }
        let mut donnees = vec![0u8; taille as usize];
        if requete(donnees.as_mut_ptr(), &mut genre, &mut taille) != ERROR_SUCCESS {
            return None;
        }
        donnees.truncate(taille as usize);
        Some(Valeur::lire(genre, &donnees))
    }

    pub fn texte(&self, nom: &str) -> Option<String> {
        self.valeur(nom).and_then(Valeur::texte)
    }

    /// Toutes les valeurs de la clé : (nom, valeur).
    pub fn valeurs(&self) -> Vec<(String, Valeur)> {
        let mut valeurs = Vec::new();
        let mut numero = 0u32;
        loop {
            let mut nom = vec![0u16; 16384];
            let mut donnees = vec![0u8; 64 * 1024];
            let (mut taille_nom, mut genre, mut taille) = (nom.len() as u32, 0u32, donnees.len() as u32);
            let code = unsafe {
                RegEnumValueW(self.0, numero, nom.as_mut_ptr(), &mut taille_nom, std::ptr::null(), &mut genre,
                              donnees.as_mut_ptr(), &mut taille)
            };
            if code != ERROR_SUCCESS {
                return valeurs;
            }
            valeurs.push((depuis_large(&nom), Valeur::lire(genre, &donnees[..taille as usize])));
            numero += 1;
        }
    }
}

impl Drop for Cle {
    fn drop(&mut self) {
        unsafe { RegCloseKey(self.0) };
    }
}

// --- Disques ---

const DRIVE_UNKNOWN: u32 = 0;
const DRIVE_NO_ROOT_DIR: u32 = 1;
const DRIVE_REMOVABLE: u32 = 2;
const DRIVE_REMOTE: u32 = 4;
const DRIVE_CDROM: u32 = 5;
const DRIVE_RAMDISK: u32 = 6;

/// Racine de chaque disque du PC (« C:\ ») : ni lecteur réseau, ni disquette, ni CD, ni lecteur vide.
pub fn racines_disques() -> Vec<String> {
    let mut tampon = vec![0u16; 1024];
    let longueur = unsafe { GetLogicalDriveStringsW(tampon.len() as u32, tampon.as_mut_ptr()) } as usize;
    let mut racines = Vec::new();
    for lecteur in tampon[..longueur.min(tampon.len())].split(|&c| c == 0).filter(|l| !l.is_empty()) {
        let racine = depuis_large(lecteur);
        let large_racine = large(&racine);
        let genre = unsafe { GetDriveTypeW(large_racine.as_ptr()) };
        if matches!(genre, DRIVE_UNKNOWN | DRIVE_NO_ROOT_DIR | DRIVE_REMOTE | DRIVE_RAMDISK | DRIVE_CDROM)
            || (genre == DRIVE_REMOVABLE && racine == "A:\\")
        {
            continue;
        }
        let mut systeme_fichiers = [0u16; 64];
        let lu = unsafe {
            GetVolumeInformationW(large_racine.as_ptr(), std::ptr::null_mut(), 0, std::ptr::null_mut(),
                                  std::ptr::null_mut(), std::ptr::null_mut(), systeme_fichiers.as_mut_ptr(),
                                  systeme_fichiers.len() as u32)
        };
        if lu != 0 && systeme_fichiers[0] != 0 {
            racines.push(racine);
        }
    }
    racines
}

/// Espace d'un disque, en octets.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Espace {
    pub total: i64,
    pub utilise: i64,
    pub libre: i64,
}

impl Espace {
    /// Part utilisée, en %, à une décimale (comme l'indique psutil).
    pub fn pourcentage(&self) -> f64 {
        if self.total == 0 { 0.0 } else { arrondi_decimale(self.utilise as f64 * 100.0 / self.total as f64) }
    }
}

pub fn arrondi_decimale(valeur: f64) -> f64 {
    format!("{valeur:.1}").parse().unwrap_or(valeur)
}

pub fn espace_disque(racine: &str) -> std::io::Result<Espace> {
    let racine = large(racine);
    let (mut total, mut libre) = (0u64, 0u64);
    let lu = unsafe { GetDiskFreeSpaceExW(racine.as_ptr(), std::ptr::null_mut(), &mut total, &mut libre) };
    if lu == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(Espace { total: total as i64, utilise: total as i64 - libre as i64, libre: libre as i64 })
}

// --- Mémoire et processeur ---

/// Mémoire vive : (total, disponible), en octets.
pub fn memoire_vive() -> (i64, i64) {
    let mut etat: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    etat.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    unsafe { GlobalMemoryStatusEx(&mut etat) };
    (etat.ullTotalPhys as i64, etat.ullAvailPhys as i64)
}

fn secondes(temps: FILETIME) -> f64 {
    (((temps.dwHighDateTime as u64) << 32) | temps.dwLowDateTime as u64) as f64 / 1e7
}

/// Temps de processeur de tout le PC depuis l'allumage, en secondes : (total, inactif).
pub fn temps_systeme() -> (f64, f64) {
    let zero = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let (mut inactif, mut noyau, mut utilisateur) = (zero, zero, zero);
    unsafe { GetSystemTimes(&mut inactif, &mut noyau, &mut utilisateur) };
    (secondes(noyau) + secondes(utilisateur), secondes(inactif)) // le noyau compte déjà le temps inactif
}

/// Temps de processeur pris par l'application, en secondes.
pub fn temps_application() -> f64 {
    let zero = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let (mut creation, mut fin, mut noyau, mut utilisateur) = (zero, zero, zero, zero);
    unsafe { GetProcessTimes(GetCurrentProcess(), &mut creation, &mut fin, &mut noyau, &mut utilisateur) };
    secondes(noyau) + secondes(utilisateur)
}

/// Secondes depuis l'allumage (sans compter le démarrage rapide : seul « Redémarrer » remet à zéro).
pub fn secondes_depuis_allumage() -> f64 {
    unsafe { GetTickCount64() as f64 / 1000.0 }
}

// --- Batterie ---

/// Batterie vue par Windows : (niveau en %, branchée sur le secteur), None sur un PC sans batterie.
pub fn etat_batterie() -> Option<(f64, bool)> {
    let mut etat: SYSTEM_POWER_STATUS = unsafe { std::mem::zeroed() };
    if unsafe { GetSystemPowerStatus(&mut etat) } == 0 || etat.BatteryFlag & 128 != 0 {
        return None;
    }
    Some((etat.BatteryLifePercent as f64, etat.ACLineStatus == 1))
}

/// Pointeur nul de type quelconque, pour les paramètres facultatifs de Windows.
pub fn nul<T>() -> *mut T {
    std::ptr::null_mut()
}

pub type Pointeur = *mut c_void;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chemins_comme_python() {
        assert_eq!(nom_fichier(r"C:\Users\moi\Downloads"), "Downloads");
        assert_eq!(nom_fichier(r"C:\Users\moi\Downloads\"), "Downloads");
        assert_eq!(dossier_parent(r"C:\Users\moi"), r"C:\Users");
        assert_eq!(dossier_parent(r"C:\Users"), "C:\\");
        assert_eq!(dossier_parent("C:\\"), "C:\\");
        assert_eq!(joindre(r"C:\Users", "moi"), r"C:\Users\moi");
        assert_eq!(joindre("C:\\", "Users"), r"C:\Users");
        assert_eq!(normcase("C:/Users/MOI"), r"c:\users\moi");
    }

    #[test]
    fn registre_reel() {
        let cle = Cle::ouvrir(HKEY_LOCAL_MACHINE, r"SOFTWARE\Microsoft\Windows NT\CurrentVersion", KEY_WOW64_64KEY)
            .expect("clé de Windows");
        assert!(cle.texte("ProductName").is_some());
        assert!(!cle.valeurs().is_empty());
        assert!(cle.valeur("Cette valeur n'existe pas").is_none());
        assert!(Cle::ouvrir(HKEY_LOCAL_MACHINE, r"SOFTWARE\Cle\Qui\N\Existe\Pas", 0).is_none());
    }

    #[test]
    fn mesures_reelles() {
        let (total, disponible) = memoire_vive();
        assert!(total > 0 && disponible > 0 && disponible <= total);
        let (tout, inactif) = temps_systeme();
        assert!(tout > 0.0 && inactif <= tout);
        assert!(secondes_depuis_allumage() > 0.0);
        assert!(racines_disques().iter().any(|racine| racine.to_uppercase().starts_with(&lecteur_systeme())));
        assert!(developper_variables("%WINDIR%").to_lowercase().ends_with("windows"));
        assert!(chercher_programme("rundll32.exe").is_some_and(|chemin| Path::new(&chemin).is_absolute()));
    }
}
