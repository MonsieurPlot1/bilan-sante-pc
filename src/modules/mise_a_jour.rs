//! Mises à jour : signale une nouvelle version publiée sur GitHub et l'installe sur demande.
//!
//! Au lancement, une seule requête demande à GitHub la liste des versions publiées : elle ne contient que le nom de
//! l'application et sa version, rien sur le PC ni sur l'utilisateur. L'installation se fait seulement sur clic :
//! l'installateur de la nouvelle version (installateur.iss) est téléchargé depuis GitHub dans le dossier de l'application,
//! vérifié (taille et empreinte SHA-256 données par GitHub), puis lancé sans questions. L'application se ferme,
//! l'installateur la remplace dans son dossier, puis la rouvre (même en cas d'échec, pour le signaler).
//! Rien d'autre n'est modifié : l'historique et les réglages sont dans %LOCALAPPDATA%, pas dans ce dossier.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::config;
use crate::journal;

#[cfg(test)]
pub const DEPOT: &str = "MonsieurPlot1/bilan-sante-pc";
pub const PAGE: &str = "https://github.com/MonsieurPlot1/bilan-sante-pc/releases";
/// Seule adresse d'où un fichier est téléchargé.
pub const ORIGINE: &str = "https://github.com/MonsieurPlot1/bilan-sante-pc/releases/download/";
const API: &str = "https://api.github.com/repos/MonsieurPlot1/bilan-sante-pc/releases?per_page=20"; // les plus récentes d'abord
const DELAI: u64 = 15; // secondes sans réponse de GitHub avant d'abandonner

pub const PREFIXE_INSTALLATEUR: &str = "BilanSantePC-Installation-"; // BilanSantePC-Installation-vX.Y.Z.exe, joint à chaque version
#[cfg(test)]
pub const NOM_EXE: &str = "BilanSantePC.exe"; // nom donné par installateur.iss
const TAILLE_MAX: i64 = 500 * 1024 * 1024; // au-delà, ce n'est pas l'application
const BLOC: usize = 256 * 1024;

// Dans le dossier de l'application, le temps d'une mise à jour (effacés au lancement suivant).
pub const TEMPORAIRE: &str = ".mise-a-jour"; // installateur téléchargé
pub const ANCIENNE: &str = ".ancienne-version"; // ancienne version, mise de côté par installateur.iss pendant le remplacement
const ESSAIS: u32 = 10; // un dossier tout juste libéré peut rester bloqué un instant (antivirus) : on réessaie
const PAUSE: Duration = Duration::from_millis(500);

// Installateur lancé sans questions (seulement sa barre de progression) ; il attend la fin du processus /ATTENDRE.
const OPTIONS_INSTALLATEUR: [&str; 3] = ["/SILENT", "/SUPPRESSMSGBOXES", "/NORESTART"];
pub const ARGUMENT_FAITE: &str = "--mise-a-jour-faite"; // donnés par l'installateur en rouvrant l'application
pub const ARGUMENT_RATEE: &str = "--mise-a-jour-ratee";

/// Agent HTTPS de l'application, avec les certificats de Windows. Il rend aussi les réponses d'erreur : c'est à
/// l'appelant de les regarder. `corps` : durée maximale pour lire tout le corps d'une réponse.
pub fn agent_avec(delai: Duration, corps: Option<Duration>) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(delai))
        .timeout_recv_response(Some(delai))
        .timeout_recv_body(corps)
        .http_status_as_error(false)
        .tls_config(ureq::tls::TlsConfig::builder().provider(ureq::tls::TlsProvider::NativeTls)
            .root_certs(ureq::tls::RootCerts::PlatformVerifier).build())
        .build()
        .new_agent()
}

/// Agent pour de petites réponses, lues en entier avant le délai.
pub fn agent(delai: Duration) -> ureq::Agent {
    agent_avec(delai, Some(delai))
}

/// Lit un gros téléchargement dans un fil à part : une connexion qui ne donne plus rien pendant `delai` est une erreur
/// (le délai d'ureq, lui, vaut pour tout le corps de la réponse, et un fichier met le temps qu'il faut). Il renvoie chaque
/// morceau lu ; un fil bloqué finit avec l'application.
pub struct LectureSurveillee {
    morceaux: mpsc::Receiver<std::io::Result<Vec<u8>>>,
    delai: Duration,
}

impl LectureSurveillee {
    pub fn nouvelle(mut source: Box<dyn Read + Send>, bloc: usize, delai: Duration) -> Self {
        let (envoi, morceaux) = mpsc::sync_channel(4);
        std::thread::spawn(move || {
            let mut tampon = vec![0u8; bloc];
            loop {
                match source.read(&mut tampon) {
                    Ok(0) => return,
                    Ok(nombre) => {
                        if envoi.send(Ok(tampon[..nombre].to_vec())).is_err() {
                            return; // l'appelant a abandonné
                        }
                    }
                    Err(erreur) => {
                        let _ = envoi.send(Err(erreur));
                        return;
                    }
                }
            }
        });
        LectureSurveillee { morceaux, delai }
    }

    /// Le morceau suivant, None à la fin du fichier.
    pub fn suivant(&self) -> std::io::Result<Option<Vec<u8>>> {
        match self.morceaux.recv_timeout(self.delai) {
            Ok(morceau) => morceau.map(Some),
            Err(mpsc::RecvTimeoutError::Disconnected) => Ok(None),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "plus aucune donnée reçue"))
            }
        }
    }
}

/// Le téléchargement n'a pas abouti.
#[derive(Debug)]
pub enum Echec {
    /// Le fichier téléchargé n'est pas celui publié, ou ne contient pas l'application.
    Invalide(String),
    Autre(String),
}

impl std::fmt::Display for Echec {
    fn fmt(&self, sortie: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Echec::Invalide(texte) | Echec::Autre(texte) => write!(sortie, "{texte}"),
        }
    }
}

/// Le fichier joint à une version publiée, avec son empreinte.
#[derive(Clone, Debug, PartialEq)]
pub struct Fichier {
    pub nom: String,
    pub url: String,
    pub taille: i64,
    pub empreinte: String,
}

/// Une version publiée plus récente que celle-ci.
#[derive(Clone, Debug, PartialEq)]
pub struct Nouvelle {
    pub version: String,
    pub notes: String,
    pub page: String,
    pub installateur: Option<Fichier>,
}

/// [0, 3, 8] pour « v0.3.8 » ou « 0.3.8 » ; None si ce n'est pas un numéro de version.
pub fn numero(version: &str) -> Option<Vec<u64>> {
    version.strip_prefix('v').unwrap_or(version).split('.')
        .map(|morceau| {
            if morceau.is_empty() || !morceau.bytes().all(|o| o.is_ascii_digit()) {
                return None;
            }
            morceau.parse().ok()
        })
        .collect()
}

/// L'installateur joint à une version publiée, avec son empreinte (sans elle, pas d'installation).
pub fn installateur_de(version: &Value) -> Option<Fichier> {
    for fichier in version.get("assets")?.as_array()? {
        let texte = |cle: &str| fichier.get(cle).and_then(Value::as_str).unwrap_or("");
        let (nom, empreinte, url) = (texte("name"), texte("digest"), texte("browser_download_url"));
        if nom.starts_with(PREFIXE_INSTALLATEUR) && nom.ends_with(".exe") && empreinte.starts_with("sha256:") && url.starts_with(ORIGINE) {
            return Some(Fichier { nom: crate::systeme::nom_fichier(nom).to_string(), url: url.to_string(),
                                  taille: fichier.get("size").and_then(Value::as_i64)?,
                                  empreinte: empreinte["sha256:".len()..].to_lowercase() });
        }
    }
    None
}

/// La version publiée la plus récente, si elle est plus récente que `actuelle` ; sinon None.
///
/// Les préversions comptent (toutes les versions de test en sont), les brouillons jamais.
pub fn plus_recente(versions: &[Value], actuelle: &str) -> Option<Nouvelle> {
    let (numero_, version) = versions.iter()
        .filter(|version| !version.get("draft").and_then(Value::as_bool).unwrap_or(false))
        .filter_map(|version| Some((numero(version.get("tag_name")?.as_str()?)?, version)))
        .max_by(|a, b| a.0.cmp(&b.0))?;
    if numero_ <= numero(actuelle)? {
        return None;
    }
    let tag = version.get("tag_name")?.as_str()?;
    Some(Nouvelle { version: tag.strip_prefix('v').unwrap_or(tag).to_string(),
                    notes: version.get("body").and_then(Value::as_str).unwrap_or("").trim().to_string(),
                    page: version.get("html_url").and_then(Value::as_str).unwrap_or(PAGE).to_string(),
                    installateur: installateur_de(version) })
}

/// Les nouveautés (entrée du journal des versions) en puces, sans les retours à la ligne du fichier.
pub fn notes_lisibles(notes: &str, longueur_max: usize) -> String {
    let mut points: Vec<String> = Vec::new();
    for ligne in notes.lines() {
        let ligne = ligne.trim();
        if let Some(point) = ligne.strip_prefix("- ").or_else(|| ligne.strip_prefix("* ")) {
            points.push(point.to_string());
        } else if !ligne.is_empty() {
            match points.last_mut() {
                Some(dernier) => {
                    // Suite du point précédent.
                    dernier.push(' ');
                    dernier.push_str(ligne);
                }
                None => points.push(ligne.to_string()),
            }
        }
    }
    let texte = points.iter().map(|point| format!("• {point}")).collect::<Vec<_>>().join("\n");
    if texte.chars().count() <= longueur_max {
        return texte;
    }
    let coupe: String = texte.chars().take(longueur_max).collect();
    format!("{}…", coupe.rsplit_once(' ').map_or(coupe.as_str(), |(debut, _)| debut))
}

/// Lit la réponse de GitHub : la nouvelle version, ou None si la réponse n'est pas utile.
fn lire_reponse(reponse: Result<Vec<u8>, String>) -> Option<Nouvelle> {
    let lu: Result<Value, String> = reponse.and_then(|octets| serde_json::from_slice(&octets).map_err(|e| e.to_string()));
    match lu {
        // Hors ligne : rien à signaler.
        Err(erreur) => {
            journal::avertissement("modules.mise_a_jour", &format!("Recherche de mise à jour impossible : {erreur}"));
            None
        }
        Ok(Value::Array(versions)) => {
            let nouvelle = plus_recente(&versions, config::VERSION);
            if let Some(nouvelle) = &nouvelle {
                journal::info("modules.mise_a_jour", &format!("Nouvelle version disponible : {}", nouvelle.version));
            }
            nouvelle
        }
        Ok(_) => {
            journal::avertissement("modules.mise_a_jour", "Recherche de mise à jour impossible : réponse inattendue");
            None
        }
    }
}

fn entete_agent() -> String {
    format!("BilanSantePC/{}", config::VERSION)
}

/// Réponse HTTPS de GitHub, en entier (redirections suivies).
fn lire_api() -> Result<Vec<u8>, String> {
    let mut reponse = agent(Duration::from_secs(DELAI)).get(API).header("User-Agent", entete_agent())
        .header("Accept", "application/vnd.github+json").call().map_err(|e| e.to_string())?;
    if reponse.status() != 200 {
        return Err(format!("réponse de GitHub : {}", reponse.status()));
    }
    reponse.body_mut().with_config().limit(16 * 1024 * 1024).read_to_vec().map_err(|e| e.to_string())
}

/// La nouvelle version publiée sur GitHub, ou None : déjà à jour, hors ligne, GitHub injoignable…
pub fn chercher() -> Option<Nouvelle> {
    lire_reponse(lire_api())
}

/// Dossier de l'application installée (celui du .exe) ; None quand elle tourne depuis le dossier de compilation.
pub fn dossier_application() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    if dans_la_compilation(&exe) { None } else { exe.parent().map(Path::to_path_buf) }
}

/// Vrai pour un .exe de target\debug ou target\release (et leur dossier deps, pour les tests). Un dossier d'installation
/// qui s'appellerait simplement « target » reste une installation.
fn dans_la_compilation(exe: &Path) -> bool {
    let noms: Vec<String> = exe.components().rev().skip(1).take(3)
        .map(|partie| partie.as_os_str().to_string_lossy().to_lowercase()).collect();
    let profil = |nom: &String| nom == "debug" || nom == "release";
    match noms.as_slice() {
        [a, b, ..] if profil(a) && b == "target" => true,
        [a, b, c] => a == "deps" && profil(b) && c == "target",
        _ => false,
    }
}

/// Vrai si la nouvelle version peut s'installer toute seule : application installée, installateur publié, et
/// dossier où l'application a le droit d'écrire (pas dans « Program Files », par exemple).
pub fn installable(nouvelle: &Nouvelle, dossier: Option<&Path>) -> bool {
    let (Some(dossier), Some(_)) = (dossier, &nouvelle.installateur) else { return false };
    let essai = dossier.join(format!(".essai-{}", std::process::id()));
    if fs::File::create(&essai).is_err() {
        return false; // seul un vrai essai dit les droits de Windows
    }
    let _ = fs::remove_file(essai);
    true
}

/// Au lancement : efface ce qui reste d'une mise à jour, puis cherche une nouvelle version.
pub fn verifier() -> Option<Nouvelle> {
    nettoyer(dossier_application().as_deref());
    chercher()
}

/// Source d'un fichier téléchargé.
pub type Ouvrir<'a> = &'a dyn Fn(&str) -> Result<Box<dyn Read + Send>, String>;

/// Ouvre un fichier joint à une version sur GitHub (redirections suivies : ils sont servis par un autre serveur).
pub fn ouvrir_github(url: &str) -> Result<Box<dyn Read + Send>, String> {
    let reponse = agent_avec(Duration::from_secs(DELAI), None).get(url).header("User-Agent", entete_agent())
        .call().map_err(|e| e.to_string())?;
    if reponse.status() != 200 {
        return Err(format!("réponse de GitHub : {}", reponse.status()));
    }
    Ok(Box::new(reponse.into_body().into_reader()))
}

/// Télécharge `fichier` dans `destination`, en vérifiant sa taille et son empreinte.
///
/// `progression(part)` : part téléchargée (0 à 1). None si `arret()` devient vrai.
pub fn telecharger(fichier: &Fichier, destination: &Path, ouvrir: Ouvrir, progression: &mut dyn FnMut(f64), arret: &dyn Fn() -> bool)
                   -> Result<Option<PathBuf>, Echec> {
    if !fichier.url.starts_with(ORIGINE) || !(0 < fichier.taille && fichier.taille <= TAILLE_MAX) {
        return Err(Echec::Invalide(format!("Fichier inattendu : {} ({} octets)", fichier.url, fichier.taille)));
    }
    let chemin = destination.join(&fichier.nom);
    let lecture = LectureSurveillee::nouvelle(ouvrir(&fichier.url).map_err(Echec::Autre)?, BLOC, Duration::from_secs(DELAI));
    let mut sortie = fs::File::create(&chemin).map_err(|e| Echec::Autre(e.to_string()))?;
    let mut empreinte = Sha256::new();
    let mut recus = 0i64;
    while let Some(bloc) = lecture.suivant().map_err(|e| Echec::Autre(e.to_string()))? {
        if arret() {
            return Ok(None);
        }
        recus += bloc.len() as i64;
        if recus > fichier.taille {
            return Err(Echec::Invalide("Le fichier téléchargé est plus gros que celui publié".to_string()));
        }
        empreinte.update(&bloc);
        sortie.write_all(&bloc).map_err(|e| Echec::Autre(e.to_string()))?;
        progression(recus as f64 / fichier.taille as f64);
    }
    let calculee: String = empreinte.finalize().iter().map(|octet| format!("{octet:02x}")).collect();
    if recus != fichier.taille || calculee != fichier.empreinte {
        return Err(Echec::Invalide("Le fichier téléchargé ne correspond pas à celui publié".to_string()));
    }
    Ok(Some(chemin))
}

/// Télécharge l'installateur de la nouvelle version dans le dossier temporaire de l'application.
///
/// Renvoie l'installateur, vérifié et prêt à être lancé ; None si `arret()` devient vrai.
pub fn preparer(fichier: &Fichier, dossier_app: &Path, ouvrir: Ouvrir, progression: &mut dyn FnMut(f64), arret: &dyn Fn() -> bool)
                -> Result<Option<PathBuf>, Echec> {
    let temporaire = dossier_app.join(TEMPORAIRE);
    let _ = fs::remove_dir_all(&temporaire);
    fs::create_dir(&temporaire).map_err(|e| Echec::Autre(e.to_string()))?;
    let installateur = telecharger(fichier, &temporaire, ouvrir, progression, arret);
    if !matches!(installateur, Ok(Some(_))) {
        let _ = fs::remove_dir_all(&temporaire);
    }
    installateur
}

/// Les arguments de l'installateur : il attend que l'application se ferme, la remplace dans son dossier, puis la rouvre.
fn arguments_installation(dossier_app: &Path, pid: u32) -> Vec<String> {
    let mut arguments: Vec<String> = OPTIONS_INSTALLATEUR.iter().map(|option| option.to_string()).collect();
    arguments.push(format!("/DIR={}", dossier_app.display()));
    arguments.push(format!("/ATTENDRE={pid}"));
    arguments
}

/// Lance l'installateur, détaché : il continue après la fermeture de l'application.
#[cfg(not(test))]
pub fn lancer_installation(installateur: &Path, dossier_app: &Path) -> std::io::Result<()> {
    use std::os::windows::process::CommandExt;
    const DETACHED_PROCESS: u32 = 0x8;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x200;
    std::process::Command::new(installateur)
        .args(arguments_installation(dossier_app, std::process::id()))
        .current_dir(installateur.parent().unwrap_or(dossier_app))
        .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP)
        .spawn()
        .map(|_| ())
}

/// Aucun test ne lance l'installateur.
#[cfg(test)]
pub fn lancer_installation(_installateur: &Path, _dossier_app: &Path) -> std::io::Result<()> {
    panic!("un test a tenté de lancer l'installateur")
}

/// Efface ce qui reste d'une mise à jour (installateur téléchargé, ancienne version mise de côté).
///
/// Au lancement qui suit une mise à jour, l'installateur se termine à peine : on réessaie un instant.
pub fn nettoyer(dossier_app: Option<&Path>) {
    let Some(dossier) = dossier_app else { return }; // depuis le dossier de compilation : jamais rien d'effacé
    for nom in [TEMPORAIRE, ANCIENNE] {
        let chemin = dossier.join(nom);
        for _ in 0..ESSAIS {
            if !chemin.exists() {
                break;
            }
            let _ = fs::remove_dir_all(&chemin);
            if chemin.exists() {
                std::thread::sleep(PAUSE);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use serde_json::json;

    use super::*;

    /// Un fichier joint à une version publiée, avec son empreinte.
    fn fichier_joint(tag: &str, nom: &str) -> Value {
        json!({"name": nom, "size": 10, "digest": format!("sha256:{}", "AB".repeat(32)),
               "browser_download_url": format!("{ORIGINE}{tag}/{nom}")})
    }

    /// Une version publiée, telle que la liste de GitHub la décrit (zip de la v0.4.1 et d'avant à côté).
    fn version(tag: &str, brouillon: bool, avec_installateur: bool, notes: &str) -> Value {
        let mut fichiers = vec![fichier_joint(tag, &format!("BilanSantePC-{tag}-windows.zip"))];
        if avec_installateur {
            fichiers.push(fichier_joint(tag, &format!("BilanSantePC-Installation-{tag}.exe")));
        }
        json!({"tag_name": tag, "draft": brouillon, "prerelease": true, "body": notes, "assets": fichiers,
               "html_url": format!("https://github.com/{DEPOT}/releases/tag/{tag}")})
    }

    fn v(tag: &str) -> Value {
        version(tag, false, true, "- Nouveauté")
    }

    fn hasard(taille: usize) -> Vec<u8> {
        (0..taille).map(|i| (i.wrapping_mul(2654435761) >> 7) as u8).collect()
    }

    fn servir(contenu: Vec<u8>) -> impl Fn(&str) -> Result<Box<dyn Read + Send>, String> {
        move |_url| Ok(Box::new(Cursor::new(contenu.clone())) as Box<dyn Read + Send>)
    }

    fn fichier_publie(contenu: &[u8]) -> Fichier {
        let empreinte: String = Sha256::digest(contenu).iter().map(|o| format!("{o:02x}")).collect();
        Fichier { nom: "BilanSantePC-Installation-v0.9.0.exe".into(), taille: contenu.len() as i64,
                  url: format!("{ORIGINE}v0.9.0/BilanSantePC-Installation-v0.9.0.exe"), empreinte }
    }

    /// Un dossier d'application : le .exe.
    fn application(dossier: &Path, exe: &[u8]) -> PathBuf {
        fs::create_dir_all(dossier).unwrap();
        fs::write(dossier.join(NOM_EXE), exe).unwrap();
        dossier.to_path_buf()
    }

    #[test]
    fn numeros() {
        assert_eq!(numero("v0.3.8"), Some(vec![0, 3, 8]));
        assert_eq!(numero("0.3.6.1"), Some(vec![0, 3, 6, 1]));
        for texte in ["v1.0.0-beta", "", "v0.3.x", "v0.\u{0663}.8"] {
            assert_eq!(numero(texte), None);
        }
    }

    #[test]
    fn la_plus_recente_des_versions_publiees() {
        let versions = [v("v0.3.8"), version("v0.3.10", false, true, "- Dix"), v("v0.3.9"), version("v0.4.0", true, true, ""),
                        json!({"tag_name": "essai"}), json!({"tag_name": null})];
        let nouvelle = plus_recente(&versions, "0.3.8").unwrap();
        assert_eq!(nouvelle.version, "0.3.10"); // 10 > 9 : comparaison des nombres, pas du texte ; brouillon écarté
        assert_eq!(nouvelle.notes, "- Dix");
        assert!(nouvelle.page.ends_with("/releases/tag/v0.3.10"));
        assert!(nouvelle.installateur.unwrap().url.ends_with("/v0.3.10/BilanSantePC-Installation-v0.3.10.exe"));
    }

    #[test]
    fn deja_a_jour_ou_pas() {
        for (actuelle, publiees, attendu) in [("0.3.8", vec!["v0.3.8", "v0.3.7"], None), ("0.3.6.1", vec!["v0.3.6"], None),
                                              ("0.3.6", vec!["v0.3.6.1"], Some("0.3.6.1")), ("0.3.8", vec![], None)] {
            let versions: Vec<Value> = publiees.iter().map(|tag| v(tag)).collect();
            assert_eq!(plus_recente(&versions, actuelle).map(|n| n.version).as_deref(), attendu);
        }
    }

    #[test]
    fn installateur_de_la_version() {
        assert_eq!(installateur_de(&v("v0.9.0")).unwrap(), Fichier {
            nom: "BilanSantePC-Installation-v0.9.0.exe".into(), taille: 10, empreinte: "ab".repeat(32),
            url: format!("{ORIGINE}v0.9.0/BilanSantePC-Installation-v0.9.0.exe") });
        assert_eq!(installateur_de(&version("v0.4.1", false, false, "")), None); // le zip seul ne sert pas
        let mut sans_empreinte = v("v0.9.0");
        sans_empreinte["assets"][1]["digest"] = Value::Null;
        assert_eq!(installateur_de(&sans_empreinte), None); // sans empreinte, pas d'installation automatique
        let mut ailleurs = v("v0.9.0");
        ailleurs["assets"][1]["browser_download_url"] = json!("https://exemple.com/BilanSantePC-Installation-v0.9.0.exe");
        assert_eq!(installateur_de(&ailleurs), None);
    }

    #[test]
    fn notes_en_puces() {
        let notes = "- Mode clair revu : fond plus lumineux,\n  cartes d'un blanc net.\n- Nouvel onglet.\n";
        assert_eq!(notes_lisibles(notes, 600), "• Mode clair revu : fond plus lumineux, cartes d'un blanc net.\n• Nouvel onglet.");
        let longues = notes_lisibles(&format!("- {}", "mot ".repeat(300)), 100);
        assert!(longues.chars().count() <= 101 && longues.ends_with('…'));
        assert_eq!(notes_lisibles("", 600), "");
    }

    #[test]
    fn reponse_de_github() {
        let liste = serde_json::to_vec(&json!([v("v99.0.0")])).unwrap();
        assert_eq!(lire_reponse(Ok(liste)).unwrap().version, "99.0.0");
        // Rien à signaler, pas de plantage.
        for reponse in [Err("hors ligne".to_string()), Ok(b"pas du json".to_vec()), Ok(br#"{"message": "API rate limit exceeded"}"#.to_vec())] {
            assert_eq!(lire_reponse(reponse), None);
        }
    }

    #[test]
    fn telecharger_verifie_le_fichier() {
        let dossier = tempfile::tempdir().unwrap();
        let donnees = hasard(600 * 1024);
        let mut parts = Vec::new();
        let chemin = telecharger(&fichier_publie(&donnees), dossier.path(), &servir(donnees.clone()), &mut |part| parts.push(part), &|| false).unwrap().unwrap();
        assert_eq!(fs::read(chemin).unwrap(), donnees);
        assert_eq!(*parts.last().unwrap(), 1.0);
        assert!(parts.windows(2).all(|paire| paire[0] <= paire[1]));
    }

    #[test]
    fn telecharger_refuse_un_fichier_different() {
        let donnees = hasard(600 * 1024);
        for fichier in [Fichier { empreinte: "00".repeat(32), ..fichier_publie(&donnees) },
                        Fichier { taille: 1000, ..fichier_publie(&donnees) },
                        Fichier { taille: 1000 * 1024, ..fichier_publie(&donnees) }] {
            let dossier = tempfile::tempdir().unwrap();
            assert!(matches!(telecharger(&fichier, dossier.path(), &servir(donnees.clone()), &mut |_| {}, &|| false), Err(Echec::Invalide(_))));
        }
    }

    #[test]
    fn telecharger_seulement_depuis_github() {
        let dossier = tempfile::tempdir().unwrap();
        let autre = Fichier { url: "https://exemple.com/BilanSantePC-v0.9.0-windows.zip".into(), ..fichier_publie(b"x") };
        // Et le réseau n'est jamais utilisé.
        let interdit = |_: &str| -> Result<Box<dyn Read + Send>, String> { panic!("téléchargement depuis une autre adresse") };
        assert!(matches!(telecharger(&autre, dossier.path(), &interdit, &mut |_| {}, &|| false), Err(Echec::Invalide(_))));
    }

    #[test]
    fn telecharger_arrete() {
        let dossier = tempfile::tempdir().unwrap();
        let donnees = hasard(600 * 1024);
        assert!(matches!(telecharger(&fichier_publie(&donnees), dossier.path(), &servir(donnees.clone()), &mut |_| {}, &|| true), Ok(None)));
    }

    #[test]
    fn connexion_muette_abandonnee() {
        struct Muette;
        impl Read for Muette {
            fn read(&mut self, _tampon: &mut [u8]) -> std::io::Result<usize> {
                std::thread::sleep(Duration::from_secs(5));
                Ok(0)
            }
        }
        let lecture = LectureSurveillee::nouvelle(Box::new(Muette), 16, Duration::from_millis(50));
        assert_eq!(lecture.suivant().unwrap_err().kind(), std::io::ErrorKind::TimedOut);
    }

    #[test]
    fn preparation() {
        let dossier = tempfile::tempdir().unwrap();
        let donnees = hasard(600 * 1024);
        let app = application(&dossier.path().join("app"), b"ancien");
        let installateur = preparer(&fichier_publie(&donnees), &app, &servir(donnees.clone()), &mut |_| {}, &|| false).unwrap().unwrap();
        assert_eq!(installateur, app.join(".mise-a-jour").join("BilanSantePC-Installation-v0.9.0.exe"));
        assert_eq!(fs::read(installateur).unwrap(), donnees);
        assert_eq!(fs::read(app.join(NOM_EXE)).unwrap(), b"ancien"); // rien de remplacé avant la fermeture
    }

    #[test]
    fn preparer_efface_un_telechargement_rate_ou_arrete() {
        let donnees = hasard(600 * 1024);
        for arret in [false, true] {
            let dossier = tempfile::tempdir().unwrap();
            let app = application(&dossier.path().join("app"), b"ancien");
            let publie = Fichier { empreinte: "00".repeat(32), ..fichier_publie(&donnees) }; // pas celui publié
            let lu = preparer(&publie, &app, &servir(donnees.clone()), &mut |_| {}, &|| arret);
            if arret {
                assert!(matches!(lu, Ok(None)));
            } else {
                assert!(matches!(lu, Err(Echec::Invalide(_))));
            }
            assert!(!app.join(".mise-a-jour").exists());
        }
    }

    #[test]
    fn peut_s_installer() {
        let dossier = tempfile::tempdir().unwrap();
        let nouvelle = plus_recente(&[v("v99.0.0")], "0.3.8").unwrap();
        assert!(!installable(&nouvelle, dossier_application().as_deref())); // dossier de compilation : pas d'application installée
        assert!(installable(&nouvelle, Some(dossier.path())));
        assert_eq!(fs::read_dir(dossier.path()).unwrap().count(), 0); // l'essai d'écriture ne laisse rien
        assert!(!installable(&Nouvelle { installateur: None, ..nouvelle.clone() }, Some(dossier.path())));
        assert!(!installable(&nouvelle, Some(&dossier.path().join("protege-absent")))); // écriture impossible
    }

    #[test]
    fn dossier_de_compilation_reconnu() {
        assert!(dans_la_compilation(Path::new(r"C:\Dev\app\target\release\BilanSantePC.exe")));
        assert!(dans_la_compilation(Path::new(r"C:\Dev\app\target\debug\deps\BilanSantePC-1a2b.exe")));
        assert!(!dans_la_compilation(Path::new(r"C:\target\BilanSantePC\BilanSantePC.exe")));
        assert!(!dans_la_compilation(Path::new(r"C:\Users\moi\AppData\Local\Programs\BilanSantePC\BilanSantePC.exe")));
    }

    #[test]
    fn arguments_de_l_installateur() {
        assert_eq!(arguments_installation(Path::new(r"C:\Mon appli"), 1234),
                   ["/SILENT", "/SUPPRESSMSGBOXES", "/NORESTART", r"/DIR=C:\Mon appli", "/ATTENDRE=1234"]);
    }

    #[test]
    fn l_installateur_parle_comme_l_application() {
        // installateur.iss lit /ATTENDRE, rouvre l'application avec les mêmes arguments et porte le nom cherché.
        let script = include_str!("../../installateur.iss");
        assert!(script.contains("{param:ATTENDRE|0}"));
        assert!(script.contains(&format!("Parameters: \"{ARGUMENT_FAITE}\"")) && script.contains(&format!("'{ARGUMENT_RATEE}'")));
        assert!(script.contains(&format!("OutputBaseFilename={PREFIXE_INSTALLATEUR}v{{#Version}}\n"))
                || script.contains(&format!("OutputBaseFilename={PREFIXE_INSTALLATEUR}v{{#Version}}\r\n")));
        assert!(script.contains(&format!("{{app}}\\{NOM_EXE}")));
        assert!(script.contains(&format!("{{app}}\\{TEMPORAIRE}")) && script.contains(&format!("{{app}}\\{ANCIENNE}")));
    }

    /// Le vrai téléchargement depuis GitHub, empreinte comprise. Il utilise le réseau : seulement à la demande, avec
    /// `cargo test -- --ignored`.
    #[test]
    #[ignore]
    fn vrai_telechargement_depuis_github() {
        let versions: Vec<Value> = serde_json::from_slice(&lire_api().unwrap()).unwrap();
        let fichier = versions.iter().find_map(installateur_de).expect("un installateur publié");
        let dossier = tempfile::tempdir().unwrap();
        let chemin = telecharger(&fichier, dossier.path(), &ouvrir_github, &mut |_| {}, &|| false).unwrap().unwrap();
        assert_eq!(fs::metadata(chemin).unwrap().len() as i64, fichier.taille);
    }

    #[test]
    fn nettoyage() {
        let dossier = tempfile::tempdir().unwrap();
        let app = application(&dossier.path().join("app"), b"exe");
        for nom in [".mise-a-jour", ".ancienne-version"] {
            fs::create_dir_all(app.join(nom).join("_internal")).unwrap();
        }
        nettoyer(Some(&app));
        let noms: Vec<String> = fs::read_dir(&app).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(noms, [NOM_EXE]);
        nettoyer(None); // depuis le dossier de compilation : rien à effacer, rien ne plante
    }
}
