//! Scan des dossiers : parcours, lecture des tags (Lofty), cache de miniatures de pochettes.
//! Ne modifie, ne déplace et ne supprime JAMAIS de fichier musical.

use crate::database::{Database, DbResult};
use crate::models::ScannedTrack;
use lofty::file::{AudioFile, TaggedFileExt};
use lofty::picture::PictureType;
use lofty::tag::Accessor;
use std::collections::{HashMap, HashSet};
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
    pub moved: usize,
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

/// Nom donné aux morceaux sans album.
pub const UNKNOWN_ALBUM: &str = "Album inconnu";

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
                non_empty(t.album()).unwrap_or_else(|| UNKNOWN_ALBUM.into()),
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
                UNKNOWN_ALBUM.into(),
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

/// Un fichier : chemin et (taille, date de modification).
type FileSig = (String, (i64, i64));

/// Reconnaît les fichiers déplacés ou renommés : paires (ancien chemin, nouveau chemin). Les
/// critères vont du plus sûr au moins sûr, et une paire n'est retenue que s'il n'y a qu'un seul
/// candidat de chaque côté : en cas de doute on ne devine pas.
fn match_moved(gone: &[FileSig], new: &[FileSig]) -> Vec<(String, String)> {
    let lower = |s: Option<&std::ffi::OsStr>| s.map(|s| s.to_string_lossy().to_lowercase());
    let name = |p: &str| lower(Path::new(p).file_name());
    let parent = |p: &str| lower(Path::new(p).parent().and_then(Path::file_name));
    let ext = |p: &str| lower(Path::new(p).extension());
    type Key<'a> = Box<dyn Fn(&str, (i64, i64)) -> Option<String> + 'a>;
    let keys: [Key; 4] = [
        // Même dossier direct et même nom : un dossier d'album déplacé.
        Box::new(|p, (size, _)| Some(format!("{size}/{}/{}", parent(p)?, name(p)?))),
        Box::new(|p, (size, mtime)| Some(format!("{size}/{}/{mtime}", name(p)?))),
        Box::new(|p, (size, _)| Some(format!("{size}/{}", name(p)?))),
        // Renommé : même taille, même date, même type.
        Box::new(|p, (size, mtime)| (mtime != 0).then(|| format!("{size}/{mtime}/{}", ext(p).unwrap_or_default()))),
    ];
    let mut pairs = Vec::new();
    let mut used_gone: HashSet<&str> = HashSet::new();
    let mut used_new: HashSet<&str> = HashSet::new();
    for key in &keys {
        let group = |list: &'_ [FileSig], used: &HashSet<&str>| {
            let mut map: HashMap<String, Vec<usize>> = HashMap::new();
            for (i, (p, sig)) in list.iter().enumerate() {
                if sig.0 > 0 && !used.contains(p.as_str()) {
                    if let Some(k) = key(p, *sig) {
                        map.entry(k).or_default().push(i);
                    }
                }
            }
            map
        };
        let olds = group(gone, &used_gone);
        let news = group(new, &used_new);
        for (k, o) in olds {
            if let (1, Some([n])) = (o.len(), news.get(&k).map(Vec::as_slice)) {
                let (old, new) = (gone[o[0]].0.as_str(), new[*n].0.as_str());
                used_gone.insert(old);
                used_new.insert(new);
                pairs.push((old.to_string(), new.to_string()));
            }
        }
    }
    pairs
}

/// Analyse les dossiers de façon incrémentale : les fichiers inchangés ne sont pas relus,
/// les doublons (dossiers imbriqués) sont ignorés, une erreur sur un fichier n'arrête pas le scan.
///
/// Un fichier déplacé ou renommé est reconnu et garde sa fiche. Un morceau n'est retiré de la
/// bibliothèque (jamais du disque) que si son dossier surveillé est là, que le fichier a disparu
/// et qu'il n'en existe pas de copie de sécurité. `backup_dir` (les copies) n'est jamais analysé.
pub fn scan_folders(
    db: &Database,
    folders: &[String],
    cover_dir: &Path,
    backup_dir: Option<&Path>,
    force: bool,
    mut on_progress: impl FnMut(usize),
) -> DbResult<ScanReport> {
    let mut known = db.known_files()?;
    let mut report = ScanReport::default();
    let mut seen: HashSet<String> = HashSet::new();
    let mut found: Vec<FileSig> = Vec::new();
    let mut roots: Vec<&Path> = Vec::new();
    let mut vanished: Vec<&Path> = Vec::new();

    for folder in folders {
        let root = Path::new(folder);
        if !root.is_dir() {
            // Disque débranché, dossier renommé ou supprimé : rien n'est retiré. Si son parent
            // est encore là, ses fichiers peuvent être reconnus ailleurs.
            if root.parent().is_some_and(|p| p.is_dir()) {
                vanished.push(root);
            }
            report.errors.push(format!("Dossier introuvable (ses morceaux sont gardés) : {folder}"));
            continue;
        }
        roots.push(root);
        let inside_backup = |p: &Path| backup_dir.is_some_and(|b| p.starts_with(b));
        for entry in WalkDir::new(root).follow_links(false).into_iter().filter_entry(|e| !inside_backup(e.path())) {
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
            match entry.metadata() {
                Ok(m) => found.push((path_str, signature(&m))),
                Err(e) => report.errors.push(format!("{path_str} : {e}")),
            }
        }
    }

    // Morceaux ayant une copie de sécurité bien présente.
    let copied: HashSet<String> = match backup_dir {
        Some(dir) => db
            .copies()?
            .into_iter()
            .filter(|c| c.copy.as_ref().is_some_and(|rel| dir.join(rel).is_file()))
            .map(|c| c.path)
            .collect(),
        None => HashSet::new(),
    };
    let seen_lower: HashSet<String> = seen.iter().map(|p| p.to_lowercase()).collect();
    // Disparu : absent du parcours et du disque (ou renommé en changeant seulement la casse).
    let missing = |p: &str| {
        !seen.contains(p) && (!Path::new(p).exists() || seen_lower.contains(&p.to_lowercase()))
    };
    let under = |p: &str, list: &[&Path]| list.iter().any(|r| Path::new(p).starts_with(r));
    let gone: Vec<FileSig> = known
        .iter()
        .filter(|(p, _)| missing(p) && (under(p, &roots) || under(p, &vanished) || copied.contains(*p)))
        .map(|(p, sig)| (p.clone(), *sig))
        .collect();
    let new: Vec<FileSig> = found.iter().filter(|(p, _)| !known.contains_key(p)).cloned().collect();

    // Écritures groupées : bien plus rapide qu'une transaction par morceau.
    let _ = db.begin();
    let mut moved: HashSet<String> = HashSet::new();
    let mut reread: HashSet<String> = HashSet::new();
    for (old, new) in match_moved(&gone, &new) {
        db.move_track(&old, &new)?;
        if let Some(sig) = known.remove(&old) {
            known.insert(new.clone(), sig);
        }
        moved.insert(old);
        reread.insert(new);
        report.moved += 1;
    }

    let mut writes = 0usize;
    for (processed, (path_str, (size, mtime))) in found.iter().enumerate() {
        if (processed + 1).is_multiple_of(25) {
            on_progress(processed + 1);
        }
        // `force` : ré-analyse tout, même les fichiers inchangés (pochettes, tags).
        if !force && !reread.contains(path_str) && known.get(path_str) == Some(&(*size, *mtime)) {
            report.unchanged += 1;
            continue;
        }
        match read_metadata(Path::new(path_str), cover_dir) {
            Ok(mut t) => {
                t.file_size = *size as u64;
                t.modified_secs = *mtime;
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

    // Fichiers disparus sous un dossier présent (retrait de la bibliothèque uniquement).
    for (path, _) in &gone {
        if under(path, &roots) && !moved.contains(path) && !copied.contains(path) && db.delete_track(path).is_ok() {
            report.removed += 1;
        }
    }
    let _ = db.commit();
    on_progress(found.len());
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
            None,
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
            None,
            false,
            |_| {},
        )
        .unwrap();
        assert_eq!(report.errors.len(), 1);
    }

    /// Bibliothèque d'essai : un dossier temporaire avec de « faux » morceaux (un WAV minimal).
    struct Lib {
        dir: std::path::PathBuf,
        db: Database,
    }

    impl Lib {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("spodeeze-scan-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Lib { dir, db: Database::open_in_memory().unwrap() }
        }

        fn write(&self, rel: &str, samples: u32) {
            let path = self.dir.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, wav(samples)).unwrap();
        }

        fn folder(&self, rel: &str) -> String {
            self.dir.join(rel).to_string_lossy().into_owned()
        }

        fn scan(&self, folders: &[&str], backup: Option<&str>) -> ScanReport {
            let folders: Vec<String> = folders.iter().map(|f| self.folder(f)).collect();
            let backup = backup.map(|b| self.dir.join(b));
            scan_folders(&self.db, &folders, &self.dir, backup.as_deref(), false, |_| {}).unwrap()
        }

        /// Met en favori, en playlist, à l'historique, avec titre et pochette choisis.
        fn mark(&self) -> (i64, i64) {
            let id = self.db.tracks().unwrap()[0].id;
            self.db.set_favorite(id, true).unwrap();
            let list = self.db.create_playlist("P").unwrap();
            self.db.add_to_playlist(list, &[id]).unwrap();
            self.db.record_listen(id, 30).unwrap();
            self.db.edit_track(id, "Mon titre", "Moi", "Mon album", false).unwrap();
            self.db.set_track_cover(id, "choisie.png").unwrap();
            (id, list)
        }

        fn assert_kept(&self, (id, list): (i64, i64), rel: &str) {
            let tracks = self.db.tracks().unwrap();
            assert_eq!(tracks.len(), 1);
            let t = &tracks[0];
            assert_eq!(t.id, id);
            assert_eq!(Path::new(&t.path), self.dir.join(rel));
            assert!(t.favorite);
            assert_eq!(t.title, "Mon titre");
            assert_eq!(t.cover_path.as_deref(), Some("choisie.png"));
            assert_eq!(self.db.playlist_track_ids(list).unwrap(), vec![id]);
            assert_eq!(self.db.listen_totals(0).unwrap().0, 1);
        }
    }

    impl Drop for Lib {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn wav(samples: u32) -> Vec<u8> {
        let data = samples * 2;
        let mut v = b"RIFF".to_vec();
        v.extend((36 + data).to_le_bytes());
        v.extend(b"WAVEfmt ");
        v.extend(16u32.to_le_bytes());
        v.extend(1u16.to_le_bytes());
        v.extend(1u16.to_le_bytes());
        v.extend(8000u32.to_le_bytes());
        v.extend(16000u32.to_le_bytes());
        v.extend(2u16.to_le_bytes());
        v.extend(16u16.to_le_bytes());
        v.extend(b"data");
        v.extend(data.to_le_bytes());
        v.resize(v.len() + data as usize, 0);
        v
    }

    #[test]
    fn fichier_deplace_d_un_dossier_a_l_autre_dans_les_deux_ordres() {
        for (from, to) in [("a", "b"), ("b", "a")] {
            let lib = Lib::new(&format!("move-{from}"));
            lib.write(&format!("{from}/x.wav"), 100);
            std::fs::create_dir_all(lib.dir.join(to)).unwrap();
            lib.scan(&["a", "b"], None);
            let ids = lib.mark();
            std::fs::rename(lib.dir.join(from).join("x.wav"), lib.dir.join(to).join("x.wav")).unwrap();
            let r = lib.scan(&["a", "b"], None);
            assert_eq!((r.moved, r.removed), (1, 0));
            lib.assert_kept(ids, &format!("{to}/x.wav"));
        }
    }

    #[test]
    fn fichier_renomme_ou_casse_changee() {
        let lib = Lib::new("rename");
        lib.write("a/x.wav", 100);
        lib.scan(&["a"], None);
        let ids = lib.mark();
        std::fs::rename(lib.dir.join("a/x.wav"), lib.dir.join("a/autre nom.wav")).unwrap();
        lib.scan(&["a"], None);
        lib.assert_kept(ids, "a/autre nom.wav");
        std::fs::rename(lib.dir.join("a/autre nom.wav"), lib.dir.join("a/Autre Nom.wav")).unwrap();
        lib.scan(&["a"], None);
        lib.assert_kept(ids, "a/Autre Nom.wav");
    }

    #[test]
    fn dossier_surveille_renomme_puis_ajoute_de_nouveau() {
        let lib = Lib::new("root");
        lib.write("musique/x.wav", 100);
        lib.scan(&["musique"], None);
        let ids = lib.mark();
        std::fs::rename(lib.dir.join("musique"), lib.dir.join("zik")).unwrap();
        // Au démarrage suivant, le dossier est introuvable : rien n'est retiré.
        assert_eq!(lib.scan(&["musique"], None).removed, 0);
        assert_eq!(lib.db.tracks().unwrap().len(), 1);
        lib.scan(&["musique", "zik"], None);
        lib.assert_kept(ids, "zik/x.wav");
    }

    #[test]
    fn deux_candidats_identiques_on_ne_devine_pas() {
        let sig = |p: &str| (p.to_string(), (10, 5));
        assert!(match_moved(&[sig("a/x.wav")], &[sig("b/y.wav"), sig("c/z.wav")]).is_empty());
        // Deux « intro » dans deux albums déplacés : le dossier direct les départage.
        let mut pairs = match_moved(
            &[sig("old/A/intro.wav"), sig("old/B/intro.wav")],
            &[sig("new/B/intro.wav"), sig("new/A/intro.wav")],
        );
        pairs.sort();
        assert_eq!(pairs[0], ("old/A/intro.wav".to_string(), "new/A/intro.wav".to_string()));
        assert_eq!(pairs.len(), 2);
    }

    #[test]
    fn original_disparu_garde_s_il_a_une_copie_et_copies_jamais_listees() {
        let lib = Lib::new("copy");
        lib.write("a/x.wav", 100);
        lib.write("a/y.wav", 200);
        lib.write("a/sauvegarde/Musique/x.wav", 100);
        lib.scan(&["a"], Some("a/sauvegarde"));
        assert_eq!(lib.db.tracks().unwrap().len(), 2);
        let x = lib.db.copies().unwrap().into_iter().find(|c| c.path.ends_with("x.wav")).unwrap().id;
        lib.db.set_copy(x, "Musique/x.wav", 1, 1).unwrap();
        std::fs::remove_file(lib.dir.join("a/x.wav")).unwrap();
        std::fs::remove_file(lib.dir.join("a/y.wav")).unwrap();
        let r = lib.scan(&["a"], Some("a/sauvegarde"));
        assert_eq!((r.removed, r.moved), (1, 0)); // y (sans copie) part, x reste
        assert_eq!(lib.db.tracks().unwrap()[0].id, x);
    }
}
