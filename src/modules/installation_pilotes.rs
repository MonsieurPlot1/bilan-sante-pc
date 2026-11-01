//! Installation des pilotes, seulement sur clic et après confirmation (bouton « Mettre à jour les pilotes »).
//!
//! 1. Le pilote NVIDIA, s'il y en a un plus récent, est téléchargé depuis le site de NVIDIA (dans le dossier de
//!    l'application, %LOCALAPPDATA%\BilanSantePC\pilotes).
//! 2. PowerShell est lancé en administrateur (Windows demande l'autorisation) : il installe les pilotes choisis de
//!    Windows Update, puis le pilote NVIDIA, après avoir vérifié qu'il est bien signé par NVIDIA. Il note où il en est
//!    dans un fichier que l'application lit, puis son résultat.
//!
//! Rien d'autre n'est installé ni modifié. Aucun point de restauration n'est créé (à la demande de l'utilisateur).

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::Engine;
use chrono::Local;
use serde_json::Value;
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, WAIT_TIMEOUT};
use windows_sys::Win32::System::Threading::WaitForSingleObject;
use windows_sys::Win32::UI::Shell::{SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;

use crate::journal;
use crate::modules::mise_a_jour::LectureSurveillee;
use crate::modules::pilotes::{self, Derniere, MiseAJour, Nvidia};
use crate::systeme;

const TAILLE_MAX: i64 = 3 * 1024 * 1024 * 1024; // au-delà, ce n'est pas un pilote graphique
const BLOC: usize = 1024 * 1024;
const DELAI: u64 = 10; // secondes sans réponse avant d'abandonner
const ERREUR_ANNULEE: u32 = 1223; // ERROR_CANCELLED : autorisation refusée

/// Exécuté en administrateur. $ids, $paquet et $etat sont ajoutés au début (voir `script`).
const SCRIPT_INSTALLATION: &str = r#"
$resultat = @{ fini = $false; etape = ''; windows_update = $null; nvidia = $null }
function Ecrire { $resultat | ConvertTo-Json -Depth 4 -Compress | Set-Content -LiteralPath $etat -Encoding UTF8 }
if ($ids.Count -gt 0) {
  try {
    $resultat.etape = 'windows_update'; Ecrire
    $session = New-Object -ComObject Microsoft.Update.Session
    $session.ClientApplicationID = 'Bilan sante PC'
    $choisies = New-Object -ComObject Microsoft.Update.UpdateColl
    foreach ($maj in $session.CreateUpdateSearcher().Search("IsInstalled=0 and Type='Driver'").Updates) {
      if ($ids -contains $maj.Identity.UpdateID) {
        if (-not $maj.EulaAccepted) { $maj.AcceptEula() }
        [void]$choisies.Add($maj)
      }
    }
    $wu = @{ installees = 0; redemarrage = $false }
    if ($choisies.Count -gt 0) {
      $telechargement = $session.CreateUpdateDownloader(); $telechargement.Updates = $choisies
      [void]$telechargement.Download()
      $installation = $session.CreateUpdateInstaller(); $installation.Updates = $choisies
      $fin = $installation.Install()
      for ($i = 0; $i -lt $choisies.Count; $i++) {
        if ($fin.GetUpdateResult($i).ResultCode -in 2, 3) { $wu.installees++ }
      }
      $wu.redemarrage = [bool]$fin.RebootRequired
    }
    $resultat.windows_update = $wu
  } catch { $resultat.windows_update = @{ erreur = $_.Exception.Message } }
}
if ($paquet) {
  try {
    $resultat.etape = 'nvidia'; Ecrire
    # Copie dans un dossier de Windows, que seul un administrateur peut modifier, puis vérification de la signature.
    $dossier = Join-Path $env:windir ('Temp\BilanSantePC-' + [guid]::NewGuid())
    New-Item -ItemType Directory -Path $dossier | Out-Null
    $copie = Join-Path $dossier (Split-Path $paquet -Leaf)
    Copy-Item -LiteralPath $paquet -Destination $copie
    $signature = Get-AuthenticodeSignature -LiteralPath $copie
    if ($signature.Status -ne 'Valid' -or $signature.SignerCertificate.Subject -notmatch 'O=NVIDIA Corporation') {
      $resultat.nvidia = @{ erreur = 'Le fichier téléchargé n''est pas signé par NVIDIA' }
    } else {
      $processus = Start-Process -FilePath $copie -ArgumentList '-s', '-noreboot' -PassThru
      $processus.WaitForExit()
      $resultat.nvidia = @{ code = $processus.ExitCode }
    }
    Remove-Item -LiteralPath $dossier -Recurse -Force -ErrorAction SilentlyContinue
  } catch { $resultat.nvidia = @{ erreur = $_.Exception.Message } }
}
$resultat.fini = $true; $resultat.etape = ''; Ecrire
"#;

/// Ce qui a empêché de lancer l'installation.
#[derive(Debug, PartialEq)]
pub enum Refus {
    /// L'utilisateur a refusé l'autorisation administrateur.
    Annulee,
    Erreur(String),
}

pub fn dossier(base: &Path) -> PathBuf {
    base.join("pilotes")
}

fn fichier_etat(base: &Path) -> PathBuf {
    dossier(base).join("etat.json")
}

/// Une réponse HTTP : la taille annoncée et le contenu.
pub type Reponse = (i64, Box<dyn Read + Send>);

// --- Téléchargement du pilote NVIDIA ---

#[cfg(not(test))]
pub fn ouvrir_nvidia(url: &str) -> Result<Reponse, String> {
    let reponse = crate::modules::mise_a_jour::agent_avec(Duration::from_secs(DELAI), None).get(url)
        .header("User-Agent", pilotes::entete_agent()).call().map_err(|e| e.to_string())?;
    if reponse.status() != 200 {
        return Err(format!("réponse de NVIDIA : {}", reponse.status()));
    }
    let taille = reponse.headers().get("Content-Length").and_then(|v| v.to_str().ok()).and_then(|v| v.parse().ok()).unwrap_or(0);
    Ok((taille, Box::new(reponse.into_body().into_reader())))
}

/// Aucun test n'utilise le réseau.
#[cfg(test)]
pub fn ouvrir_nvidia(_url: &str) -> Result<Reponse, String> {
    panic!("un test a tenté d'utiliser le réseau")
}

/// Télécharge le pilote NVIDIA `derniere` dans `base`\pilotes ; None si `arret()` devient vrai.
///
/// Déjà là en entier (une installation refusée puis relancée) : il n'est pas téléchargé une deuxième fois. Les autres
/// fichiers du dossier (anciennes versions) sont effacés.
pub fn telecharger_nvidia(derniere: &Derniere, base: &Path, ouvrir: &dyn Fn(&str) -> Result<Reponse, String>,
                          progression: &mut dyn FnMut(f64), arret: &dyn Fn() -> bool) -> Result<Option<PathBuf>, String> {
    if !pilotes::origine_nvidia(&derniere.url) {
        return Err(format!("Adresse inattendue : {}", derniere.url));
    }
    let dossier_ = dossier(base);
    let chemin = dossier_.join(systeme::nom_fichier(&derniere.url));
    fs::create_dir_all(&dossier_).map_err(|e| e.to_string())?;
    for ancien in fs::read_dir(&dossier_).map_err(|e| e.to_string())?.flatten() {
        let ancien = ancien.path();
        if ancien.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("exe")) && ancien != chemin {
            let _ = fs::remove_file(ancien);
        }
    }
    let (taille, source) = ouvrir(&derniere.url)?;
    if !(0 < taille && taille <= TAILLE_MAX) {
        return Err(format!("Taille inattendue : {taille} octets"));
    }
    if fs::metadata(&chemin).is_ok_and(|infos| infos.is_file() && infos.len() as i64 == taille) {
        progression(1.0);
        return Ok(Some(chemin));
    }
    let lecture = LectureSurveillee::nouvelle(source, BLOC, Duration::from_secs(DELAI));
    let mut sortie = fs::File::create(&chemin).map_err(|e| e.to_string())?;
    let mut recus = 0i64;
    let mut arrete = false;
    loop {
        let bloc = match lecture.suivant() {
            Ok(Some(bloc)) => bloc,
            Ok(None) => break,
            Err(erreur) => {
                drop(sortie);
                let _ = fs::remove_file(&chemin);
                return Err(erreur.to_string());
            }
        };
        if arret() {
            arrete = true;
            break;
        }
        recus += bloc.len() as i64;
        sortie.write_all(&bloc).map_err(|e| e.to_string())?;
        progression((recus as f64 / taille as f64).min(1.0));
    }
    drop(sortie);
    if arrete || recus != taille {
        let _ = fs::remove_file(&chemin);
        if arrete {
            return Ok(None);
        }
        return Err(format!("Téléchargement incomplet : {recus} octets sur {taille}"));
    }
    Ok(Some(chemin))
}

// --- Installation, en administrateur ---

fn texte_powershell(texte: &str) -> String {
    format!("'{}'", texte.replace('\'', "''"))
}

/// Vrai pour un identifiant de Windows Update : xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx (chiffres hexadécimaux).
fn identifiant_valide(identifiant: &str) -> bool {
    let groupes: Vec<&str> = identifiant.split('-').collect();
    groupes.len() == 5 && groupes.iter().zip([8, 4, 4, 4, 12]).all(|(groupe, longueur)| {
        groupe.len() == longueur && groupe.bytes().all(|o| o.is_ascii_hexdigit())
    })
}

/// Le script d'installation, avec ses paramètres : pilotes de Windows Update (identifiants vérifiés), pilote
/// NVIDIA téléchargé, fichier où noter l'avancement.
pub fn script(ids: &[String], paquet: Option<&Path>, etat: &Path) -> Result<String, String> {
    if !ids.iter().all(|identifiant| identifiant_valide(identifiant)) {
        return Err(format!("Identifiant de Windows Update invalide : {ids:?}"));
    }
    let liste: Vec<String> = ids.iter().map(|identifiant| texte_powershell(identifiant)).collect();
    let paquet = paquet.map_or(String::new(), |chemin| chemin.to_string_lossy().into_owned());
    Ok(format!("$ids = @({})\n$paquet = {}\n$etat = {}\n{SCRIPT_INSTALLATION}", liste.join(", "), texte_powershell(&paquet),
               texte_powershell(&etat.to_string_lossy())))
}

/// Lance `fichier` en administrateur (Windows demande l'autorisation, devant `fenetre`, sinon la demande peut
/// rester cachée dans la barre des tâches) ; renvoie le handle de son processus.
#[cfg(not(test))]
fn lancer_en_administrateur(fichier: &str, parametres: &str, fenetre: isize) -> Result<isize, Refus> {
    let (verbe, fichier, parametres) = (systeme::large("runas"), systeme::large(fichier), systeme::large(parametres));
    let mut execution: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    execution.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
    execution.fMask = SEE_MASK_NOCLOSEPROCESS;
    execution.hwnd = fenetre as _;
    execution.lpVerb = verbe.as_ptr();
    execution.lpFile = fichier.as_ptr();
    execution.lpParameters = parametres.as_ptr();
    execution.nShow = SW_HIDE;
    if unsafe { ShellExecuteExW(&mut execution) } == 0 {
        let erreur = unsafe { GetLastError() };
        return Err(if erreur == ERREUR_ANNULEE { Refus::Annulee } else { Refus::Erreur(format!("ShellExecuteExW : erreur {erreur}")) });
    }
    Ok(execution.hProcess as isize)
}

/// Aucun test n'installe rien.
#[cfg(test)]
fn lancer_en_administrateur(_fichier: &str, _parametres: &str, _fenetre: isize) -> Result<isize, Refus> {
    let _ = (SEE_MASK_NOCLOSEPROCESS, size_of::<SHELLEXECUTEINFOW>(), SW_HIDE, ShellExecuteExW as *const (), GetLastError as *const (), ERREUR_ANNULEE);
    panic!("un test a tenté d'installer des pilotes")
}

fn parametres_powershell(code: &str) -> String {
    let octets: Vec<u8> = code.encode_utf16().flat_map(u16::to_le_bytes).collect();
    format!("-NoProfile -NonInteractive -ExecutionPolicy Bypass -WindowStyle Hidden -EncodedCommand {}",
            base64::engine::general_purpose::STANDARD.encode(octets))
}

/// Lance l'installation en administrateur ; renvoie le handle du processus (voir `termine`).
pub fn lancer(ids: &[String], paquet: Option<&Path>, fenetre: isize, base: &Path) -> Result<isize, Refus> {
    preparer_lancement(ids, paquet, base, |parametres| lancer_en_administrateur("powershell.exe", parametres, fenetre))
}

fn preparer_lancement(ids: &[String], paquet: Option<&Path>, base: &Path, lancement: impl FnOnce(&str) -> Result<isize, Refus>)
                      -> Result<isize, Refus> {
    fs::create_dir_all(dossier(base)).map_err(|e| Refus::Erreur(e.to_string()))?;
    let _ = fs::remove_file(fichier_etat(base));
    let code = script(ids, paquet, &fichier_etat(base)).map_err(Refus::Erreur)?;
    lancement(&parametres_powershell(&code))
}

/// Vrai quand l'installation est finie (le handle est alors fermé).
pub fn termine(processus: isize) -> bool {
    let poignee = processus as windows_sys::Win32::Foundation::HANDLE;
    if unsafe { WaitForSingleObject(poignee, 0) } == WAIT_TIMEOUT {
        return false;
    }
    unsafe { CloseHandle(poignee) };
    true
}

/// Où en est l'installation (étape en cours, puis résultat) ; Null si rien n'est encore noté.
pub fn lire_etat(base: &Path) -> Value {
    fs::read(fichier_etat(base)).ok()
        .and_then(|octets| serde_json::from_slice(octets.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&octets)).ok())
        .unwrap_or(Value::Null)
}

// --- Résultat ---

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Bilan {
    pub installes: Vec<String>,
    pub echecs: Vec<String>,
    pub redemarrage: bool,
}

/// Ce qui a été installé, d'après l'état final et la version NVIDIA relue dans le registre (`relue`).
pub fn bilan(etat: &Value, mises_a_jour: &[MiseAJour], nvidia: Option<&Nvidia>, relue: &dyn Fn(&str) -> Option<String>) -> Bilan {
    let mut resultat = Bilan::default();
    if !mises_a_jour.is_empty() {
        let windows = etat.get("windows_update").filter(|w| !w.is_null());
        let erreur = match windows {
            None => Some("aucun résultat".to_string()),
            Some(w) => w.get("erreur").filter(|e| !e.is_null() && e.as_str() != Some("")).map(|e| e.to_string()),
        };
        if let Some(erreur) = erreur {
            journal::erreur("modules.installation_pilotes", &format!("Pilotes de Windows Update non installés : {erreur}"));
            resultat.echecs.push("Les pilotes de Windows Update n'ont pas pu être installés.".to_string());
        } else {
            let w = windows.expect("vérifié");
            let nombre = w.get("installees").and_then(Value::as_i64).unwrap_or(0);
            if nombre > 0 {
                resultat.installes.push(format!("{nombre} pilote{} de Windows Update", if nombre > 1 { "s" } else { "" }));
            }
            let restants = mises_a_jour.len() as i64 - nombre;
            if restants > 0 {
                resultat.echecs.push(format!("{restants} pilote{} de Windows Update {}", if restants > 1 { "s" } else { "" },
                                             if restants > 1 { "n'ont pas pu être installés." } else { "n'a pas pu être installé." }));
            }
            resultat.redemarrage = w.get("redemarrage").and_then(Value::as_bool).unwrap_or(false);
        }
    }
    if pilotes::nvidia_a_installer(nvidia) {
        let carte = nvidia.expect("vérifié");
        let attendue = &carte.derniere.as_ref().expect("vérifié").version;
        let lu = etat.get("nvidia").filter(|n| !n.is_null());
        let relue = relue(&carte.carte);
        let code = lu.and_then(|n| n.get("code")).and_then(Value::as_i64);
        let en_erreur = lu.is_none_or(|n| n.get("erreur").is_some_and(|e| !e.is_null() && e.as_str() != Some("")));
        if relue.as_ref() == Some(attendue) {
            resultat.installes.push(format!("pilote NVIDIA {attendue}"));
        } else if en_erreur || !matches!(code, Some(0 | 1)) {
            journal::erreur("modules.installation_pilotes", &format!("Pilote NVIDIA non installé : {lu:?} (version relue : {relue:?})"));
            resultat.echecs.push("Le pilote NVIDIA n'a pas pu être installé.".to_string());
        } else {
            // Installé, mais Windows ne l'utilisera qu'après un redémarrage.
            resultat.installes.push(format!("pilote NVIDIA {attendue}"));
            resultat.redemarrage = true;
        }
    }
    resultat
}

/// Version NVIDIA du pilote de la carte `carte`, relue dans le registre.
pub fn version_nvidia_installee(carte: &str) -> Option<String> {
    pilotes::pilotes_installes(Local::now().date_naive()).iter().find(|pilote| pilote.nom == carte)
        .and_then(|pilote| pilotes::version_nvidia(&pilote.version))
}

/// Efface le pilote téléchargé et le fichier d'état, une fois l'installation finie.
pub fn nettoyer(base: &Path) {
    let _ = fs::remove_dir_all(dossier(base));
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use chrono::NaiveDate;
    use serde_json::json;

    use super::*;

    const URL: &str = "https://fr.download.nvidia.com/Windows/621.01/621.01-notebook-win10-win11-64bit-international-dch-whql.exe";
    const ID_GARMIN: &str = "2fba6339-e495-4335-8575-5e211ed4522b";

    fn derniere(url: &str) -> Derniere {
        Derniere { version: "621.01".into(), date: NaiveDate::from_ymd_opt(2026, 10, 21), url: url.into(), taille: 10 }
    }

    fn nvidia() -> Nvidia {
        Nvidia { carte: "NVIDIA GeForce RTX 3060 Laptop GPU".into(), installee: Some("617.14".into()), derniere: Some(derniere(URL)) }
    }

    fn garmin() -> Vec<MiseAJour> {
        vec![MiseAJour { id: ID_GARMIN.into(), nom: "Garmin USB GPS".into(), ..Default::default() }]
    }

    fn hasard(taille: usize) -> Vec<u8> {
        (0..taille).map(|i| (i.wrapping_mul(2654435761) >> 9) as u8).collect()
    }

    fn servir(contenu: Vec<u8>, taille: Option<i64>) -> impl Fn(&str) -> Result<Reponse, String> {
        move |_url| Ok((taille.unwrap_or(contenu.len() as i64), Box::new(Cursor::new(contenu.clone())) as Box<dyn Read + Send>))
    }

    #[test]
    fn telechargement() {
        let base = tempfile::tempdir().unwrap();
        let donnees = hasard(3 * 1024 * 1024 + 5);
        fs::create_dir_all(dossier(base.path())).unwrap();
        let ancien = dossier(base.path()).join("560.94-ancien.exe");
        fs::write(&ancien, b"vieux").unwrap();
        let mut parts = Vec::new();
        let chemin = telecharger_nvidia(&derniere(URL), base.path(), &servir(donnees.clone(), None), &mut |part| parts.push(part), &|| false).unwrap().unwrap();
        assert_eq!(chemin.file_name().unwrap(), "621.01-notebook-win10-win11-64bit-international-dch-whql.exe");
        assert_eq!(fs::read(&chemin).unwrap(), donnees);
        assert_eq!(*parts.last().unwrap(), 1.0);
        assert!(parts.windows(2).all(|paire| paire[0] <= paire[1]));
        assert!(!ancien.exists()); // une ancienne version téléchargée ne reste pas
    }

    #[test]
    fn deja_telecharge() {
        // Installation refusée puis relancée : le fichier complet n'est pas téléchargé une deuxième fois.
        let base = tempfile::tempdir().unwrap();
        let donnees = hasard(1000);
        let chemin = dossier(base.path()).join(systeme::nom_fichier(URL));
        fs::create_dir_all(chemin.parent().unwrap()).unwrap();
        fs::write(&chemin, &donnees).unwrap();
        assert_eq!(telecharger_nvidia(&derniere(URL), base.path(), &servir(Vec::new(), Some(1000)), &mut |_| {}, &|| false).unwrap(), Some(chemin.clone()));
        assert_eq!(fs::read(chemin).unwrap(), donnees);
    }

    #[test]
    fn telechargement_arrete() {
        let base = tempfile::tempdir().unwrap();
        assert_eq!(telecharger_nvidia(&derniere(URL), base.path(), &servir(hasard(3 * 1024 * 1024), None), &mut |_| {}, &|| true).unwrap(), None);
        assert_eq!(fs::read_dir(dossier(base.path())).unwrap().count(), 0); // rien de laissé à moitié
    }

    #[test]
    fn fichier_inattendu_refuse() {
        for (contenu, taille) in [(vec![b'x'; 10], 20), (Vec::new(), 0), (vec![b'x'], 4 * 1024 * 1024 * 1024)] {
            let base = tempfile::tempdir().unwrap();
            assert!(telecharger_nvidia(&derniere(URL), base.path(), &servir(contenu, Some(taille)), &mut |_| {}, &|| false).is_err());
            assert_eq!(fs::read_dir(dossier(base.path())).unwrap().count(), 0);
        }
    }

    #[test]
    fn seulement_depuis_nvidia() {
        let base = tempfile::tempdir().unwrap();
        let interdit = |_: &str| -> Result<Reponse, String> { panic!("téléchargement depuis une autre adresse") };
        assert!(telecharger_nvidia(&derniere("https://exemple.com/Windows/621.01/pilote.exe"), base.path(), &interdit, &mut |_| {}, &|| false).is_err());
    }

    #[test]
    fn texte_du_script() {
        let ids = vec![ID_GARMIN.to_string()];
        // Une apostrophe dans le chemin ne casse pas le script.
        let code = script(&ids, Some(Path::new(r"C:\T\O'Brien\621.01.exe")), Path::new(r"C:\T\etat.json")).unwrap();
        assert!(code.starts_with(&format!("$ids = @('{ID_GARMIN}')\n$paquet = 'C:\\T\\O''Brien\\621.01.exe'\n$etat = 'C:\\T\\etat.json'\n")));
        assert!(script(&[], None, Path::new(r"C:\T\etat.json")).unwrap().contains("$paquet = ''"));
    }

    #[test]
    fn identifiant_invalide_refuse() {
        for identifiant in ["'); Remove-Item C:\\ -Recurse; ('", "pas-un-identifiant", ""] {
            assert!(script(&[identifiant.to_string()], None, Path::new("etat.json")).is_err());
        }
    }

    #[test]
    fn lancement() {
        let base = tempfile::tempdir().unwrap();
        fs::create_dir_all(dossier(base.path())).unwrap();
        fs::write(fichier_etat(base.path()), "{}").unwrap(); // état d'une installation précédente : effacé
        let paquet = dossier(base.path()).join("621.01.exe");
        let ids = vec![ID_GARMIN.to_string()];
        let mut recus = String::new();
        let handle = preparer_lancement(&ids, Some(&paquet), base.path(), |parametres| {
            recus = parametres.to_string();
            Ok(1234)
        });
        assert_eq!(handle, Ok(1234));
        assert!(!fichier_etat(base.path()).exists());
        assert!(recus.starts_with("-NoProfile -NonInteractive -ExecutionPolicy Bypass "));
        let code = base64::engine::general_purpose::STANDARD.decode(recus.rsplit(' ').next().unwrap()).unwrap();
        let mots: Vec<u16> = code.as_chunks::<2>().0.iter().map(|m| u16::from_le_bytes(*m)).collect();
        assert_eq!(String::from_utf16(&mots).unwrap(), script(&ids, Some(&paquet), &fichier_etat(base.path())).unwrap());
    }

    #[test]
    fn lecture_de_l_etat() {
        let base = tempfile::tempdir().unwrap();
        assert_eq!(lire_etat(base.path()), Value::Null);
        fs::create_dir_all(dossier(base.path())).unwrap();
        fs::write(fichier_etat(base.path()), "\u{feff}{\"fini\":true,\"etape\":\"\"}").unwrap(); // écrit par PowerShell
        assert_eq!(lire_etat(base.path()), json!({"fini": true, "etape": ""}));
    }

    fn relue(version: &'static str) -> impl Fn(&str) -> Option<String> {
        move |_carte| Some(version.to_string())
    }

    #[test]
    fn bilan_tout_installe() {
        let etat = json!({"fini": true, "windows_update": {"installees": 1, "redemarrage": false}, "nvidia": {"code": 0}});
        assert_eq!(bilan(&etat, &garmin(), Some(&nvidia()), &relue("621.01")), Bilan {
            installes: vec!["1 pilote de Windows Update".into(), "pilote NVIDIA 621.01".into()], echecs: Vec::new(), redemarrage: false });
    }

    #[test]
    fn bilan_nvidia_apres_redemarrage() {
        // Installé (code 0), mais le registre donne encore l'ancienne version : Windows la changera au redémarrage.
        let etat = json!({"fini": true, "nvidia": {"code": 0}});
        assert_eq!(bilan(&etat, &[], Some(&nvidia()), &relue("617.14")), Bilan {
            installes: vec!["pilote NVIDIA 621.01".into()], echecs: Vec::new(), redemarrage: true });
    }

    #[test]
    fn bilan_echecs() {
        for etat in [json!({"fini": true, "windows_update": {"erreur": "0x80240022"},
                            "nvidia": {"erreur": "Le fichier téléchargé n'est pas signé par NVIDIA"}}),
                     json!({"fini": true, "windows_update": {"installees": 0}, "nvidia": {"code": -522190823}}),
                     json!({})] {
            let r = bilan(&etat, &garmin(), Some(&nvidia()), &relue("617.14"));
            assert!(r.installes.is_empty() && r.echecs.len() == 2 && !r.redemarrage);
            assert_eq!(r.echecs.last().unwrap(), "Le pilote NVIDIA n'a pas pu être installé.");
        }
    }

    #[test]
    fn bilan_en_partie() {
        let mut deux = garmin();
        deux.push(MiseAJour { id: "3fba6339-e495-4335-8575-5e211ed4522b".into(), nom: "Autre".into(), ..Default::default() });
        let etat = json!({"fini": true, "windows_update": {"installees": 1, "redemarrage": true}});
        assert_eq!(bilan(&etat, &deux, None, &relue("")), Bilan {
            installes: vec!["1 pilote de Windows Update".into()],
            echecs: vec!["1 pilote de Windows Update n'a pas pu être installé.".into()], redemarrage: true });
    }

    #[test]
    fn nettoyage() {
        let base = tempfile::tempdir().unwrap();
        fs::create_dir_all(dossier(base.path())).unwrap();
        fs::write(dossier(base.path()).join("621.01.exe"), b"x").unwrap();
        nettoyer(base.path());
        assert!(!dossier(base.path()).exists());
    }
}
