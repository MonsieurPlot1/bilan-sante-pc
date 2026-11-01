//! Module connexion internet (onglet à part, hors du bilan) : la liaison avec la box et un test de débit réel.
//!
//! La liaison (Wi-Fi ou câble, signal, vitesse avec la box) se lit auprès de Windows, sans rien envoyer.
//! Le test n'utilise le réseau que sur clic : il mesure le ping, puis télécharge et envoie des données de test (tirées
//! au hasard) avec les serveurs de Cloudflare (speed.cloudflare.com). Rien d'autre ne part : ni fichier, ni résultat du
//! bilan, ni information sur le PC.

use std::ffi::c_void;
#[cfg(not(test))]
use std::io::Read;
#[cfg(not(test))]
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::time::{Duration, Instant};

use chrono::{Local, NaiveDateTime};
use windows_sys::Win32::NetworkManagement::IpHelper::{GetIfEntry2, MIB_IF_ROW2};
use windows_sys::core::GUID;

use crate::journal;
use crate::modules::score::Lien;

#[cfg(not(test))]
const SERVEUR: &str = "speed.cloudflare.com";
#[cfg(not(test))]
const PORT: u16 = 443;
#[cfg(not(test))]
const ENTETE_AGENT: &str = "BilanSantePC"; // le nom de l'application, rien sur le PC
#[cfg(not(test))]
const DELAI: u64 = 10; // secondes sans réponse du serveur avant d'abandonner

#[cfg(not(test))]
const NB_PINGS: usize = 10;
#[cfg(not(test))]
const ECART_PINGS: u64 = 100; // ms entre deux pings : ils mesurent la connexion au repos, pas une rafale
pub const FLUX: usize = 4; // connexions en même temps : une seule ne suffit pas à remplir une connexion rapide (fibre)
const DUREE_MESURE: f64 = 8.0; // secondes au plus pour chaque sens
const PART_CHAUFFE: f64 = 0.3; // premiers 30 % des données non comptés : le débit y monte en puissance
// Octets au plus par sens : sur la fibre, la mesure s'arrête avant DUREE_MESURE (à 1 Gbit/s : 2 s environ).
// Bien moins que le test de Cloudflare lui-même (jusqu'à 1 Go) : le serveur bloque une heure les connexions qui
// enchaînent trop de tests (vu en essai, après 1,5 Go en quelques minutes).
const LIMITE_DESCENDANT: i64 = 250_000_000;
const LIMITE_MONTANT: i64 = 100_000_000;
#[cfg(not(test))]
const TAILLE_REQUETE_DESCENDANT: i64 = 25_000_000;
#[cfg(not(test))]
const TAILLE_REQUETE_MONTANT: i64 = 10_000_000;
pub const BLOC: i64 = 64 * 1024;
const SEUIL_TRAFIC: f64 = 2.0; // Mbit/s déjà utilisés par d'autres programmes avant le test : le résultat est sous-estimé

fn lien_wifi() -> Lien {
    Some(("Ouvrir les Paramètres".to_string(), "ms-settings:network-wifi".to_string()))
}
pub const LIEN_RESEAU: (&str, &str) = ("Ouvrir les paramètres réseau", "ms-settings:network-status");

const PHY_WIFI_6: u32 = 10;

// --- La liaison avec la box, lue auprès de Windows (rien n'est envoyé) ---

#[derive(Clone, Debug, PartialEq)]
pub struct Wifi {
    pub signal: u32,
    pub bande: Option<&'static str>,
    pub norme: Option<&'static str>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Liaison {
    /// « wifi », « cable », « mobile », « autre », ou None sans réseau.
    pub genre: Option<&'static str>,
    pub nom: Option<String>,
    /// Vitesse de la liaison (Mbit/s).
    pub vitesse: Option<f64>,
    pub wifi: Option<Wifi>,
    /// Identifiant de l'interface pour Windows, pour relire son trafic.
    pub luid: Option<u64>,
}

fn nom_genre(genre: &str) -> &'static str {
    match genre {
        "wifi" => "Wi-Fi",
        "cable" => "Câble réseau (Ethernet)",
        "mobile" => "Réseau mobile (4G, 5G)",
        _ => "Autre (VPN, partage de connexion…)",
    }
}

/// Norme Wi-Fi selon le type de radio (DOT11_PHY_TYPE) : 4 à 6 = 802.11a, b et g.
fn nom_norme(type_phy: u32) -> Option<&'static str> {
    Some(match type_phy {
        4 => "ancien Wi-Fi (802.11a)",
        5 => "ancien Wi-Fi (802.11b)",
        6 => "ancien Wi-Fi (802.11g)",
        7 => "Wi-Fi 4",
        8 => "Wi-Fi 5",
        10 => "Wi-Fi 6",
        11 => "Wi-Fi 7",
        _ => return None,
    })
}

#[repr(C)]
struct Ipv4 {
    // sockaddr_in
    famille: i16,
    port: u16,
    adresse: [u8; 4],
    zero: [u8; 8],
}

#[repr(C)]
struct Ipv6 {
    // sockaddr_in6
    famille: i16,
    port: u16,
    flux: u32,
    adresse: [u8; 16],
    portee: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Ssid {
    // DOT11_SSID
    longueur: u32,
    octets: [u8; 32],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Connexion {
    // WLAN_CONNECTION_ATTRIBUTES
    etat: i32,
    mode: i32,
    profil: [u16; 256],
    ssid: Ssid,
    type_bss: i32,
    bssid: [u8; 6],
    type_phy: i32,
    index_phy: u32,
    qualite: u32,
    reception: u32,
    emission: u32,
    securite: [u32; 4],
}

const AF_INET: i16 = 2;
const AF_INET6: i16 = 23;
const WLAN_CONNEXION_ACTUELLE: i32 = 7; // wlan_intf_opcode_current_connection
const WLAN_CANAL: i32 = 8; // wlan_intf_opcode_channel_number

windows_link::link!("iphlpapi.dll" "system" fn GetBestInterfaceEx(destination: *const c_void, index: *mut u32) -> u32);
windows_link::link!("iphlpapi.dll" "system" fn ConvertInterfaceIndexToLuid(index: u32, luid: *mut u64) -> u32);
windows_link::link!("iphlpapi.dll" "system" fn ConvertInterfaceLuidToAlias(luid: *const u64, nom: *mut u16, longueur: usize) -> u32);
windows_link::link!("iphlpapi.dll" "system" fn ConvertInterfaceLuidToGuid(luid: *const u64, guid: *mut GUID) -> u32);
windows_link::link!("wlanapi.dll" "system" fn WlanOpenHandle(version: u32, reserve: *const c_void, negociee: *mut u32, client: *mut *mut c_void) -> u32);
windows_link::link!("wlanapi.dll" "system" fn WlanCloseHandle(client: *mut c_void, reserve: *const c_void) -> u32);
windows_link::link!("wlanapi.dll" "system" fn WlanQueryInterface(client: *mut c_void, guid: *const GUID, question: i32, reserve: *const c_void, taille: *mut u32, donnees: *mut *mut c_void, genre: *mut i32) -> u32);
windows_link::link!("wlanapi.dll" "system" fn WlanFreeMemory(donnees: *mut c_void));

/// (nom, type, GUID, luid) de l'interface par laquelle Windows passerait pour aller sur internet, ou None.
///
/// Windows choisit la route vers une adresse publique de Cloudflare sans rien envoyer : en IPv4, sinon en IPv6
/// (réseau sans IPv4). GetBestInterfaceEx renvoie 0 quand il trouve une route.
fn interface_internet() -> Option<(String, u32, GUID, u64)> {
    let mut index = 0u32;
    let ipv4 = Ipv4 { famille: AF_INET, port: 0, adresse: [1, 1, 1, 1], zero: [0; 8] };
    let mut adresse6 = [0u8; 16];
    adresse6[..6].copy_from_slice(&[0x26, 0x06, 0x47, 0, 0x47, 0]);
    adresse6[15] = 1;
    let ipv6 = Ipv6 { famille: AF_INET6, port: 0, flux: 0, adresse: adresse6, portee: 0 };
    let route = unsafe {
        GetBestInterfaceEx(&ipv4 as *const _ as *const c_void, &mut index) == 0
            || GetBestInterfaceEx(&ipv6 as *const _ as *const c_void, &mut index) == 0
    };
    if !route {
        return None; // aucune route vers internet : le PC n'est relié à aucun réseau
    }
    let mut luid = 0u64;
    let mut nom = [0u16; 257]; // IF_MAX_STRING_SIZE + 1
    let mut guid: GUID = unsafe { std::mem::zeroed() };
    let echec = unsafe {
        ConvertInterfaceIndexToLuid(index, &mut luid) != 0
            || ConvertInterfaceLuidToAlias(&luid, nom.as_mut_ptr(), nom.len()) != 0
            || ConvertInterfaceLuidToGuid(&luid, &mut guid) != 0
    };
    if echec {
        return None;
    }
    Some((crate::systeme::depuis_large(&nom), (luid >> 48) as u32, guid, luid)) // le type est dans les 16 bits du haut
}

/// Bande Wi-Fi d'après le numéro du canal ; None quand on ne peut pas trancher.
///
/// Les canaux du 6 GHz (Wi-Fi 6E et 7 seulement) portent les numéros 1, 5, 9… 233, déjà pris en partie par le
/// 2,4 GHz (1 à 14) et le 5 GHz (149 à 177). Une liaison au-delà de 600 Mbit/s n'est pas du 2,4 GHz.
pub fn bande(canal: u32, type_phy: u32, debit_liaison: f64) -> Option<&'static str> {
    let possible_6 = type_phy >= PHY_WIFI_6 && canal % 4 == 1;
    if (1..=14).contains(&canal) {
        return if possible_6 && debit_liaison > 600.0 { None } else { Some("2,4 GHz") };
    }
    if possible_6 {
        return if (149..=177).contains(&canal) { None } else if canal <= 233 { Some("6 GHz") } else { None };
    }
    (32..=177).contains(&canal).then_some("5 GHz")
}

pub fn norme(type_phy: u32, bande_: Option<&str>) -> Option<&'static str> {
    if type_phy == PHY_WIFI_6 && bande_ == Some("6 GHz") {
        return Some("Wi-Fi 6E");
    }
    nom_norme(type_phy)
}

/// Réponse de Windows sur l'interface Wi-Fi `guid` (copiée), ou None s'il ne la donne pas.
fn interroger<T: Copy>(client: *mut c_void, guid: &GUID, question: i32) -> Option<T> {
    let (mut taille, mut donnees): (u32, *mut c_void) = (0, std::ptr::null_mut());
    if unsafe { WlanQueryInterface(client, guid, question, std::ptr::null(), &mut taille, &mut donnees, std::ptr::null_mut()) } != 0 {
        return None;
    }
    let reponse = unsafe { (donnees as *const T).read_unaligned() };
    unsafe { WlanFreeMemory(donnees) };
    Some(reponse)
}

/// Signal (en %, celui des barres de Windows), bande et norme du Wi-Fi utilisé ; None si Windows ne les donne pas
/// (service Wi-Fi arrêté, accès refusé par la confidentialité de Windows…).
fn wifi(guid: &GUID) -> Option<Wifi> {
    let (mut version, mut client): (u32, *mut c_void) = (0, std::ptr::null_mut());
    if unsafe { WlanOpenHandle(2, std::ptr::null(), &mut version, &mut client) } != 0 {
        return None;
    }
    let lu = interroger::<Connexion>(client, guid, WLAN_CONNEXION_ACTUELLE).map(|connexion| {
        let bande_ = interroger::<u32>(client, guid, WLAN_CANAL)
            .and_then(|canal| bande(canal, connexion.type_phy as u32, connexion.reception as f64 / 1000.0));
        Wifi { signal: connexion.qualite, bande: bande_, norme: norme(connexion.type_phy as u32, bande_) }
    });
    unsafe { WlanCloseHandle(client, std::ptr::null()) };
    lu
}

fn ligne_interface(luid: u64) -> Option<MIB_IF_ROW2> {
    let mut ligne: MIB_IF_ROW2 = unsafe { std::mem::zeroed() };
    ligne.InterfaceLuid.Value = luid;
    (unsafe { GetIfEntry2(&mut ligne) } == 0).then_some(ligne)
}

/// La liaison du PC avec la box, d'après Windows : type, nom de l'interface, vitesse de la liaison (Mbit/s) et, en Wi-Fi,
/// signal, bande et norme.
pub fn liaison() -> Liaison {
    let Some((nom, type_interface, guid, luid)) = interface_internet() else { return Liaison::default() };
    let genre = match type_interface {
        6 => "cable",
        71 => "wifi",
        243 | 244 => "mobile",
        _ => "autre",
    };
    let vitesse = ligne_interface(luid).map(|ligne| ligne.TransmitLinkSpeed).filter(|v| *v != 0 && *v != u64::MAX)
        .map(|v| (v / 1_000_000) as f64);
    Liaison { genre: Some(genre), nom: Some(nom), vitesse, wifi: if genre == "wifi" { wifi(&guid) } else { None }, luid: Some(luid) }
}

// --- Le test (sur clic) ---

/// Le serveur de test refuse la mesure : trop de tests depuis cette connexion, le plus souvent.
#[derive(Clone, Debug, PartialEq)]
pub struct Refus {
    pub statut: u16,
    pub attente: Option<i64>, // en secondes
}

impl Refus {
    pub fn nouveau(statut: u16, attente: Option<&str>) -> Refus {
        let attente = attente.filter(|texte| !texte.is_empty() && texte.bytes().all(|o| o.is_ascii_digit()))
            .and_then(|texte| texte.parse().ok());
        Refus { statut, attente }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Panne {
    Refus(Refus),
    Reseau(String),
}

/// Variation moyenne d'un ping au suivant (ms) : une connexion irrégulière gêne les jeux et les appels vidéo.
pub fn gigue(durees: &[f64]) -> f64 {
    if durees.len() < 2 {
        return 0.0;
    }
    durees.windows(2).map(|paire| (paire[0] - paire[1]).abs()).sum::<f64>() / (durees.len() - 1) as f64
}

fn mediane(durees: &[f64]) -> f64 {
    let mut triees = durees.to_vec();
    triees.sort_by(f64::total_cmp);
    let milieu = triees.len() / 2;
    if triees.len() % 2 == 1 { triees[milieu] } else { (triees[milieu - 1] + triees[milieu]) / 2.0 }
}

/// Un relevé : (secondes depuis le début, octets passés depuis le début).
pub type Releve = (f64, i64);

/// Débit (Mbit/s) d'après des relevés, sans les premiers PART_CHAUFFE des données, où le débit monte encore en
/// puissance (sauf si la mesure a été trop courte pour ça).
pub fn debit_stable(releves: &[Releve]) -> Option<f64> {
    let &(fin, total) = releves.last()?;
    let mut depart = releves.iter().find(|(_, octets)| *octets as f64 >= PART_CHAUFFE * total as f64).copied().unwrap_or(releves[0]);
    if fin - depart.0 < 0.5 {
        depart = releves[0];
    }
    (total != 0 && fin > depart.0).then(|| (total - depart.1) as f64 * 8.0 / (fin - depart.0) / 1e6)
}

/// Un flux de données : il compte ses octets dans sa case, jusqu'à ce que la mesure soit finie.
pub type Flux = Arc<dyn Fn(&[AtomicI64], usize, &AtomicBool) -> Result<(), Panne> + Send + Sync>;

/// Débit (Mbit/s) de FLUX connexions en même temps, pendant `duree` secondes, ou moins une fois `limite`
/// octets passés.
///
/// `progression(avance, debit)` dix fois par seconde : part de la mesure faite (0 à 1) et débit jusque-là.
/// None si `arret()` devient vrai. Si une connexion échoue, la mesure aussi : avec moins de connexions, elle
/// serait trop basse.
pub fn mesurer_debit(flux: Flux, limite: i64, duree: f64, progression: &mut dyn FnMut(f64, Option<f64>), arret: &dyn Fn() -> bool)
                     -> Result<Option<f64>, Panne> {
    let octets: Arc<Vec<AtomicI64>> = Arc::new((0..FLUX).map(|_| AtomicI64::new(0)).collect()); // chacun sa case
    let fini = Arc::new(AtomicBool::new(false));
    let erreurs: Arc<std::sync::Mutex<Vec<Panne>>> = Arc::default();
    let fils: Vec<_> = (0..FLUX).map(|numero| {
        let (flux, octets, fini, erreurs) = (flux.clone(), octets.clone(), fini.clone(), erreurs.clone());
        // Détachés : un flux bloqué abandonne de lui-même, sans retarder la fin de la mesure.
        std::thread::spawn(move || {
            if let Err(panne) = flux(&octets, numero, &fini)
                && !fini.load(Ordering::Relaxed)
            {
                erreurs.lock().unwrap_or_else(|e| e.into_inner()).push(panne);
            }
        })
    }).collect();
    let debut = Instant::now();
    let mut releves: Vec<Releve> = vec![(0.0, 0)];
    let en_panne = || !erreurs.lock().unwrap_or_else(|e| e.into_inner()).is_empty();
    while !arret() && !en_panne() {
        std::thread::sleep(Duration::from_millis(100));
        let (maintenant, total) = (debut.elapsed().as_secs_f64(), octets.iter().map(|o| o.load(Ordering::Relaxed)).sum::<i64>());
        releves.push((maintenant, total));
        progression((maintenant / duree).max(total as f64 / limite as f64).min(1.0), debit_stable(&releves));
        if maintenant >= duree || total >= limite || fils.iter().all(|fil| fil.is_finished()) {
            break;
        }
    }
    fini.store(true, Ordering::Relaxed); // les flux s'arrêtent au bloc suivant
    if arret() {
        return Ok(None);
    }
    if let Some(panne) = erreurs.lock().unwrap_or_else(|e| e.into_inner()).first() {
        return Err(panne.clone());
    }
    debit_stable(&releves).map(Some).ok_or_else(|| Panne::Reseau("Aucune donnée n'est passée pendant le test".to_string()))
}

/// (instant, octets reçus et envoyés jusque-là) par l'interface, pour mesurer ce qui passe déjà.
fn trafic(lien: &Liaison) -> Option<(Instant, u64)> {
    let ligne = ligne_interface(lien.luid?)?;
    Some((Instant::now(), ligne.InOctets + ligne.OutOctets))
}

/// Débit moyen (Mbit/s) entre deux relevés de `trafic`.
fn debit_entre(avant: Option<(Instant, u64)>, apres: Option<(Instant, u64)>) -> f64 {
    let (Some(avant), Some(apres)) = (avant, apres) else { return 0.0 };
    let secondes = apres.0.duration_since(avant.0).as_secs_f64();
    if secondes <= 0.0 {
        return 0.0;
    }
    apres.1.saturating_sub(avant.1) as f64 * 8.0 / secondes / 1e6
}

#[derive(Clone, Debug, PartialEq)]
pub struct Test {
    pub liaison: Liaison,
    pub ping: f64,
    pub gigue: f64,
    pub descendant: f64,
    pub montant: f64,
    pub trafic: f64,
    pub duree: f64,
    pub date: NaiveDateTime,
    pub usages: Vec<(&'static str, bool)>,
    pub conseils: Vec<(String, Lien)>,
}

/// Le test n'a pas pu se faire : ce qu'on sait de la liaison, et l'explication.
#[derive(Clone, Debug, PartialEq)]
pub struct Impossible {
    pub liaison: Liaison,
    pub erreur: String,
}

/// Les mesures du réseau (les tests les remplacent).
pub trait Banc {
    fn liaison(&self) -> Liaison;
    fn trafic(&self, lien: &Liaison) -> Option<(Instant, u64)>;
    fn pings(&self, progression: &mut dyn FnMut(f64, Option<f64>), arret: &dyn Fn() -> bool) -> Result<Option<Vec<f64>>, Panne>;
    fn debit(&self, sens: &str, progression: &mut dyn FnMut(f64, Option<f64>), arret: &dyn Fn() -> bool) -> Result<Option<f64>, Panne>;
}

/// Teste la connexion : ping, puis débit descendant (téléchargement) et montant (envoi).
///
/// `progression(etape, avance, valeur)` : étape « ping », « descendant » ou « montant », part faite (0 à 1) et
/// valeur du moment (ms ou Mbit/s, None tant qu'elle n'est pas connue). Ok(None) si `arret()` devient vrai.
/// Sans réseau ou sans réponse du serveur : Err, avec l'explication.
#[allow(clippy::result_large_err)] // l'erreur garde la liaison pour l'afficher ; elle ne sert qu'une fois par test
pub fn scan_avec(banc: &dyn Banc, progression: &mut dyn FnMut(&str, f64, Option<f64>), arret: &dyn Fn() -> bool)
                 -> Result<Option<Test>, Impossible> {
    let debut = Instant::now();
    let lien = banc.liaison();
    if lien.genre.is_none() {
        return Err(Impossible { liaison: lien, erreur: "Ton PC n'est relié à aucun réseau : active le Wi-Fi ou branche un \
                                                         câble, puis relance le test.".to_string() });
    }
    type Mesures = (f64, f64, f64, f64, f64); // ping, gigue, descendant, montant, trafic d'avant
    let mesures = (|| -> Result<Option<Mesures>, Panne> {
        let avant = banc.trafic(&lien); // pendant les pings, la connexion est presque au repos
        let Some(durees) = banc.pings(&mut |avance, ping| progression("ping", avance, ping), arret)? else { return Ok(None) };
        let deja = debit_entre(avant, banc.trafic(&lien));
        let Some(descendant) = banc.debit("descendant", &mut |avance, valeur| progression("descendant", avance, valeur), arret)? else { return Ok(None) };
        let Some(montant) = banc.debit("montant", &mut |avance, valeur| progression("montant", avance, valeur), arret)? else { return Ok(None) };
        Ok(Some((mediane(&durees), gigue(&durees), descendant, montant, deja)))
    })();
    let (ping, gigue_, descendant, montant, deja) = match mesures {
        Ok(Some(mesures)) => mesures,
        Ok(None) => return Ok(None),
        Err(Panne::Refus(refus)) => {
            journal::avertissement("modules.connexion", &format!("Test de connexion refusé par le serveur : {} (attendre : {:?} s)", refus.statut, refus.attente));
            return Err(Impossible { liaison: lien, erreur: format!("Le serveur de test de Cloudflare refuse les tests trop rapprochés depuis \
                                                                     une même connexion : réessaie {}.", delai_lisible(refus.attente)) });
        }
        Err(Panne::Reseau(erreur)) => { // erreurs de réseau, certificat refusé compris
            journal::erreur("modules.connexion", &format!("Test de connexion impossible : {erreur}"));
            return Err(Impossible { liaison: lien, erreur: "Le serveur de test n'a pas répondu : internet ne passe pas sur ce réseau \
                                                             en ce moment (box déconnectée, page de connexion d'un hôtel ou d'une \
                                                             gare, pare-feu…). Si ça dure, redémarre la box.".to_string() });
        }
    };
    let mut test = Test { liaison: lien, ping, gigue: gigue_, descendant, montant, trafic: deja, duree: debut.elapsed().as_secs_f64(),
                          date: Local::now().naive_local(), usages: Vec::new(), conseils: Vec::new() };
    test.usages = usages(&test);
    test.conseils = conseils(&test);
    journal::info("modules.connexion", &format!("Test de connexion : ping {ping:.0} ms, {descendant:.1} Mbit/s en téléchargement, {montant:.1} Mbit/s en envoi ({})",
                                                test.liaison.genre.unwrap_or("")));
    Ok(Some(test))
}

/// Le vrai banc : le serveur de Cloudflare.
#[cfg(not(test))]
pub struct BancReel;

#[cfg(not(test))]
fn adresse_serveur() -> Result<SocketAddr, Panne> {
    (SERVEUR, PORT).to_socket_addrs().map_err(|e| Panne::Reseau(e.to_string()))?.next()
        .ok_or_else(|| Panne::Reseau("adresse du serveur introuvable".to_string()))
}

#[cfg(not(test))]
fn agent_test() -> ureq::Agent {
    // Le corps est lu tant que la mesure dure : un flux bloqué abandonne au bout de 30 s.
    crate::modules::mise_a_jour::agent_avec(Duration::from_secs(DELAI), Some(Duration::from_secs(30)))
}

#[cfg(not(test))]
fn verifier(reponse: &ureq::http::Response<ureq::Body>) -> Result<(), Panne> {
    if reponse.status() == 200 {
        return Ok(());
    }
    let attente = reponse.headers().get("Retry-After").and_then(|valeur| valeur.to_str().ok());
    Err(Panne::Refus(Refus::nouveau(reponse.status().as_u16(), attente)))
}

/// Un flux de téléchargement : demande des données de test jusqu'à la fin, en comptant les octets reçus.
#[cfg(not(test))]
fn telecharger(octets: &[AtomicI64], numero: usize, fini: &AtomicBool) -> Result<(), Panne> {
    let agent = agent_test();
    let adresse = format!("https://{SERVEUR}/__down?bytes={TAILLE_REQUETE_DESCENDANT}");
    let mut tampon = vec![0u8; BLOC as usize];
    while !fini.load(Ordering::Relaxed) {
        let mut reponse = agent.get(&adresse).header("User-Agent", ENTETE_AGENT).call()
            .map_err(|e| Panne::Reseau(e.to_string()))?;
        verifier(&reponse)?;
        let mut corps = reponse.body_mut().with_config().limit(u64::MAX).reader();
        while !fini.load(Ordering::Relaxed) {
            let lus = corps.read(&mut tampon).map_err(|e| Panne::Reseau(e.to_string()))?;
            if lus == 0 {
                break;
            }
            octets[numero].fetch_add(lus as i64, Ordering::Relaxed);
        }
    }
    Ok(())
}

/// Les données envoyées : un morceau tiré au hasard, répété, compté à mesure qu'il part.
#[cfg(not(test))]
struct Envoi<'a> {
    morceau: Vec<u8>,
    position: usize,
    reste: i64,
    octets: &'a AtomicI64,
    fini: &'a AtomicBool,
}

#[cfg(not(test))]
impl Read for Envoi<'_> {
    fn read(&mut self, tampon: &mut [u8]) -> std::io::Result<usize> {
        if self.reste <= 0 || self.fini.load(Ordering::Relaxed) {
            return Ok(0);
        }
        let nombre = tampon.len().min(self.morceau.len() - self.position).min(self.reste as usize);
        tampon[..nombre].copy_from_slice(&self.morceau[self.position..self.position + nombre]);
        self.position = (self.position + nombre) % self.morceau.len();
        self.reste -= nombre as i64;
        self.octets.fetch_add(nombre as i64, Ordering::Relaxed);
        Ok(nombre)
    }
}

/// Un morceau de données tirées au hasard, par le générateur de Windows.
#[cfg(not(test))]
fn morceau_au_hasard(taille: usize) -> Vec<u8> {
    let mut morceau = vec![0u8; taille];
    unsafe { windows_sys::Win32::Security::Cryptography::BCryptGenRandom(
        std::ptr::null_mut(), morceau.as_mut_ptr(), taille as u32,
        windows_sys::Win32::Security::Cryptography::BCRYPT_USE_SYSTEM_PREFERRED_RNG) };
    morceau
}

/// Un flux d'envoi : envoie des données tirées au hasard jusqu'à la fin, en comptant les octets partis.
#[cfg(not(test))]
fn envoyer(octets: &[AtomicI64], numero: usize, fini: &AtomicBool) -> Result<(), Panne> {
    let agent = agent_test();
    let adresse = format!("https://{SERVEUR}/__up");
    let morceau = morceau_au_hasard(BLOC as usize);
    while !fini.load(Ordering::Relaxed) {
        let mut envoi = Envoi { morceau: morceau.clone(), position: 0, reste: TAILLE_REQUETE_MONTANT, octets: &octets[numero], fini };
        let reponse = agent.post(&adresse).header("User-Agent", ENTETE_AGENT).header("Content-Type", "application/octet-stream")
            .header("Content-Length", TAILLE_REQUETE_MONTANT.to_string()).send(ureq::SendBody::from_reader(&mut envoi));
        if fini.load(Ordering::Relaxed) {
            break; // envoi interrompu : la réponse n'arrivera pas
        }
        let mut reponse = reponse.map_err(|e| Panne::Reseau(e.to_string()))?;
        verifier(&reponse)?;
        let _ = reponse.body_mut().read_to_vec();
    }
    Ok(())
}

#[cfg(not(test))]
impl Banc for BancReel {
    fn liaison(&self) -> Liaison {
        liaison()
    }

    fn trafic(&self, lien: &Liaison) -> Option<(Instant, u64)> {
        trafic(lien)
    }

    /// Durées (ms) d'ouverture d'une connexion avec le serveur : un aller-retour sur le réseau, comme un ping.
    fn pings(&self, progression: &mut dyn FnMut(f64, Option<f64>), arret: &dyn Fn() -> bool) -> Result<Option<Vec<f64>>, Panne> {
        let adresse = adresse_serveur()?;
        let mut durees = Vec::new();
        for numero in 0..NB_PINGS {
            if arret() {
                return Ok(None);
            }
            let debut = Instant::now();
            TcpStream::connect_timeout(&adresse, Duration::from_secs(DELAI)).map_err(|e| Panne::Reseau(e.to_string()))?;
            durees.push(debut.elapsed().as_secs_f64() * 1000.0);
            progression((numero + 1) as f64 / NB_PINGS as f64, Some(mediane(&durees)));
            std::thread::sleep(Duration::from_millis(ECART_PINGS));
        }
        Ok(Some(durees))
    }

    fn debit(&self, sens: &str, progression: &mut dyn FnMut(f64, Option<f64>), arret: &dyn Fn() -> bool) -> Result<Option<f64>, Panne> {
        let (flux, limite): (Flux, i64) = if sens == "descendant" { (Arc::new(telecharger), LIMITE_DESCENDANT) } else { (Arc::new(envoyer), LIMITE_MONTANT) };
        mesurer_debit(flux, limite, DUREE_MESURE, progression, arret)
    }
}

/// Aucun test n'utilise le réseau.
#[cfg(test)]
pub struct BancReel;

#[cfg(test)]
impl Banc for BancReel {
    fn liaison(&self) -> Liaison {
        panic!("un test a tenté d'utiliser le réseau")
    }

    fn trafic(&self, _lien: &Liaison) -> Option<(Instant, u64)> {
        panic!("un test a tenté d'utiliser le réseau")
    }

    fn pings(&self, _progression: &mut dyn FnMut(f64, Option<f64>), _arret: &dyn Fn() -> bool) -> Result<Option<Vec<f64>>, Panne> {
        panic!("un test a tenté d'utiliser le réseau")
    }

    fn debit(&self, _sens: &str, _progression: &mut dyn FnMut(f64, Option<f64>), _arret: &dyn Fn() -> bool) -> Result<Option<f64>, Panne> {
        panic!("un test a tenté d'utiliser le réseau")
    }
}

// --- Ce que le test veut dire, en français simple ---

/// « 1 201 » : chiffres groupés par trois, à la française.
pub fn chiffres_groupes(nombre: i64) -> String {
    let texte = nombre.abs().to_string();
    let mut sortie = String::new();
    for (position, chiffre) in texte.chars().enumerate() {
        if position > 0 && (texte.len() - position).is_multiple_of(3) {
            sortie.push('\u{202f}');
        }
        sortie.push(chiffre);
    }
    if nombre < 0 { format!("-{sortie}") } else { sortie }
}

/// « 4,6 », « 212 », « 1 201 » (Mbit/s).
pub fn nombre_debit(debit: f64) -> String {
    if debit < 10.0 {
        return format!("{debit:.1}").replace('.', ",");
    }
    chiffres_groupes(debit.round_ties_even() as i64)
}

/// « dans une heure environ », « dans 5 minutes »… d'après l'attente demandée par le serveur.
pub fn delai_lisible(secondes: Option<i64>) -> String {
    let Some(secondes) = secondes else { return "dans un moment".to_string() };
    if secondes >= 45 * 60 {
        let heures = (secondes as f64 / 3600.0).round_ties_even() as i64;
        return if heures <= 1 { "dans une heure environ".to_string() } else { format!("dans {heures} heures environ") };
    }
    let minutes = ((secondes as f64 / 60.0).round_ties_even() as i64).max(1);
    if minutes == 1 { "dans une minute".to_string() } else { format!("dans {minutes} minutes") }
}

pub fn mot_signal(signal: u32) -> &'static str {
    match signal {
        80.. => "excellent",
        60.. => "bon",
        40.. => "moyen",
        _ => "faible",
    }
}

/// Lignes de « Ta liaison avec la box » : (nom, valeur, précision éventuelle).
pub fn description(lien: &Liaison) -> Vec<(String, String, String)> {
    let ligne = |nom: &str, valeur: String, detail: &str| (nom.to_string(), valeur, detail.to_string());
    let Some(genre) = lien.genre else {
        return vec![ligne("Connexion", "Aucune".to_string(), "Le PC n'est relié à aucun réseau : active le Wi-Fi ou branche un câble.")];
    };
    let mut lignes = vec![ligne("Connexion", nom_genre(genre).to_string(), "")];
    if let Some(wifi_) = &lien.wifi {
        lignes.push(ligne("Signal Wi-Fi", format!("{} % ({})", wifi_.signal, mot_signal(wifi_.signal)), ""));
        let genre_wifi: Vec<&str> = [wifi_.bande, wifi_.norme].into_iter().flatten().collect();
        if !genre_wifi.is_empty() {
            lignes.push(ligne("Type de Wi-Fi", genre_wifi.join(" · "), ""));
        }
    }
    if let Some(vitesse) = lien.vitesse {
        lignes.push(ligne("Vitesse de la liaison", format!("{} Mbit/s", nombre_debit(vitesse)),
                          "Le maximum possible entre le PC et la box, pas la vitesse d'internet."));
    }
    lignes
}

/// (couleur, mot, phrase) d'après le débit de téléchargement, celui qui compte le plus au quotidien.
pub fn niveau(test: &Test) -> (&'static str, &'static str, &'static str) {
    let debit = test.descendant;
    if debit < 8.0 {
        ("rouge", "Lente", "Ta connexion est lente : les pages et les vidéos risquent de charger lentement.")
    } else if debit < 30.0 {
        ("orange", "Correcte", "Ta connexion suffit pour le web et la vidéo en HD, mais elle peut saturer avec plusieurs appareils à la fois.")
    } else if debit < 100.0 {
        ("vert", "Rapide", "Ta connexion est rapide : vidéo en 4K et gros téléchargements passent sans souci.")
    } else {
        ("vert", "Très rapide", "Ta connexion est très rapide : de quoi tout faire, même à plusieurs à la fois.")
    }
}

/// Ce que la connexion permet : (usage, possible). Débits en Mbit/s, ping et gigue en ms.
pub fn usages(m: &Test) -> Vec<(&'static str, bool)> {
    vec![
        ("Navigation web et e-mails", m.descendant >= 2.0),
        ("Vidéo en HD (YouTube, Netflix…)", m.descendant >= 5.0),
        ("Vidéo en 4K", m.descendant >= 25.0),
        ("Appels vidéo (Teams, Zoom, Discord…)", m.descendant >= 3.0 && m.montant >= 3.0 && m.ping <= 150.0),
        ("Jeux en ligne", m.descendant >= 5.0 && m.ping <= 60.0 && m.gigue <= 30.0),
        ("Envoi de gros fichiers (sauvegarde en ligne, vidéos)", m.montant >= 20.0),
    ]
}

/// Ce qui ralentit la connexion et comment y remédier : (texte, lien vers les Paramètres ou None), du plus utile
/// au moins utile, trois au plus.
pub fn conseils(test: &Test) -> Vec<(String, Lien)> {
    let lien = &test.liaison;
    let wifi_ = lien.wifi.as_ref();
    let (descendant, ping) = (test.descendant, test.ping);
    // Le débit atteint la moitié de la vitesse de la liaison (son maximum réel) : c'est la liaison qui limite.
    let liaison_saturee = lien.vitesse.is_some_and(|vitesse| descendant >= vitesse / 2.0);
    let mut trouves = Vec::new();
    if let Some(faible) = wifi_.filter(|w| w.signal < 40) {
        trouves.push((format!("Le signal Wi-Fi est faible ({} %) : rapproche le PC de la box, ou dégage ce \
                               qui les sépare (murs épais, étages, meuble en métal). Un câble réseau donne toujours le \
                               meilleur débit.", faible.signal), None));
    } else if lien.genre == Some("wifi") && liaison_saturee && lien.vitesse.is_some_and(|vitesse| vitesse < 300.0) {
        trouves.push((format!("La liaison Wi-Fi entre le PC et la box plafonne à {} Mbit/s : \
                               c'est elle qui limite le débit. Rapproche-toi de la box, ou branche un câble réseau pour \
                               profiter de tout ton abonnement.", nombre_debit(lien.vitesse.unwrap_or(0.0))), None));
    }
    if wifi_.is_some_and(|w| w.bande == Some("2,4 GHz")) {
        trouves.push(("Ton PC est connecté au Wi-Fi en 2,4 GHz : cette bande porte loin mais va moins vite. Si ta \
                       box propose aussi un réseau en 5 GHz (souvent le même nom, suivi de « 5G »), choisis-le \
                       quand tu es près de la box.".to_string(), lien_wifi()));
    }
    if ping > 100.0 || test.gigue > 30.0 {
        trouves.push((format!("La connexion met du temps à réagir (ping de {ping:.0} ms, variations de {:.0} ms) : \
                               gênant pour les jeux en ligne et les appels vidéo. C'est normal en 4G ou par satellite ; \
                               sinon, vérifie qu'aucun autre appareil ne télécharge en même temps, puis redémarre la box.",
                              test.gigue), None));
    }
    let bonne_liaison = lien.genre == Some("cable") || wifi_.is_some_and(|w| w.signal >= 60);
    if descendant < 10.0 && bonne_liaison && !liaison_saturee {
        trouves.push(("Le débit est faible alors que la liaison avec la box est bonne : le ralentissement vient de \
                       la box ou de l'abonnement. Redémarre la box ; si rien ne change, compare avec le débit promis \
                       par ton fournisseur d'accès et contacte-le.".to_string(), None));
    }
    trouves.truncate(3);
    trouves
}

/// Mise en garde sur la mesure elle-même : d'autres programmes utilisaient déjà la connexion.
pub fn remarque(test: &Test) -> Option<String> {
    (test.trafic >= SEUIL_TRAFIC).then(|| format!(
        "D'autres programmes utilisaient déjà la connexion au début du test (environ {} Mbit/s : mise à jour, jeu qui se \
         télécharge, vidéo…) : le vrai débit est sans doute un peu plus élevé. Relance le test une fois ces téléchargements finis.",
        nombre_debit(test.trafic)))
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    fn lien(genre: Option<&'static str>, vitesse: Option<f64>, signal: u32, bande: Option<&'static str>, norme: Option<&'static str>) -> Liaison {
        Liaison { genre, nom: genre.map(|_| "Wi-Fi".to_string()), vitesse,
                  wifi: (genre == Some("wifi")).then_some(Wifi { signal, bande, norme }), luid: None }
    }

    fn wifi_normal() -> Liaison {
        lien(Some("wifi"), Some(1201.0), 78, Some("5 GHz"), Some("Wi-Fi 6"))
    }

    fn mesures(descendant: f64, montant: f64, ping: f64, gigue: f64, trafic: f64, liaison: Liaison) -> Test {
        Test { liaison, ping, gigue, descendant, montant, trafic, duree: 0.0, date: NaiveDateTime::default(), usages: Vec::new(), conseils: Vec::new() }
    }

    fn normal() -> Test {
        mesures(500.0, 250.0, 20.0, 3.0, 0.0, wifi_normal())
    }

    #[test]
    fn bande_d_apres_le_canal() {
        assert_eq!(bande(100, 10, 1201.0), Some("5 GHz")); // le PC de l'utilisateur
        assert_eq!(bande(6, 7, 144.0), Some("2,4 GHz"));
        assert_eq!(bande(1, 10, 287.0), Some("2,4 GHz")); // canal 1 en Wi-Fi 6 : 2,4 GHz à ce débit
        assert_eq!(bande(1, 10, 1201.0), None); // ou 6 GHz : on ne tranche pas
        assert_eq!(bande(37, 10, 2402.0), Some("6 GHz")); // pas de canal 37 en 5 GHz
        assert_eq!(bande(149, 10, 1201.0), None); // 5 ou 6 GHz
        assert_eq!(bande(149, 8, 866.0), Some("5 GHz")); // le Wi-Fi 5 n'a pas de 6 GHz
        assert_eq!(bande(0, 7, 0.0), None);
    }

    #[test]
    fn normes() {
        assert_eq!(norme(10, Some("6 GHz")), Some("Wi-Fi 6E"));
        assert_eq!(norme(10, Some("5 GHz")), Some("Wi-Fi 6"));
        assert_eq!(norme(10, None), Some("Wi-Fi 6"));
        assert_eq!((norme(8, None), norme(11, None)), (Some("Wi-Fi 5"), Some("Wi-Fi 7")));
        assert_eq!(norme(6, Some("2,4 GHz")), Some("ancien Wi-Fi (802.11g)"));
        assert_eq!(norme(99, None), None);
    }

    #[test]
    fn liaison_reelle() {
        // Lue auprès de Windows, sans rien envoyer : elle marche sur tout PC, relié à un réseau ou non.
        let lu = liaison();
        assert!([None, Some("wifi"), Some("cable"), Some("mobile"), Some("autre")].contains(&lu.genre));
        assert!(lu.wifi.is_none_or(|w| w.signal <= 100));
    }

    #[test]
    fn calcul_de_la_gigue() {
        assert!((gigue(&[20.0, 22.0, 21.0, 25.0]) - 7.0 / 3.0).abs() < 1e-9);
        assert_eq!(gigue(&[20.0]), 0.0);
    }

    #[test]
    fn debit_sans_la_montee_en_puissance() {
        // 1 Mo la première seconde, puis 10 Mo par seconde : les 30 premiers % des données ne comptent pas.
        let releves = [(0.0, 0), (1.0, 1_000_000), (2.0, 11_000_000), (3.0, 21_000_000), (4.0, 31_000_000)];
        assert!((debit_stable(&releves).unwrap() - 80.0).abs() < 1e-9); // 20 Mo en 2 s
        // Mesure trop courte pour écarter le début : tout compte.
        assert!((debit_stable(&[(0.0, 0), (0.2, 1_000_000), (0.4, 3_000_000)]).unwrap() - 60.0).abs() < 1e-9);
        assert_eq!(debit_stable(&[(0.0, 0), (1.0, 0)]), None);
    }

    /// Faux flux : 64 Kio par milliseconde, jusqu'à la fin de la mesure.
    fn flux_rapide() -> Flux {
        Arc::new(|octets, numero, fini| {
            while !fini.load(Ordering::Relaxed) {
                octets[numero].fetch_add(BLOC, Ordering::Relaxed);
                std::thread::sleep(Duration::from_millis(1));
            }
            Ok(())
        })
    }

    #[test]
    fn mesure_du_debit() {
        let mut avances = Vec::new();
        let debit = mesurer_debit(flux_rapide(), 1_000_000_000_000, 0.6, &mut |avance, _| avances.push(avance), &|| false).unwrap().unwrap();
        assert!(debit > 0.0);
        assert!((avances.last().unwrap() - 1.0).abs() <= 0.2);
    }

    #[test]
    fn mesure_arretee_a_la_limite_de_donnees() {
        let debut = Instant::now();
        assert!(mesurer_debit(flux_rapide(), 2_000_000, 30.0, &mut |_, _| {}, &|| false).unwrap().unwrap() > 0.0);
        assert!(debut.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn mesure_arretee_par_l_utilisateur() {
        let debut = Instant::now();
        let arret = move || debut.elapsed() > Duration::from_millis(300);
        assert_eq!(mesurer_debit(flux_rapide(), 1_000_000_000_000, 30.0, &mut |_, _| {}, &arret), Ok(None));
    }

    #[test]
    fn un_flux_qui_echoue_fait_echouer_la_mesure() {
        let rapide = flux_rapide();
        let casse: Flux = Arc::new(move |octets, numero, fini| {
            if numero == 2 {
                return Err(Panne::Refus(Refus::nouveau(429, Some("60"))));
            }
            rapide(octets, numero, fini)
        });
        assert!(matches!(mesurer_debit(casse, 1_000_000_000_000, 30.0, &mut |_, _| {}, &|| false), Err(Panne::Refus(_))));
    }

    #[test]
    fn refus_du_serveur() {
        assert_eq!(Refus::nouveau(429, Some("3566")).attente, Some(3566));
        assert_eq!(Refus::nouveau(403, None).attente, None);
        assert_eq!(Refus::nouveau(429, Some("Wed, 21 Oct 2026 07:28:00 GMT")).attente, None);
    }

    #[test]
    fn delais_lisibles() {
        assert_eq!(delai_lisible(None), "dans un moment");
        assert_eq!(delai_lisible(Some(20)), "dans une minute");
        assert_eq!(delai_lisible(Some(60)), "dans une minute");
        assert_eq!(delai_lisible(Some(600)), "dans 10 minutes");
        assert_eq!(delai_lisible(Some(3566)), "dans une heure environ");
        assert_eq!(delai_lisible(Some(3 * 3600)), "dans 3 heures environ");
    }

    /// Remplace les mesures du réseau.
    struct FauxBanc {
        lien: Liaison,
        pings: Result<Option<Vec<f64>>, Panne>,
        debits: RefCell<Vec<Result<Option<f64>, Panne>>>,
    }

    impl FauxBanc {
        fn normal() -> Self {
            FauxBanc { lien: wifi_normal(), pings: Ok(Some(vec![20.0, 22.0, 19.0])), debits: RefCell::new(vec![Ok(Some(512.0)), Ok(Some(255.0))]) }
        }
    }

    impl Banc for FauxBanc {
        fn liaison(&self) -> Liaison {
            self.lien.clone()
        }

        fn trafic(&self, _lien: &Liaison) -> Option<(Instant, u64)> {
            None
        }

        fn pings(&self, progression: &mut dyn FnMut(f64, Option<f64>), _arret: &dyn Fn() -> bool) -> Result<Option<Vec<f64>>, Panne> {
            progression(1.0, Some(20.0));
            self.pings.clone()
        }

        fn debit(&self, _sens: &str, progression: &mut dyn FnMut(f64, Option<f64>), _arret: &dyn Fn() -> bool) -> Result<Option<f64>, Panne> {
            progression(1.0, Some(1.0));
            self.debits.borrow_mut().remove(0)
        }
    }

    #[allow(clippy::result_large_err)]
    fn lancer(banc: &FauxBanc) -> Result<Option<Test>, Impossible> {
        scan_avec(banc, &mut |_, _, _| {}, &|| false)
    }

    #[test]
    fn test_complet() {
        let mut etapes = Vec::new();
        let r = scan_avec(&FauxBanc::normal(), &mut |etape, _, _| etapes.push(etape.to_string()), &|| false).unwrap().unwrap();
        assert_eq!(etapes, ["ping", "descendant", "montant"]);
        assert_eq!((r.ping, r.descendant, r.montant), (20.0, 512.0, 255.0));
        assert!((r.gigue - 2.5).abs() < 1e-9);
        assert_eq!(r.trafic, 0.0);
        assert!(r.usages.iter().all(|(_, possible)| *possible) && r.conseils.is_empty());
        assert_eq!(r.liaison, wifi_normal());
    }

    #[test]
    fn sans_reseau() {
        let banc = FauxBanc { lien: Liaison::default(), ..FauxBanc::normal() };
        assert!(lancer(&banc).unwrap_err().erreur.starts_with("Ton PC n'est relié à aucun réseau"));
    }

    #[test]
    fn serveur_injoignable() {
        let banc = FauxBanc { pings: Err(Panne::Reseau("nom inconnu".to_string())), ..FauxBanc::normal() };
        assert!(lancer(&banc).unwrap_err().erreur.starts_with("Le serveur de test n'a pas répondu"));
    }

    #[test]
    fn trop_de_tests() {
        let banc = FauxBanc { debits: RefCell::new(vec![Err(Panne::Refus(Refus::nouveau(429, Some("3566")))), Ok(Some(0.0))]), ..FauxBanc::normal() };
        assert_eq!(lancer(&banc).unwrap_err().erreur,
                   "Le serveur de test de Cloudflare refuse les tests trop rapprochés depuis une même connexion : réessaie dans une heure environ.");
    }

    #[test]
    fn test_arrete() {
        let banc = FauxBanc { pings: Ok(None), ..FauxBanc::normal() };
        assert_eq!(lancer(&banc), Ok(None));
    }

    #[test]
    fn textes() {
        assert_eq!((nombre_debit(4.56), nombre_debit(212.4)), ("4,6".to_string(), "212".to_string()));
        assert_eq!(nombre_debit(1201.0), "1\u{202f}201");
        assert_eq!([90, 70, 45, 20].map(mot_signal), ["excellent", "bon", "moyen", "faible"]);
        let mots = [3.0, 20.0, 60.0, 500.0].map(|d| {
            let (couleur, mot, _) = niveau(&mesures(d, 250.0, 20.0, 3.0, 0.0, wifi_normal()));
            (couleur, mot)
        });
        assert_eq!(mots, [("rouge", "Lente"), ("orange", "Correcte"), ("vert", "Rapide"), ("vert", "Très rapide")]);
    }

    #[test]
    fn ce_que_la_connexion_permet() {
        let r = usages(&mesures(15.0, 2.0, 80.0, 3.0, 0.0, wifi_normal()));
        assert_eq!(r, [("Navigation web et e-mails", true), ("Vidéo en HD (YouTube, Netflix…)", true), ("Vidéo en 4K", false),
                       ("Appels vidéo (Teams, Zoom, Discord…)", false), ("Jeux en ligne", false),
                       ("Envoi de gros fichiers (sauvegarde en ligne, vidéos)", false)]);
    }

    #[test]
    fn conseils_selon_le_cas() {
        assert!(conseils(&normal()).is_empty());
        let m = |d: f64, p: f64, g: f64, l: Liaison| mesures(d, 250.0, p, g, 0.0, l);
        let faible = conseils(&m(6.0, 20.0, 3.0, lien(Some("wifi"), Some(72.0), 32, Some("2,4 GHz"), Some("Wi-Fi 6"))));
        assert_eq!(faible.len(), 2);
        assert!(faible[0].0.starts_with("Le signal Wi-Fi est faible ") && faible[1].0.starts_with("Ton PC est connecté au Wi-F"));
        assert_eq!(faible[1].1, lien_wifi()); // où choisir le réseau 5 GHz
        // Bon signal, mais une liaison qui plafonne : c'est elle qui limite.
        let plafond = conseils(&m(80.0, 20.0, 3.0, lien(Some("wifi"), Some(144.0), 78, Some("5 GHz"), Some("Wi-Fi 6"))));
        assert!(plafond[0].0.starts_with("La liaison Wi-Fi entre le PC et la box plafonne à 144 Mbit/s"));
        let lent = conseils(&m(500.0, 120.0, 8.0, wifi_normal()));
        assert!(lent[0].0.starts_with("La connexion met du temps à réagir (ping de 120 ms"));
        let fournisseur = conseils(&m(4.0, 20.0, 3.0, lien(Some("cable"), Some(1000.0), 0, None, None)));
        assert!(fournisseur[0].0.starts_with("Le débit est faible alors que la liaison avec la box est bonne"));
        // Débit faible, mais c'est la liaison Wi-Fi qui limite : pas la faute du fournisseur.
        let sature = conseils(&m(8.0, 20.0, 3.0, lien(Some("wifi"), Some(12.0), 78, Some("5 GHz"), Some("Wi-Fi 6"))));
        assert!(sature[0].0.starts_with("La liaison Wi-Fi entre le PC et la box plafonne à 12 Mbit/s"));
        let tout = conseils(&m(4.0, 150.0, 3.0, lien(Some("wifi"), Some(1201.0), 30, Some("2,4 GHz"), Some("Wi-Fi 6"))));
        assert_eq!(tout.len(), 3); // trois au plus
    }

    #[test]
    fn remarque_sur_le_trafic_deja_la() {
        assert_eq!(remarque(&mesures(500.0, 250.0, 20.0, 3.0, 0.5, wifi_normal())), None);
        assert!(remarque(&mesures(500.0, 250.0, 20.0, 3.0, 4.2, wifi_normal())).unwrap()
            .starts_with("D'autres programmes utilisaient déjà la connexion au début du test (environ 4,2 Mbit/s"));
    }

    #[test]
    fn description_de_la_liaison() {
        assert_eq!(description(&Liaison::default()), [("Connexion".to_string(), "Aucune".to_string(),
            "Le PC n'est relié à aucun réseau : active le Wi-Fi ou branche un câble.".to_string())]);
        let lignes = description(&wifi_normal());
        assert_eq!(lignes.iter().map(|l| l.0.as_str()).collect::<Vec<_>>(), ["Connexion", "Signal Wi-Fi", "Type de Wi-Fi", "Vitesse de la liaison"]);
        assert_eq!(lignes[1].1, "78 % (bon)");
        assert_eq!(lignes[2].1, "5 GHz · Wi-Fi 6");
        let cable = description(&lien(Some("cable"), Some(1000.0), 0, None, None));
        assert_eq!((cable[0].1.as_str(), cable[1].1.as_str()), ("Câble réseau (Ethernet)", "1\u{202f}000 Mbit/s"));
        let sans = description(&lien(Some("wifi"), None, 78, None, None));
        assert_eq!(sans[1..].iter().map(|l| l.1.as_str()).collect::<Vec<_>>(), ["78 % (bon)"]);
    }
}
