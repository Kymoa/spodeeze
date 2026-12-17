//! Scan des dossiers : parcours, lecture des tags (Lofty), cache de miniatures de pochettes.
//! Ne modifie, ne déplace et ne supprime JAMAIS de fichier musical.

use crate::database::{Database, DbResult};
use crate::models::ScannedTrack;
use lofty::file::{AudioFile, TaggedFileExt};
use lofty::picture::PictureType;
use lofty::tag::Accessor;
use std::collections::HashSet;
use std::path::Path;
use std::time::UNIX_EPOCH;
use walkdir::WalkDir;

/// Formats pris en charge (ceux que le moteur audio saura lire à l'étape 3).
pub const AUDIO_EXTENSIONS: &[&str] = &["mp3", "flac", "ogg", "wav", "m4a", "aac"];

pub fn is_audio_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| AUDIO_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

/// Messages envoyés du thread de scan vers l'interface.
pub enum ScanEvent {
    Progress(usize),
    Done(ScanReport),
    Failed(String),
}

#[derive(Debug, Default)]
pub struct ScanReport {
    pub added_or_updated: usize,
    pub unchanged: usize,
    pub removed: usize,
    pub errors: Vec<String>,
}

/// Hash FNV-1a 64 bits : déterministe d'une version de Rust à l'autre (contrairement à
/// `DefaultHasher`), donc adapté au nommage de fichiers de cache.
fn fnv1a(data: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in data {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// Enregistre dans le cache deux versions de la pochette : une miniature 128 px (listes,
/// grilles) et une grande image JPEG 640 px (lecteur plein écran, page d'un album).
/// Renvoie le chemin de la miniature.
pub fn cache_cover(data: &[u8], cover_dir: &Path) -> Option<String> {
    let hash = fnv1a(data);
    let small = cover_dir.join(format!("{hash:016x}.png"));
    let large = cover_dir.join(format!("{hash:016x}_l.jpg"));
    if !small.exists() || !large.exists() {
        let img = image::load_from_memory(data).ok()?;
        if !small.exists() {
            img.thumbnail(128, 128)
                .save_with_format(&small, image::ImageFormat::Png)
                .ok()?;
        }
        if !large.exists() {
            // La grande version est un plus : son échec n'empêche pas la miniature.
            let _ = img
                .thumbnail(640, 640)
                .to_rgb8()
                .save_with_format(&large, image::ImageFormat::Jpeg);
        }
    }
    Some(small.to_string_lossy().into_owned())
}

/// Chemin de la grande version d'une miniature (`abc.png` -> `abc_l.jpg`).
pub fn large_cover_path(small: &str) -> Option<std::path::PathBuf> {
    let p = Path::new(small);
    let stem = p.file_stem()?.to_string_lossy().into_owned();
    Some(p.with_file_name(format!("{stem}_l.jpg")))
}

/// Importe une image choisie par l'utilisateur comme pochette (PNG ou JPEG).
pub fn import_cover(path: &Path, cover_dir: &Path) -> Result<String, String> {
    let data = std::fs::read(path).map_err(|e| format!("Lecture impossible : {e}"))?;
    cache_cover(&data, cover_dir)
        .ok_or_else(|| "Image illisible (formats pris en charge : PNG et JPEG).".to_string())
}

fn non_empty(s: Option<std::borrow::Cow<'_, str>>) -> Option<String> {
    s.map(|c| c.trim().to_string()).filter(|c| !c.is_empty())
}

/// Sans tags, tente de lire « Artiste - Titre » dans le nom du fichier (jamais utilisé quand
/// le fichier contient un titre ou un artiste).
pub fn guess_from_filename(stem: &str) -> Option<(String, String)> {
    let (artist, title) = stem.split_once(" - ").or_else(|| stem.split_once(" – "))?;
    let (artist, title) = (artist.trim(), title.trim());
    // « 01 - Titre » : le début est un numéro de piste, pas un artiste.
    if artist.is_empty() || title.is_empty() || artist.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some((artist.to_string(), title.to_string()))
}

/// Durée d'un fichier que le lecteur sait décoder (même sans tags exploitables), sinon `None`.
fn decodable_duration(path: &Path) -> Option<u32> {
    use rodio::Source;
    let file = std::fs::File::open(path).ok()?;
    let dec = rodio::Decoder::try_from(file).ok()?;
    Some(dec.total_duration().map(|d| d.as_secs() as u32).unwrap_or(0))
}

/// Lit les métadonnées d'un fichier. Les champs absents reçoivent une valeur de repli
/// lisible (nom du fichier, « Artiste inconnu »...) : aucune donnée n'est inventée.
pub fn read_metadata(path: &Path, cover_dir: &Path) -> Result<ScannedTrack, String> {
    // Mode « souple » : un fichier avec une trame défectueuse (fréquent en MP3) reste lisible.
    let opened = lofty::probe::Probe::open(path).and_then(|p| {
        p.options(lofty::config::ParseOptions::new().parsing_mode(lofty::config::ParsingMode::Relaxed)).read()
    });
    let (tagged, fallback_duration) = match opened {
        Ok(t) => (Some(t), 0u32),
        // Tags illisibles : si le fichier se décode quand même, il est ajouté avec son nom comme titre.
        Err(e) => match decodable_duration(path) {
            Some(d) => (None, d),
            None => return Err(format!("Lecture impossible de {} : {e}", path.display())),
        },
    };
    let duration_secs = tagged.as_ref().map(|t| t.properties().duration().as_secs() as u32).unwrap_or(fallback_duration);
    let tag = tagged.as_ref().and_then(|t| t.primary_tag().or_else(|| t.first_tag()));

    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "Sans titre".into());

    let (title, artist, album, genre, year, track_no, cover_path) = match tag {
        Some(t) => {
            let cover = t
                .pictures()
                .iter()
                .find(|p| p.pic_type() == PictureType::CoverFront)
                .or_else(|| t.pictures().first())
                .and_then(|p| cache_cover(p.data(), cover_dir));
            let title_tag = non_empty(t.title());
            let artist_tag = non_empty(t.artist());
            let guessed = if title_tag.is_none() && artist_tag.is_none() {
                guess_from_filename(&stem)
            } else {
                None
            };
            (
                title_tag
                    .or_else(|| guessed.as_ref().map(|g| g.1.clone()))
                    .unwrap_or_else(|| stem.clone()),
                artist_tag
                    .or_else(|| guessed.as_ref().map(|g| g.0.clone()))
                    .unwrap_or_else(|| "Artiste inconnu".into()),
                non_empty(t.album()).unwrap_or_else(|| "Album inconnu".into()),
                non_empty(t.genre()).unwrap_or_default(),
                // lofty >= 0.23 : `year()` remplacé par `date()` (Timestamp, année en u16).
                t.date().map(|d| u32::from(d.year)),
                t.track(),
                cover,
            )
        }
        None => {
            let guessed = guess_from_filename(&stem);
            (
                guessed.as_ref().map(|g| g.1.clone()).unwrap_or(stem),
                guessed.map(|g| g.0).unwrap_or_else(|| "Artiste inconnu".into()),
                "Album inconnu".into(),
                String::new(),
                None,
                None,
                None,
            )
        }
    };

    Ok(ScannedTrack {
        path: path.to_string_lossy().into_owned(),
        title,
        artist,
        album,
        genre,
        year,
        track_no,
        duration_secs,
        file_size: 0,
        modified_secs: 0,
        cover_path,
    })
}

fn signature(meta: &std::fs::Metadata) -> (i64, i64) {
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    (meta.len() as i64, mtime)
}

/// Analyse les dossiers de façon incrémentale : les fichiers inchangés ne sont pas relus,
/// les doublons (dossiers imbriqués) sont ignorés, une erreur sur un fichier n'arrête pas le scan.
/// Les morceaux dont le fichier a disparu sont retirés de la bibliothèque (pas du disque),
/// uniquement si leur dossier racine est accessible (disque débranché => on ne touche à rien).
pub fn scan_folders(
    db: &Database,
    folders: &[String],
    cover_dir: &Path,
    force: bool,
    mut on_progress: impl FnMut(usize),
) -> DbResult<ScanReport> {
    let known = db.known_files()?;
    let mut seen: HashSet<String> = HashSet::new();
    let mut report = ScanReport::default();
    let mut processed = 0usize;
    let mut writes = 0usize;
    // Écritures groupées : bien plus rapide qu'une transaction par morceau.
    let _ = db.begin();

    for folder in folders {
        let root = Path::new(folder);
        if !root.is_dir() {
            // Dossier supprimé (son parent existe encore) : ses morceaux n'existent plus.
            // Parent absent (disque débranché) : on ne touche à rien.
            if root.parent().is_some_and(|p| p.is_dir()) {
                for path in known.keys() {
                    if Path::new(path).starts_with(root) && !Path::new(path).exists() && db.delete_track(path).is_ok() {
                        report.removed += 1;
                    }
                }
            } else {
                report.errors.push(format!("Dossier introuvable : {folder}"));
            }
            continue;
        }
        for entry in WalkDir::new(root).follow_links(false) {
            let entry = match entry {
                Ok(e) => e,
                Err(e) => {
                    report.errors.push(format!("Accès impossible : {e}"));
                    continue;
                }
            };
            if !entry.file_type().is_file() || !is_audio_file(entry.path()) {
                continue;
            }
            let path_str = entry.path().to_string_lossy().into_owned();
            if !seen.insert(path_str.clone()) {
                continue;
            }
            processed += 1;
            if processed.is_multiple_of(25) {
                on_progress(processed);
            }
            let (size, mtime) = match entry.metadata() {
                Ok(m) => signature(&m),
                Err(e) => {
                    report.errors.push(format!("{path_str} : {e}"));
                    continue;
                }
            };
            // `force` : ré-analyse tout, même les fichiers inchangés (pochettes, tags).
            if !force && known.get(&path_str) == Some(&(size, mtime)) {
                report.unchanged += 1;
                continue;
            }
            match read_metadata(entry.path(), cover_dir) {
                Ok(mut t) => {
                    t.file_size = size as u64;
                    t.modified_secs = mtime;
                    match db.upsert_track(&t) {
                        Ok(()) => {
                            report.added_or_updated += 1;
                            writes += 1;
                            if writes.is_multiple_of(200) {
                                let _ = db.commit();
                                let _ = db.begin();
                            }
                        }
                        Err(e) => report.errors.push(format!("{path_str} : base de données : {e}")),
                    }
                }
                Err(msg) => report.errors.push(msg),
            }
        }
        // Fichiers disparus sous ce dossier (retrait de la bibliothèque uniquement).
        for path in known.keys() {
            if Path::new(path).starts_with(root)
                && !seen.contains(path)
                && !Path::new(path).exists()
                && db.delete_track(path).is_ok()
            {
                report.removed += 1;
            }
        }
    }
    let _ = db.commit();
    on_progress(processed);
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extensions_audio() {
        assert!(is_audio_file(Path::new("a.MP3")));
        assert!(is_audio_file(Path::new("dir/b.flac")));
        assert!(!is_audio_file(Path::new("c.txt")));
        assert!(!is_audio_file(Path::new("sans_extension")));
    }

    #[test]
    fn titre_et_artiste_devines_depuis_le_nom_du_fichier() {
        assert_eq!(
            guess_from_filename("Calogero - 1987"),
            Some(("Calogero".to_string(), "1987".to_string()))
        );
        assert_eq!(
            guess_from_filename("A - B - C"),
            Some(("A".to_string(), "B - C".to_string()))
        );
        assert_eq!(guess_from_filename("le graal"), None);
        assert_eq!(guess_from_filename("01 - Intro"), None);
        assert_eq!(guess_from_filename(" - Titre"), None);
    }

    #[test]
    fn chemin_de_la_grande_pochette() {
        let p = large_cover_path("C:\\cache\\00ab.png").unwrap();
        assert!(p.to_string_lossy().ends_with("00ab_l.jpg"));
    }

    #[test]
    fn fnv1a_valeurs_connues() {
        assert_eq!(fnv1a(b""), 0xcbf29ce484222325);
        assert_eq!(fnv1a(b"a"), 0xaf63dc4c8601ec8c);
    }

    #[test]
    fn fichier_audio_invalide_ne_fait_pas_planter_le_scan() {
        let dir = std::env::temp_dir().join(format!("spodeeze-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("faux.mp3"), b"ceci n'est pas de l'audio").unwrap();
        std::fs::write(dir.join("notes.txt"), b"ignore").unwrap();

        let db = Database::open_in_memory().unwrap();
        let report = scan_folders(
            &db,
            &[dir.to_string_lossy().into_owned()],
            &dir,
            false,
            |_| {},
        )
        .unwrap();
        // Le faux MP3 est soit refusé (erreur signalée), soit accepté ; le .txt est ignoré.
        assert_eq!(report.added_or_updated + report.errors.len(), 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dossier_introuvable_signale_sans_planter() {
        let db = Database::open_in_memory().unwrap();
        let report = scan_folders(
            &db,
            &["Z:\\n_existe_pas_spodeeze".to_string()],
            Path::new("."),
            false,
            |_| {},
        )
        .unwrap();
        assert_eq!(report.errors.len(), 1);
    }
}
