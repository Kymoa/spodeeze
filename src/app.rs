//! Point d'assemblage : relie l'interface Slint aux modules Rust.
//!
//! Règle d'or : le thread UI ne fait que de l'affichage et de petites lectures SQLite.
//! - Le scan des dossiers tourne dans un thread dédié (connexion SQLite propre).
//! - L'audio tourne dans son propre thread (voir `audio::engine`).
//!
//! Les deux communiquent avec l'UI par des canaux `mpsc`, lus toutes les 100 ms par un
//! `slint::Timer` sur le thread UI (ce qui permet de garder un état simple, sans verrous).

use crate::audio::eq::{self, EqShared};
use crate::audio::queue::{Queue, RepeatMode};
use crate::audio::tap::SampleTap;
use crate::audio::{self, AudioCommand, AudioEvent, AudioHandle};
use crate::backup::{self, AutoBackup};
use crate::database::{Database, DbResult};
use crate::library::scanner::{self, ScanEvent};
use crate::library::search::{self, Filters};
use crate::library::sort::{self, SortKey};
use crate::lyrics::{self, Lyrics};
use crate::models::{format_duration, PlaylistInfo, StatEntry, Track};
use crate::statistics;
use crate::mods::ModManager;
use crate::paths;
use crate::theme::{self, PALETTES};
use crate::visualizer::{self, Analyzer};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

/// Numéros de page de la barre latérale (voir `ui/main.slint`).
const PAGE_HOME: i32 = 0;
const PAGE_VISUALIZER: i32 = 5;
const PAGE_STATS: i32 = 7;
use std::sync::Arc;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

slint::include_modules!();

mod mods_ui;
mod global_search;
mod playlists;
mod favorites;
mod home;
mod albums_page;
mod context_menu;
mod covers;
mod settings_stats;
mod eq_viz;
mod lyrics_ui;

// ---- Thème ---------------------------------------------------------------------------------

fn apply_palette(ui: &MainWindow, mini: &MiniWindow, index: usize) {
    let (r, g, b) = PALETTES[index].rgb;
    let accent = slint::Color::from_rgb_u8(r, g, b);
    let t = ui.global::<Theme>();
    t.set_palette_index(index as i32);
    t.set_custom_active(false);
    t.set_accent_hex(theme::to_hex((r, g, b)).into());
    t.set_accent(accent);
    // La fenêtre du mini-lecteur a sa propre instance du thème.
    mini.global::<Theme>().set_accent(accent);
}

/// Applique une couleur choisie librement (ajustée pour rester lisible).
fn apply_custom(ui: &MainWindow, mini: &MiniWindow, rgb: (u8, u8, u8)) {
    let (r, g, b) = theme::readable(rgb);
    let accent = slint::Color::from_rgb_u8(r, g, b);
    let t = ui.global::<Theme>();
    t.set_palette_index(-1);
    t.set_custom_active(true);
    t.set_custom_color(accent);
    t.set_accent_hex(theme::to_hex((r, g, b)).into());
    t.set_accent(accent);
    mini.global::<Theme>().set_accent(accent);
}

/// Applique la couleur enregistrée (palette ou couleur libre).
fn restore_accent(ui: &MainWindow, mini: &MiniWindow, db: &Database) {
    // Palette sauvegardée lors d'une précédente session.
    let saved = db
        .get_setting("palette")
        .ok()
        .flatten()
        .and_then(|s| s.parse::<i32>().ok())
        .map(theme::sanitize_index)
        .unwrap_or(theme::DEFAULT_PALETTE);
    apply_palette(ui, mini, saved);

    // Couleur libre : mémorisée à part, la palette choisie reste enregistrée.
    if let Some(rgb) = db.get_setting("accent_custom").ok().flatten().and_then(|s| theme::parse_hex(&s)) {
        if db.get_setting("accent_is_custom").ok().flatten().as_deref() == Some("1") {
            apply_custom(ui, mini, rgb);
        } else {
            let (r, g, b) = theme::readable(rgb);
            ui.global::<Theme>().set_custom_color(slint::Color::from_rgb_u8(r, g, b));
        }
    } else {
        // Aucune couleur libre enregistrée : le sélecteur part de la couleur affichée.
        let t = ui.global::<Theme>();
        t.set_custom_color(t.get_accent());
    }
}

fn setup_theme(ui: &MainWindow, mini: &MiniWindow, db: Rc<Database>) {
    let infos: Vec<PaletteInfo> = PALETTES
        .iter()
        .map(|p| PaletteInfo {
            name: p.name.into(),
            accent: slint::Color::from_rgb_u8(p.rgb.0, p.rgb.1, p.rgb.2),
        })
        .collect();
    ui.global::<Theme>().set_palettes(ModelRc::new(VecModel::from(infos)));

    restore_accent(ui, mini, &db);
    {
        let (weak, mini_weak) = (ui.as_weak(), mini.as_weak());
        ui.global::<Theme>().on_preview_custom(move |c| {
            if let (Some(ui), Some(mini)) = (weak.upgrade(), mini_weak.upgrade()) {
                apply_custom(&ui, &mini, (c.red(), c.green(), c.blue()));
            }
        });
    }
    {
        let weak = ui.as_weak();
        let db = db.clone();
        ui.global::<Theme>().on_commit_custom(move || {
            if let Some(ui) = weak.upgrade() {
                let _ = db.set_setting("accent_custom", &ui.global::<Theme>().get_accent_hex());
                let _ = db.set_setting("accent_is_custom", "1");
            }
        });
    }
    {
        let (weak, mini_weak) = (ui.as_weak(), mini.as_weak());
        let db = db.clone();
        ui.global::<Theme>().on_hex_entered(move |text| {
            let (Some(rgb), Some(ui), Some(mini)) = (theme::parse_hex(&text), weak.upgrade(), mini_weak.upgrade()) else {
                return false;
            };
            apply_custom(&ui, &mini, rgb);
            let _ = db.set_setting("accent_custom", &ui.global::<Theme>().get_accent_hex());
            let _ = db.set_setting("accent_is_custom", "1");
            true
        });
    }

    // Mode de fond (standard / profond) sauvegardé.
    let bg_mode = db
        .get_setting("bg_mode")
        .ok()
        .flatten()
        .and_then(|s| s.parse::<i32>().ok())
        .unwrap_or(0);
    ui.global::<Theme>().set_bg_mode(bg_mode);
    mini.global::<Theme>().set_bg_mode(bg_mode);
    {
        let mini_weak = mini.as_weak();
        let db = db.clone();
        ui.global::<Theme>().on_bg_mode_selected(move |m| {
            if let Some(mini) = mini_weak.upgrade() {
                mini.global::<Theme>().set_bg_mode(m);
            }
            let _ = db.set_setting("bg_mode", &m.to_string());
        });
    }

    let weak = ui.as_weak();
    let mini_weak = mini.as_weak();
    ui.global::<Theme>().on_select_palette(move |i| {
        let idx = theme::sanitize_index(i);
        if let (Some(ui), Some(mini)) = (weak.upgrade(), mini_weak.upgrade()) {
            apply_palette(&ui, &mini, idx);
            if db.get_setting("accent_custom").ok().flatten().is_none() {
                let t = ui.global::<Theme>();
                t.set_custom_color(t.get_accent());
            }
        }
        let _ = db.set_setting("palette", &idx.to_string());
        let _ = db.set_setting("accent_is_custom", "0");
    });
}

// ---- État ---------------------------------------------------------------------------------

/// Album affiché dans la grille : morceaux dans l'ordre d'affichage.
struct AlbumView {
    artist: String,
    album: String,
    cover_path: Option<String>,
    ids: Vec<i64>,
}

/// Album de la page Albums (toute la bibliothèque, indépendant des filtres de la Bibliothèque).
struct AlbumFull {
    artist: String,
    album: String,
    year: Option<u32>,
    cover_path: Option<String>,
    /// Morceaux dans l'ordre de l'album (numéro de piste).
    ids: Vec<i64>,
    total_secs: i64,
    added_at: i64,
}

/// Contenu de l'Accueil, conservé pour réagir aux clics.
#[derive(Default)]
struct HomeData {
    recent: Vec<Vec<i64>>,
    /// (artiste, album) de chaque vignette « Ajoutés récemment »
    recent_keys: Vec<(String, String)>,
    favorites: Vec<i64>,
    top: Vec<i64>,
    last: Option<i64>,
    /// Pochette de chaque vignette (récents, favoris, plus écoutés)
    covers: [Vec<Option<String>>; 3],
}

#[derive(Default)]
struct State {
    all: Vec<Track>,
    query: String,
    /// Miniatures déjà chargées (une par pochette, partagée entre les morceaux d'un album).
    covers: HashMap<String, slint::Image>,
    filters: Filters,
    sort: SortKey,
    /// Valeurs proposées dans les listes de filtres (l'index 0 de l'UI = « Tous »).
    artists: Vec<String>,
    albums: Vec<String>,
    genres: Vec<String>,
    /// Identifiants des morceaux actuellement affichés, dans l'ordre de la liste.
    displayed: Vec<i64>,
}

#[derive(Default)]
struct Playback {
    current: Option<Track>,
    /// Une piste est chargée et pas terminée.
    active: bool,
    paused: bool,
    position: Duration,
    /// Écoute en cours dans l'historique (créée après 30 s réellement écoutées).
    listen_id: Option<i64>,
    /// Temps réellement écouté (les sauts dans le morceau ne comptent pas).
    listened: Duration,
    last_pos: Duration,
    saved_secs: u64,
}

#[derive(Default)]
struct PlaylistView {
    infos: Vec<PlaylistInfo>,
    selected: Option<i64>,
    /// Morceaux de la playlist sélectionnée, dans l'ordre affiché.
    ids: Vec<i64>,
}

#[derive(Default)]
struct LyricsCtx {
    lyrics: Option<Lyrics>,
    index: Option<usize>,
}

/// Nombre de lignes affichées de part et d'autre de la ligne en cours.
const LYRICS_RADIUS: usize = 4;

struct Ctx {
    ui: slint::Weak<MainWindow>,
    db: Rc<Database>,
    db_path: PathBuf,
    cover_dir: PathBuf,
    /// Dossier des copies de sécurité (absent si la base n'est pas utilisable).
    backup_dir: Option<PathBuf>,
    auto_backup: RefCell<Option<AutoBackup>>,
    tx: mpsc::Sender<ScanEvent>,
    scanning: Cell<bool>,
    /// Analyse redemandée pendant la précédente (`true` = tout ré-analyser).
    scan_again: Cell<Option<bool>>,
    /// Nombre de lectures lancées : sait si un mod a déjà changé de morceau.
    starts: Cell<u64>,
    state: RefCell<State>,
    audio: AudioHandle,
    queue: RefCell<Queue>,
    play: RefCell<Playback>,
    playlist: RefCell<PlaylistView>,
    lyr: RefCell<LyricsCtx>,
    mini: slint::Weak<MiniWindow>,
    /// Modèle de la liste de la bibliothèque (persistant) et file de chargement des pochettes.
    rows_model: Rc<VecModel<TrackRow>>,
    cover_pending: RefCell<VecDeque<String>>,
    /// Pochettes nettes des vignettes (voir `covers.rs`) et celles qui restent à préparer.
    tile_covers: RefCell<HashMap<String, slint::Image>>,
    tile_pending: RefCell<VecDeque<String>>,
    cover_rows: RefCell<HashMap<String, Vec<usize>>>,
    last_page: Cell<i32>,
    /// Morceau et position à reprendre au prochain lancement de la lecture (session précédente).
    resume_at: Cell<Option<(i64, Duration)>>,
    /// Résultats de la recherche globale affichés.
    gs_hits: RefCell<Vec<global_search::Hit>>,
    /// Dernière position (en secondes) enregistrée pour la reprise.
    pos_saved: Cell<u64>,
    /// Grille d'albums : modèle persistant, contenu et pochettes en attente.
    albums_model: Rc<VecModel<Tile>>,
    albums_view: RefCell<Vec<AlbumView>>,
    album_cover_rows: RefCell<HashMap<String, Vec<usize>>>,
    home: RefCell<HomeData>,
    /// Page Albums : tous les albums, ordre affiché, modèle et pochettes en attente.
    albums_all: RefCell<Vec<AlbumFull>>,
    albums_order: RefCell<Vec<usize>>,
    albums_page_model: Rc<VecModel<Tile>>,
    albums_page_rows: RefCell<HashMap<String, Vec<usize>>>,
    album_query: RefCell<String>,
    album_sort: Cell<i32>,
    /// Album ouvert dans la page détail (artiste, album).
    album_open: RefCell<Option<(String, String)>>,
    album_detail_ids: RefCell<Vec<i64>>,
    cover_queued: RefCell<HashSet<String>>,
    /// Fenêtre « Modifier le morceau » : morceau en cours d'édition et pochette choisie.
    edit_track_id: Cell<Option<i64>>,
    edit_cover: RefCell<Option<String>>,
    /// Mods (scripts) : gestionnaire, modèles des Paramètres, dossier, cadence du tick.
    mods: RefCell<ModManager>,
    mod_rows: Rc<VecModel<ModRow>>,
    mod_buttons: Rc<VecModel<ModButton>>,
    mod_inputs: Rc<VecModel<ModInput>>,
    mod_player_menus: Rc<VecModel<ModMenu>>,
    mods_dir: PathBuf,
    mods_tick_at: Cell<Instant>,
    mods_depth: Cell<u8>,
    /// Un mod a posé sa couleur d'accent.
    mod_accent: Cell<bool>,
    toast_until: Cell<Option<Instant>>,
    /// Minuterie de veille : durée choisie, échéance et dernier libellé affiché.
    sleep_minutes: Cell<Option<u32>>,
    sleep_until: Cell<Option<Instant>>,
    sleep_label: RefCell<String>,
    saved_volume: Cell<f32>,
    eq: Arc<EqShared>,
    tap: Arc<SampleTap>,
    eq_model: Rc<VecModel<EqBandRow>>,
    analyzer: RefCell<Analyzer>,
    /// Niveaux lissés des bandes du visualiseur.
    levels: RefCell<Vec<f32>>,
}

/// Liste déroulante : un premier choix « tous » suivi des valeurs.
fn with_all(label: &str, list: &[String]) -> ModelRc<SharedString> {
    let mut v: Vec<SharedString> = vec![label.into()];
    v.extend(list.iter().map(|s| SharedString::from(s.as_str())));
    ModelRc::new(VecModel::from(v))
}

/// Conserve la sélection si la valeur existe encore, sinon retire le filtre. Renvoie l'index UI.
fn sync_selection(list: &[String], selected: &mut Option<String>) -> i32 {
    match selected.as_ref().and_then(|s| list.iter().position(|x| x == s)) {
        Some(i) => i as i32 + 1,
        None => {
            *selected = None;
            0
        }
    }
}

/// Convertit l'index de la liste déroulante en filtre (0 = aucun).
fn pick(list: &[String], index: i32) -> Option<String> {
    usize::try_from(index)
        .ok()
        .filter(|i| *i > 0)
        .and_then(|i| list.get(i - 1))
        .cloned()
}

/// Titre et sous-titre d'une vignette d'album. Sans nom d'album, l'artiste passe devant : une
/// grille de « Album inconnu » ne permettait pas de s'y retrouver.
fn tile_texts<'a>(album: &'a str, artist: &'a str) -> (&'a str, &'a str) {
    if album == "Album inconnu" {
        (artist, album)
    } else {
        (album, artist)
    }
}

fn load_cover(covers: &mut HashMap<String, slint::Image>, path: &Option<String>) -> slint::Image {
    match path {
        Some(p) => covers
            .entry(p.clone())
            .or_insert_with(|| slint::Image::load_from_path(Path::new(p)).unwrap_or_default())
            .clone(),
        None => slint::Image::default(),
    }
}

/// Grande pochette (JPEG 640 px) si elle existe, sinon la miniature.
fn load_cover_large(path: &Option<String>) -> slint::Image {
    let Some(small) = path else { return slint::Image::default() };
    if let Some(large) = scanner::large_cover_path(small) {
        if large.exists() {
            if let Ok(img) = slint::Image::load_from_path(&large) {
                return img;
            }
        }
    }
    slint::Image::load_from_path(Path::new(small)).unwrap_or_default()
}

fn to_row(t: &Track, covers: &mut HashMap<String, slint::Image>) -> TrackRow {
    TrackRow {
        title: t.title.as_str().into(),
        artist: t.artist.as_str().into(),
        album: t.album.as_str().into(),
        duration: format_duration(t.duration_secs).into(),
        cover: load_cover(covers, &t.cover_path),
        favorite: t.favorite,
    }
}

fn repeat_label(mode: RepeatMode) -> &'static str {
    match mode {
        RepeatMode::Off => "Répéter : non",
        RepeatMode::All => "Répéter : tout",
        RepeatMode::One => "Répéter : un",
    }
}

fn set_position(ps: &PlayerState, d: Duration) {
    ps.set_position_secs(d.as_secs_f32());
    ps.set_position_text(format_duration(d.as_secs() as u32).into());
}

// ---- Bibliothèque ----------------------------------------------------------------------------

impl Ctx {
    /// Relit la base (morceaux + dossiers) puis rafraîchit l'affichage.
    fn reload(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        match self.db.tracks() {
            Ok(mut t) => {
                self.use_copies_where_needed(&mut t);
                self.state.borrow_mut().all = t;
            }
            Err(e) => ui.set_library_status(format!("Lecture de la bibliothèque impossible : {e}").into()),
        }
        match self.db.folders() {
            Ok(f) => {
                let v: Vec<SharedString> = f.iter().map(|s| s.as_str().into()).collect();
                ui.set_library_folders(ModelRc::new(VecModel::from(v)));
            }
            Err(e) => ui.set_library_status(format!("Lecture des dossiers impossible : {e}").into()),
        }
        self.refresh_options(&ui);
        self.show();
        self.rebuild_albums_all();
        self.show_albums();
        self.refresh_album_detail();
    }

    /// Recalcule les listes de filtres (artistes, albums, genres) après un changement de base.
    fn refresh_options(&self, ui: &MainWindow) {
        let mut st = self.state.borrow_mut();
        let artists = search::distinct(&st.all, |t| t.artist.as_str());
        let albums = search::distinct(&st.all, |t| t.album.as_str());
        let genres = search::distinct(&st.all, |t| t.genre.as_str());
        let ai = sync_selection(&artists, &mut st.filters.artist);
        let bi = sync_selection(&albums, &mut st.filters.album);
        let gi = sync_selection(&genres, &mut st.filters.genre);
        ui.set_library_artists(with_all("Tous les artistes", &artists));
        ui.set_library_albums(with_all("Tous les albums", &albums));
        ui.set_library_genres(with_all("Tous les genres", &genres));
        ui.set_library_artist_index(ai);
        ui.set_library_album_index(bi);
        ui.set_library_genre_index(gi);
        st.artists = artists;
        st.albums = albums;
        st.genres = genres;
    }

    /// Applique recherche, filtres et tri puis met à jour la liste affichée.
    fn show(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let mut guard = self.state.borrow_mut();
        let State { all, query, covers, filters, sort, displayed, .. } = &mut *guard;
        let mut filtered = search::apply(all.as_slice(), query.as_str(), filters);
        sort::sort_tracks(&mut filtered, *sort);
        *displayed = filtered.iter().map(|t| t.id).collect();
        // Les pochettes déjà chargées sont utilisées tout de suite ; les autres sont chargées
        // progressivement en tâche de fond (voir `load_covers_step`) pour ne jamais figer l'UI.
        let mut pending: VecDeque<String> = VecDeque::new();
        let mut cover_rows: HashMap<String, Vec<usize>> = HashMap::new();
        let rows: Vec<TrackRow> = filtered
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let cover = match &t.cover_path {
                    Some(p) => match covers.get(p) {
                        Some(img) => img.clone(),
                        None => {
                            let users = cover_rows.entry(p.clone()).or_default();
                            if users.is_empty() {
                                pending.push_back(p.clone());
                            }
                            users.push(i);
                            slint::Image::default()
                        }
                    },
                    None => slint::Image::default(),
                };
                TrackRow {
                    title: t.title.as_str().into(),
                    artist: t.artist.as_str().into(),
                    album: t.album.as_str().into(),
                    duration: format_duration(t.duration_secs).into(),
                    cover,
                    favorite: t.favorite,
                }
            })
            .collect();
        let shown = rows.len();
        let current = self.play.borrow().current.as_ref().map(|c| c.id);
        let row = current.and_then(|id| displayed.iter().position(|d| *d == id));
        ui.global::<PlayerState>().set_playing_row(row.map_or(-1, |r| r as i32));
        self.rows_model.set_vec(rows);
        {
            let mut queue = self.cover_pending.borrow_mut();
            let mut queued = self.cover_queued.borrow_mut();
            for p in pending {
                if queued.insert(p.clone()) {
                    queue.push_back(p);
                }
            }
        }
        *self.cover_rows.borrow_mut() = cover_rows;

        // Grille d'albums : regroupement (artiste, album) dans l'ordre d'affichage.
        let mut index: HashMap<(String, String), usize> = HashMap::new();
        let mut albums_view: Vec<AlbumView> = Vec::new();
        for t in &filtered {
            let key = (t.artist.clone(), t.album.clone());
            let idx = *index.entry(key).or_insert_with(|| {
                albums_view.push(AlbumView {
                    artist: t.artist.clone(),
                    album: t.album.clone(),
                    cover_path: t.cover_path.clone(),
                    ids: Vec::new(),
                });
                albums_view.len() - 1
            });
            albums_view[idx].ids.push(t.id);
            if albums_view[idx].cover_path.is_none() {
                albums_view[idx].cover_path = t.cover_path.clone();
            }
        }
        let mut album_rows: HashMap<String, Vec<usize>> = HashMap::new();
        let tiles: Vec<Tile> = albums_view
            .iter()
            .enumerate()
            .map(|(i, a)| {
                let sharp = self.tile_cover(&a.cover_path);
                let cover = match &a.cover_path {
                    Some(_) if sharp.is_some() => sharp.unwrap_or_default(),
                    Some(p) => match covers.get(p) {
                        Some(img) => img.clone(),
                        None => {
                            album_rows.entry(p.clone()).or_default().push(i);
                            slint::Image::default()
                        }
                    },
                    None => slint::Image::default(),
                };
                let (title, subtitle) = tile_texts(&a.album, &a.artist);
                Tile {
                    title: title.into(),
                    subtitle: subtitle.into(),
                    cover,
                    favorite: false,
                }
            })
            .collect();
        self.albums_model.set_vec(tiles);
        *self.album_cover_rows.borrow_mut() = album_rows;
        *self.albums_view.borrow_mut() = albums_view;
        let total = all.len();
        let count = if shown == total {
            format!("{total} morceaux")
        } else {
            format!("{shown} sur {total} morceaux")
        };
        ui.set_library_count(count.into());
    }

    /// Met la sauvegarde à jour en tâche de fond si quelque chose a changé.
    fn tick_backup(&self) {
        // L'analyse écrit dans la base : on attend sa fin, qui relance la sauvegarde.
        if self.scanning.get() {
            return;
        }
        let changes = self.db.change_count().unwrap_or(0);
        let error = self.auto_backup.borrow_mut().as_mut().and_then(|b| b.tick(changes));
        if let Some(e) = error {
            self.toast(&e);
            if let Some(ui) = self.ui.upgrade() {
                ui.set_library_status(e.into());
            }
        }
    }

    /// Retire un dossier surveillé après confirmation ; aucun fichier n'est supprimé.
    fn confirm_remove_folder(&self, index: usize) {
        // Une analyse en cours connaît encore ce dossier et remettrait ses morceaux.
        if self.scanning.get() {
            self.toast("Attendez la fin de l'analyse pour retirer un dossier.");
            return;
        }
        let Ok(folders) = self.db.folders() else { return };
        let Some(folder) = folders.get(index) else { return };
        let count = self.db.tracks_only_in_folder(folder).map(|v| v.len()).unwrap_or(0);
        let answer = rfd::MessageDialog::new()
            .set_title("Retirer ce dossier ?")
            .set_description(format!(
                "{folder}\n\n{count} morceau(x) sortiront de la bibliothèque, avec leurs favoris, places \
                 dans les playlists et historique. Aucun fichier n'est supprimé."
            ))
            .set_buttons(rfd::MessageButtons::YesNo)
            .show();
        if answer != rfd::MessageDialogResult::Yes {
            return;
        }
        if let Err(e) = self.db.remove_folder(folder) {
            if let Some(ui) = self.ui.upgrade() {
                ui.set_library_status(format!("Retrait impossible : {e}").into());
            }
        }
        self.reload();
    }

    fn start_scan(&self) {
        self.start_scan_with(false);
    }

    /// `force` : ré-analyse tous les fichiers, même inchangés (régénère les pochettes).
    fn start_scan_with(&self, force: bool) {
        let Some(ui) = self.ui.upgrade() else { return };
        if self.scanning.get() {
            self.scan_again.set(Some(force || self.scan_again.get().unwrap_or(false)));
            return;
        }
        let folders = match self.db.folders() {
            Ok(f) => f,
            Err(e) => {
                ui.set_library_status(format!("Lecture des dossiers impossible : {e}").into());
                return;
            }
        };
        if folders.is_empty() {
            ui.set_library_status("".into());
            return;
        }
        self.scanning.set(true);
        ui.set_scanning(true);
        let backup_dir = self.backup_dir.clone();
        ui.set_library_status("Analyse en cours…".into());

        let tx = self.tx.clone();
        let db_path = self.db_path.clone();
        let cover_dir = self.cover_dir.clone();
        std::thread::spawn(move || {
            let event = match Database::open(&db_path) {
                Ok(db) => match scanner::scan_folders(&db, &folders, &cover_dir, backup_dir.as_deref(), force, |n| {
                    let _ = tx.send(ScanEvent::Progress(n));
                }) {
                    Ok(report) => ScanEvent::Done(report),
                    Err(e) => ScanEvent::Failed(e.to_string()),
                },
                Err(e) => ScanEvent::Failed(format!("Base de données inaccessible : {e}")),
            };
            let _ = tx.send(event);
        });
    }

    fn on_scan_event(&self, event: ScanEvent) {
        let Some(ui) = self.ui.upgrade() else { return };
        match event {
            ScanEvent::Progress(n) => {
                ui.set_library_status(format!("Analyse en cours… {n} fichiers examinés").into());
            }
            ScanEvent::Done(r) => {
                self.scanning.set(false);
                ui.set_scanning(false);
                let mut msg = format!(
                    "Analyse terminée : {} nouveaux ou modifiés, {} inchangés, {} retirés",
                    r.added_or_updated, r.unchanged, r.removed
                );
                if r.moved > 0 {
                    msg.push_str(&format!(", {} déplacés ou renommés retrouvés", r.moved));
                }
                if let Some(first) = r.errors.first() {
                    msg.push_str(&format!(" · {} erreur(s), par ex. : {first}", r.errors.len()));
                }
                let errors: Vec<SharedString> =
                    r.errors.iter().take(100).map(|e| SharedString::from(e.as_str())).collect();
                ui.set_library_errors(ModelRc::new(VecModel::from(errors)));
                ui.set_library_status(msg.into());
                if r.added_or_updated > 0 {
                    self.toast(&format!("Bibliothèque mise à jour : {} morceau(x) ajouté(s) ou modifié(s)", r.added_or_updated));
                }
                self.reload();
                self.refresh_home();
                if let Some(b) = self.auto_backup.borrow_mut().as_mut() {
                    b.mark_dirty();
                }
                self.tick_backup();
                if let Some(force) = self.scan_again.take() {
                    self.start_scan_with(force);
                }
            }
            ScanEvent::Failed(e) => {
                self.scanning.set(false);
                ui.set_scanning(false);
                ui.set_library_status(format!("Analyse impossible : {e}").into());
                if let Some(force) = self.scan_again.take() {
                    self.start_scan_with(force);
                }
            }
        }
    }
}

// ---- Restauration au démarrage -----------------------------------------------------------

/// Bibliothèque vide mais sauvegarde présente (réinstallation) : propose de la reprendre. Rien
/// n'est restauré sans ce choix. `false` : fenêtre fermée sans choisir, on quitte sans rien changer.
fn offer_restore(data_dir: &Path, backup_dir: &Path) -> Result<bool, slint::PlatformError> {
    if !backup::library_is_empty(data_dir) {
        return Ok(true);
    }
    let Some(found) = backup::find(backup_dir) else { return Ok(true) };
    let window = RestoreWindow::new()?;
    window.set_tracks(found.tracks as i32);
    window.set_folder(backup_dir.to_string_lossy().as_ref().into());
    let chosen = Rc::new(Cell::new(false));
    let finish = {
        let (weak, chosen) = (window.as_weak(), chosen.clone());
        move |result: Result<(), String>| {
            let Some(window) = weak.upgrade() else { return };
            match result {
                Ok(()) => {
                    chosen.set(true);
                    let _ = window.hide();
                    let _ = slint::quit_event_loop();
                }
                Err(e) => window.set_error(e.into()),
            }
        }
    };
    window.on_restore({
        let (finish, data, db) = (finish.clone(), data_dir.to_path_buf(), found.db);
        move || finish(paths::install_database(&db, &data))
    });
    window.on_start_fresh({
        let dir = backup_dir.to_path_buf();
        move || finish(backup::set_aside(&dir))
    });
    window.run()?;
    Ok(chosen.get())
}

// ---- Lecture ---------------------------------------------------------------------------------

impl Ctx {
    fn track_by_id(&self, id: i64) -> Option<Track> {
        let mut track = self.state.borrow().all.iter().find(|t| t.id == id).cloned()?;
        // L'original a pu disparaître depuis la dernière lecture de la base.
        self.use_copies_where_needed(std::slice::from_mut(&mut track));
        Some(track)
    }

    /// Fichier d'origine introuvable : le morceau se lit depuis sa copie de sécurité.
    fn use_copies_where_needed(&self, tracks: &mut [Track]) {
        if let Some(dir) = &self.backup_dir {
            backup::use_copies(&self.db, dir, tracks);
        }
    }

    /// Met à jour la barre de lecture à partir de l'état de lecture.
    fn refresh_player_ui(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let ps = ui.global::<PlayerState>();
        let p = self.play.borrow();
        match &p.current {
            Some(t) => {
                ps.set_has_track(true);
                ps.set_now_title(t.title.as_str().into());
                ps.set_now_artist(t.artist.as_str().into());
                let cover = load_cover(&mut self.state.borrow_mut().covers, &t.cover_path);
                let ambient = covers::ambient_of(&cover);
                let theme = ui.global::<Theme>();
                if let Some((r, g, b)) = ambient {
                    theme.set_ambient_color(slint::Color::from_rgb_u8(r, g, b));
                }
                theme.set_has_ambient(ambient.is_some());
                ps.set_now_cover(cover);
                ps.set_now_cover_large(load_cover_large(&t.cover_path));
                ps.set_duration_secs(t.duration_secs as f32);
                ps.set_duration_text(format_duration(t.duration_secs).into());
                ps.set_is_favorite(t.favorite);
            }
            None => {
                ps.set_has_track(false);
                ps.set_is_favorite(false);
                ui.global::<Theme>().set_has_ambient(false);
            }
        }
        ps.set_playing(p.active && !p.paused);
        let row = p.current.as_ref().and_then(|c| self.state.borrow().displayed.iter().position(|d| *d == c.id));
        ps.set_playing_row(row.map_or(-1, |r| r as i32));
        set_position(&ps, p.position);
        self.sync_mini();
    }

    fn set_message(&self, msg: &str) {
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<PlayerState>().set_message(msg.into());
        }
    }

    fn start_track(&self, id: i64) {
        let Some(track) = self.track_by_id(id) else { return };
        self.starts.set(self.starts.get() + 1);
        self.finish_listen();
        self.reset_listen();
        self.audio.send(AudioCommand::Play(track.path.clone()));
        self.audio.send(AudioCommand::SetDuration(Duration::from_secs(u64::from(track.duration_secs))));
        self.apply_track_gain(&track);
        let mut start = Duration::ZERO;
        if let Some((rid, d)) = self.resume_at.take() {
            if rid == track.id && d > Duration::from_secs(1) {
                start = d;
                self.audio.send(AudioCommand::Seek(d));
            }
        }
        let _ = self.db.set_setting("last_track", &track.id.to_string());
        let _ = self.db.set_setting("last_pos", &start.as_secs().to_string());
        self.pos_saved.set(start.as_secs());
        {
            let mut p = self.play.borrow_mut();
            p.current = Some(track);
            p.active = true;
            p.paused = false;
            p.position = start;
        }
        self.set_message("");
        self.refresh_player_ui();
        self.load_lyrics();
        self.refresh_queue_ui();
        self.mods_on_track_start();
    }

    /// Égalisation du volume : gain en cache, sinon mesuré en arrière-plan (puis mis en cache).
    fn apply_track_gain(&self, track: &Track) {
        if self.db.get_setting("normalize").ok().flatten().as_deref() != Some("1") {
            return;
        }
        let key = format!("gain:{}", track.id);
        if let Some(g) = self.db.get_setting(&key).ok().flatten().and_then(|s| s.parse::<f32>().ok()) {
            self.audio.send(AudioCommand::SetGain(track.path.clone(), g));
            return;
        }
        let audio = self.audio.clone();
        let path = track.path.clone();
        let db_path = self.db_path.clone();
        let id = track.id;
        std::thread::spawn(move || {
            let gain = audio::gain::tag_gain(&path).or_else(|| audio::gain::analyse(&path));
            if let Some(g) = gain {
                audio.send(AudioCommand::SetGain(path, g));
                if let Ok(db) = Database::open(&db_path) {
                    let _ = db.set_setting(&format!("gain:{id}"), &format!("{g:.3}"));
                }
            }
        });
    }

    /// Remet le dernier morceau écoulé (en pause, à sa position) au lancement.
    fn restore_session(&self) {
        let Some(id) = self.db.get_setting("last_track").ok().flatten().and_then(|s| s.parse::<i64>().ok()) else {
            return;
        };
        let Some(track) = self.track_by_id(id) else { return };
        let secs = self
            .db
            .get_setting("last_pos")
            .ok()
            .flatten()
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0)
            .min(u64::from(track.duration_secs));
        let mut ids = self.state.borrow().displayed.clone();
        let index = match ids.iter().position(|&i| i == id) {
            Some(i) => i,
            None => {
                ids.push(id);
                ids.len() - 1
            }
        };
        self.queue.borrow_mut().set(ids, index);
        {
            let mut p = self.play.borrow_mut();
            p.current = Some(track);
            p.active = false;
            p.paused = false;
            p.position = Duration::from_secs(secs);
        }
        self.pos_saved.set(secs);
        self.resume_at.set(Some((id, Duration::from_secs(secs))));
        self.refresh_player_ui();
        self.refresh_queue_ui();
    }

    fn stop_playback(&self) {
        self.audio.send(AudioCommand::Stop);
        let _ = self.db.set_setting("last_pos", "0");
        self.pos_saved.set(0);
        self.finish_listen();
        self.reset_listen();
        {
            let mut p = self.play.borrow_mut();
            p.active = false;
            p.paused = false;
            p.position = Duration::ZERO;
        }
        self.refresh_player_ui();
    }

    /// Double-clic sur une ligne : la file devient la liste affichée, à partir de ce morceau.
    fn play_row(&self, index: usize) {
        let ids = self.state.borrow().displayed.clone();
        if index >= ids.len() {
            return;
        }
        self.queue.borrow_mut().set(ids, index);
        let current = self.queue.borrow().current();
        if let Some(id) = current {
            self.start_track(id);
        }
    }

    fn toggle_play_pause(&self) {
        let (has, active, paused, id) = {
            let p = self.play.borrow();
            (p.current.is_some(), p.active, p.paused, p.current.as_ref().map(|t| t.id))
        };
        if !has {
            // Rien n'a encore été lu : on lance la liste affichée depuis le début.
            self.play_row(0);
            return;
        }
        if !active {
            if let Some(id) = id {
                self.start_track(id); // piste terminée : on la rejoue
            }
            return;
        }
        if paused {
            self.audio.send(AudioCommand::Resume);
        } else {
            self.audio.send(AudioCommand::Pause);
        }
        self.play.borrow_mut().paused = !paused;
        if paused {
            self.mods_on_resume();
        } else {
            self.mods_on_pause();
        }
        self.refresh_player_ui();
    }

    fn next(&self) {
        let next = self.queue.borrow_mut().next(false);
        match next {
            Some(id) => self.start_track(id),
            None => self.stop_playback(),
        }
    }

    fn previous(&self) {
        let (active, position) = {
            let p = self.play.borrow();
            (p.active, p.position)
        };
        if active && position > Duration::from_secs(3) {
            self.seek(0.0); // au-delà de 3 s : on revient au début du morceau
            return;
        }
        let prev = self.queue.borrow_mut().previous();
        if let Some(id) = prev {
            self.start_track(id);
        }
    }

    fn seek(&self, secs: f64) {
        if !secs.is_finite() {
            return;
        }
        let (active, current) = {
            let p = self.play.borrow();
            (p.active, p.current.as_ref().map(|t| (t.id, t.duration_secs)))
        };
        let Some((id, duration)) = current else { return };
        // Borné : un mod peut demander n'importe quelle valeur.
        let max = if duration == 0 { 1e7 } else { f64::from(duration) };
        let d = Duration::from_secs_f64(secs.clamp(0.0, max));
        if !active {
            // Session reprise mais pas encore lancée : la lecture partira de là.
            if self.resume_at.get().is_some_and(|(rid, _)| rid == id) {
                self.resume_at.set(Some((id, d)));
                self.play.borrow_mut().position = d;
                if let Some(ui) = self.ui.upgrade() {
                    set_position(&ui.global::<PlayerState>(), d);
                }
                self.pos_saved.set(d.as_secs());
                let _ = self.db.set_setting("last_pos", &d.as_secs().to_string());
            }
            return;
        }
        self.audio.send(AudioCommand::Seek(d));
        self.play.borrow_mut().position = d;
        if let Some(ui) = self.ui.upgrade() {
            set_position(&ui.global::<PlayerState>(), d);
        }
        self.update_lyrics(d);
        self.play.borrow_mut().last_pos = d;
        self.sync_mini_position(d);
    }

    fn toggle_shuffle(&self) {
        let on = !self.queue.borrow().shuffle();
        self.queue.borrow_mut().set_shuffle(on);
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<PlayerState>().set_shuffle_on(on);
        }
        self.refresh_queue_ui();
    }

    fn cycle_repeat(&self) {
        let mode = self.queue.borrow_mut().cycle_repeat();
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<PlayerState>().set_repeat_label(repeat_label(mode).into());
        }
    }

    fn on_audio_event(&self, event: AudioEvent) {
        match event {
            AudioEvent::Position(d) => {
                let (active, paused) = {
                    let p = self.play.borrow();
                    (p.active, p.paused)
                };
                if active && !paused {
                    let secs = d.as_secs();
                    if secs.abs_diff(self.pos_saved.get()) >= 5 {
                        self.pos_saved.set(secs);
                        let _ = self.db.set_setting("last_pos", &secs.to_string());
                    }
                    self.play.borrow_mut().position = d;
                    if let Some(ui) = self.ui.upgrade() {
                        set_position(&ui.global::<PlayerState>(), d);
                    }
                    self.update_lyrics(d);
                    self.track_listen(d);
                    self.sync_mini_position(d);
                }
            }
            AudioEvent::Ended => {
                let before = self.starts.get();
                self.mods_on_track_end();
                if self.starts.get() != before {
                    return; // un mod a déjà lancé un autre morceau
                }
                let next = self.queue.borrow_mut().next(true);
                match next {
                    Some(id) => self.start_track(id),
                    None => self.stop_playback(),
                }
            }
            AudioEvent::PlayFailed(msg) => {
                {
                    let mut p = self.play.borrow_mut();
                    p.active = false;
                    p.paused = false;
                    p.position = Duration::ZERO;
                }
                self.refresh_player_ui();
                self.set_message(&msg);
            }
            AudioEvent::Notice(msg) => self.set_message(&msg),
        }
    }
}

pub fn run() -> Result<(), slint::PlatformError> {
    crate::update::cleanup();
    let data_dir = paths::data_dir();
    let restore_result = paths::apply_pending_restore(&data_dir);
    let backup_root = backup::root_dir(&data_dir);
    if let Some(dir) = &backup_root {
        if !offer_restore(&data_dir, dir)? {
            return Ok(());
        }
    }

    let ui = MainWindow::new()?;
    let mini = MiniWindow::new()?;
    let db_path = data_dir.join("spodeeze.db");
    let cover_dir = data_dir.join("covers");
    let _ = std::fs::create_dir_all(&cover_dir);

    // Si la base est inaccessible, l'application reste utilisable (sans persistance).
    let mut persistent = true;
    let mut db_error = None;
    let db = match Database::open(&db_path) {
        Ok(db) => Rc::new(db),
        Err(e) => {
            persistent = false;
            db_error = Some(format!("Base de données inaccessible ({e}) : rien ne sera conservé."));
            Rc::new(Database::open_in_memory().expect("base SQLite en mémoire"))
        }
    };

    let rows_model = Rc::new(VecModel::<TrackRow>::default());
    let albums_model = Rc::new(VecModel::<Tile>::default());
    let albums_page_model = Rc::new(VecModel::<Tile>::default());
    ui.set_library_rows(ModelRc::from(rows_model.clone()));

    let (tx, scan_rx) = mpsc::channel::<ScanEvent>();
    setup_theme(&ui, &mini, db.clone());

    // Réglages d'égaliseur sauvegardés, appliqués avant le démarrage du moteur audio.
    let eq_shared = EqShared::new();
    if let Ok(Some(s)) = db.get_setting("eq_gains") {
        if let Some(g) = eq::parse_gains(&s) {
            eq_shared.set_gains(&g);
        }
    }
    if let Ok(Some(s)) = db.get_setting("eq_enabled") {
        eq_shared.set_enabled(s == "1");
    }
    let tap = SampleTap::new();
    let eq_model = Rc::new(VecModel::from(
        eq_shared
            .gains()
            .iter()
            .enumerate()
            .map(|(i, g)| EqBandRow { label: eq::LABELS[i].into(), gain: *g })
            .collect::<Vec<_>>(),
    ));

    let (audio_handle, audio_rx) = audio::spawn(eq_shared.clone(), tap.clone());
    let initial_volume = db
        .get_setting("volume")
        .ok()
        .flatten()
        .and_then(|s| s.parse::<f32>().ok())
        .map(|v| v.clamp(0.0, 1.0))
        .unwrap_or(audio::DEFAULT_VOLUME);
    audio_handle.send(AudioCommand::SetVolume(initial_volume));

    // Pas de sauvegarde avec la base de secours en mémoire.
    let backup_dir = backup_root.filter(|_| persistent);
    let auto_backup = backup_dir
        .clone()
        .map(|root| AutoBackup::new(db_path.clone(), cover_dir.clone(), root));

    let ctx = Rc::new(Ctx {
        ui: ui.as_weak(),
        db,
        db_path,
        cover_dir,
        backup_dir,
        auto_backup: RefCell::new(auto_backup),
        tx,
        scanning: Cell::new(false),
        scan_again: Cell::new(None),
        starts: Cell::new(0),
        state: RefCell::new(State::default()),
        audio: audio_handle,
        mini: mini.as_weak(),
        rows_model: rows_model.clone(),
        cover_pending: RefCell::new(VecDeque::new()),
        tile_covers: RefCell::new(HashMap::new()),
        tile_pending: RefCell::new(VecDeque::new()),
        cover_rows: RefCell::new(HashMap::new()),
        last_page: Cell::new(0),
        resume_at: Cell::new(None),
        gs_hits: RefCell::new(Vec::new()),
        pos_saved: Cell::new(0),
        albums_model: albums_model.clone(),
        albums_view: RefCell::new(Vec::new()),
        album_cover_rows: RefCell::new(HashMap::new()),
        home: RefCell::new(HomeData::default()),
        albums_all: RefCell::new(Vec::new()),
        albums_order: RefCell::new(Vec::new()),
        albums_page_model: albums_page_model.clone(),
        albums_page_rows: RefCell::new(HashMap::new()),
        album_query: RefCell::new(String::new()),
        album_sort: Cell::new(0),
        album_open: RefCell::new(None),
        album_detail_ids: RefCell::new(Vec::new()),
        cover_queued: RefCell::new(HashSet::new()),
        edit_track_id: Cell::new(None),
        edit_cover: RefCell::new(None),
        mods: RefCell::new(ModManager::new()),
        mod_rows: Rc::new(VecModel::default()),
        mod_buttons: Rc::new(VecModel::default()),
        mod_inputs: Rc::new(VecModel::default()),
        mod_player_menus: Rc::new(VecModel::default()),
        mods_dir: data_dir.join("mods"),
        mods_tick_at: Cell::new(Instant::now()),
        mods_depth: Cell::new(0),
        mod_accent: Cell::new(false),
        toast_until: Cell::new(None),
        sleep_minutes: Cell::new(None),
        sleep_until: Cell::new(None),
        sleep_label: RefCell::new(String::new()),
        saved_volume: Cell::new(initial_volume),
        queue: RefCell::new(Queue::new()),
        play: RefCell::new(Playback::default()),
        playlist: RefCell::new(PlaylistView::default()),
        lyr: RefCell::new(LyricsCtx::default()),
        eq: eq_shared,
        tap,
        eq_model: eq_model.clone(),
        analyzer: RefCell::new(Analyzer::new()),
        levels: RefCell::new(vec![0.0; visualizer::BANDS]),
    });

    // ---- Callbacks bibliothèque ----
    ui.on_search_changed({
        let ctx = ctx.clone();
        move |text| {
            ctx.state.borrow_mut().query = text.to_string();
            ctx.show();
        }
    });
    ui.on_artist_selected({
        let ctx = ctx.clone();
        move |i| {
            {
                let mut st = ctx.state.borrow_mut();
                st.filters.artist = pick(&st.artists, i);
            }
            ctx.show();
        }
    });
    ui.on_album_selected({
        let ctx = ctx.clone();
        move |i| {
            {
                let mut st = ctx.state.borrow_mut();
                st.filters.album = pick(&st.albums, i);
            }
            ctx.show();
        }
    });
    ui.on_genre_selected({
        let ctx = ctx.clone();
        move |i| {
            {
                let mut st = ctx.state.borrow_mut();
                st.filters.genre = pick(&st.genres, i);
            }
            ctx.show();
        }
    });
    ui.on_sort_selected({
        let ctx = ctx.clone();
        move |i| {
            ctx.state.borrow_mut().sort = SortKey::from_index(i);
            let _ = ctx.db.set_setting("sort_index", &i.to_string());
            ctx.show();
        }
    });

    ui.global::<StatsState>().on_period_selected({
        let ctx = ctx.clone();
        move |i| {
            if let Some(ui) = ctx.ui.upgrade() {
                ui.global::<StatsState>().set_period(i.clamp(0, 2));
            }
            ctx.refresh_stats();
        }
    });

    ui.global::<SearchState>().on_query_changed({
        let ctx = ctx.clone();
        move |q| ctx.global_search(&q)
    });
    ui.global::<SearchState>().on_activate({
        let ctx = ctx.clone();
        move |i| {
            if let Ok(i) = usize::try_from(i) {
                ctx.global_search_activate(i);
            }
        }
    });

    ui.on_smart_selected({
        let ctx = ctx.clone();
        move |i| ctx.select_smart_list(i)
    });

    ui.on_favorites_toggled({
        let ctx = ctx.clone();
        move |on| {
            ctx.state.borrow_mut().filters.favorites_only = on;
            ctx.show();
        }
    });

    ui.on_add_folder({
        let ctx = ctx.clone();
        move || {
            // Boîte de dialogue native (modale).
            if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                if let Err(e) = ctx.db.add_folder(&dir.to_string_lossy()) {
                    if let Some(ui) = ctx.ui.upgrade() {
                        ui.set_library_status(format!("Ajout du dossier impossible : {e}").into());
                    }
                    return;
                }
                ctx.reload();
                ctx.start_scan();
            }
        }
    });

    ui.on_remove_folder({
        let ctx = ctx.clone();
        move |index| {
            if let Ok(index) = usize::try_from(index) {
                ctx.confirm_remove_folder(index);
            }
        }
    });

    ui.on_rescan({
        let ctx = ctx.clone();
        move || ctx.start_scan()
    });

    // ---- Callbacks lecteur ----
    let ps = ui.global::<PlayerState>();
    ps.on_play_row({
        let ctx = ctx.clone();
        move |i| {
            if let Ok(i) = usize::try_from(i) {
                ctx.play_row(i);
            }
        }
    });
    ps.on_play_pause({
        let ctx = ctx.clone();
        move || ctx.toggle_play_pause()
    });
    ps.on_previous({
        let ctx = ctx.clone();
        move || ctx.previous()
    });
    ps.on_next({
        let ctx = ctx.clone();
        move || ctx.next()
    });
    ps.on_toggle_shuffle({
        let ctx = ctx.clone();
        move || ctx.toggle_shuffle()
    });
    ps.on_cycle_repeat({
        let ctx = ctx.clone();
        move || ctx.cycle_repeat()
    });
    ps.on_seek_requested({
        let ctx = ctx.clone();
        move |secs| ctx.seek(secs as f64)
    });
    ps.on_volume_changed({
        let ctx = ctx.clone();
        move |v| ctx.set_volume(v)
    });
    ps.set_volume(initial_volume);
    ps.on_open_mini({
        let ctx = ctx.clone();
        move || ctx.open_mini()
    });

    ps.on_toggle_favorite_row({
        let ctx = ctx.clone();
        move |i| {
            if let Ok(i) = usize::try_from(i) {
                ctx.toggle_favorite_row(i);
            }
        }
    });
    ps.on_toggle_favorite_current({
        let ctx = ctx.clone();
        move || ctx.toggle_favorite_current()
    });
    ps.on_cycle_sleep({
        let ctx = ctx.clone();
        move || ctx.cycle_sleep()
    });
    ps.on_play_upcoming({
        let ctx = ctx.clone();
        move |i| {
            if let Ok(i) = usize::try_from(i) {
                ctx.play_upcoming(i);
            }
        }
    });

    // ---- Menu clic droit et édition ----
    let cs = ui.global::<ContextState>();
    cs.on_action({
        let ctx = ctx.clone();
        move |context, index, kind| {
            if let Ok(i) = usize::try_from(index) {
                ctx.context_action(context, i, kind);
            }
        }
    });
    cs.on_add_to({
        let ctx = ctx.clone();
        move |context, index, playlist| {
            if let (Ok(i), Ok(p)) = (usize::try_from(index), usize::try_from(playlist)) {
                ctx.context_add_to(context, i, p);
            }
        }
    });
    let ed = ui.global::<EditState>();
    ed.on_save({
        let ctx = ctx.clone();
        move || ctx.save_edit()
    });
    ed.on_cancel({
        let ctx = ctx.clone();
        move || ctx.cancel_edit()
    });
    ed.on_choose_cover({
        let ctx = ctx.clone();
        move || ctx.edit_choose_cover()
    });

    // ---- Callbacks page Albums ----
    ui.global::<AlbumsState>().set_albums(ModelRc::from(albums_page_model));
    let alb = ui.global::<AlbumsState>();
    alb.on_search_changed({
        let ctx = ctx.clone();
        move |text| {
            *ctx.album_query.borrow_mut() = text.to_string();
            ctx.show_albums();
        }
    });
    alb.on_sort_selected({
        let ctx = ctx.clone();
        move |i| {
            ctx.album_sort.set(i);
            ctx.show_albums();
        }
    });
    alb.on_rescan({
        let ctx = ctx.clone();
        move || ctx.start_scan()
    });
    alb.on_open({
        let ctx = ctx.clone();
        move |i| {
            if let Ok(i) = usize::try_from(i) {
                ctx.album_open_at(i);
            }
        }
    });
    alb.on_play_album({
        let ctx = ctx.clone();
        move |i| {
            if let Ok(i) = usize::try_from(i) {
                ctx.album_play_tile(i);
            }
        }
    });
    alb.on_close({
        let ctx = ctx.clone();
        move || ctx.album_close()
    });
    alb.on_play_all({
        let ctx = ctx.clone();
        move || ctx.album_play_all()
    });
    alb.on_shuffle_all({
        let ctx = ctx.clone();
        move || ctx.album_shuffle_all()
    });
    alb.on_play_track({
        let ctx = ctx.clone();
        move |i| {
            if let Ok(i) = usize::try_from(i) {
                ctx.album_play_track(i);
            }
        }
    });
    alb.on_toggle_favorite({
        let ctx = ctx.clone();
        move |i| {
            if let Ok(i) = usize::try_from(i) {
                ctx.album_toggle_favorite(i);
            }
        }
    });
    alb.on_add_all_to({
        let ctx = ctx.clone();
        move |p| {
            if let Ok(p) = usize::try_from(p) {
                ctx.album_add_all_to(p);
            }
        }
    });
    alb.on_add_track_to({
        let ctx = ctx.clone();
        move |i, p| {
            if let (Ok(i), Ok(p)) = (usize::try_from(i), usize::try_from(p)) {
                ctx.album_add_track_to(i, p);
            }
        }
    });
    alb.on_choose_cover({
        let ctx = ctx.clone();
        move || ctx.album_choose_cover()
    });

    // ---- Callbacks albums et accueil ----
    ui.global::<LibraryState>().set_albums(ModelRc::from(albums_model));
    let lib = ui.global::<LibraryState>();
    lib.on_open_album({
        let ctx = ctx.clone();
        move |i| {
            if let Ok(i) = usize::try_from(i) {
                ctx.open_album(i);
            }
        }
    });
    lib.on_play_album({
        let ctx = ctx.clone();
        move |i| {
            if let Ok(i) = usize::try_from(i) {
                ctx.play_album(i);
            }
        }
    });
    lib.on_reset_filters({
        let ctx = ctx.clone();
        move || ctx.reset_filters()
    });
    let hs = ui.global::<HomeState>();
    hs.on_resume({
        let ctx = ctx.clone();
        move || ctx.home_resume()
    });
    hs.on_play_recent({
        let ctx = ctx.clone();
        move |i| {
            if let Ok(i) = usize::try_from(i) {
                ctx.home_play_recent(i);
            }
        }
    });
    hs.on_open_recent({
        let ctx = ctx.clone();
        move |i| {
            if let Ok(i) = usize::try_from(i) {
                ctx.home_open_recent(i);
            }
        }
    });
    hs.on_play_favorite({
        let ctx = ctx.clone();
        move |i| {
            if let Ok(i) = usize::try_from(i) {
                ctx.home_play_favorite(i);
            }
        }
    });
    hs.on_play_top({
        let ctx = ctx.clone();
        move |i| {
            if let Ok(i) = usize::try_from(i) {
                ctx.home_play_top(i);
            }
        }
    });

    // ---- Callbacks playlists ----
    let pls = ui.global::<PlaylistState>();
    pls.on_create({
        let ctx = ctx.clone();
        move |name| ctx.create_playlist(name.as_str())
    });
    pls.on_rename({
        let ctx = ctx.clone();
        move |name| ctx.rename_playlist(name.as_str())
    });
    pls.on_export_m3u({
        let ctx = ctx.clone();
        move || ctx.export_playlist_m3u()
    });
    pls.on_import_m3u({
        let ctx = ctx.clone();
        move || ctx.import_playlist_m3u()
    });
    pls.on_delete_selected({
        let ctx = ctx.clone();
        move || ctx.delete_selected_playlist()
    });
    pls.on_select({
        let ctx = ctx.clone();
        move |i| {
            if let Ok(i) = usize::try_from(i) {
                ctx.select_playlist(i);
            }
        }
    });
    pls.on_play_all({
        let ctx = ctx.clone();
        move || ctx.play_playlist(0)
    });
    pls.on_play_row({
        let ctx = ctx.clone();
        move |i| {
            if let Ok(i) = usize::try_from(i) {
                ctx.play_playlist(i);
            }
        }
    });
    pls.on_remove_row({
        let ctx = ctx.clone();
        move |i| {
            if let Ok(i) = usize::try_from(i) {
                ctx.edit_playlist(|db, pid| db.remove_from_playlist(pid, i));
            }
        }
    });
    pls.on_move_up({
        let ctx = ctx.clone();
        move |i| {
            if let Ok(i) = usize::try_from(i) {
                if i > 0 {
                    ctx.edit_playlist(|db, pid| db.move_in_playlist(pid, i, i - 1));
                }
            }
        }
    });
    pls.on_move_down({
        let ctx = ctx.clone();
        move |i| {
            if let Ok(i) = usize::try_from(i) {
                ctx.edit_playlist(|db, pid| db.move_in_playlist(pid, i, i + 1));
            }
        }
    });
    pls.on_add_track({
        let ctx = ctx.clone();
        move |i| {
            let id = usize::try_from(i).ok().and_then(|i| ctx.state.borrow().displayed.get(i).copied());
            if let Some(id) = id {
                ctx.add_to_target_playlist(&[id]);
            }
        }
    });
    pls.on_add_track_to({
        let ctx = ctx.clone();
        move |row, p| {
            if let (Ok(row), Ok(p)) = (usize::try_from(row), usize::try_from(p)) {
                ctx.add_track_to_playlist(row, p);
            }
        }
    });
    pls.on_add_all_to({
        let ctx = ctx.clone();
        move |p| {
            if let Ok(p) = usize::try_from(p) {
                ctx.add_all_to_playlist(p);
            }
        }
    });
    pls.on_add_all_displayed({
        let ctx = ctx.clone();
        move || {
            let ids = ctx.state.borrow().displayed.clone();
            ctx.add_to_target_playlist(&ids);
        }
    });

    // ---- Paramètres ----
    let ss = ui.global::<SettingsState>();
    ss.set_version(env!("CARGO_PKG_VERSION").into());
    ss.set_backdrop(ctx.db.get_setting("np_backdrop").ok().flatten().map(|v| v != "0").unwrap_or(true));
    ss.set_side_panel(ctx.db.get_setting("np_side_panel").ok().flatten().map(|v| v != "0").unwrap_or(true));
    ss.set_minimal(ctx.db.get_setting("np_minimal").ok().flatten().map(|v| v == "1").unwrap_or(false));
    // Lecture : valeurs sauvegardées, envoyées au moteur audio dès le démarrage.
    const FADES: [f32; 4] = [0.0, 2.0, 4.0, 6.0];
    const SPEEDS: [f32; 5] = [0.75, 1.0, 1.25, 1.5, 2.0];
    ss.set_normalize(ctx.db.get_setting("normalize").ok().flatten().as_deref() == Some("1"));
    let fade_index = ctx.db.get_setting("fade_index").ok().flatten().and_then(|v| v.parse::<usize>().ok()).unwrap_or(0).min(FADES.len() - 1);
    let speed_index = ctx.db.get_setting("speed_index").ok().flatten().and_then(|v| v.parse::<usize>().ok()).unwrap_or(1).min(SPEEDS.len() - 1);
    ss.set_fade_index(fade_index as i32);
    ss.set_speed_index(speed_index as i32);
    ctx.audio.send(AudioCommand::SetFade(FADES[fade_index]));
    ctx.audio.send(AudioCommand::SetSpeed(SPEEDS[speed_index]));
    ss.on_normalize_toggled({
        let ctx = ctx.clone();
        move |on| {
            let _ = ctx.db.set_setting("normalize", if on { "1" } else { "0" });
            let current = ctx.play.borrow().current.clone();
            if let Some(t) = current {
                if on {
                    ctx.apply_track_gain(&t);
                } else {
                    ctx.audio.send(AudioCommand::SetGain(t.path.clone(), 1.0));
                }
            }
        }
    });
    ss.on_fade_selected({
        let ctx = ctx.clone();
        move |i| {
            let i = usize::try_from(i).unwrap_or(0).min(FADES.len() - 1);
            let _ = ctx.db.set_setting("fade_index", &i.to_string());
            ctx.audio.send(AudioCommand::SetFade(FADES[i]));
            if let Some(ui) = ctx.ui.upgrade() {
                ui.global::<SettingsState>().set_fade_index(i as i32);
            }
        }
    });
    ss.on_speed_selected({
        let ctx = ctx.clone();
        move |i| {
            let i = usize::try_from(i).unwrap_or(1).min(SPEEDS.len() - 1);
            let _ = ctx.db.set_setting("speed_index", &i.to_string());
            ctx.audio.send(AudioCommand::SetSpeed(SPEEDS[i]));
            if let Some(ui) = ctx.ui.upgrade() {
                ui.global::<SettingsState>().set_speed_index(i as i32);
            }
        }
    });
    ss.on_minimal_toggled({
        let ctx = ctx.clone();
        move |on| {
            let _ = ctx.db.set_setting("np_minimal", if on { "1" } else { "0" });
        }
    });
    ss.on_side_panel_toggled({
        let ctx = ctx.clone();
        move |on| {
            let _ = ctx.db.set_setting("np_side_panel", if on { "1" } else { "0" });
        }
    });
    ss.on_backdrop_toggled({
        let ctx = ctx.clone();
        move |on| {
            let _ = ctx.db.set_setting("np_backdrop", if on { "1" } else { "0" });
        }
    });
    ss.set_data_dir(data_dir.to_string_lossy().to_string().into());
    ss.on_open_data_dir({
        let dir = data_dir.clone();
        move || {
            #[cfg(windows)]
            {
                let _ = std::process::Command::new("explorer").arg(&dir).spawn();
            }
            #[cfg(not(windows))]
            {
                let _ = &dir;
            }
        }
    });
    ss.on_backup_export({
        let ctx = ctx.clone();
        move || {
            let Some(dest) = rfd::FileDialog::new()
                .set_title("Enregistrer la sauvegarde")
                .add_filter("Sauvegarde Spodeeze", &["db"])
                .set_file_name("spodeeze-sauvegarde.db")
                .save_file()
            else {
                return;
            };
            let msg = match ctx.db.backup_to(&dest) {
                Ok(()) => format!("Sauvegarde enregistrée : {}", dest.display()),
                Err(e) => format!("Sauvegarde impossible : {e}"),
            };
            ctx.toast(&msg);
        }
    });
    ss.on_backup_import({
        let ctx = ctx.clone();
        let dir = data_dir.clone();
        move || {
            let Some(src) = rfd::FileDialog::new()
                .set_title("Choisir une sauvegarde Spodeeze")
                .add_filter("Sauvegarde Spodeeze", &["db"])
                .pick_file()
            else {
                return;
            };
            if !Database::is_valid_backup(&src) {
                ctx.toast("Ce fichier n'est pas une sauvegarde Spodeeze.");
                return;
            }
            // Si la sauvegarde a ses pochettes à côté d'elle, elles sont reprises aussi.
            if let Some(covers) = src.parent().map(|d| d.join("covers")) {
                let _ = paths::copy_missing_files(&covers, &dir.join("covers"));
            }
            match paths::copy_atomic(&src, &dir.join(paths::PENDING_RESTORE)) {
                Ok(()) => ctx.toast("Sauvegarde prête : fermez puis rouvrez Spodeeze pour la restaurer."),
                Err(e) => ctx.toast(&format!("Restauration impossible : {e}")),
            }
        }
    });
    ss.on_rebuild_covers({
        let ctx = ctx.clone();
        move || {
            ctx.start_scan_with(true);
            ctx.toast("Reconstruction des pochettes en cours…");
        }
    });
    ss.on_clear_history({
        let ctx = ctx.clone();
        move || {
            let msg = match ctx.db.clear_history() {
                Ok(()) => "Historique d'écoute effacé.".to_string(),
                Err(e) => format!("Échec de l'effacement : {e}"),
            };
            ctx.refresh_stats();
            if let Some(ui) = ctx.ui.upgrade() {
                ui.global::<SettingsState>().set_message(msg.into());
            }
        }
    });

    ss.on_update_app({
        let weak = ui.as_weak();
        move || {
            let Some(ui) = weak.upgrade() else { return };
            let ss = ui.global::<SettingsState>();
            if ss.get_update_busy() {
                return;
            }
            ss.set_update_busy(true);
            ss.set_update_status("Recherche d'une mise à jour…".into());
            let weak = weak.clone();
            std::thread::spawn(move || {
                let result = crate::update::run();
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(ui) = weak.upgrade() else { return };
                    let ss = ui.global::<SettingsState>();
                    match result {
                        Ok(Some(_)) => {
                            let _ = slint::quit_event_loop();
                        }
                        Ok(None) => ss.set_update_status("Spodeeze est à jour.".into()),
                        Err(e) => ss.set_update_status(e.into()),
                    }
                    ss.set_update_busy(false);
                });
            });
        }
    });

    ss.set_backup_dir(
        ctx.backup_dir.as_ref().map(|d| d.to_string_lossy().into_owned()).unwrap_or_default().into(),
    );

    // ---- Mini-lecteur ----
    mini.on_play_pause({
        let ctx = ctx.clone();
        move || ctx.toggle_play_pause()
    });
    mini.on_previous({
        let ctx = ctx.clone();
        move || ctx.previous()
    });
    mini.on_next({
        let ctx = ctx.clone();
        move || ctx.next()
    });
    mini.on_seek_requested({
        let ctx = ctx.clone();
        move |secs| ctx.seek(secs as f64)
    });
    mini.on_show_main({
        let ctx = ctx.clone();
        move || ctx.close_mini()
    });
    // Fermer le mini-lecteur (croix) ramène au lecteur complet au lieu de quitter l'application.
    mini.window().on_close_requested({
        let ctx = ctx.clone();
        move || {
            ctx.close_mini();
            slint::CloseRequestResponse::HideWindow
        }
    });

    // ---- Callbacks égaliseur ----
    let es = ui.global::<EqState>();
    es.set_bands(ModelRc::from(eq_model));
    let mut names: Vec<SharedString> = vec!["Personnalisé".into()];
    names.extend(eq::PRESETS.iter().map(|(n, _)| SharedString::from(*n)));
    es.set_preset_names(ModelRc::new(VecModel::from(names)));
    es.on_band_changed({
        let ctx = ctx.clone();
        move |i, g| {
            if let Ok(i) = usize::try_from(i) {
                ctx.eq.set_gain(i, g);
                ctx.eq_changed();
            }
        }
    });
    es.on_toggled({
        let ctx = ctx.clone();
        move |on| {
            ctx.eq.set_enabled(on);
            ctx.eq_changed();
        }
    });
    es.on_preset_selected({
        let ctx = ctx.clone();
        move |i| {
            // 0 = « Personnalisé » : rien à appliquer.
            if let Some((_, gains)) = usize::try_from(i).ok().filter(|i| *i > 0).and_then(|i| eq::PRESETS.get(i - 1)) {
                ctx.eq.set_gains(gains);
                ctx.eq_changed();
            }
        }
    });
    es.on_reset({
        let ctx = ctx.clone();
        move || {
            ctx.eq.set_gains(&[0.0; eq::BANDS]);
            ctx.eq_changed();
        }
    });
    ctx.eq_sync_ui();

    // ---- Callback paroles ----
    ui.global::<LyricsState>().on_choose_file({
        let ctx = ctx.clone();
        move || ctx.choose_lyrics_file()
    });

    // Lit les messages des threads de scan et audio toutes les 100 ms (sur le thread UI).
    let timer = slint::Timer::default();
    timer.start(slint::TimerMode::Repeated, Duration::from_millis(100), {
        let ctx = ctx.clone();
        move || {
            while let Ok(event) = scan_rx.try_recv() {
                ctx.on_scan_event(event);
            }
            while let Ok(event) = audio_rx.try_recv() {
                ctx.on_audio_event(event);
            }
        }
    });

    let backup_timer = slint::Timer::default();
    backup_timer.start(slint::TimerMode::Repeated, Duration::from_secs(10), {
        let ctx = ctx.clone();
        move || ctx.tick_backup()
    });

    // Visualiseur : ~30 images par seconde (le travail n'a lieu que sur sa page).
    let viz_timer = slint::Timer::default();
    viz_timer.start(slint::TimerMode::Repeated, Duration::from_millis(33), {
        let ctx = ctx.clone();
        move || ctx.tick_visualizer()
    });

    match restore_result {
        Ok(true) => ctx.toast("Sauvegarde restaurée. Les mods sont à réactiver dans les Paramètres."),
        Ok(false) => {}
        Err(e) => ctx.toast(&e),
    }

    mods_ui::wire(&ctx, &ui);
    mods_ui::wire_player(&ctx, &ui);
    ctx.mods_load();
    ctx.reload();
    ctx.refresh_playlists();
    ctx.refresh_stats();
    ctx.refresh_home();
    // Tri de la bibliothèque mémorisé d'un lancement à l'autre.
    if let Some(i) = ctx.db.get_setting("sort_index").ok().flatten().and_then(|v| v.parse::<i32>().ok()) {
        ctx.state.borrow_mut().sort = SortKey::from_index(i);
        ui.set_library_sort_index(i);
        ctx.show();
    }
    ctx.restore_session();
    ctx.start_scan(); // mise à jour incrémentale au démarrage
    if let Some(e) = db_error {
        ui.set_library_status(e.into());
    }
    ctx.tick_backup();

    // Glisser-déposer sur la fenêtre (un seul fichier à la fois est traité par événement).
    {
        use slint::winit_030::{winit, EventResult, WinitWindowAccessor};
        let ctx = ctx.clone();
        ui.window().on_winit_window_event(move |_, event| {
            if let winit::event::WindowEvent::DroppedFile(path) = event {
                ctx.handle_dropped(path);
                return EventResult::PreventDefault;
            }
            EventResult::Propagate
        });
    }

    // Touches multimédia : la fenêtre doit déjà exister pour obtenir son identifiant Windows.
    let media_timer: Rc<RefCell<Option<slint::Timer>>> = Rc::new(RefCell::new(None));
    {
        let holder = media_timer.clone();
        let weak = ui.as_weak();
        slint::Timer::single_shot(Duration::from_millis(800), move || {
            if let Some(ui) = weak.upgrade() {
                *holder.borrow_mut() = crate::media_keys::start(&ui);
            }
        });
    }

    let result = ui.run();
    crate::mods::kill_programs();
    drop(media_timer);
    drop(backup_timer);
    ctx.finish_listen();
    if let Some(b) = ctx.auto_backup.borrow_mut().as_mut() {
        b.finish();
    }
    crate::update::restart_if_updated();
    result
}

#[cfg(test)]
mod tests {
    use super::favorites::next_sleep_option;

    #[test]
    fn minuterie_de_veille_cycle_complet() {
        let mut v = None;
        let mut vus = Vec::new();
        for _ in 0..4 {
            v = next_sleep_option(v);
            vus.push(v);
        }
        assert_eq!(vus, vec![Some(15), Some(30), Some(60), None]);
    }
}
