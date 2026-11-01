//! Fenêtre principale de Bilan santé PC (Dioxus, dessinée par WebView2).
//!
//! La logique reste dans modules/ : ce qui est long tourne dans un fil à part (`en_fond`) et ne fige jamais la fenêtre.

pub mod bilan;
pub mod connexion;
pub mod stockage;
pub mod widgets;

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use dioxus::desktop::tao::dpi::LogicalSize;
use dioxus::desktop::tao::platform::windows::{IconExtWindows, WindowBuilderExtWindows, WindowExtWindows};
use dioxus::desktop::tao::window::Icon;
use dioxus::desktop::tao::event::{Event, WindowEvent};
use dioxus::desktop::wry::WebViewExtWindows;
use dioxus::desktop::{Config, WindowBuilder, use_wry_event_handler};
use dioxus::core::spawn_forever;
use dioxus::prelude::*;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL, ICoreWebView2_19,
};
use windows_core::Interface;
use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::UI::WindowsAndMessaging::{SPI_GETWORKAREA, SystemParametersInfoW};

use crate::config;
use crate::journal;
use crate::modules::mise_a_jour::{self, Nouvelle};
use crate::modules::installation_pilotes;
use crate::systeme::{self, Cle, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, Valeur};
use widgets::{Icone, Tuile};

const STYLE: &str = include_str!("style.css");
const SCRIPT: &str = include_str!("appli.js");
const LOGO: &str = include_str!("../../assets/icon.svg");

const ICONE_DU_EXE: u16 = 1; // numéro de l'icône dans le .exe (build.rs) : aussi celle de la fenêtre
const DELAI_RECHERCHE: u64 = 3000; // millisecondes après l'ouverture : la recherche de mise à jour ne freine pas le démarrage
const DELAI_OUVERTURE: Duration = Duration::from_secs(60); // large : un vieux PC qui démarre peut être très lent
const ONGLETS: [&str; 3] = ["Bilan de santé", "Stockage", "Connexion"];
pub const ONGLET_STOCKAGE: usize = 1;
pub const ONGLET_CONNEXION: usize = 2;
const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20; // boutons de la barre de titre sombres
const DWMWA_BORDER_COLOR: u32 = 34; // Windows 11 : liseré
const DWMWA_CAPTION_COLOR: u32 = 35; // barre de titre
const DWMWA_TEXT_COLOR: u32 = 36;
const WTA_NONCLIENT: i32 = 1;
const WTNCA_NODRAWCAPTION: u32 = 1; // barre de titre sans titre ni icône
const WTNCA_NODRAWICON: u32 = 2;

windows_link::link!("uxtheme.dll" "system" fn SetWindowThemeAttribute(fenetre: HWND, attribut: i32, options: *const OptionsTheme, taille: u32) -> i32);

#[repr(C)]
struct OptionsTheme {
    drapeaux: u32,
    masque: u32,
}

// --- Réglages : le mode clair ou sombre ---

fn fichier_reglages() -> PathBuf {
    journal::dossier_par_defaut().join("reglages.json")
}

/// Mode choisi avec le bouton clair/sombre (vrai = clair), ou None s'il n'a jamais servi.
pub fn lire_mode(contenu: &str) -> Option<bool> {
    let reglages: Value = serde_json::from_str(contenu).ok()?;
    match reglages.get("theme")?.as_str()? {
        "clair" => Some(true),
        "sombre" => Some(false),
        _ => None,
    }
}

fn mode_choisi() -> Option<bool> {
    lire_mode(&std::fs::read_to_string(fichier_reglages()).ok()?) // absent ou abîmé : on suit Windows
}

fn enregistrer_mode(clair: bool) -> std::io::Result<()> {
    let chemin = fichier_reglages();
    if let Some(dossier) = chemin.parent() {
        std::fs::create_dir_all(dossier)?;
    }
    std::fs::write(chemin, json!({"theme": if clair { "clair" } else { "sombre" }}).to_string())
}

/// Vrai si Windows est en mode clair pour les applications (Paramètres > Personnalisation > Couleurs).
fn windows_en_clair() -> bool {
    // Réglage absent : thème sombre, celui d'origine de l'application.
    Cle::ouvrir(HKEY_CURRENT_USER, r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize", 0)
        .and_then(|cle| cle.valeur("AppsUseLightTheme"))
        .and_then(Valeur::nombre)
        == Some(1)
}

// --- Couleurs de la barre de titre dessinée par Windows ---

type Rvb = (u8, u8, u8);

/// Fond et texte de la barre de titre, et liseré de la fenêtre, aux couleurs d'un mode.
fn couleurs_cadre(clair: bool) -> (Rvb, Rvb, Rvb) {
    if clair { ((0xf4, 0xf5, 0xf9), (0x1d, 0x1d, 0x1f), (0xc9, 0xce, 0xd9)) }
    else { ((0x12, 0x15, 0x1f), (0xf5, 0xf5, 0xf7), (0x2c, 0x30, 0x3c)) }
}

fn melange(a: Rvb, b: Rvb, part_de_a: f64) -> Rvb {
    let m = |x: u8, y: u8| (x as f64 * part_de_a + y as f64 * (1.0 - part_de_a)).round() as u8;
    (m(a.0, b.0), m(a.1, b.1), m(a.2, b.2))
}

pub fn identifiant_fenetre() -> isize {
    dioxus::desktop::window().window.hwnd() as isize
}

fn attribut(fenetre: isize, numero: u32, valeur: u32) {
    unsafe {
        DwmSetWindowAttribute(fenetre as HWND, numero, &valeur as *const u32 as *const _, 4);
    }
}

fn colorer_barre_titre(fenetre: isize, (fond, texte, bord): (Rvb, Rvb, Rvb)) {
    let code = |c: Rvb| c.0 as u32 | (c.1 as u32) << 8 | (c.2 as u32) << 16; // 0x00BBGGRR
    attribut(fenetre, DWMWA_CAPTION_COLOR, code(fond));
    attribut(fenetre, DWMWA_TEXT_COLOR, code(texte));
    attribut(fenetre, DWMWA_BORDER_COLOR, code(bord));
}

/// Barre de titre de Windows sans titre ni icône : la barre du haut de l'application les montre déjà.
///
/// Elle se fond alors dans la barre du haut ; le nom reste dans la barre des tâches et pour les lecteurs d'écran.
fn epurer_barre_titre(fenetre: isize) {
    let sans = WTNCA_NODRAWCAPTION | WTNCA_NODRAWICON;
    let options = OptionsTheme { drapeaux: sans, masque: sans };
    unsafe { SetWindowThemeAttribute(fenetre as HWND, WTA_NONCLIENT, &options, size_of::<OptionsTheme>() as u32) };
}

/// Fenêtre réduite : le moteur d'affichage libère ce qu'il peut, puisque rien n'est à l'écran. Sans effet sur l'affichage
/// (il reprend sa mémoire au retour de la fenêtre).
fn liberer_memoire(reduite: bool) {
    let niveau = if reduite { COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW } else { COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL };
    // Absent d'un vieux WebView2 : tant pis, rien d'autre ne change.
    if let Ok(moteur) = dioxus::desktop::window().webview.webview().cast::<ICoreWebView2_19>() {
        let _ = unsafe { moteur.SetMemoryUsageTargetLevel(niveau) };
    }
}

// --- Travail hors de l'interface ---

/// Lance `travail` dans un fil à part et attend son résultat sans figer la fenêtre (None : il a planté).
pub async fn en_fond<T: Send + 'static>(travail: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (envoi, reception) = oneshot::channel();
    std::thread::spawn(move || {
        let _ = envoi.send(travail());
    });
    reception.await.ok()
}

/// Attend sans figer la fenêtre.
pub async fn attendre(millisecondes: u64) {
    let _ = en_fond(move || std::thread::sleep(std::time::Duration::from_millis(millisecondes))).await;
}

/// Ce qu'un travail en fond envoie à la fenêtre : où il en est, puis son résultat.
pub enum Message<A, R> {
    Avance(A),
    Fin(R),
}

/// Lance `travail`, à qui l'on donne de quoi signaler son avancement ; `avance` reçoit chaque nouvelle dans la fenêtre.
/// None : il a planté.
pub async fn en_fond_avec<A: Send + 'static, R: Send + 'static>(
    travail: impl FnOnce(&mut dyn FnMut(A)) -> R + Send + 'static,
    mut avance: impl FnMut(A),
) -> Option<R> {
    let (envoi, mut reception) = mpsc::unbounded_channel();
    std::thread::spawn(move || {
        let progression = envoi.clone();
        let resultat = travail(&mut |valeur| {
            let _ = progression.send(Message::Avance(valeur));
        });
        let _ = envoi.send(Message::Fin(resultat));
    });
    while let Some(message) = reception.recv().await {
        match message {
            Message::Avance(valeur) => avance(valeur),
            Message::Fin(resultat) => return Some(resultat),
        }
    }
    None
}

// --- État de la fenêtre ---

/// Petit message en bas de la fenêtre.
#[derive(Clone, PartialEq)]
pub struct Annonce {
    pub texte: String,
    pub nature: &'static str, // « info », « valide » (action réussie) ou « erreur »
    pub visible: bool,
}

/// Confirmation en verre, au milieu de la fenêtre floutée et assombrie (comme les alertes d'Apple).
#[derive(Clone)]
pub struct Feuille {
    pub titre: String,
    pub texte: String,
    pub details: String,
    pub confirmer: String,
    pub annuler: Option<String>,
    pub destructif: bool,
    pub icone: &'static str,
    reponse: Rc<RefCell<Option<oneshot::Sender<bool>>>>,
}

impl Feuille {
    pub fn nouvelle(titre: impl Into<String>, texte: impl Into<String>, details: impl Into<String>) -> Feuille {
        Feuille { titre: titre.into(), texte: texte.into(), details: details.into(), confirmer: "OK".to_string(),
                  annuler: Some("Annuler".to_string()), destructif: false, icone: "info", reponse: Rc::default() }
    }

    pub fn confirmer(mut self, texte: impl Into<String>) -> Self {
        self.confirmer = texte.into();
        self
    }

    pub fn annuler(mut self, texte: Option<&str>) -> Self {
        self.annuler = texte.map(str::to_string);
        self
    }

    pub fn destructif(mut self) -> Self {
        self.destructif = true;
        self
    }

    pub fn icone(mut self, nom: &'static str) -> Self {
        self.icone = nom;
        self
    }
}

/// L'état partagé par toute la fenêtre.
#[derive(Clone, Copy)]
pub struct Etat {
    pub onglet: Signal<usize>,
    pub clair: Signal<bool>,
    pub annonce: Signal<Option<Annonce>>,
    pub numero_annonce: Signal<u64>,
    pub feuille: Signal<Option<Feuille>>,
    pub nouvelle: Signal<Option<Nouvelle>>,
    pub telechargement: Signal<Option<u32>>, // part téléchargée de la mise à jour, en %
    pub bilan_en_cours: Signal<bool>,
    pub stockage_occupe: Signal<bool>,
    pub connexion_occupee: Signal<bool>,
    pub pilotes_en_cours: Signal<bool>,
    pub bilan: bilan::EtatBilan,
}

impl Etat {
    /// `nature` : « info », « valide » (action réussie) ou « erreur ». Le message s'efface seul.
    pub fn annoncer(mut self, texte: impl Into<String>, nature: &'static str, duree: u64) {
        let numero = *self.numero_annonce.peek() + 1;
        self.numero_annonce.set(numero);
        self.annonce.set(Some(Annonce { texte: texte.into(), nature, visible: true }));
        spawn_forever(async move {
            attendre(duree).await;
            if *self.numero_annonce.peek() == numero
                && let Some(annonce) = self.annonce.write().as_mut()
            {
                annonce.visible = false;
            }
        });
    }

    pub fn info(self, texte: impl Into<String>) {
        self.annoncer(texte, "info", 4500);
    }

    /// Montre la confirmation ; vrai si l'action est confirmée.
    pub async fn demander(mut self, feuille: Feuille) -> bool {
        let (envoi, reception) = oneshot::channel();
        *feuille.reponse.borrow_mut() = Some(envoi);
        self.feuille.set(Some(feuille));
        reception.await.unwrap_or(false)
    }

    /// Comme un double-clic : la page des Paramètres, le dossier ou l'outil, sans rien modifier.
    pub fn ouvrir(self, cible: &str) {
        if let Err(erreur) = systeme::ouvrir(cible) {
            journal::erreur("ui.fenetre", &format!("Impossible d'ouvrir {cible} : {erreur}"));
            self.annoncer("Cette page n'a pas pu s'ouvrir sur ce PC.", "erreur", 4500);
        }
    }

    pub fn changer_page(mut self, numero: usize) {
        if *self.onglet.peek() != numero {
            self.onglet.set(numero);
            document::eval(&format!("Bilan.onglet({numero})"));
        }
    }

    /// Le changement de mode n'a lieu ni pendant une analyse ni pendant un téléchargement.
    pub fn mode_autorise(&self) -> bool {
        !*self.bilan_en_cours.read() && !*self.stockage_occupe.read() && !*self.connexion_occupee.read()
            && self.telechargement.read().is_none() && !*self.pilotes_en_cours.read()
    }
}

// --- Fenêtre ---

/// Ce qui va dans l'en-tête de la page : le style, la lueur et le script. La lueur est calculée ici : une tache par
/// entrée, chacune décrite une fois.
fn entete(clair: bool, onglet: usize) -> String {
    format!("<meta charset='utf-8'><style>{STYLE}{}</style>\
             <script>document.title='Bilan santé PC';document.documentElement.dataset.theme='{}';document.documentElement.dataset.onglet='{onglet}';</script>\
             <script>{SCRIPT}</script>",
            style_lueur(), if clair { "clair" } else { "sombre" })
}

/// Une tache de lumière : dégradé circulaire à (x, y), avec ses quatre paliers d'opacité.
fn tache(x: &str, y: &str, part_grand: f64, couleur: &str, opacite: &str) -> String {
    let palier = |position: u32, part: f64| {
        format!("color-mix(in srgb, var({couleur}) calc(var({opacite}) * {part} * 100%), transparent) {position}%")
    };
    format!("radial-gradient(circle calc(var(--grand) * {part_grand}) at {x} {y}, {}, {}, {}, {})",
            palier(0, 1.0), palier(35, 0.55), palier(70, 0.15), palier(100, 0.0))
}

/// Lueur du fond : la principale derrière le score (sa couleur dit l'état du PC), une autre en haut à droite, une en
/// bas de l'écran ; plus bas dans la page, d'autres plus discrètes : le verre des cartes garde des couleurs partout.
pub fn style_lueur() -> String {
    let mut fixes = vec![tache("92%", "calc(var(--barre) + 40px)", 0.50, "--lueur-2", "--op-2"),
                         tache("35%", "calc(var(--barre) + var(--v) + 60px)", 0.55, "--lueur-3", "--op-3")];
    for numero in 0..8 {
        let y = format!("calc(var(--barre) + var(--v) * {})", 1.8 + 0.9 * numero as f64);
        fixes.push(if numero % 2 == 0 { tache("85%", &y, 0.45, "--lueur-2", "--op-n") }
                   else { tache("15%", &y, 0.45, "--lueur-3", "--op-n") });
    }
    let mut style = format!(".lueur {{ background-image: {}; }}", fixes.join(", "));
    for teinte in ["neutre", "vert", "orange", "rouge"] {
        let principale = tache("20%", "calc(var(--barre) + 150px)", 0.62, &format!("--lueur-{teinte}"), "--op-1");
        style += &format!(".teinte-{teinte} {{ background-image: {principale}; }}");
    }
    style
}

/// Taille de la fenêtre au départ : 1060 x 800, ou 90 % de l'écran s'il est plus petit.
fn taille_initiale() -> (f64, f64) {
    let mut zone = RECT { left: 0, top: 0, right: 1060, bottom: 800 };
    unsafe { SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut zone as *mut RECT as *mut _, 0) };
    let (largeur, hauteur) = ((zone.right - zone.left) as f64, (zone.bottom - zone.top) as f64);
    (1060f64.min((largeur * 0.9).round()), 800f64.min((hauteur * 0.9).round()))
}

/// Vrai si le moteur d'affichage de Windows (WebView2) est installé. Windows 11 l'a toujours.
fn webview_present() -> bool {
    const CLIENT: &str = r"Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}";
    [(HKEY_LOCAL_MACHINE, format!(r"SOFTWARE\WOW6432Node\{CLIENT}")), (HKEY_LOCAL_MACHINE, format!(r"SOFTWARE\{CLIENT}")),
     (HKEY_CURRENT_USER, format!(r"Software\{CLIENT}"))].into_iter()
        .any(|(racine, cle)| Cle::ouvrir(racine, &cle, 0)
            .and_then(|cle| cle.texte("pv")).is_some_and(|version| !version.is_empty() && version != "0.0.0.0"))
}

/// Devient vrai au premier affichage de la page.
static PAGE_OUVERTE: AtomicBool = AtomicBool::new(false);

/// Si WebView2 n'arrive pas à démarrer, il peut rester muet : ni erreur ni fenêtre, et l'application tournerait sans qu'on
/// la voie. Passé le délai, on le dit et on arrête (l'installateur et le prochain lancement n'attendent pas un fantôme).
fn surveiller_ouverture() {
    std::thread::spawn(|| {
        std::thread::sleep(DELAI_OUVERTURE);
        if PAGE_OUVERTE.load(Ordering::Relaxed) {
            return;
        }
        journal::critique("ui.fenetre", "La page ne s'est pas ouverte : WebView2 ne répond pas");
        journal::message_erreur("Bilan santé PC n'arrive pas à ouvrir sa fenêtre : « Microsoft Edge WebView2 » ne répond pas.\n\n\
                                 Redémarre le PC puis relance l'application. Si ça continue, réinstalle WebView2 depuis le site de Microsoft.");
        if !PAGE_OUVERTE.load(Ordering::Relaxed) {
            std::process::exit(1);
        }
    });
}

pub fn lancer_interface() {
    journal::prevenir_des_plantages();
    if !webview_present() {
        journal::erreur("ui.fenetre", "WebView2 introuvable");
        journal::message_erreur("Bilan santé PC a besoin de « Microsoft Edge WebView2 », présent d'origine sur Windows 11.\n\n\
                                 Installe-le depuis le site de Microsoft, puis relance l'application.");
        return;
    }
    surveiller_ouverture();
    let clair = mode_choisi().unwrap_or_else(windows_en_clair);
    let (largeur, hauteur) = taille_initiale();
    let fond = couleurs_cadre(clair).0;
    let fenetre = WindowBuilder::new()
        .with_title("Bilan santé PC")
        .with_inner_size(LogicalSize::new(largeur, hauteur))
        .with_min_inner_size(LogicalSize::new(780.0, 580.0))
        .with_window_icon(Icon::from_resource(ICONE_DU_EXE, None).ok())
        .with_taskbar_icon(Icon::from_resource(ICONE_DU_EXE, None).ok());
    let reglage = Config::new()
        .with_window(fenetre)
        .with_menu(None)
        .with_disable_context_menu(true)
        .with_disable_drag_drop_handler(true)
        .with_background_color((fond.0, fond.1, fond.2, 255))
        .with_data_directory(journal::dossier_par_defaut().join("webview"))
        .with_custom_head(entete(clair, 0));
    dioxus::LaunchBuilder::desktop().with_cfg(reglage).launch(App);
}

#[component]
fn App() -> Element {
    use_hook(|| PAGE_OUVERTE.store(true, Ordering::Relaxed));
    let clair_depart = use_hook(|| mode_choisi().unwrap_or_else(windows_en_clair));
    let etat = use_context_provider(|| Etat {
        onglet: Signal::new(0),
        clair: Signal::new(clair_depart),
        annonce: Signal::new(None),
        numero_annonce: Signal::new(0),
        feuille: Signal::new(None),
        nouvelle: Signal::new(None),
        telechargement: Signal::new(None),
        bilan_en_cours: Signal::new(false),
        stockage_occupe: Signal::new(false),
        connexion_occupee: Signal::new(false),
        pilotes_en_cours: Signal::new(false),
        bilan: bilan::EtatBilan::nouveau(),
    });
    use_hook(move || {
        // Tailles relues une fois la fenêtre sur son écran : à sa création, Windows peut compter avec l'échelle d'un autre.
        let (largeur, hauteur) = taille_initiale();
        let vue = dioxus::desktop::window();
        vue.window.set_min_inner_size(Some(LogicalSize::new(780.0, 580.0)));
        vue.window.set_inner_size(LogicalSize::new(largeur, hauteur));
        let fenetre = identifiant_fenetre();
        colorer_barre_titre(fenetre, couleurs_cadre(clair_depart)); // barre de titre fondue dans la barre du haut
        attribut(fenetre, DWMWA_USE_IMMERSIVE_DARK_MODE, !clair_depart as u32);
        epurer_barre_titre(fenetre);
        journal::info("ui.fenetre", "Fenêtre ouverte");
        // Rouverte par l'installateur d'une mise à jour.
        let arguments: Vec<String> = std::env::args().collect();
        if arguments.iter().any(|a| a == mise_a_jour::ARGUMENT_FAITE) {
            spawn_forever(async move {
                attendre(400).await;
                etat.annoncer(format!("Bilan santé PC est à jour : version {}.", config::VERSION), "valide", 6000);
            });
        } else if arguments.iter().any(|a| a == mise_a_jour::ARGUMENT_RATEE) {
            spawn_forever(async move {
                attendre(400).await;
                etat.annoncer(format!("La mise à jour n'a pas pu s'installer : l'ancienne version est restée en place. {}",
                                      crate::analyse::aide()), "erreur", 10000);
            });
        }
        spawn_forever(async move {
            attendre(DELAI_RECHERCHE).await;
            verifier_mise_a_jour(etat).await;
        });
    });
    let mut reduite = use_signal(|| false);
    use_wry_event_handler(move |evenement, _| {
        if let Event::WindowEvent { event: WindowEvent::Resized(_), .. } = evenement {
            let maintenant = dioxus::desktop::window().window.is_minimized();
            if maintenant != *reduite.peek() {
                reduite.set(maintenant);
                liberer_memoire(maintenant);
            }
        }
    });
    rsx! {
        div { class: "fenetre",
            div { class: "onglet onglet-0", bilan::PageBilan {} }
            div { class: "onglet onglet-1", stockage::PageStockage {} }
            div { class: "onglet onglet-2", connexion::PageConnexion {} }
            Barre {}
            AnnonceBas {}
            FeuilleOuverte {}
        }
    }
}

/// Barre du haut : l'application à gauche, les onglets au milieu, à droite le mode clair/sombre et, quand une nouvelle
/// version est publiée, le bouton « Mettre à jour ».
#[component]
fn Barre() -> Element {
    let etat = use_context::<Etat>();
    let clair = *etat.clair.read();
    let (texte_mode, icone_mode) = if clair { ("Passer en mode sombre", "lune") } else { ("Passer en mode clair", "soleil") };
    let actuel = *etat.onglet.read();
    let nouvelle = etat.nouvelle.read().clone();
    let progression = *etat.telechargement.read();
    let logo = format!("data:image/svg+xml,{}", LOGO.replace('%', "%25").replace('#', "%23").replace('"', "'"));
    rsx! {
        div { class: "barre",
            div { class: "identite",
                img { src: "{logo}", alt: "" }
                span { class: "t-carte", "Bilan santé PC" }
            }
            div { class: "segmente", role: "tablist",
                for (numero, libelle) in ONGLETS.iter().enumerate() {
                    button { key: "{numero}", class: if numero == actuel { "segment actif" } else { "segment" }, role: "tab",
                        "aria-selected": "{numero == actuel}",
                        onclick: move |_| etat.changer_page(numero), "{libelle}" }
                }
            }
            div { class: "reglages",
                if let Some(nouvelle) = nouvelle {
                    button { class: "teinte-action apparaitre", disabled: progression.is_some(),
                        "data-bulle": "Version {nouvelle.version} disponible (tu as la {config::VERSION})",
                        onclick: move |_| { spawn_forever(proposer_mise_a_jour(etat)); },
                        Icone { nom: "telechargement", taille: 13 }
                        match progression {
                            Some(part) => rsx! { " {part} %" },
                            None => rsx! { " Mettre à jour" },
                        }
                    }
                }
                button { class: "rond", "aria-label": "{texte_mode}", "data-bulle": "{texte_mode}", disabled: !etat.mode_autorise(),
                    onclick: move |_| changer_mode(etat),
                    Icone { nom: icone_mode, taille: 15 }
                }
            }
        }
    }
}

/// Bouton clair/sombre : retient le choix ; le fondu mélange l'ancien et le nouvel affichage, et la barre de titre de
/// Windows suit le même mélange de couleurs, étape par étape.
fn changer_mode(mut etat: Etat) {
    let clair = !*etat.clair.peek();
    if let Err(erreur) = enregistrer_mode(clair) {
        journal::erreur("ui.fenetre", &format!("Impossible d'enregistrer le mode d'affichage : {erreur}"));
        etat.annoncer("Le mode d'affichage n'a pas pu être changé.", "erreur", 4500);
        return;
    }
    etat.clair.set(clair);
    document::eval(&format!("Bilan.mode({clair})"));
    let fenetre = identifiant_fenetre();
    let (anciennes, nouvelles) = (couleurs_cadre(!clair), couleurs_cadre(clair));
    // Deux clics rapides : seul le dernier changement continue, sinon les deux mélanges se disputeraient la barre de titre.
    static DERNIER: AtomicU64 = AtomicU64::new(0);
    let numero = DERNIER.fetch_add(1, Ordering::Relaxed) + 1;
    spawn_forever(async move {
        const ETAPES: u32 = 12;
        for etape in 1..=ETAPES {
            if DERNIER.load(Ordering::Relaxed) != numero {
                return;
            }
            let progres = etape as f64 / ETAPES as f64;
            colorer_barre_titre(fenetre, (melange(nouvelles.0, anciennes.0, progres), melange(nouvelles.1, anciennes.1, progres),
                                          melange(nouvelles.2, anciennes.2, progres)));
            if etape == ETAPES / 2 { // boutons réduire/fermer : ils ne savent que basculer
                attribut(fenetre, DWMWA_USE_IMMERSIVE_DARK_MODE, !clair as u32);
            }
            attendre(25).await;
        }
    });
}

#[component]
fn AnnonceBas() -> Element {
    let etat = use_context::<Etat>();
    let annonce = etat.annonce.read().clone();
    let Some(annonce) = annonce else { return rsx! {} };
    let icone = match annonce.nature { "valide" => "valide", "erreur" => "avertissement", _ => "info" };
    rsx! {
        div { class: if annonce.visible { "annonce visible" } else { "annonce" }, role: "status",
            Icone { nom: icone, taille: 16, classe: annonce.nature }
            span { "{annonce.texte}" }
        }
    }
}

#[component]
fn FeuilleOuverte() -> Element {
    let mut etat = use_context::<Etat>();
    let feuille = etat.feuille.read().clone();
    let Some(feuille) = feuille else { return rsx! {} };
    let mut repondre = move |feuille: &Feuille, oui: bool| {
        if let Some(envoi) = feuille.reponse.borrow_mut().take() {
            let _ = envoi.send(oui);
        }
        etat.feuille.set(None);
    };
    let (f1, f2, f3) = (feuille.clone(), feuille.clone(), feuille.clone());
    let peut_annuler = feuille.annuler.is_some();
    // Une action définitive ne se confirme jamais d'un simple appui sur Entrée.
    let defaut_annuler = feuille.destructif && peut_annuler;
    rsx! {
        div { class: "voile",
            div { class: "feuille", role: "alertdialog", "aria-label": "{feuille.titre}", tabindex: "-1",
                onkeydown: move |evenement: KeyboardEvent| {
                    if evenement.key() == Key::Escape && peut_annuler {
                        repondre(&f3, false);
                    }
                },
                div { class: "entete",
                    Tuile { nom: feuille.icone, teinte: if feuille.destructif { "rouge" } else { "bleu" }, taille: 34 }
                    div { class: "t-carte", style: "flex:1", "{feuille.titre}" }
                }
                div { class: "lignes", "{feuille.texte}" }
                if !feuille.details.is_empty() {
                    div { class: "lignes secondaire", "{feuille.details}" }
                }
                div { class: "boutons",
                    if let Some(annuler) = feuille.annuler.clone() {
                        button { class: "secondaire", onmounted: move |e| { if defaut_annuler { spawn(async move { let _ = e.set_focus(true).await; }); } },
                            onclick: move |_| repondre(&f1, false), "{annuler}" }
                    }
                    button { class: if feuille.destructif { "destructif" } else { "principal" },
                        onmounted: move |e| { if !defaut_annuler { spawn(async move { let _ = e.set_focus(true).await; }); } },
                        onclick: move |_| repondre(&f2, true), "{feuille.confirmer}" }
                }
            }
        }
    }
}

// --- Mises à jour ---

/// Peu après l'ouverture : cherche en arrière-plan une nouvelle version publiée sur GitHub (rien ne s'affiche s'il n'y
/// en a pas, ou hors ligne).
async fn verifier_mise_a_jour(mut etat: Etat) {
    let trouvee = en_fond(mise_a_jour::verifier).await.flatten();
    if let Some(nouvelle) = trouvee {
        let version = nouvelle.version.clone();
        etat.nouvelle.set(Some(nouvelle));
        etat.annoncer(format!("Une nouvelle version de Bilan santé PC est disponible : la {version}."), "info", 6000);
    }
}

/// Bouton « Mettre à jour » : les nouveautés, puis, sur confirmation, le téléchargement et l'installation (ou la page
/// de la version, si elle ne peut pas s'installer toute seule).
async fn proposer_mise_a_jour(etat: Etat) {
    let Some(nouvelle) = etat.nouvelle.peek().clone() else { return };
    let notes = mise_a_jour::notes_lisibles(&nouvelle.notes, 600);
    let texte = if notes.is_empty() { format!("Tu as la version {}.", config::VERSION) }
                else { format!("Tu as la version {}. Nouveautés :\n{notes}", config::VERSION) };
    let dossier = mise_a_jour::dossier_application();
    let installable = mise_a_jour::installable(&nouvelle, dossier.as_deref());
    let (details, confirmer) = if installable {
        ("L'application télécharge la nouvelle version depuis GitHub, se ferme puis se rouvre toute seule. Ton historique \
          et tes réglages sont gardés.", "Mettre à jour")
    } else {
        ("Elle ne peut pas s'installer toute seule ici : télécharge son installation depuis sa page sur GitHub, puis lance-la.",
         "Ouvrir la page")
    };
    let feuille = Feuille::nouvelle(format!("Version {} disponible", nouvelle.version), texte, details)
        .confirmer(confirmer).annuler(Some("Plus tard")).icone("telechargement");
    if !etat.demander(feuille).await {
        return;
    }
    match (installable, dossier, nouvelle.installateur.clone()) {
        (true, Some(dossier), Some(fichier)) => telecharger_mise_a_jour(etat, nouvelle.version, dossier, fichier).await,
        _ => etat.ouvrir(&nouvelle.page),
    }
}

/// Télécharge et vérifie la nouvelle version en arrière-plan ; le bouton montre où en est le téléchargement. Puis
/// l'installateur se lance et l'application se ferme pour le laisser remplacer ses fichiers (il la rouvre ensuite).
async fn telecharger_mise_a_jour(mut etat: Etat, version: String, dossier: PathBuf, fichier: mise_a_jour::Fichier) {
    etat.telechargement.set(Some(0));
    etat.info(format!("Téléchargement de la version {version}…"));
    let dossier_travail = dossier.clone();
    let resultat = en_fond_avec(
        move |avance: &mut dyn FnMut(f64)| {
            mise_a_jour::preparer(&fichier, &dossier_travail, &mise_a_jour::ouvrir_github, avance, &|| false)
                .map_err(|erreur| erreur.to_string())
        },
        |part| etat.telechargement.set(Some((part * 100.0).round() as u32)),
    ).await;
    etat.telechargement.set(None);
    let erreur = match resultat {
        Some(Ok(Some(installateur))) => match mise_a_jour::lancer_installation(&installateur, &dossier) {
            Ok(()) => {
                dioxus::desktop::window().close();
                return;
            }
            Err(erreur) => {
                journal::erreur("ui.fenetre", &format!("Impossible de lancer l'installation de la mise à jour : {erreur}"));
                format!("La mise à jour n'a pas pu s'installer. {}", crate::analyse::aide())
            }
        },
        Some(Ok(None)) => return,
        Some(Err(erreur)) => {
            journal::erreur("ui.fenetre", &format!("La mise à jour n'a pas pu être téléchargée. {erreur}"));
            format!("La mise à jour n'a pas pu être téléchargée. {}", crate::analyse::aide())
        }
        None => format!("La mise à jour n'a pas pu être téléchargée. {}", crate::analyse::aide()),
    };
    etat.annoncer(erreur, "erreur", 8000);
}

pub fn base_pilotes() -> PathBuf {
    journal::dossier_par_defaut()
}

pub fn lire_avancement_pilotes(base: &std::path::Path) -> Option<&'static str> {
    match installation_pilotes::lire_etat(base).get("etape").and_then(Value::as_str) {
        Some("windows_update") => Some(" Windows Update…"),
        Some("nvidia") => Some(" Pilote NVIDIA…"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mode_enregistre() {
        assert_eq!(lire_mode(r#"{"theme": "clair"}"#), Some(true));
        assert_eq!(lire_mode(r#"{"theme": "sombre"}"#), Some(false));
        for abime in [r#"{"theme": "bleu"}"#, "{}", "pas du json", "[1]"] { // on suit alors Windows
            assert_eq!(lire_mode(abime), None);
        }
    }

    #[test]
    fn melange_de_couleurs() {
        assert_eq!(melange((255, 0, 100), (0, 100, 100), 1.0), (255, 0, 100));
        assert_eq!(melange((255, 0, 100), (0, 100, 100), 0.0), (0, 100, 100));
        assert_eq!(melange((200, 0, 0), (0, 100, 0), 0.5), (100, 50, 0));
    }

    #[test]
    fn couleurs_de_la_fenetre_comme_le_style() {
        // La barre de titre doit se fondre dans la barre du haut : mêmes couleurs que la feuille de style.
        assert!(STYLE.contains("--fond: #12151f") && couleurs_cadre(false).0 == (0x12, 0x15, 0x1f));
        assert!(STYLE.contains("--fond: #f4f5f9") && couleurs_cadre(true).0 == (0xf4, 0xf5, 0xf9));
    }

    #[test]
    fn lueur_complete() {
        let style = style_lueur();
        for teinte in ["neutre", "vert", "orange", "rouge"] {
            assert!(style.contains(&format!(".teinte-{teinte}")) && STYLE.contains(&format!("--lueur-{teinte}:")));
        }
    }

    #[test]
    fn onglets_opaques_pour_un_defilement_fluide() {
        // Sans ce fond, le moteur redessine toute la page à chaque image du défilement.
        let regle = STYLE.lines().find(|ligne| ligne.starts_with(".onglet {")).expect("règle des onglets");
        assert!(regle.contains("background: var(--fond-bas)"));
    }

    #[test]
    fn pas_de_blocage_par_le_reglage_de_windows() {
        // Les animations ne dépendent pas du réglage « Effets d'animation » de Windows.
        assert!(!STYLE.replace("Jamais de @media (prefers-reduced-motion)", "").contains("prefers-reduced-motion"));
        assert!(!SCRIPT.contains("prefers-reduced-motion"));
    }
}
