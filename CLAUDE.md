# Bilan santé PC

App Windows grand public : scanne le PC et explique en français clair pourquoi il rame. Score /100 + 3 conseils max.

## Règles
- LECTURE SEULE : l'app ne modifie, ne supprime, ne désactive rien sur le système.
  Seules exceptions, uniquement sur clic : le bouton « Vider la Corbeille » (module fichiers), avec la
  confirmation de Windows, et les boutons « Supprimer » de l'onglet Stockage, qui suppriment définitivement
  (sans passer par la Corbeille, à ma demande) un fichier ou un dossier de l'analyse après confirmation, jeux
  et logiciels compris ; jamais Windows, les dossiers de Windows et de Microsoft, les emplacements des
  logiciels, le dossier temporaire ni le profil et ses dossiers (`stockage::supprimable`). Et, à ma demande, le
  bouton « Mettre à jour » (`src/modules/mise_a_jour.rs`), qui après confirmation lance l'installateur de la nouvelle
  version : il remplace seulement les fichiers de l'application elle-même (son .exe et `_internal`, l'ancienne
  version remise en place en cas d'échec). Et, à ma demande, le bouton « Mettre à jour les pilotes » (partie
  Pilotes et son conseil, `src/modules/installation_pilotes.rs`) : après confirmation, il installe en administrateur
  (Windows demande l'autorisation) les pilotes proposés par Windows Update et le pilote NVIDIA plus récent,
  téléchargé depuis le site de NVIDIA et vérifié (signature de NVIDIA). Pas de point de restauration (à ma demande).
  Et, à ma demande, le bouton « Libérer » de la carte « Faire de la place » (onglet Stockage,
  `src/modules/menage.rs`) : après une seule confirmation qui liste tout, il efface définitivement ce qui est coché
  parmi ce qui se refabrique tout seul : fichiers temporaires de plus de 24 h (jamais ce qui ressemble à un fichier
  personnel, `stockage::semble_personnel` : Blender et d'autres rangent leurs sauvegardes automatiques dans le dossier
  temporaire), cache des navigateurs, cache des cartes graphiques, rapports de plantage, et, pas cochés d'avance, les
  dossiers de compilation de Cargo (`CACHEDIR.TAG` et `.rustc_info.json`, sans `.git`) et la Corbeille (vidée alors
  sans la confirmation de Windows : celle de l'application l'a listée). `menage::liberer` ne reçoit que les postes
  choisis et retrouve elle-même les dossiers ; elle ne suit jamais un lien ni une jonction, ne touche à rien de ce
  que `stockage::supprimable` protège, et ne vide le dossier temporaire que s'il en a l'air (nommé Temp ou Tmp, ou
  rangé dans celui du profil, hors des dossiers personnels). La confirmation est faite sur une mesure toute fraîche.
  Aucune autre action ne s'ajoute sans mon accord explicite.
  Les boutons « Ouvrir » des conseils ne font qu'ouvrir une page des Paramètres, un dossier ou un outil de Windows,
  sauf celui du conseil des pilotes (« Mettre à jour les pilotes », cible `bilan:`), qui demande confirmation.
- 100 % local : aucune donnée n'est envoyée ailleurs, aucun réseau. Trois exceptions, à ma demande : le test de
  l'onglet Connexion (`src/modules/connexion.rs`), uniquement sur clic, qui échange des données de test tirées au
  hasard avec les serveurs de Cloudflare (speed.cloudflare.com) ; et les mises à jour (`src/modules/mise_a_jour.rs`) :
  à l'ouverture, une requête à GitHub pour la liste des versions publiées (seulement le nom et la version de
  l'appli), puis, sur clic, le téléchargement de l'installateur depuis GitHub ; et les pilotes (`src/modules/pilotes.rs`) :
  à chaque analyse (y compris celle qui repart toute seule à l'ouverture quand le dernier bilan a plus de 12 heures, à
  ma demande), sur un PC qui a une carte NVIDIA, deux requêtes au site de NVIDIA pour la dernière version de son
  pilote (seuls les numéros de produit de la carte et la version de Windows partent), puis, sur clic, le
  téléchargement de ce pilote ; Windows Update, lui, est lu sur le PC (dernière recherche de Windows), et c'est Windows
  qui télécharge ses pilotes à l'installation. Rien d'autre sur le PC ni sur l'utilisateur ne part, et aucun autre
  accès au réseau ne s'ajoute sans mon accord explicite.
- Un module = un fichier dans `src/modules/`, avec une fonction `scan()` qui renvoie une structure (mesures + constats ; le score est calculé dans `src/modules/score.rs`).
- La logique (`src/modules/`) est séparée de l'interface (`src/ui/`) : les modules tournent sans fenêtre (mode `--cli`).
- Textes affichés en français simple, sans jargon. Jamais "désactive X" sans préciser que certains programmes sont légitimes.

## Stack
Rust (édition 2024), Dioxus (interface écrite en Rust, dessinée par WebView2, présent d'origine sur Windows 11),
windows-sys (accès à Windows). Windows 11, VS Code.
Interface dans l'esprit Apple (verre dépoli sur une lueur douce) : composants et pages dans `src/ui/*.rs`, couleurs,
matières et échelle typographique dans `src/ui/style.css` (police Segoe UI Variable). `src/ui/appli.js` : seulement ce
qui doit se faire image par image (anneau du score, défilement à la molette, verre de la barre du haut, infobulles,
textes coupés au milieu, fondus). Jamais de `prefers-reduced-motion` : les animations ne dépendent pas du réglage de
Windows. La barre du haut en verre est posée au-dessus des pages (`backdrop-filter`). Les onglets (`.onglet`) gardent
un fond opaque : sans lui, le moteur redessine la page à chaque image du défilement (test
`onglets_opaques_pour_un_defilement_fluide`).
Infobulles : seulement pour un bouton à icône seule, un terme technique ou une info visible nulle part ailleurs
(jamais pour répéter un texte affiché, sauf s'il est coupé) : attribut `data-bulle`, ou `TexteCoupe` pour un texte
coupé ; jamais `title`, qui donnerait la bulle du navigateur.

## Modules
- Dans le score : démarrage, disque, ressources (mémoire et processeur), redémarrage, batterie (PC portables).
- Hors score : fichiers (Corbeille, fichiers temporaires, cache des navigateurs, Windows.old), alimentation (mode d'économie d'énergie), jeux (fréquence des écrans, pilote de la carte graphique des jeux, Mode jeu).
- Hors score : pilotes (`src/modules/pilotes.rs`) : ceux que Windows Update propose (lus avec PowerShell, sans réseau), la
  dernière version du pilote NVIDIA, et les pilotes des composants du PC de plus de 2 ans, à vérifier avec
  l'application du fabricant du PC (MyASUS…). Installation sur clic : `src/modules/installation_pilotes.rs`. Les tests ne
  lancent jamais PowerShell, n'utilisent pas le réseau et n'installent rien (ces fonctions sont remplacées quand on compile
  les tests : `#[cfg(test)]`).
- Onglet à part, hors du bilan : stockage (`src/modules/stockage.rs`, page `src/ui/stockage.rs`), ce qui occupe un disque en 12 catégories, et doublons (`src/modules/doublons.rs`), fichiers et dossiers personnels au contenu identique.
- Dans l'onglet Stockage, sans attendre l'analyse du disque : ménage (`src/modules/menage.rs`), la carte « Faire de la
  place ». `scan` mesure en lecture seule, `liberer` efface (voir la règle LECTURE SEULE). Les tests n'effacent jamais
  rien sur le vrai PC : `liberer` et le vidage de la Corbeille sont remplacés quand on compile les tests, et tout se
  teste sur un faux disque (`scan_avec`, `liberer_avec`).
- Dernier bilan (`src/dernier_bilan.rs`) : le résultat complet de la dernière analyse, gardé dans
  `%LOCALAPPDATA%\BilanSantePC\dernier_bilan.json` et réaffiché à l'ouverture. S'il a plus de
  `config::ANALYSE_AUTO_HEURES`, l'analyse repart toute seule (jamais au tout premier lancement). Contrairement à
  l'historique, ce fichier contient des noms de programmes et de dossiers ; « Effacer l'historique » l'efface aussi.
  La prévision « le disque sera plein vers le… » est calculée dans `src/historique.rs`.
- Onglet à part, hors du bilan : connexion (`src/modules/connexion.rs`, page `src/ui/connexion.rs`), la liaison avec la box (lue auprès de Windows) et le test de débit sur clic. Les tests n'utilisent jamais le réseau (ils passent par un faux `Banc`).
- Hors du bilan : mises à jour (`src/modules/mise_a_jour.rs`, bouton « Mettre à jour » de la barre du haut).
  L'installateur téléchargé (Inno Setup, `installateur.iss`), lancé sans questions avec `/ATTENDRE=<pid>`, remplace
  l'application une fois celle-ci fermée, puis la rouvre. Les tests n'utilisent jamais le réseau et ne lancent rien.
- Barème et seuils dans `src/config.rs`, calcul du score et conseils dans `src/modules/score.rs`.

## Style
Code commenté en français, fonctions courtes, pas de dépendance inutile.

## Workflow
- Avant de dire qu'une tâche est terminée : lance les tests, relis ton propre diff, corrige les problèmes trouvés.
- Utilise les skills de review/tests disponibles quand ils s'appliquent.
- Ne réécris pas du code qui fonctionne et qui est testé.
- Si tu es bloqué après 3 tentatives sur le même problème, arrête-toi et explique où ça coince.
- Un commit git par tâche terminée. Pas de `git push` sans mon accord (voir « Versions et tags »).
- Si le dossier graphify-out/ existe, lance `graphify update .` après avoir modifié du code, pour que le graphe ne soit pas périmé. S'il n'existe pas, ne le crée pas.

## Environnement de dev (hors git)
- Rust installé avec rustup (`winget install Rustlang.Rustup`). Visual Studio Build Tools 2026 (C++) installés : nécessaires pour lier le .exe. `cargo test` lance les tests, `cargo run` l'application.
- Python 3.15, seulement pour graphify : les Build Tools servent aussi à compiler `tree-sitter` (pas de wheel 3.15).
- Inno Setup 6, installé pour l'utilisateur (`winget install JRSoftware.InnoSetup --scope user`) : `build.bat` fabrique l'installateur avec.
- graphify : `pip install --user graphifyy`. Pas dans le PATH → utiliser `& "$env:APPDATA\Python\Python315\Scripts\graphify.exe"`.
- Hooks git graphify (post-commit, post-checkout, merge driver) dans `.git/hooks`, non versionnés : après un clone, relancer `graphify hook install`.
- `graphify-out/` est ignoré par git (chemins propres à la machine).
- Skills addyosmani/agent-skills dans `.agents/skills/` (versionnés, verrouillés par `skills-lock.json`). `.claude/skills/` = jonctions Windows, ignorées : les recréer avec `npx skills experimental_install`.
- Plugin ponytail activé via `.claude/settings.json`. Skill graphify installé globalement (`~/.claude/skills/graphify`).

## Versions et tags
- Format des versions : vMAJEURE.MINEURE.CORRECTIF (ex. v0.1.1). Tant que l'app est en phase de test on reste en v0.x.x.
  - CORRECTIF (v0.1.0 → v0.1.1) : bug corrigé, petit ajustement visuel ou de texte.
  - MINEURE (v0.1.x → v0.2.0) : nouvelle fonctionnalité ou nouveau module.
  - MAJEURE (v0.x → v1.0.0) : seulement quand je le décide.
- Après chaque série de modifications terminée et testée, fais un commit avec un message clair, puis PROPOSE un tag. Ne crée JAMAIS un tag sans me l'avoir demandé.
- Quand tu proposes un tag : indique la dernière version existante (git tag --sort=-v:refname), explique en une phrase ce qui a changé, suggère la version adaptée (CORRECTIF ou MINEURE) et demande-moi de choisir : la version suggérée, une autre version que je tape, ou pas de tag pour cette fois.
- Une fois le tag validé, dans cet ordre : mets à jour `version` dans Cargo.toml, ajoute l'entrée correspondante dans CHANGELOG.md, fais un commit "Version vX.Y.Z", crée le tag annoté avec git tag -a vX.Y.Z -F <fichier>. Le message du tag = une ligne de titre « vX.Y.Z : résumé en une phrase », une ligne vide, puis le contenu de l'entrée vX.Y.Z du CHANGELOG (ce qui a changé).
- Ne fais PAS de git push (ni du code ni des tags) sans que je te le demande explicitement. Quand je le demande, le tag se pousse avec git push origin vX.Y.Z.
- Juste après avoir poussé un tag, crée sa release GitHub : gh release create vX.Y.Z --title "vX.Y.Z" --notes-file <entrée vX.Y.Z du CHANGELOG> --verify-tag, avec --prerelease tant qu'on est en v0.x. Toujours avec l'installateur en pièce jointe (les mises à jour de l'appli le téléchargent et le lancent) : `dist\BilanSantePC-Installation-vX.Y.Z.exe`, fait par `build.bat` après le commit de version. Vérifie avant que l'application qu'il installe démarre et que son journal donne la bonne version. Plus de zip, à ma demande (la v0.5.0 a été la dernière à en avoir un, pour les versions jusqu'à la v0.4.1).
- Si un tag existe déjà ou si la version est plus basse que la dernière, préviens-moi au lieu de continuer.
