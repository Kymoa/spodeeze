# Architecture de Spodeeze

## Bibliothèques (versions à confirmer au premier `cargo build`)
| Rôle | Crate | Remarque |
|---|---|---|
| UI | `slint` 1.16+ (1.18 existe) | Licence : GPLv3, ou licence « royalty-free » avec attribution. À choisir avant diffusion. |
| Audio | `rodio` 0.22.x | L'API a beaucoup changé depuis 0.17 : ne pas copier d'anciens exemples. |
| Décodage | `symphonia` (via la feature de rodio) | Seek/durée à valider par format. |
| Base | `rusqlite` avec feature `bundled` | Évite d'avoir à installer SQLite sous Windows. |
| Tags | `lofty` | Titre, artiste, album, genre, année, piste, durée, pochette. |
| FFT | `rustfft` | Visualiseur. |
| Parcours | `walkdir` | Scan récursif. |

Ajout progressif : chaque crate n'entre dans `Cargo.toml` qu'à l'étape qui l'utilise.

## Modèle de threads
- **Thread UI** (Slint) : uniquement affichage et événements. Jamais d'I/O longue.
- **Thread audio** : possède rodio/cpal. Reçoit des `AudioCommand` (Play, Pause, Seek, SetVolume, Next...) par canal `std::sync::mpsc`, renvoie des `AudioEvent` (Position, TrackEnded, Error).
- **Worker bibliothèque** : scan + extraction des tags, envoie des lots de résultats.
- **Accès SQLite** : une connexion dédiée par worker, écritures sérialisées.
- Retour vers l'UI : `slint::Weak::upgrade_in_event_loop(...)`.

## Audio, égaliseur, visualiseur
Un `Source` rodio personnalisé enchaîne : décodage → égaliseur (10 filtres biquad, vrai traitement du signal) → copie des échantillons dans un tampon circulaire lu par le visualiseur (RustFFT) → sortie.

## Échanges UI ↔ Rust
- Propriétés/modèles Slint (`VecModel`) pour les données affichées.
- Callbacks Slint → Rust pour les actions (ex. `Theme.select-palette`, déjà en place).
- Globals Slint (`Theme`, plus tard `Player`, `Library`) comme interface stable.

## Risques identifiés
1. Licence Slint (voir ci-dessus).
2. Changements d'API rodio (0.23) : valider seek, pause et sortie à chaque mise à jour.
3. Égaliseur/visualiseur : exigent le `Source` personnalisé, pas de solution toute faite.
4. Grosses bibliothèques : listes virtualisées (`ListView`), pochettes miniatures en cache disque.
5. Chemins Windows (UTF-16, `\\?\`) : stocker en `PathBuf`/chaîne UTF-8 avec gestion des échecs.
6. Mini-player : deuxième fenêtre Slint partageant le même état.
7. Touches multimédia Windows : à traiter en finalisation.

## Structure
Voir l'arborescence du dépôt : `ui/` (Slint), `src/` (modules audio, library, playlists, lyrics, statistics, database, models, mods, + app.rs, theme.rs), `assets/`, `docs/`.

`src/app.rs` assemble l'application (état, bibliothèque, lecture, `run()`). Le reste de la logique d'écran est découpé dans `src/app/` : `playlists`, `favorites` (favoris, file « À suivre », veille), `home` (notifications, accueil), `albums_page`, `context_menu` (clic droit et édition), `covers`, `settings_stats`, `eq_viz`, `lyrics_ui`, `global_search` (Ctrl + K) et `mods_ui`. Côté audio : `audio/gain.rs` (égalisation du volume) et, côté système, `media_keys.rs` (touches multimédia de Windows). Chaque fichier est un `impl Ctx` ; les méthodes appelées depuis un autre fichier sont `pub(super)`.

CI : `.github/workflows/ci.yml` (compilation, tests, Clippy sans avertissement).
