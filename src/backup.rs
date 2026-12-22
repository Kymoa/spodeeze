//! Copie de sécurité automatique, hors du dossier des données : la base, les pochettes et les
//! musiques elles-mêmes, dans un dossier visible (`%USERPROFILE%\Spodeeze`). Elle survit à une
//! désinstallation et à la perte des fichiers d'origine.
//!
//! Les originaux sont seulement lus. Aucune copie de musique n'est effacée ni remplacée, et une
//! bibliothèque vide ne remplace jamais la sauvegarde.

use crate::database::{Database, TrackCopy, EMPTIED_BY_USER};
use crate::lyrics;
use crate::models::Track;
use crate::paths::{copy_atomic, copy_missing_files, suffixed};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant, UNIX_EPOCH};

/// Variable qui redirige le dossier de sauvegarde (essais).
pub const ENV_DIR: &str = "SPODEEZE_BACKUP_DIR";

const DB_NAME: &str = "spodeeze.db";
/// Sauvegarde telle qu'elle était au début de la dernière session.
const PREVIOUS: &str = "spodeeze.precedente.db";
/// Plus grosse bibliothèque connue avant qu'elle ne rétrécisse.
const BEFORE_SHRINK: &str = "spodeeze.avant-reduction.db";
const MUSIC: &str = "Musique";

/// Dossier de la sauvegarde. Si les données ne sont pas à leur place habituelle (essais avec un
/// `APPDATA` redirigé), elle reste à côté d'elles : un essai ne touche pas la vraie sauvegarde.
pub fn root_dir(data_dir: &Path) -> Option<PathBuf> {
    let var = |k| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    choose_root(data_dir, var(ENV_DIR), var("USERPROFILE"))
}

fn choose_root(data_dir: &Path, forced: Option<PathBuf>, profile: Option<PathBuf>) -> Option<PathBuf> {
    if forced.is_some() {
        return forced;
    }
    let lower = |p: &Path| p.to_string_lossy().to_lowercase();
    match profile {
        Some(home) if lower(data_dir) == lower(&home.join("AppData").join("Roaming").join("Spodeeze")) => {
            Some(home.join("Spodeeze"))
        }
        _ => data_dir.parent().map(|p| p.join("Spodeeze copie")),
    }
}

// ---- Écriture ---------------------------------------------------------------------------------

fn count_in(path: &Path) -> Option<i64> {
    if !Database::is_valid_backup(path) {
        return None;
    }
    let conn = rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    conn.query_row("SELECT COUNT(*) FROM tracks", [], |r| r.get(0)).ok()
}

/// Écrit la base et les pochettes. `first` : première écriture de la session.
fn save_database(db: &Database, cover_dir: &Path, root: &Path, first: bool) -> Result<(), String> {
    std::fs::create_dir_all(root).map_err(|e| e.to_string())?;
    copy_missing_files(cover_dir, &root.join("covers")).map_err(|e| e.to_string())?;
    let main = root.join(DB_NAME);
    if let Some(saved) = count_in(&main) {
        let now = db.track_count().map_err(|e| e.to_string())?;
        if first {
            copy_atomic(&main, &root.join(PREVIOUS)).map_err(|e| e.to_string())?;
        }
        let largest = root.join(BEFORE_SHRINK);
        if now < saved && count_in(&largest).unwrap_or(0) < saved {
            copy_atomic(&main, &largest).map_err(|e| e.to_string())?;
        }
    }
    db.backup_to(&main)
}

fn stamp(meta: &std::fs::Metadata) -> (i64, i64) {
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    (meta.len() as i64, mtime)
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (std::fs::metadata(a), std::fs::metadata(b)) {
        (Ok(a), Ok(b)) => stamp(&a) == stamp(&b),
        _ => false,
    }
}

/// Copie sans jamais laisser de fichier partiel. Le temporaire est propre à ce processus : deux
/// Spodeeze ouverts en même temps n'écrivent pas dans le même.
fn copy_complete(src: &Path, dest: &Path) -> std::io::Result<()> {
    let partial = suffixed(dest, &format!(".{}.partiel", std::process::id()));
    std::fs::copy(src, &partial)
        .and_then(|_| std::fs::rename(&partial, dest))
        .inspect_err(|_| {
            let _ = std::fs::remove_file(&partial);
        })
}

/// Emplacement de la copie : `Musique\<dossier d'origine>\<nom>`, avec « (2) », « (3) »… si un
/// autre fichier occupe déjà ce nom. Renvoie aussi `true` si la copie s'y trouve déjà.
fn copy_target(src: &Path, root: &Path) -> Option<(PathBuf, bool)> {
    let folder = src.parent().and_then(Path::file_name).unwrap_or_else(|| "Divers".as_ref());
    let stem = src.file_stem()?.to_string_lossy();
    let ext = src.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    let base = Path::new(MUSIC).join(folder);
    (1..1000).find_map(|n| {
        let number = if n == 1 { String::new() } else { format!(" ({n})") };
        let rel = base.join(format!("{stem}{number}{ext}"));
        let full = root.join(&rel);
        match full.exists() {
            false => Some((rel, false)),
            true => same_file(src, &full).then_some((rel, true)),
        }
    })
}

/// Copie un morceau (et ses paroles) si nécessaire. `true` si la base a été mise à jour.
fn copy_track(db: &Database, root: &Path, track: &TrackCopy) -> Result<bool, std::io::Error> {
    let src = Path::new(&track.path);
    let Ok(meta) = std::fs::metadata(src) else { return Ok(false) }; // original absent : copie gardée
    let (size, mtime) = stamp(&meta);
    if !meta.is_file() || size == 0 || src.starts_with(root) {
        return Ok(false);
    }
    let current = track
        .copy
        .as_ref()
        .filter(|rel| (track.size, track.mtime) == (Some(size), Some(mtime)) && root.join(rel).is_file());
    let (rel, updated) = match current {
        Some(rel) => (PathBuf::from(rel), false),
        None => {
            let Some((rel, present)) = copy_target(src, root) else { return Ok(false) };
            let dest = root.join(&rel);
            if !present {
                std::fs::create_dir_all(dest.parent().unwrap_or(root))?;
                copy_complete(src, &dest)?;
            }
            db.set_copy(track.id, &rel.to_string_lossy(), size, mtime)
                .map_err(std::io::Error::other)?;
            (rel, true)
        }
    };
    // Paroles : le `.lrc` voisin, sinon celui choisi à la main.
    let chosen = || {
        let saved = db.get_setting(&format!("lyrics_path:{}", track.id)).ok().flatten()?;
        Some(PathBuf::from(saved)).filter(|p| p.is_file())
    };
    if let Some(lrc) = lyrics::find_sibling(src).or_else(chosen) {
        let dest = root.join(&rel).with_extension("lrc");
        if !same_file(&lrc, &dest) {
            copy_complete(&lrc, &dest)?;
        }
    }
    Ok(updated)
}

/// Une sauvegarde complète. `Ok(false)` : bibliothèque vide, rien n'est écrit.
/// `session_saved` passe à vrai dès que la base est écrite, même si une musique échoue ensuite :
/// la sauvegarde de la session précédente n'est mise de côté qu'une fois.
pub fn run(
    db_path: &Path,
    cover_dir: &Path,
    root: &Path,
    session_saved: &AtomicBool,
    copy_music: bool,
    cancel: &AtomicBool,
) -> Result<bool, String> {
    let db = Database::open(db_path).map_err(|e| e.to_string())?;
    if db.track_count().map_err(|e| e.to_string())? == 0 {
        return Ok(false);
    }
    // La base d'abord : elle est à l'abri même si les musiques ne peuvent pas être copiées.
    save_database(&db, cover_dir, root, !session_saved.load(Ordering::Relaxed))?;
    session_saved.store(true, Ordering::Relaxed);
    if !copy_music {
        return Ok(true);
    }
    let mut changed = false;
    let mut failure = None;
    for track in db.copies().map_err(|e| e.to_string())? {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        match copy_track(&db, root, &track) {
            Ok(updated) => changed |= updated,
            Err(e) if e.kind() == std::io::ErrorKind::StorageFull => {
                failure = Some("Plus assez de place sur le disque : des musiques ne sont pas copiées.".to_string());
                break;
            }
            Err(e) => failure = Some(format!("Copie impossible ({}) : {e}", track.path)),
        }
    }
    if changed {
        save_database(&db, cover_dir, root, false)?;
    }
    match failure {
        Some(e) => Err(e),
        None => Ok(true),
    }
}

/// Fichier d'origine introuvable : le morceau se lit depuis sa copie (la base n'est pas changée,
/// l'original est repris dès qu'il revient).
pub fn use_copies(db: &Database, root: &Path, tracks: &mut [Track]) {
    for t in tracks.iter_mut().filter(|t| !Path::new(&t.path).is_file()) {
        if let Ok(Some(rel)) = db.copy_of(t.id) {
            let copy = root.join(rel);
            if copy.is_file() {
                t.path = copy.to_string_lossy().into_owned();
            }
        }
    }
}

// ---- Restauration ------------------------------------------------------------------------------

pub struct Found {
    pub db: PathBuf,
    pub tracks: i64,
}

/// Sauvegarde utilisable : la plus récente qui contient des morceaux.
pub fn find(root: &Path) -> Option<Found> {
    [DB_NAME, PREVIOUS, BEFORE_SHRINK].iter().find_map(|name| {
        let db = root.join(name);
        let tracks = count_in(&db).filter(|n| *n > 0)?;
        Some(Found { db, tracks })
    })
}

/// La bibliothèque est-elle absente ou vide (hors vidage volontaire) ? Une base illisible ne
/// compte pas comme vide.
pub fn library_is_empty(data_dir: &Path) -> bool {
    let path = data_dir.join(DB_NAME);
    if !path.exists() {
        return true;
    }
    Database::open(&path).is_ok_and(|db| {
        db.track_count().is_ok_and(|n| n == 0)
            && db.get_setting(EMPTIED_BY_USER).ok().flatten().is_none()
    })
}

/// « Repartir de zéro » : les sauvegardes existantes sont renommées pour ne jamais être remplacées.
/// Les musiques copiées restent en place.
pub fn set_aside(root: &Path) -> Result<(), String> {
    for name in [DB_NAME, PREVIOUS, BEFORE_SHRINK] {
        let from = root.join(name);
        if !from.exists() {
            continue;
        }
        let stem = name.trim_end_matches(".db");
        let to = (1..)
            .map(|n| root.join(format!("{stem}.ancienne-{n}.db")))
            .find(|p| !p.exists())
            .expect("suite infinie");
        std::fs::rename(&from, &to).map_err(|e| format!("Impossible de mettre l'ancienne sauvegarde de côté : {e}"))?;
    }
    Ok(())
}

// ---- En tâche de fond ----------------------------------------------------------------------------

/// Délai minimal entre deux sauvegardes dues aux petites écritures (la position de lecture est
/// enregistrée toutes les 5 secondes).
const DELAY: Duration = Duration::from_secs(120);

/// Faut-il sauvegarder ? `pending` (démarrage, fin d'analyse) n'attend pas.
fn is_due(pending: bool, changed: bool, since_last: Option<Duration>) -> bool {
    pending || (changed && since_last.is_none_or(|d| d >= DELAY))
}

/// Lance les sauvegardes dans un thread, une seule à la fois.
pub struct AutoBackup {
    db_path: PathBuf,
    cover_dir: PathBuf,
    root: PathBuf,
    handle: Option<JoinHandle<Result<bool, String>>>,
    cancel: Arc<AtomicBool>,
    /// La sauvegarde de début de session a déjà été mise de côté.
    session_saved: Arc<AtomicBool>,
    last_start: Option<Instant>,
    pending: bool,
    seen_changes: i64,
    last_error: String,
}

impl AutoBackup {
    pub fn new(db_path: PathBuf, cover_dir: PathBuf, root: PathBuf) -> Self {
        Self {
            db_path,
            cover_dir,
            root,
            handle: None,
            cancel: Arc::default(),
            session_saved: Arc::default(),
            last_start: None,
            pending: true,
            seen_changes: 0,
            last_error: String::new(),
        }
    }

    /// La bibliothèque a changé hors de la connexion de l'interface (fin d'analyse).
    pub fn mark_dirty(&mut self) {
        self.pending = true;
    }

    fn collect(&mut self) -> Option<String> {
        let result = self.handle.take()?.join().unwrap_or_else(|_| Err("Sauvegarde interrompue.".into()));
        match result {
            Ok(_) => {
                self.last_error.clear();
                None
            }
            // Chaque problème n'est signalé qu'une fois.
            Err(e) => (e != self.last_error).then(|| {
                self.last_error.clone_from(&e);
                e
            }),
        }
    }

    /// Lance une sauvegarde si quelque chose a changé. Renvoie un problème à signaler.
    pub fn tick(&mut self, changes: i64) -> Option<String> {
        if self.handle.as_ref().is_some_and(|h| !h.is_finished()) {
            return None;
        }
        let error = self.collect();
        if is_due(self.pending, changes != self.seen_changes, self.last_start.map(|t| t.elapsed())) {
            self.pending = false;
            self.seen_changes = changes;
            self.last_start = Some(Instant::now());
            let (db, covers, root) = (self.db_path.clone(), self.cover_dir.clone(), self.root.clone());
            let (saved, cancel) = (self.session_saved.clone(), self.cancel.clone());
            self.handle = Some(std::thread::spawn(move || run(&db, &covers, &root, &saved, true, &cancel)));
        }
        error
    }

    /// À la fermeture : la copie de musique en cours s'arrête entre deux fichiers (elle reprendra
    /// au prochain lancement), puis la base est sauvegardée une dernière fois.
    pub fn finish(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.collect();
        let _ = run(&self.db_path, &self.cover_dir, &self.root, &self.session_saved, false, &self.cancel);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::scanner;
    use crate::paths::install_database;

    struct Temp(PathBuf);

    impl Temp {
        fn new(name: &str) -> Self {
            let d = std::env::temp_dir().join(format!("spodeeze-auto-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            std::fs::create_dir_all(&d).unwrap();
            Temp(d)
        }

        fn file(&self, rel: &str, content: &[u8]) -> PathBuf {
            let p = self.0.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, content).unwrap();
            p
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn track(path: &Path, cover: Option<String>) -> crate::models::ScannedTrack {
        let meta = std::fs::metadata(path).unwrap();
        crate::models::ScannedTrack {
            path: path.to_string_lossy().into_owned(),
            title: path.file_stem().unwrap().to_string_lossy().into_owned(),
            artist: "A".into(),
            album: "B".into(),
            genre: String::new(),
            year: None,
            track_no: None,
            duration_secs: 10,
            file_size: stamp(&meta).0 as u64,
            modified_secs: stamp(&meta).1,
            cover_path: cover,
        }
    }

    fn save(t: &Temp, first: bool) -> Result<bool, String> {
        let data = t.0.join("data");
        let session = AtomicBool::new(!first);
        run(&data.join(DB_NAME), &data.join("covers"), &t.0.join("save"), &session, true, &AtomicBool::new(false))
    }

    fn open(t: &Temp) -> Database {
        std::fs::create_dir_all(t.0.join("data/covers")).unwrap();
        Database::open(&t.0.join("data").join(DB_NAME)).unwrap()
    }

    #[test]
    fn choix_du_dossier() {
        let home = PathBuf::from("C:\\Users\\x");
        let real = home.join("AppData").join("Roaming").join("Spodeeze");
        assert_eq!(choose_root(&real, None, Some(home.clone())), Some(home.join("Spodeeze")));
        let essai = Path::new("T").join("Spodeeze");
        assert_eq!(choose_root(&essai, None, Some(home.clone())), Some(Path::new("T").join("Spodeeze copie")));
        assert_eq!(choose_root(&real, Some("F".into()), Some(home)), Some("F".into()));
    }

    #[test]
    fn copie_les_musiques_sans_collision_ni_recopie() {
        let t = Temp::new("copy");
        let a = t.file("un/album/x.mp3", b"premier");
        t.file("un/album/x.lrc", b"[00:01]paroles");
        let b = t.file("deux/album/x.mp3", b"second fichier");
        let db = open(&t);
        db.upsert_track(&track(&a, None)).unwrap();
        db.upsert_track(&track(&b, None)).unwrap();
        assert_eq!(save(&t, true), Ok(true));
        let save_dir = t.0.join("save");
        assert_eq!(std::fs::read(save_dir.join("Musique/album/x.mp3")).unwrap(), b"premier");
        assert_eq!(std::fs::read(save_dir.join("Musique/album/x (2).mp3")).unwrap(), b"second fichier");
        assert!(save_dir.join("Musique/album/x.lrc").is_file());
        assert_eq!(save(&t, false), Ok(true));
        assert!(!save_dir.join("Musique/album/x (3).mp3").exists());
        assert_eq!(std::fs::read(&a).unwrap(), b"premier"); // original intact
        // Original disparu : la copie reste.
        std::fs::remove_file(&a).unwrap();
        save(&t, false).unwrap();
        assert!(save_dir.join("Musique/album/x.mp3").is_file());
        let mut tracks = db.tracks().unwrap();
        use_copies(&db, &save_dir, &mut tracks);
        let path = |title_path: &Path| tracks.iter().any(|t| Path::new(&t.path) == title_path);
        assert!(path(&save_dir.join("Musique").join("album").join("x.mp3")));
        assert!(path(&b)); // l'original présent reste utilisé
    }

    #[test]
    fn bibliotheque_vide_ou_reduite_ne_detruit_pas_la_sauvegarde() {
        let t = Temp::new("empty");
        let a = t.file("m/a.mp3", b"a");
        let b = t.file("m/b.mp3", b"bb");
        let db = open(&t);
        assert_eq!(save(&t, true), Ok(false));
        assert!(!t.0.join("save").exists());
        db.upsert_track(&track(&a, None)).unwrap();
        db.upsert_track(&track(&b, None)).unwrap();
        save(&t, true).unwrap();
        db.delete_track(&a.to_string_lossy()).unwrap();
        save(&t, false).unwrap();
        assert_eq!(count_in(&t.0.join("save").join(BEFORE_SHRINK)), Some(2));
        db.delete_track(&b.to_string_lossy()).unwrap();
        assert_eq!(save(&t, false), Ok(false));
        assert_eq!(find(&t.0.join("save")).map(|f| f.tracks), Some(1));
        // « Repartir de zéro » renomme au lieu d'effacer.
        set_aside(&t.0.join("save")).unwrap();
        assert!(find(&t.0.join("save")).is_none());
        assert!(t.0.join("save/spodeeze.ancienne-1.db").is_file());
        assert!(t.0.join("save/Musique/m/a.mp3").is_file());
    }

    #[test]
    fn tout_retrouver_apres_reinstallation_sans_les_originaux() {
        let t = Temp::new("reinstall");
        let a = t.file("music/a.mp3", b"la musique");
        let cover = t.file("data/covers/abc.png", b"png").to_string_lossy().into_owned();
        let db = open(&t);
        db.upsert_track(&track(&a, Some(cover))).unwrap();
        db.add_folder(&t.0.join("music").to_string_lossy()).unwrap();
        let id = db.tracks().unwrap()[0].id;
        db.set_favorite(id, true).unwrap();
        save(&t, true).unwrap();
        drop(db);
        std::fs::remove_dir_all(t.0.join("data")).unwrap();
        std::fs::remove_dir_all(t.0.join("music")).unwrap();

        let (data, root) = (t.0.join("data"), t.0.join("save"));
        assert!(library_is_empty(&data));
        install_database(&find(&root).unwrap().db, &data).unwrap();
        assert!(!library_is_empty(&data));
        let db = Database::open(&data.join(DB_NAME)).unwrap();
        let folders = db.folders().unwrap();
        scanner::scan_folders(&db, &folders, &data.join("covers"), Some(&root), false, |_| {}).unwrap();
        let tracks = db.tracks().unwrap();
        assert_eq!(tracks.len(), 1);
        assert!(tracks[0].favorite);
        assert!(Path::new(tracks[0].cover_path.as_ref().unwrap()).is_file());
        let copy = root.join(db.copy_of(tracks[0].id).unwrap().unwrap());
        assert_eq!(std::fs::read(copy).unwrap(), b"la musique");
    }

    #[test]
    fn une_musique_impossible_a_copier_ne_fait_pas_perdre_la_session_precedente() {
        let t = Temp::new("copy-fail");
        let a = t.file("m/a.mp3", b"a");
        let db = open(&t);
        db.upsert_track(&track(&a, None)).unwrap();
        // Sauvegarde de la « session d'avant » : une seule piste, un réglage reconnaissable.
        db.set_setting("session", "avant").unwrap();
        t.file("save/Musique", b"un fichier a la place du dossier");
        assert!(save(&t, true).is_err());

        let session = AtomicBool::new(false);
        let data = t.0.join("data");
        let pass = || run(&data.join(DB_NAME), &data.join("covers"), &t.0.join("save"), &session, true, &AtomicBool::new(false));
        db.set_setting("session", "apres").unwrap();
        assert!(pass().is_err());
        assert!(pass().is_err());
        let previous = Database::open(&t.0.join("save").join(PREVIOUS)).unwrap();
        assert_eq!(previous.get_setting("session").unwrap().as_deref(), Some("avant"));
    }

    #[test]
    fn delai_entre_deux_sauvegardes() {
        let secs = |s| Some(Duration::from_secs(s));
        assert!(is_due(true, false, secs(1)));
        assert!(is_due(false, true, None));
        assert!(!is_due(false, true, secs(10)));
        assert!(is_due(false, true, secs(120)));
        assert!(!is_due(false, false, secs(500)));
    }

    #[test]
    fn bibliotheque_videe_volontairement() {
        let t = Temp::new("on-purpose");
        let a = t.file("music/a.mp3", b"a");
        let db = open(&t);
        db.upsert_track(&track(&a, None)).unwrap();
        let folder = t.0.join("music").to_string_lossy().into_owned();
        db.add_folder(&folder).unwrap();
        db.remove_folder(&folder).unwrap();
        assert!(!library_is_empty(&t.0.join("data")));
    }
}
