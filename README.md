# Bilan santé PC

Une application Windows qui scanne ton PC et t'explique en français clair pourquoi il rame :
un score sur 100 et 3 conseils au maximum.

## L'installer

Dans la dernière version de la page [Releases](https://github.com/MonsieurPlot1/bilan-sante-pc/releases),
télécharge `BilanSantePC-Installation-vX.Y.Z.exe`, puis lance-le. L'installateur n'est pas signé (c'est
payant) : Windows peut afficher « Windows a protégé votre ordinateur ». Clique alors sur « Informations
complémentaires », puis sur « Exécuter quand même ».

L'application s'installe pour toi seul, sans droits d'administrateur, dans
`%LOCALAPPDATA%\Programs\BilanSantePC`, avec un raccourci dans le menu Démarrer. Pour la désinstaller :
Paramètres > Applications > Applications installées. Ton historique et tes réglages sont gardés.
L'application s'affiche avec WebView2, présent d'origine sur Windows 11.

## Ce qu'elle lit

- **Démarrage** : les programmes lancés avec Windows (registre `Run` et dossiers Démarrage), sans
  compter ceux désactivés dans Paramètres > Applications > Démarrage.
- **Disque** : l'espace libre de chaque disque et les plus gros dossiers de ton profil utilisateur,
  et si Windows est sur un SSD ou sur un disque dur classique (HDD, conseil hors score).
- **Fichiers inutiles** (hors score) : la taille de la Corbeille, des fichiers temporaires, du cache
  des navigateurs (Chrome, Edge, Firefox) et de l'ancienne version de Windows gardée après une grosse
  mise à jour (`Windows.old`, taille approximative). Un conseil
  n'apparaît que si les vider ferait vraiment de la place sur un disque presque plein. Un bouton
  permet de vider la Corbeille, après confirmation.
- **Mémoire et processeur** : la mémoire vive utilisée, la charge du processeur mesurée pendant
  3 secondes (sans compter l'application elle-même), les 5 programmes qui prennent le plus de mémoire et la mémoire vive installée
  (conseil hors score sous 8 Go).
- **Redémarrage** : depuis combien de jours Windows n'a pas vraiment redémarré (« Arrêter » ne
  suffit pas, à cause du démarrage rapide), et si une mise à jour attend un redémarrage.
- **Alimentation** (hors score) : si Windows bride le PC pour économiser l'énergie (économiseur
  d'énergie, mode « Meilleure efficacité énergétique » ou « Économies d'énergie »), avec où le changer.
- **Jeux et affichage** (hors score) : si un écran est réglé nettement sous sa fréquence maximale (60 Hz sur
  un écran 144 Hz), la date du pilote de la carte graphique qui fait tourner les jeux (conseil au-delà de
  6 mois, quand la partie Pilotes n'a pas pu vérifier sa dernière version) et si le Mode jeu de Windows
  est coupé.
- **Pilotes** (hors score) : les pilotes que Windows Update propose (d'après sa dernière recherche, lue sur
  le PC), la dernière version du pilote d'une carte graphique NVIDIA (demandée au site de NVIDIA), et les
  pilotes des composants du PC de plus de 2 ans (carte mère, son, réseau…), à vérifier avec l'application
  du fabricant du PC quand elle est installée (MyASUS, Lenovo Vantage…). Un bouton « Mettre à jour les
  pilotes » installe d'un coup ceux de Windows Update et le pilote NVIDIA.
- **Batterie** (PC portables seulement) : le niveau de charge, le branchement et l'usure, lue auprès
  du pilote de batterie de Windows. Si le PC ne donne pas cette information, l'application l'écrit
  au lieu d'inventer un chiffre.

## Le dernier bilan, et ce qui se prépare

À l'ouverture, l'application réaffiche tout de suite ton dernier bilan, avec sa date. S'il a plus de 12 heures,
l'analyse repart toute seule une seconde plus tard (jamais au tout premier lancement : c'est toi qui cliques).

Si ton disque se remplit, l'encadré « Depuis la dernière fois » dit quand il sera plein à ce rythme : « À ce rythme
(0,7 Go de plus par jour depuis le 24/11), le disque de Windows sera plein vers le 3 janvier. » Il faut pour ça deux
analyses espacées d'au moins une semaine, et la phrase n'apparaît pas si c'est dans plus de six mois.

## L'onglet Stockage

En haut, la carte « Faire de la place » cherche en quelques secondes ce qui se refabrique tout seul, sans attendre
l'analyse du disque : les fichiers temporaires de plus d'un jour, le cache des navigateurs (Chrome, Edge, Firefox),
le cache des cartes graphiques, les rapports de plantage, et, pas cochés d'avance, les dossiers de compilation de
Rust (le `target` de Cargo) et la Corbeille. Tu coches ce qui peut partir, le total s'affiche, et le bouton
« Libérer » efface le tout après une seule confirmation qui liste chaque ligne, avec les chiffres du moment. C'est
définitif : rien ne passe par la Corbeille. Les fichiers en cours d'utilisation sont laissés.

Dans le dossier temporaire, ce qui ressemble à un fichier personnel reste toujours, même vieux : documents, photos,
vidéos, musique et projets de création. Des logiciels comme Blender y rangent leurs sauvegardes automatiques, et un
document ouvert depuis un zip ou un mail y est enregistré.

Il montre ce qui prend de la place sur un disque : les plus gros dossiers et fichiers, et 12 catégories
(Système, Applications, Jeux, Vidéos, Photos, Musique, Documents, Archives, Fichiers temporaires, Corbeille,
Sauvegardes, Autres). Un fichier est classé d'abord selon son emplacement (une vidéo dans le dossier d'un jeu
compte dans Jeux), puis selon son extension. Système, c'est l'espace utilisé moins tout le reste : Windows et
les fichiers que l'application n'a pas le droit de lire. L'analyse parcourt tout le disque (une ou deux
minutes), elle n'est pas enregistrée et n'entre pas dans le score.

Ensuite, « Chercher les doublons » compare le contenu de tes fichiers personnels (pas ceux de Windows, des
logiciels ni des jeux, où des copies sont normales) et montre les fichiers et les dossiers en double d'au
moins 1 Mo, avec la place qu'ils prennent en trop. Deux fichiers sont en double s'ils ont exactement le
même contenu, même avec des noms différents. La recherche lit les fichiers sans rien modifier.

À côté de chaque dossier et fichier trouvé (jeux, logiciels, caches, vidéos, archives… et les copies en
double), un bouton « Supprimer » l'efface définitivement, après confirmation : il ne passe pas par la
Corbeille, la place est libérée tout de suite mais il n'est plus récupérable. La confirmation donne la
taille réelle et le nombre de fichiers. Pour un jeu ou un logiciel, la désinstallation (Paramètres ou son
lanceur) reste plus propre. Le bouton n'apparaît jamais sur ce qui casserait Windows : le dossier Windows,
l'ancien Windows (Windows.old), les dossiers de Windows et de Microsoft dans Program Files, ProgramData ou
AppData, le dossier des fichiers temporaires, ni ton dossier personnel, Bureau, Documents ou
Téléchargements eux-mêmes.

## L'onglet Connexion

Il montre la liaison du PC avec la box, telle que Windows la connaît : Wi-Fi ou câble, force du signal,
bande (2,4, 5 ou 6 GHz) et norme du Wi-Fi, vitesse de la liaison. Rien n'est envoyé pour ça.

Le bouton « Lancer le test » mesure la vraie connexion internet : le ping (temps de réaction), puis la
vitesse de téléchargement et d'envoi, avec le serveur de test de Cloudflare le plus proche
(`speed.cloudflare.com`, sans compte). Pour ce test, l'application n'utilise le réseau que sur ce clic :
elle échange des données de test tirées au hasard (au plus 350 Mo, sur la fibre) et rien d'autre. Le résultat dit ce que la connexion permet (vidéo en 4K, appels vidéo, jeux en ligne…) et,
s'il y en a, ce qui la freine (signal Wi-Fi faible, Wi-Fi en 2,4 GHz, liaison avec la box qui plafonne,
ping élevé). Il n'est pas enregistré et n'entre pas dans le score. Le serveur de Cloudflare refuse les
tests trop rapprochés depuis une même connexion : l'application dit alors combien de temps attendre.

## Les mises à jour

Quelques secondes après l'ouverture, l'application demande à GitHub la liste de ses versions publiées
(une seule requête, qui ne contient que son nom et sa version). Si une version plus récente existe, un
bouton « Mettre à jour » apparaît en haut à droite. Il montre les nouveautés et, si tu confirmes, il télécharge
l'installateur de la nouvelle version depuis GitHub, vérifie qu'il est bien celui publié (taille et empreinte
SHA-256 données par GitHub), puis l'application se ferme : l'installateur, sans rien te demander, la remplace
dans son dossier et la rouvre toute seule. En cas d'échec, l'ancienne version est remise en place. Ton
historique et tes réglages sont gardés : ils ne sont pas dans le dossier de l'application.

Si l'application est dans un dossier où elle n'a pas le droit d'écrire (Program Files, par exemple), le
bouton ouvre seulement la page de la nouvelle version sur GitHub, pour la télécharger toi-même.

## Ce qu'elle ne fait jamais

- Elle ne modifie, ne supprime et ne désactive rien : elle se contente de lire.
  Cinq exceptions, qui n'agissent que si tu cliques dessus et que tu confirmes :
  - le bouton « Vider la Corbeille » (confirmation dans la fenêtre de Windows). Pense à vérifier
    la Corbeille avant : c'est définitif ;
  - les boutons « Supprimer » de l'onglet Stockage, qui effacent définitivement un fichier ou un
    dossier, sans passer par la Corbeille : vérifie avec « Afficher » avant de confirmer ;
  - le bouton « Libérer » de la carte « Faire de la place », qui efface définitivement ce que tu as coché
    parmi ce qui se refabrique tout seul. Il ne touche jamais à Windows, à tes dossiers personnels ni aux
    logiciels eux-mêmes, et ne suit jamais un raccourci vers un autre dossier. Si tu coches la Corbeille,
    elle est vidée sans la fenêtre de Windows : la confirmation de l'application l'a déjà listée ;
  - le bouton « Mettre à jour », qui remplace seulement les fichiers de l'application elle-même ;
  - le bouton « Mettre à jour les pilotes », qui installe les pilotes proposés par Windows Update et le
    pilote NVIDIA plus récent (Windows demande ton autorisation ; le fichier de NVIDIA n'est lancé que s'il
    est bien signé par NVIDIA). Aucun point de restauration n'est créé.
- Les boutons « Ouvrir » sous les conseils affichent seulement la bonne page des Paramètres, le dossier
  concerné, le Gestionnaire des tâches ou l'application du fabricant du PC : c'est toi qui décides ensuite
  quoi changer. Seule exception, « Mettre à jour les pilotes », qui demande confirmation. Dans l'onglet
  Stockage, « Afficher » ouvre seulement l'Explorateur à l'emplacement d'un dossier ou d'un fichier.
- Elle n'envoie aucune donnée sur toi ni sur ton PC : tout reste sur ton PC. Elle n'utilise le réseau
  que pour le test de l'onglet Connexion, quand tu le lances, avec des données de test, et pour les
  mises à jour : la liste des versions à l'ouverture, puis le téléchargement si tu cliques sur
  « Mettre à jour ». Et pour les pilotes : à chaque analyse (celle que tu lances, et celle qui repart toute
  seule à l'ouverture quand le dernier bilan a plus de 12 heures), si le PC a une carte NVIDIA, elle demande au
  site de NVIDIA la dernière version de son pilote (seuls les numéros de produit de la carte et la version
  de Windows partent), puis le télécharge si tu cliques sur « Mettre à jour les pilotes ».

Elle écrit seulement dans `%LOCALAPPDATA%\BilanSantePC` (et, le temps d'une mise à jour, dans son propre
dossier ; le temps d'une mise à jour des pilotes, dans `pilotes`, effacé ensuite) :
- `bilan.log` : un journal, utile en cas de problème ;
- `historique.json` : les chiffres de chaque analyse (date, scores, espace disque utilisé), pour
  l'encadré « Depuis la dernière fois » (avec l'évolution du disque sur le dernier mois) et le graphique.
  Aucun nom de programme ni de fichier. Le bouton « Effacer l'historique » le supprime.
- `dernier_bilan.json` : ton dernier bilan en entier, pour le réafficher à l'ouverture. Lui contient ce que
  la fenêtre montre : des noms de programmes et de dossiers. Il ne quitte pas ton PC, et le bouton « Effacer
  l'historique » le supprime aussi.
- `reglages.json` : le mode clair ou sombre choisi avec le bouton en haut de la fenêtre (sans ce
  fichier, l'application suit le mode de Windows) ;
- `webview` : le dossier de travail de WebView2, le moteur de Windows qui dessine la fenêtre.

Le bouton « Enregistrer le rapport » crée une page HTML, uniquement à l'endroit que tu choisis.
Ton dossier personnel y apparaît sous la forme `%USERPROFILE%`, sans ton nom d'utilisateur.

## Le score

Le score sur 100 additionne les points de chaque partie : Démarrage 25, Disque 25,
Mémoire et processeur 20, Redémarrage 15, Batterie 15. Sans batterie, ou si son usure n'est pas
mesurable, ses points vont aux autres parties (30, 30, 25 et 15). Tous les seuils sont dans `src/config.rs`.
Les scores d'une version du calcul ne se comparent pas avec ceux d'une autre (calcul v4 depuis
que les programmes désactivés au démarrage ne comptent plus).

## Lancer en mode développement

Rust sous Windows 11 (avec les outils de compilation C++ de Visual Studio).

```
cargo run                # interface
cargo run -- --cli       # résultat dans le terminal
cargo test               # tests
```

## Compiler le .exe

```
build.bat
```

L'application est dans `dist\BilanSantePC\BilanSantePC.exe`, et son installateur dans
`dist\BilanSantePC-Installation-vX.Y.Z.exe` (version lue dans `Cargo.toml`). L'installateur est fabriqué par
Inno Setup 6 (`winget install JRSoftware.InnoSetup`) à partir de `installateur.iss`. Pour une version
publiée, joins cet installateur à la release GitHub : c'est lui que les mises à jour téléchargent et
lancent. L'icône vient de `assets\icon.ico`
(ses sources : `icon.svg`, et `icon-simple.svg` pour les petites tailles, de 16 à 24 pixels).
