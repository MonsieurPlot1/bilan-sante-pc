//! Module pilotes (hors score) : les pilotes que Windows Update propose, la dernière version du pilote NVIDIA, et les
//! pilotes des composants du PC qui ont plus de deux ans.
//!
//! Lecture seule : on lit le registre et ce que Windows Update a trouvé lors de sa dernière recherche (sur le PC, sans
//! réseau), et on demande à NVIDIA la dernière version de son pilote : seuls les numéros de produit de la carte graphique
//! et la version de Windows partent. L'installation, seulement sur clic, est dans modules/installation_pilotes.rs.

use std::collections::HashSet;
#[cfg(not(test))]
use std::io::Read;
#[cfg(not(test))]
use std::os::windows::process::CommandExt;
#[cfg(not(test))]
use std::process::{Command, Stdio};
use std::time::Duration;
#[cfg(not(test))]
use std::time::Instant;

#[cfg(not(test))]
use base64::Engine;
use chrono::{Local, NaiveDate};
use serde_json::Value;
use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    SP_DEVINFO_DATA, SPDRP_DRIVER, SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo, SetupDiGetClassDevsW,
    SetupDiGetDeviceRegistryPropertyW,
};
use windows_sys::core::GUID;

use crate::config;
use crate::journal;
use crate::systeme::{self, Cle, HKEY_LOCAL_MACHINE};

pub const CLE_CLASSES: &str = r"SYSTEM\CurrentControlSet\Control\Class";
const CLE_POLITIQUE: &str = r"SOFTWARE\Policies\Microsoft\Windows\WindowsUpdate";
const CLE_BIOS: &str = r"HARDWARE\DESCRIPTION\System\BIOS";
const DIGCF_PRESENT: u32 = 0x2;
const DIGCF_ALLCLASSES: u32 = 0x4;
#[cfg(not(test))]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
#[cfg(not(test))]
const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;

/// Classes d'appareils qui comptent (nom affiché) : les composants logiciels, effets audio et micrologiciels (BIOS) ne
/// se mettent pas à jour à part.
pub fn categorie(classe: &str) -> Option<&'static str> {
    Some(match classe {
        "Display" => "Carte graphique",
        "System" | "SecurityDevices" | "HDC" | "SCSIAdapter" | "USB" => "Carte mère et processeur",
        "MEDIA" => "Son",
        "Net" => "Réseau",
        "Bluetooth" => "Bluetooth",
        "HIDClass" => "Pavé tactile et clavier",
        "Camera" | "Image" => "Caméra",
        "Biometric" => "Lecteur d'empreinte",
        "Sensor" => "Capteurs",
        _ => return None,
    })
}

/// Fabricants de composants : leurs pilotes viennent avec le PC. Ceux des accessoires (clavier, casque…) viennent avec
/// le logiciel de l'accessoire, et ne sont pas comptés.
const COMPOSANTS: [&str; 15] = ["advanced micro devices", "amd", "intel", "nvidia", "realtek", "mediatek", "qualcomm",
                                "broadcom", "synaptics", "elan", "rivet networks", "killer", "conexant", "cirrus logic",
                                "marvell"];

/// Application du fabricant du PC qui propose ses pilotes (nom dans le menu Démarrer), par ordre de préférence.
const OUTILS_FABRICANTS: [&str; 9] = ["MyASUS", "Lenovo Vantage", "Lenovo Commercial Vantage", "HP Support Assistant",
                                      "Dell Command | Update", "SupportAssist", "MSI Center", "Acer Care Center",
                                      "Samsung Update"];

// NVIDIA : liste des produits (numéros de série et de produit), puis dernière version publiée pour l'un d'eux.
const NVIDIA_PRODUITS: &str = "https://www.nvidia.com/Download/API/lookupValueSearch.aspx?TypeID=3";
const NVIDIA_WINDOWS_11: u32 = 135; // osID : Windows 64 bits
const NVIDIA_WINDOWS_10: u32 = 57;
#[cfg(not(test))]
const DELAI: u64 = 10; // secondes sans réponse avant d'abandonner
const MOIS: [&str; 12] = ["janvier", "février", "mars", "avril", "mai", "juin", "juillet", "août", "septembre", "octobre",
                          "novembre", "décembre"];

/// Une seule commande PowerShell : les pilotes trouvés par la dernière recherche de Windows Update (sans réseau), et
/// les applications du menu Démarrer (pour trouver celle du fabricant du PC).
const SCRIPT_RECHERCHE: &str = r#"
[Console]::OutputEncoding = [Text.Encoding]::UTF8
$resultat = @{}
try {
  $chercheur = (New-Object -ComObject Microsoft.Update.Session).CreateUpdateSearcher()
  $chercheur.Online = $false
  $resultat.mises_a_jour = @($chercheur.Search("IsInstalled=0 and Type='Driver'").Updates | ForEach-Object {
    @{ id = $_.Identity.UpdateID; titre = $_.Title; modele = $_.DriverModel; fabricant = $_.DriverManufacturer;
       date = $_.DriverVerDate.ToString('yyyy-MM-dd'); taille = [long]$_.MaxDownloadSize } })
} catch { $resultat.erreur = $_.Exception.Message }
try { $resultat.applis = @(Get-StartApps | ForEach-Object { @{ nom = $_.Name; id = $_.AppID } }) } catch {}
ConvertTo-Json $resultat -Depth 4 -Compress
"#;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Pilote {
    pub nom: String,
    pub categorie: String,
    pub fournisseur: String,
    pub version: String,
    pub date: Option<NaiveDate>,
    pub age: Option<i64>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MiseAJour {
    pub id: String,
    pub nom: String,
    pub titre: String,
    pub fabricant: String,
    pub taille: i64,
    pub date: Option<NaiveDate>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Outil {
    pub nom: String,
    pub cible: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Derniere {
    pub version: String,
    pub date: Option<NaiveDate>,
    pub url: String,
    pub taille: i64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Nvidia {
    pub carte: String,
    pub installee: Option<String>,
    pub derniere: Option<Derniere>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Pilotes {
    pub constats: Vec<String>,
    pub pilotes: Vec<Pilote>,
    pub anciens: Vec<Pilote>,
    pub nvidia: Option<Nvidia>,
    pub mises_a_jour: Option<Vec<MiseAJour>>,
    pub bloques: bool,
    pub outil: Option<Outil>,
    pub fabricant: String,
    pub a_installer: usize,
}

// --- Pilotes installés ---

/// Clé du pilote (sous CLE_CLASSES) de chaque appareil présent, de la classe `classe` ou de toutes.
pub fn cles_pilotes(classe: Option<&GUID>) -> Vec<String> {
    let liste = unsafe {
        match classe {
            Some(guid) => SetupDiGetClassDevsW(guid, std::ptr::null(), std::ptr::null_mut(), DIGCF_PRESENT),
            None => SetupDiGetClassDevsW(std::ptr::null(), std::ptr::null(), std::ptr::null_mut(),
                                         DIGCF_PRESENT | DIGCF_ALLCLASSES),
        }
    };
    if liste == 0 || liste == -1 {
        return Vec::new();
    }
    let mut cles = Vec::new();
    let mut numero = 0;
    loop {
        let mut appareil: SP_DEVINFO_DATA = unsafe { std::mem::zeroed() };
        appareil.cbSize = size_of::<SP_DEVINFO_DATA>() as u32;
        if unsafe { SetupDiEnumDeviceInfo(liste, numero, &mut appareil) } == 0 {
            break;
        }
        numero += 1;
        let mut tampon = [0u16; 256];
        let lu = unsafe {
            SetupDiGetDeviceRegistryPropertyW(liste, &appareil, SPDRP_DRIVER, std::ptr::null_mut(),
                                              tampon.as_mut_ptr() as *mut u8, size_of_val(&tampon) as u32,
                                              std::ptr::null_mut())
        };
        if lu != 0 {
            cles.push(systeme::depuis_large(&tampon));
        }
    }
    unsafe { SetupDiDestroyDeviceInfoList(liste) };
    cles
}

/// Date d'un pilote telle que Windows la note (« 9-17-2026 », mois en premier), ou None.
pub fn date_pilote(texte: &str) -> Option<NaiveDate> {
    let morceaux: Vec<&str> = texte.split('-').collect();
    let [mois, jour, annee] = morceaux.as_slice() else { return None };
    NaiveDate::from_ymd_opt(annee.parse().ok()?, mois.parse().ok()?, jour.parse().ok()?)
}

/// Pilote de chaque appareil présent d'une classe qui compte, sans doublon : nom, catégorie, fournisseur, version, date
/// et âge (jours).
pub fn pilotes_installes(aujourd_hui: NaiveDate) -> Vec<Pilote> {
    let mut pilotes = Vec::new();
    let mut vus = HashSet::new();
    for cle_pilote in cles_pilotes(None) {
        // « {4d36e968-…}\0000 » : la clé de la classe, puis le numéro. Clé illisible : appareil ignoré.
        let Some((guid_classe, _)) = cle_pilote.rsplit_once('\\') else { continue };
        let (Some(cle), Some(classe)) = (Cle::ouvrir(HKEY_LOCAL_MACHINE, &format!(r"{CLE_CLASSES}\{cle_pilote}"), 0),
                                         Cle::ouvrir(HKEY_LOCAL_MACHINE, &format!(r"{CLE_CLASSES}\{guid_classe}"), 0))
        else { continue };
        let Some(categorie) = classe.texte("Class").and_then(|nom| categorie(&nom)) else { continue };
        let (Some(nom), Some(fournisseur)) = (cle.texte("DriverDesc"), cle.texte("ProviderName")) else { continue };
        if nom.is_empty() {
            continue;
        }
        let version = cle.texte("DriverVersion").unwrap_or_default();
        if !vus.insert((nom.clone(), version.clone())) {
            continue;
        }
        let date = cle.texte("DriverDate").and_then(|texte| date_pilote(&texte));
        pilotes.push(Pilote { nom, categorie: categorie.to_string(), fournisseur, version, date,
                              age: date.map(|date| (aujourd_hui - date).num_days()) });
    }
    pilotes
}

/// Fabricant du PC, tel que son BIOS le donne (« ASUSTeK COMPUTER INC. »), ou une chaîne vide.
fn fabricant_du_pc() -> String {
    Cle::ouvrir(HKEY_LOCAL_MACHINE, CLE_BIOS, 0)
        .and_then(|cle| cle.texte("SystemManufacturer"))
        .map(|nom| nom.trim().to_string())
        .unwrap_or_default()
}

/// Vrai pour un pilote de composant du PC (fabricant de puces, ou fabricant du PC lui-même).
pub fn du_pc(fournisseur: &str, fabricant: &str) -> bool {
    let fournisseur = fournisseur.to_lowercase();
    let marque = fabricant.to_lowercase();
    let marque = marque.split(' ').next().unwrap_or("");
    COMPOSANTS.iter().any(|composant| fournisseur.starts_with(composant))
        || (!marque.is_empty() && fournisseur.starts_with(marque))
}

/// Vrai si Windows est réglé pour ne jamais installer de pilotes par Windows Update (stratégie de groupe).
fn pilotes_bloques() -> bool {
    Cle::ouvrir(HKEY_LOCAL_MACHINE, CLE_POLITIQUE, 0)
        .and_then(|cle| cle.valeur("ExcludeWUDriversInQualityUpdate"))
        .and_then(systeme::Valeur::nombre)
        == Some(1)
}

// --- Windows Update et application du fabricant (PowerShell) ---

/// Lance `script` dans PowerShell, sans fenêtre, et renvoie ce qu'il écrit.
#[cfg(not(test))]
fn powershell(script: &str, delai: Duration) -> Result<String, String> {
    let code: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let mut processus = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-EncodedCommand",
               &base64::engine::general_purpose::STANDARD.encode(code)])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS)
        .spawn()
        .map_err(|erreur| format!("powershell.exe : {erreur}"))?;
    let mut sortie = processus.stdout.take().ok_or("sortie de PowerShell indisponible")?;
    let lecture = std::thread::spawn(move || {
        let mut octets = Vec::new();
        sortie.read_to_end(&mut octets).map(|_| octets)
    });
    let limite = Instant::now() + delai;
    let etat = loop {
        match processus.try_wait().map_err(|erreur| erreur.to_string())? {
            Some(etat) => break etat,
            None if Instant::now() >= limite => {
                let _ = processus.kill();
                let _ = processus.wait();
                return Err("PowerShell n'a pas répondu à temps".into());
            }
            None => std::thread::sleep(Duration::from_millis(50)),
        }
    };
    let octets = lecture.join().map_err(|_| "lecture impossible")?.map_err(|erreur| erreur.to_string())?;
    if !etat.success() {
        return Err(format!("PowerShell a échoué : {etat}"));
    }
    Ok(String::from_utf8_lossy(&octets).into_owned())
}

/// Aucun test ne lance PowerShell.
#[cfg(test)]
fn powershell(_script: &str, _delai: Duration) -> Result<String, String> {
    panic!("un test a tenté d'utiliser PowerShell")
}

fn texte_json(valeur: &Value) -> Option<String> {
    match valeur {
        Value::String(texte) => Some(texte.clone()),
        Value::Number(nombre) => Some(nombre.to_string()),
        _ => None,
    }
}

fn mise_a_jour_lue(element: &Value) -> Option<MiseAJour> {
    let titre = texte_json(element.get("titre")?)?;
    let nom = element.get("modele").and_then(Value::as_str).filter(|modele| !modele.is_empty())
        .map_or_else(|| titre.clone(), str::to_string);
    let date = match element.get("date").and_then(Value::as_str).filter(|date| !date.is_empty()) {
        Some(date) => Some(NaiveDate::parse_from_str(date, "%Y-%m-%d").ok()?),
        None => None,
    };
    Some(MiseAJour { id: texte_json(element.get("id")?)?, nom, titre,
                     fabricant: element.get("fabricant").and_then(Value::as_str).unwrap_or("").to_string(),
                     taille: element.get("taille").and_then(Value::as_i64).unwrap_or(0), date })
}

/// L'application du fabricant du PC qui propose ses pilotes, si elle est installée : nom et cible à ouvrir.
pub fn outil_du_fabricant(applis: &[(String, String)]) -> Option<Outil> {
    OUTILS_FABRICANTS.iter().find_map(|nom| {
        let (_, identifiant) = applis.iter().find(|(appli, identifiant)| appli == nom && !identifiant.is_empty())?;
        Some(Outil { nom: nom.to_string(), cible: format!(r"shell:AppsFolder\{identifiant}") })
    })
}

/// Pilotes proposés par Windows Update (None si illisible) et application du fabricant du PC.
pub fn lire_recherche(sortie: Result<String, String>) -> (Option<Vec<MiseAJour>>, Option<Outil>) {
    let lu: Result<Value, String> =
        sortie.and_then(|texte| serde_json::from_str(texte.trim_start_matches('\u{feff}')).map_err(|e| e.to_string()));
    let lu = match lu {
        Ok(lu) => lu,
        Err(erreur) => {
            journal::avertissement("modules.pilotes", &format!("Recherche des pilotes de Windows Update impossible : {erreur}"));
            return (None, None);
        }
    };
    let applis: Vec<(String, String)> = lu.get("applis").and_then(Value::as_array).into_iter().flatten()
        .filter_map(|appli| Some((appli.get("nom")?.as_str()?.to_string(), appli.get("id")?.as_str()?.to_string())))
        .collect();
    let outil = outil_du_fabricant(&applis);
    if let Some(erreur) = lu.get("erreur").and_then(Value::as_str).filter(|erreur| !erreur.is_empty()) {
        journal::avertissement("modules.pilotes", &format!("Windows Update illisible : {erreur}"));
        return (None, outil);
    }
    let elements = lu.get("mises_a_jour").and_then(Value::as_array).cloned().unwrap_or_default();
    let mises_a_jour: Option<Vec<MiseAJour>> = elements.iter().map(mise_a_jour_lue).collect();
    if mises_a_jour.is_none() {
        journal::avertissement("modules.pilotes", "Recherche des pilotes de Windows Update impossible : réponse illisible");
        return (None, None);
    }
    (mises_a_jour, outil)
}

// --- NVIDIA ---

/// Numéro de version NVIDIA (« 617.14 ») d'un pilote noté par Windows (« 32.0.16.1714 »).
pub fn version_nvidia(version_windows: &str) -> Option<String> {
    let morceaux: Vec<&str> = version_windows.split('.').collect();
    if morceaux.len() != 4 || !morceaux.iter().all(|m| !m.is_empty() && m.bytes().all(|o| o.is_ascii_digit())) {
        return None;
    }
    let chiffres = format!("{}{:0>4}", morceaux[2], morceaux[3]);
    let chiffres = &chiffres[chiffres.len().saturating_sub(5)..];
    if chiffres.len() < 4 {
        return None;
    }
    Some(format!("{}.{}", chiffres[..3].parse::<u32>().ok()?, &chiffres[3..]))
}

/// Vrai si la version NVIDIA `version` est plus récente que `autre`.
pub fn plus_recente(version: &str, autre: &str) -> bool {
    let lire = |texte: &str| -> Option<Vec<u32>> { texte.split('.').map(|n| n.parse().ok()).collect() };
    match (lire(version), lire(autre)) {
        (Some(version), Some(autre)) => version > autre,
        _ => false,
    }
}

/// (série, produit) de la carte `nom` dans la liste des produits de NVIDIA ; Err si la réponse est illisible.
pub fn numeros_produit(xml: &[u8], nom: &str) -> Result<Option<(String, String)>, String> {
    let texte = String::from_utf8_lossy(xml);
    let document = roxmltree::Document::parse(texte.trim_start_matches('\u{feff}')).map_err(|e| e.to_string())?;
    let minuscule = nom.to_lowercase();
    let cherche = minuscule.strip_prefix("nvidia ").unwrap_or(&minuscule).trim().to_string();
    let enfant = |produit: roxmltree::Node, balise: &str| -> Option<String> {
        produit.children().find(|n| n.has_tag_name(balise)).and_then(|n| n.text()).map(str::to_string)
    };
    for produit in document.descendants().filter(|n| n.has_tag_name("LookupValue")) {
        if enfant(produit, "Name").unwrap_or_default().trim().to_lowercase() == cherche {
            return Ok(Some((produit.attribute("ParentID").unwrap_or("").to_string(),
                            enfant(produit, "Value").unwrap_or_default())));
        }
    }
    Ok(None)
}

/// Date de sortie telle que NVIDIA la donne en français (« 2026 octobre 21 »), ou None.
pub fn date_nvidia(texte: &str) -> Option<NaiveDate> {
    let morceaux: Vec<&str> = texte.split_whitespace().collect();
    let [annee, mois, jour] = morceaux.as_slice() else { return None };
    let numero = MOIS.iter().position(|nom| *nom == mois.to_lowercase())? as u32 + 1;
    NaiveDate::from_ymd_opt(annee.parse().ok()?, numero, jour.parse().ok()?)
}

/// Taille approximative en octets (« 1.04 GB », « 990.85 MB »), 0 si illisible.
pub fn taille_nvidia(texte: &str) -> i64 {
    let (nombre, unite) = texte.split_once(' ').unwrap_or((texte, ""));
    let facteur = match unite.trim().to_uppercase().as_str() {
        "GB" => 1024_f64.powi(3),
        "MB" => 1024_f64.powi(2),
        _ => return 0,
    };
    nombre.parse::<f64>().map_or(0, |valeur| (valeur * facteur).round_ties_even() as i64)
}

/// Vrai pour une adresse de pilote sur le site de NVIDIA, et pour elle seule :
/// https://<nom>.download.nvidia.com/Windows/<chemin>.exe
pub fn origine_nvidia(url: &str) -> bool {
    let Some(reste) = url.strip_prefix("https://") else { return false };
    let Some((sous_domaine, chemin)) = reste.split_once(".download.nvidia.com/Windows/") else { return false };
    !sous_domaine.is_empty() && sous_domaine.bytes().all(|o| o.is_ascii_lowercase())
        && chemin.strip_suffix(".exe").is_some_and(|nom| {
            !nom.is_empty() && nom.bytes().all(|o| o.is_ascii_alphanumeric() || matches!(o, b'_' | b'.' | b'-' | b'/'))
        })
}

/// Enlève les « %20 » d'une adresse, comme urllib.parse.unquote.
fn sans_pourcents(texte: &str) -> String {
    let octets = texte.as_bytes();
    let mut sortie = Vec::with_capacity(octets.len());
    let mut position = 0;
    while position < octets.len() {
        let code = (octets[position] == b'%')
            .then(|| texte.get(position + 1..position + 3).and_then(|c| u8::from_str_radix(c, 16).ok()))
            .flatten();
        if let Some(code) = code {
            sortie.push(code);
            position += 3;
        } else {
            sortie.push(octets[position]);
            position += 1;
        }
    }
    String::from_utf8_lossy(&sortie).into_owned()
}

/// Dernière version publiée, d'après la réponse de NVIDIA : version, date, adresse et taille du fichier.
pub fn derniere_nvidia(reponse: &[u8]) -> Result<Option<Derniere>, String> {
    let lu: Value = serde_json::from_slice(reponse).map_err(|e| e.to_string())?;
    let Some(premiere) = lu.get("IDS").and_then(Value::as_array).and_then(|trouvees| trouvees.first()) else {
        return Ok(None);
    };
    let infos = premiere.get("downloadInfo").ok_or("downloadInfo absent")?;
    let url = infos.get("DownloadURL").and_then(Value::as_str).ok_or("DownloadURL absente")?;
    if !origine_nvidia(url) {
        return Err(format!("Adresse de téléchargement inattendue : {url}"));
    }
    let champ = |nom: &str| infos.get(nom).and_then(Value::as_str).unwrap_or("");
    Ok(Some(Derniere { version: infos.get("Version").and_then(Value::as_str).ok_or("Version absente")?.to_string(),
                       date: date_nvidia(&sans_pourcents(champ("ReleaseDateTime"))), url: url.to_string(),
                       taille: taille_nvidia(champ("DownloadURLFileSize")) }))
}

/// Réponse HTTPS du site de NVIDIA.
#[cfg(not(test))]
fn ouvrir(url: &str) -> Result<Vec<u8>, String> {
    let agent = crate::modules::mise_a_jour::agent(Duration::from_secs(DELAI));
    let mut reponse = agent.get(url).header("User-Agent", entete_agent()).call().map_err(|e| e.to_string())?;
    let mut octets = Vec::new();
    reponse.body_mut().as_reader().take(8 * 1024 * 1024).read_to_end(&mut octets).map_err(|e| e.to_string())?;
    Ok(octets) // liste des produits : moins de 100 Ko
}

/// Aucun test n'utilise le réseau.
#[cfg(test)]
fn ouvrir(_url: &str) -> Result<Vec<u8>, String> {
    panic!("un test a tenté d'utiliser le réseau")
}

pub fn entete_agent() -> String {
    format!("BilanSantePC/{}", config::VERSION)
}

fn url_recherche(psid: &str, pfid: &str, windows: u32) -> String {
    format!("https://gfwsl.geforce.com/services_toolkit/services/com/nvidia/services/AjaxDriverService.php\
             ?func=DriverManualLookup&psid={psid}&pfid={pfid}&osID={windows}&languageCode=1036&beta=0&isWHQL=1\
             &dltype=-1&dch=1&upCRD=0&qnf=0&sort1=0&numberOfResults=1")
}

fn windows_11() -> bool {
    Cle::ouvrir(HKEY_LOCAL_MACHINE, r"SOFTWARE\Microsoft\Windows NT\CurrentVersion", systeme::KEY_WOW64_64KEY)
        .and_then(|cle| cle.texte("CurrentBuildNumber"))
        .and_then(|numero| numero.parse::<u32>().ok())
        .is_some_and(|numero| numero >= 22000)
}

fn chercher_nvidia(carte: &Pilote, ouvrir: &dyn Fn(&str) -> Result<Vec<u8>, String>) -> Result<Option<Derniere>, String> {
    let Some((serie, produit)) = numeros_produit(&ouvrir(NVIDIA_PRODUITS)?, &carte.nom)? else {
        journal::info("modules.pilotes", &format!("Carte NVIDIA absente de la liste des produits : {}", carte.nom));
        return Ok(None);
    };
    let windows = if windows_11() { NVIDIA_WINDOWS_11 } else { NVIDIA_WINDOWS_10 };
    derniere_nvidia(&ouvrir(&url_recherche(&serie, &produit, windows))?)
}

/// La carte NVIDIA, sa version installée et la dernière publiée (« derniere » à None : non vérifiable).
fn verifier_nvidia(carte: &Pilote, ouvrir: &dyn Fn(&str) -> Result<Vec<u8>, String>) -> Nvidia {
    let derniere = chercher_nvidia(carte, ouvrir).unwrap_or_else(|erreur| {
        journal::avertissement("modules.pilotes", &format!("Dernière version NVIDIA introuvable : {erreur}"));
        None
    });
    Nvidia { carte: carte.nom.clone(), installee: version_nvidia(&carte.version), derniere }
}

pub fn nvidia_a_installer(nvidia: Option<&Nvidia>) -> bool {
    let Some(nvidia) = nvidia else { return false };
    match (&nvidia.installee, &nvidia.derniere) {
        (Some(installee), Some(derniere)) => plus_recente(&derniere.version, installee),
        _ => false,
    }
}

// --- Constats ---

pub fn constats(nvidia: Option<&Nvidia>, mises_a_jour: Option<&[MiseAJour]>, bloques: bool, anciens: usize,
                outil: Option<&Outil>, fabricant: &str) -> Vec<String> {
    let mut lignes = Vec::new();
    if let Some(carte) = nvidia {
        let installee = match &carte.installee {
            Some(version) => format!("pilote {version}"),
            None => "pilote installé".to_string(),
        };
        if nvidia_a_installer(nvidia) {
            let derniere = carte.derniere.as_ref().expect("vérifié par nvidia_a_installer");
            let sortie = derniere.date.map_or(String::new(), |date| format!(", sortie le {}", date.format("%d/%m/%Y")));
            lignes.push(format!("{} : {installee}, la version {} est disponible{sortie}.", carte.carte, derniere.version));
        } else if carte.derniere.is_some() {
            lignes.push(format!("{} : {installee}, le plus récent.", carte.carte));
        } else {
            lignes.push(format!("{} : {installee} (dernière version non vérifiable : pas de connexion ?).", carte.carte));
        }
    }
    match mises_a_jour {
        None => lignes.push("Windows Update n'a pas pu être consulté.".to_string()),
        Some([]) => lignes.push("Windows Update ne propose aucun pilote.".to_string()),
        Some(liste) => {
            let noms: Vec<&str> = liste.iter().take(3).map(|m| m.nom.as_str()).collect();
            lignes.push(format!("Windows Update propose {} pilote{} : {}{}.", liste.len(),
                                if liste.len() > 1 { "s" } else { "" }, noms.join(", "),
                                if liste.len() > 3 { "…" } else { "" }));
        }
    }
    if bloques {
        lignes.push("Windows est réglé pour ne jamais installer de pilotes par Windows Update (réglage souvent \
                     posé par un logiciel d'optimisation ou par une entreprise).".to_string());
    }
    if anciens > 0 {
        let ou = match outil {
            Some(outil) => outil.nom.clone(),
            None if fabricant.is_empty() => "le site du fabricant du PC".to_string(),
            None => format!("le site du fabricant du PC ({fabricant})"),
        };
        lignes.push(format!("{anciens} pilote{} du PC {} plus de 2 ans : {ou} dit s'il en existe des plus récents.",
                            if anciens > 1 { "s" } else { "" }, if anciens > 1 { "ont" } else { "a" }));
    } else {
        lignes.push("Les pilotes des composants du PC ont tous moins de 2 ans.".to_string());
    }
    lignes
}

/// Résultat à partir de ce qui a été lu sur le PC, de Windows Update et de NVIDIA.
fn assembler(installes: Vec<Pilote>, fabricant: String, bloques: bool, mises_a_jour: Option<Vec<MiseAJour>>,
             outil: Option<Outil>, verifier: &(dyn Fn(&Pilote) -> Nvidia + Sync)) -> Pilotes {
    let pilotes: Vec<Pilote> = installes.into_iter().filter(|p| du_pc(&p.fournisseur, &fabricant)).collect();
    let carte = pilotes.iter().position(|p| p.categorie == "Carte graphique"
                                            && p.fournisseur.to_lowercase().starts_with("nvidia"));
    let nvidia = carte.map(|position| verifier(&pilotes[position]));
    let anciens: Vec<Pilote> = pilotes
        .iter()
        .enumerate()
        .filter(|(position, p)| p.age.is_some_and(|age| age > config::PILOTE_ANCIEN_AGE) && Some(*position) != carte)
        .map(|(_, p)| p.clone())
        .collect();
    let a_installer = mises_a_jour.as_ref().map_or(0, Vec::len) + nvidia_a_installer(nvidia.as_ref()) as usize;
    let constats = constats(nvidia.as_ref(), mises_a_jour.as_deref(), bloques, anciens.len(), outil.as_ref(), &fabricant);
    let mut pilotes = pilotes;
    pilotes.sort_by_key(|p| p.date.unwrap_or(NaiveDate::MIN));
    Pilotes { constats, pilotes, anciens, nvidia, mises_a_jour, bloques, outil, fabricant, a_installer }
}

/// Point d'entrée du module (hors score) : pilotes à mettre à jour, et ceux à vérifier chez le fabricant.
pub fn scan() -> Pilotes {
    // Windows Update (PowerShell, quelques secondes) et NVIDIA (réseau) en même temps.
    let (windows, resultat) = std::thread::scope(|fils| {
        let windows = fils.spawn(|| lire_recherche(powershell(SCRIPT_RECHERCHE, Duration::from_secs(60))));
        let installes = pilotes_installes(Local::now().date_naive());
        let nvidia = std::sync::Mutex::new(None);
        let lancer = |carte: &Pilote| verifier_nvidia(carte, &ouvrir);
        // La carte NVIDIA est cherchée ici : ses numéros partent seulement si le PC en a une.
        let fabricant = fabricant_du_pc();
        let filtres: Vec<&Pilote> = installes.iter().filter(|p| du_pc(&p.fournisseur, &fabricant)).collect();
        if let Some(carte) = filtres.iter().find(|p| p.categorie == "Carte graphique"
                                                     && p.fournisseur.to_lowercase().starts_with("nvidia")) {
            *nvidia.lock().unwrap_or_else(|erreur| erreur.into_inner()) = Some(lancer(carte));
        }
        let windows = windows.join().unwrap_or((None, None));
        (windows, (installes, fabricant, nvidia.into_inner().unwrap_or_else(|erreur| erreur.into_inner())))
    });
    let (mises_a_jour, outil) = windows;
    let (installes, fabricant, nvidia) = resultat;
    assembler(installes, fabricant, pilotes_bloques(), mises_a_jour, outil, &|carte| {
        nvidia.clone().unwrap_or_else(|| Nvidia { carte: carte.nom.clone(), installee: version_nvidia(&carte.version),
                                                  derniere: None })
    })
}

#[cfg(test)]
pub mod tests {
    use std::cell::RefCell;

    use super::*;

    const PRODUITS: &[u8] = br#"<?xml version="1.0" encoding="utf-8"?>
<LookupValueSearch><LookupValues>
  <LookupValue ParentID="120"><Name>GeForce RTX 3060</Name><Value>933</Value></LookupValue>
  <LookupValue ParentID="123"><Name>GeForce RTX 3060 Laptop GPU</Name><Value>940</Value></LookupValue>
</LookupValues></LookupValueSearch>"#;
    const URL: &str = "https://fr.download.nvidia.com/Windows/621.01/621.01-notebook-win10-win11-64bit-international-dch-whql.exe";

    fn reponse_nvidia(version: &str, url: &str) -> Vec<u8> {
        serde_json::json!({"Success": "1", "IDS": [{"downloadInfo": {
            "Version": version, "ReleaseDateTime": "2026 octobre 21", "DownloadURL": url,
            "DownloadURLFileSize": "1.04 GB"}}]}).to_string().into_bytes()
    }

    fn carte() -> Pilote {
        Pilote { nom: "NVIDIA GeForce RTX 3060 Laptop GPU".into(), categorie: "Carte graphique".into(),
                 fournisseur: "NVIDIA".into(), version: "32.0.16.1714".into(), date: NaiveDate::from_ymd_opt(2026, 9, 17),
                 age: Some(39) }
    }

    #[test]
    fn versions_nvidia() {
        // Les 5 derniers chiffres des deux derniers nombres : 16.1714 -> 617.14.
        for (windows, attendu) in [("32.0.16.1714", Some("617.14")), ("31.0.15.5222", Some("552.22")),
                                   ("32.0.15.6094", Some("560.94")), ("27.21.14.5671", Some("456.71")),
                                   ("", None), ("abc", None), ("1.2.3", None)] {
            assert_eq!(version_nvidia(windows).as_deref(), attendu);
        }
    }

    #[test]
    fn comparaison_des_versions() {
        assert!(plus_recente("621.01", "617.14") && plus_recente("617.140", "617.14"));
        assert!(!plus_recente("617.14", "617.14") && !plus_recente("99.9", "617.14"));
    }

    #[test]
    fn numeros_des_produits() {
        let numeros = |nom| numeros_produit(PRODUITS, nom).unwrap();
        assert_eq!(numeros("NVIDIA GeForce RTX 3060 Laptop GPU"), Some(("123".into(), "940".into())));
        assert_eq!(numeros("NVIDIA GeForce RTX 3060"), Some(("120".into(), "933".into()))); // pas la version portable
        assert_eq!(numeros("NVIDIA GeForce RTX 9090"), None);
    }

    #[test]
    fn date_et_taille_nvidia() {
        assert_eq!(date_nvidia("2026 octobre 21"), NaiveDate::from_ymd_opt(2026, 10, 21));
        assert_eq!(date_nvidia("2026 août 5"), NaiveDate::from_ymd_opt(2026, 8, 5));
        assert_eq!(date_nvidia("Tue Oct 21, 2026"), None);
        assert_eq!(taille_nvidia("1.04 GB"), (1.04 * 1024_f64.powi(3)).round_ties_even() as i64);
        assert_eq!(taille_nvidia("990.85 MB"), (990.85 * 1024_f64.powi(2)).round_ties_even() as i64);
        assert_eq!(taille_nvidia("?"), 0);
    }

    #[test]
    fn derniere_version_nvidia() {
        assert_eq!(derniere_nvidia(&reponse_nvidia("621.01", URL)).unwrap(),
                   Some(Derniere { version: "621.01".into(), date: NaiveDate::from_ymd_opt(2026, 10, 21), url: URL.into(),
                                   taille: (1.04 * 1024_f64.powi(3)).round_ties_even() as i64 }));
        assert_eq!(derniere_nvidia(br#"{"Success": "0", "IDS": []}"#).unwrap(), None);
        // Jamais un fichier venu d'ailleurs que du site de NVIDIA.
        assert!(derniere_nvidia(&reponse_nvidia("621.01", "https://exemple.com/Windows/621.01/pilote.exe")).is_err());
        assert_eq!(sans_pourcents("2026%20ao%C3%BBt%205"), "2026 août 5");
    }

    /// Remplace le réseau : chaque appel reçoit la réponse suivante.
    fn servir(reponses: Vec<Result<Vec<u8>, String>>) -> impl Fn(&str) -> Result<Vec<u8>, String> {
        let restantes = RefCell::new(reponses);
        move |_url| restantes.borrow_mut().remove(0)
    }

    #[test]
    fn verification_nvidia() {
        let lu = verifier_nvidia(&carte(), &servir(vec![Ok(PRODUITS.to_vec()), Ok(reponse_nvidia("621.01", URL))]));
        assert_eq!(lu.carte, "NVIDIA GeForce RTX 3060 Laptop GPU");
        assert_eq!(lu.installee.as_deref(), Some("617.14"));
        assert_eq!(lu.derniere.as_ref().unwrap().version, "621.01");
        assert!(nvidia_a_installer(Some(&lu)));
    }

    #[test]
    fn verification_nvidia_sans_reponse_utile() {
        for reponses in [vec![Err("hors ligne".to_string())], vec![Ok(PRODUITS.to_vec()), Ok(b"pas du json".to_vec())],
                         vec![Ok(b"<pas du xml".to_vec())]] {
            let lu = verifier_nvidia(&carte(), &servir(reponses));
            assert_eq!(lu.installee.as_deref(), Some("617.14"));
            assert_eq!(lu.derniere, None);
            assert!(!nvidia_a_installer(Some(&lu)));
        }
    }

    #[test]
    fn nvidia_a_jour() {
        let lu = verifier_nvidia(&carte(), &servir(vec![Ok(PRODUITS.to_vec()), Ok(reponse_nvidia("617.14", URL))]));
        assert!(!nvidia_a_installer(Some(&lu)));
    }

    #[test]
    fn composants_du_pc() {
        let asus = "ASUSTeK COMPUTER INC.";
        assert!(du_pc("Advanced Micro Devices, Inc.", asus));
        assert!(du_pc("Realtek Semiconductor Corp.", asus));
        assert!(du_pc("ASUSTek Computer Inc.", asus)); // le fabricant du PC lui-même
        assert!(!du_pc("Razer Inc", asus)); // un accessoire : son propre logiciel le met à jour
        assert!(!du_pc("ASUSTek Computer Inc.", ""));
    }

    #[test]
    fn application_du_fabricant() {
        let applis = [("Armoury Crate".to_string(), "B9ECED6F.ArmouryCrate_qmba6cd70vzyy!App".to_string()),
                      ("MyASUS".to_string(), "B9ECED6F.ASUSPCAssistant_qmba6cd70vzyy!App".to_string())];
        assert_eq!(outil_du_fabricant(&applis),
                   Some(Outil { nom: "MyASUS".into(), cible: r"shell:AppsFolder\B9ECED6F.ASUSPCAssistant_qmba6cd70vzyy!App".into() }));
        assert_eq!(outil_du_fabricant(&[("Steam".to_string(), "x".to_string())]), None);
    }

    #[test]
    fn lecture_de_windows_update() {
        let lu = serde_json::json!({"mises_a_jour": [{"id": "2fba6339-e495-4335-8575-5e211ed4522b",
            "titre": "Garmin - Other hardware", "modele": "Garmin USB GPS", "fabricant": "Garmin", "date": "2012-04-19",
            "taille": 190490}], "applis": [{"nom": "MyASUS", "id": "B9ECED6F.ASUSPCAssistant_qmba6cd70vzyy!App"}]});
        let (mises_a_jour, outil) = lire_recherche(Ok(lu.to_string()));
        assert_eq!(mises_a_jour.unwrap(), [MiseAJour { id: "2fba6339-e495-4335-8575-5e211ed4522b".into(),
            nom: "Garmin USB GPS".into(), titre: "Garmin - Other hardware".into(), fabricant: "Garmin".into(),
            taille: 190490, date: NaiveDate::from_ymd_opt(2012, 4, 19) }]);
        assert_eq!(outil.unwrap().nom, "MyASUS");
    }

    #[test]
    fn windows_update_en_echec() {
        // « Non consulté », pas « rien à installer ».
        for sortie in [Ok(r#"{"erreur": "Service arrêté", "applis": []}"#.to_string()), Ok("pas du json".to_string()),
                       Err("powershell.exe introuvable".to_string())] {
            assert_eq!(lire_recherche(sortie).0, None);
        }
    }

    #[test]
    fn pilotes_installes_sur_ce_pc() {
        // Lecture réelle du registre de ce PC : seulement des classes qui comptent, sans doublon.
        let jour = NaiveDate::from_ymd_opt(2026, 10, 26).unwrap();
        let trouves = pilotes_installes(jour);
        let uniques: HashSet<_> = trouves.iter().map(|p| (p.nom.clone(), p.version.clone())).collect();
        assert_eq!(uniques.len(), trouves.len());
        assert!(trouves.iter().all(|p| p.age.is_none() || p.age == p.date.map(|date| (jour - date).num_days())));
    }

    #[test]
    fn dates_de_pilotes() {
        assert_eq!(date_pilote("9-17-2026"), NaiveDate::from_ymd_opt(2026, 9, 17)); // mois en premier
        assert_eq!(date_pilote("17-9-2026"), None);
    }

    fn nvidia_verifie(derniere: Option<&str>) -> Nvidia {
        Nvidia { carte: "NVIDIA GeForce RTX 3060 Laptop GPU".into(), installee: Some("617.14".into()),
                 derniere: derniere.map(|version| Derniere { version: version.into(),
                     date: NaiveDate::from_ymd_opt(2026, 10, 21), url: URL.into(), taille: 10 }) }
    }

    #[test]
    fn textes_des_constats() {
        let garmin = [MiseAJour { nom: "Garmin USB GPS".into(), ..Default::default() }];
        let myasus = Outil { nom: "MyASUS".into(), cible: "shell:AppsFolder\\x".into() };
        assert_eq!(constats(Some(&nvidia_verifie(Some("621.01"))), Some(&garmin), true, 2, Some(&myasus),
                            "ASUSTeK COMPUTER INC."), [
            "NVIDIA GeForce RTX 3060 Laptop GPU : pilote 617.14, la version 621.01 est disponible, sortie le 21/10/2026.",
            "Windows Update propose 1 pilote : Garmin USB GPS.",
            "Windows est réglé pour ne jamais installer de pilotes par Windows Update (réglage souvent posé par un \
             logiciel d'optimisation ou par une entreprise).",
            "2 pilotes du PC ont plus de 2 ans : MyASUS dit s'il en existe des plus récents."]);
        assert_eq!(constats(Some(&nvidia_verifie(Some("617.14"))), Some(&[]), false, 0, None, ""), [
            "NVIDIA GeForce RTX 3060 Laptop GPU : pilote 617.14, le plus récent.",
            "Windows Update ne propose aucun pilote.", "Les pilotes des composants du PC ont tous moins de 2 ans."]);
        assert_eq!(constats(Some(&nvidia_verifie(None)), None, false, 1, None, "LENOVO"), [
            "NVIDIA GeForce RTX 3060 Laptop GPU : pilote 617.14 (dernière version non vérifiable : pas de connexion ?).",
            "Windows Update n'a pas pu être consulté.",
            "1 pilote du PC a plus de 2 ans : le site du fabricant du PC (LENOVO) dit s'il en existe des plus récents."]);
    }

    #[test]
    fn assemblage() {
        // Registre réel, Windows Update et NVIDIA remplacés.
        let mut installes = pilotes_installes(Local::now().date_naive());
        installes.push(carte());
        let garmin = vec![MiseAJour { id: "x".into(), nom: "Garmin".into(), ..Default::default() }];
        let lu = assembler(installes, fabricant_du_pc(), false, Some(garmin), None,
                           &|carte| Nvidia { carte: carte.nom.clone(), ..nvidia_verifie(Some("621.01")) });
        assert!(!lu.constats.is_empty());
        assert_eq!(lu.a_installer, 1 + lu.nvidia.is_some() as usize); // Garmin, et NVIDIA si le PC en a une
        assert!(lu.anciens.iter().all(|ancien| ancien.age.unwrap() > 730));
    }
}
