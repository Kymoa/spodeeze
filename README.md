# Spodeeze

Lecteur musical desktop Windows, en Rust (interface Slint). Fonctionne en local, sans compte.
## Prérequis (Windows 10/11)
1. Rust via https://rustup.rs (toolchain `stable-x86_64-pc-windows-msvc`).
2. « Outils de build C++ » de Visual Studio (*Desktop development with C++*).
3. Quelques Go libres : le dossier `target` est volumineux (`cargo clean` le vide).

## Commandes
```
cargo run                 # lancer en développement
cargo test                # tests unitaires
build-release.bat         # version finale -> dist\Spodeeze.exe
```

## Fonctionnalités
Bibliothèque (dossiers, recherche, filtres, tris, pochettes), page Albums (tous les albums, détail, choix de la pochette), lecteur (file d'attente, aléatoire,
répétition, reprise après changement de périphérique audio), playlists, mini-lecteur, égaliseur
10 bandes, visualiseur (4 modes), paroles `.lrc`, statistiques d'écoute, thèmes d'accent et fond,
lecteur plein écran (raccourcis clavier), favoris, minuterie de veille, file « À suivre », graphique des écoutes sur 7 jours, 8 couleurs d'accent ou n'importe quelle couleur au choix (Paramètres > Apparence), sauvegarde et restauration des données (Paramètres > Données), reprise de la dernière écoute au lancement, raccourcis clavier globaux (Espace, Ctrl + ←/→, Maj + ←/→, Ctrl + ↑/↓, F1 à F9, Ctrl + K pour la recherche globale), touches multimédia Windows, glisser-déposer d'un dossier de musique ou d'un mod `.spmod`, vitesse de lecture (dans le lecteur plein écran), fondu entre morceaux, égalisation du volume, listes intelligentes et détection des doublons dans la bibliothèque, statistiques sur 7 jours / 30 jours / tout, export et import de playlists en `.m3u`, tri de la bibliothèque mémorisé.

## Données
Base SQLite et miniatures de pochettes : `%APPDATA%\Spodeeze\`.
Spodeeze ne modifie, ne déplace et ne supprime jamais vos fichiers musicaux (exception : les morceaux ajoutés par un mod de téléchargement sont renommés et leurs informations écrites).

Une sauvegarde (bibliothèque, pochettes et copie des musiques) est tenue dans `%USERPROFILE%\Spodeeze\` : après une réinstallation, l'application propose de la restaurer.

## Licences à connaître avant diffusion
Slint : GPLv3 ou licence gratuite avec attribution. Symphonia (via rodio) : MPL-2.0.

## Mods
Paquets `.spmod` (un seul fichier à déposer : script + programmes du mod) ou scripts `.rhai` isolés (ni fichiers ni réseau) dans `%APPDATA%\Spodeeze\mods\` : boost du volume, téléchargement,
boutons d'action, automatisations. Le mode développeur (Paramètres > Mods) crée un mod modèle et exporte un mod en `.spmod`. Un paquet déposé est installé et activé tout seul ; réglages dans Paramètres > Mods. La documentation (événements,
actions) est écrite dans le dossier des mods au premier lancement (`LISEZMOI.txt`). Les mods ne sont pas fournis avec l'application.

## Mises à jour
Paramètres > À propos > « Mettre à jour » installe la dernière version publiée.
Publier une version : changer `version` dans `Cargo.toml`, `cargo build` (met à jour `Cargo.lock`), valider, puis
pousser l'étiquette `vX.Y.Z` : GitHub compile et publie `Spodeeze.exe`.
