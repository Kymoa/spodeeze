//! Emplacement des données de l'application (base SQLite, cache de pochettes) et remise en place
//! d'une base restaurée.

use crate::database::Database;
use std::path::{Path, PathBuf};

/// Nom du fichier déposé par « Restaurer une sauvegarde » : appliqué au prochain démarrage.
pub const PENDING_RESTORE: &str = "spodeeze.db.restauration";

/// Copie un fichier en passant par un temporaire : la destination n'est jamais à moitié écrite.
pub fn copy_atomic(src: &Path, dest: &Path) -> std::io::Result<()> {
    let tmp = temp_path(dest);
    std::fs::copy(src, &tmp)
        .and_then(|_| std::fs::rename(&tmp, dest))
        .inspect_err(|_| {
            let _ = std::fs::remove_file(&tmp);
        })
}

/// Fichier temporaire voisin de `dest`, propre à ce processus.
pub fn temp_path(dest: &Path) -> PathBuf {
    suffixed(dest, &format!(".{}.tmp", std::process::id()))
}

/// `chemin` + suffixe (`a.db` + `-wal` = `a.db-wal`).
pub fn suffixed(path: &Path, suffix: &str) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(suffix);
    PathBuf::from(s)
}

/// Copie dans `dest` les fichiers de `src` qui n'y sont pas. Les noms des pochettes dépendent de
/// leur contenu : un fichier déjà présent (et complet) n'a pas besoin d'être recopié.
pub fn copy_missing_files(src: &Path, dest: &Path) -> std::io::Result<()> {
    if !src.is_dir() {
        return Ok(());
    }
    std::fs::create_dir_all(dest)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let meta = entry.metadata()?;
        if !meta.is_file() || entry.path().extension().is_some_and(|e| e == "tmp") {
            continue;
        }
        let target = dest.join(entry.file_name());
        if std::fs::metadata(&target).map(|m| m.len() != meta.len()).unwrap_or(true) {
            copy_atomic(&entry.path(), &target)?;
        }
    }
    Ok(())
}

/// Met `source` à la place de la base de `data_dir`. La base est d'abord préparée sur une copie
/// (schéma à jour, chemins des pochettes, mods désactivés) ; l'ancienne base est ensuite mise de
/// côté avec ses fichiers `-wal`/`-shm`, jamais effacée. Au moindre échec, rien ne change.
pub fn install_database(source: &Path, data_dir: &Path) -> Result<(), String> {
    let db = data_dir.join("spodeeze.db");
    let prepared = data_dir.join("spodeeze.db.en-preparation");
    let covers = data_dir.join("covers");
    let result = (|| {
        std::fs::create_dir_all(data_dir).map_err(|e| e.to_string())?;
        std::fs::copy(source, &prepared).map_err(|e| format!("Copie impossible : {e}"))?;
        {
            let copy = Database::open(&prepared).map_err(|e| format!("Sauvegarde illisible : {e}"))?;
            copy.prepare_restored(&covers).map_err(|e| format!("Sauvegarde illisible : {e}"))?;
        }
        if let Some(dir) = source.parent() {
            copy_missing_files(&dir.join("covers"), &covers)
                .map_err(|e| format!("Copie des pochettes impossible : {e}"))?;
        }
        swap_database(&prepared, &db)
    })();
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(suffixed(&prepared, suffix));
    }
    result
}

/// Renomme l'ancienne base (`X`, `X-wal`, `X-shm` ensemble) puis installe la nouvelle.
fn swap_database(new: &Path, db: &Path) -> Result<(), String> {
    const SUFFIXES: [&str; 3] = ["", "-wal", "-shm"];
    // Premier nom libre : une ancienne mise de côté n'est jamais remplacée.
    let aside = (1..)
        .map(|n| {
            let number = if n == 1 { String::new() } else { format!("-{n}") };
            suffixed(db, &format!(".avant-restauration{number}"))
        })
        .find(|p| SUFFIXES.iter().all(|s| !suffixed(p, s).exists()))
        .expect("suite infinie");
    let mut moved: Vec<&str> = Vec::new();
    let roll_back = |moved: &[&str]| {
        for s in moved {
            let _ = std::fs::rename(suffixed(&aside, s), suffixed(db, s));
        }
    };
    for s in SUFFIXES {
        let from = suffixed(db, s);
        if !from.exists() {
            continue;
        }
        if let Err(e) = std::fs::rename(&from, suffixed(&aside, s)) {
            roll_back(&moved);
            return Err(format!("La base actuelle est occupée (Spodeeze déjà ouvert ?) : {e}"));
        }
        moved.push(s);
    }
    std::fs::rename(new, db).map_err(|e| {
        roll_back(&moved);
        format!("Mise en place impossible : {e}")
    })
}

/// Applique une restauration en attente (voir `install_database`). `Ok(false)` : rien en attente.
/// En cas d'échec le fichier en attente est gardé et la base actuelle reste en place.
pub fn apply_pending_restore(dir: &Path) -> Result<bool, String> {
    let pending = dir.join(PENDING_RESTORE);
    if !pending.is_file() {
        return Ok(false);
    }
    if !Database::is_valid_backup(&pending) {
        return Err("Restauration ignorée : le fichier n'est pas une sauvegarde Spodeeze.".into());
    }
    install_database(&pending, dir).map_err(|e| format!("Restauration impossible : {e}"))?;
    let _ = std::fs::remove_file(&pending);
    Ok(true)
}

/// Dossier de données : `%APPDATA%\Spodeeze` sous Windows (repli sur XDG/HOME ailleurs).
/// Le dossier est créé s'il n'existe pas.
pub fn data_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("XDG_DATA_HOME").map(PathBuf::from))
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .unwrap_or_else(|| PathBuf::from("."));
    let dir = base.join("Spodeeze");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::ScannedTrack;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("spodeeze-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn track(path: &str, cover: Option<String>) -> ScannedTrack {
        ScannedTrack {
            path: path.into(),
            title: path.into(),
            artist: "A".into(),
            album: path.into(),
            genre: String::new(),
            year: None,
            track_no: None,
            duration_secs: 10,
            file_size: 1,
            modified_secs: 1,
            cover_path: cover,
        }
    }

    #[test]
    fn restauration_reecrit_les_pochettes_et_desactive_les_mods() {
        let d = temp("restore-covers");
        let (old, data) = (d.join("ancien"), d.join("nouveau"));
        std::fs::create_dir_all(old.join("covers")).unwrap();
        std::fs::write(old.join("covers").join("abc.png"), b"png").unwrap();
        std::fs::write(old.join("covers").join("abc_l.jpg"), b"jpg").unwrap();
        let cover = old.join("covers").join("abc.png").to_string_lossy().into_owned();
        let source = old.join("spodeeze.db");
        {
            let db = Database::open(&source).unwrap();
            db.upsert_track(&track("a", Some(cover))).unwrap();
            db.upsert_track(&track("b", None)).unwrap();
            db.upsert_track(&track("c", Some(String::new()))).unwrap();
            db.set_setting("mod_enabled:x.spmod", "1").unwrap();
            db.set_setting("palette", "2").unwrap();
        }
        install_database(&source, &data).unwrap();
        let db = Database::open(&data.join("spodeeze.db")).unwrap();
        let covers = |p: &str| db.tracks().unwrap().into_iter().find(|t| t.path == p).unwrap().cover_path;
        let expected = data.join("covers").join("abc.png").to_string_lossy().into_owned();
        assert_eq!(covers("a"), Some(expected));
        assert_eq!(covers("b"), None);
        assert_eq!(covers("c"), Some(String::new())); // « sans pochette » reste sans pochette
        assert!(data.join("covers").join("abc_l.jpg").is_file());
        assert_eq!(db.get_setting("mod_enabled:x.spmod").unwrap(), None);
        assert_eq!(db.get_setting("palette").unwrap().as_deref(), Some("2"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn restauration_en_attente_garde_l_ancienne_base_avec_son_journal() {
        let d = temp("restore-wal");
        let source = d.join("source.db");
        Database::open(&source).unwrap().set_setting("qui", "nouvelle").unwrap();
        // Une ancienne base telle qu'un arrêt brutal la laisse : des données encore dans le -wal.
        let live = d.join("vivante.db");
        let db = Database::open(&live).unwrap();
        db.set_setting("qui", "ancienne").unwrap();
        for s in ["", "-wal"] {
            std::fs::copy(suffixed(&live, s), suffixed(&d.join("spodeeze.db"), s)).unwrap();
        }
        drop(db);
        std::fs::copy(&source, d.join(PENDING_RESTORE)).unwrap();

        assert_eq!(apply_pending_restore(&d), Ok(true));
        assert!(!d.join(PENDING_RESTORE).exists());
        let who = |p: PathBuf| Database::open(&p).unwrap().get_setting("qui").unwrap();
        assert_eq!(who(d.join("spodeeze.db")).as_deref(), Some("nouvelle"));
        assert_eq!(who(d.join("spodeeze.db.avant-restauration")).as_deref(), Some("ancienne"));

        // Une deuxième restauration ne remplace pas la première mise de côté.
        std::fs::copy(&source, d.join(PENDING_RESTORE)).unwrap();
        assert_eq!(apply_pending_restore(&d), Ok(true));
        assert_eq!(who(d.join("spodeeze.db.avant-restauration")).as_deref(), Some("ancienne"));
        assert!(d.join("spodeeze.db.avant-restauration-2").is_file());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[cfg(windows)]
    #[test]
    fn restauration_impossible_ne_change_rien() {
        let d = temp("restore-busy");
        let source = d.join("source.db");
        Database::open(&source).unwrap().set_setting("qui", "nouvelle").unwrap();
        let db = Database::open(&d.join("spodeeze.db")).unwrap(); // base occupée
        db.set_setting("qui", "ancienne").unwrap();
        std::fs::copy(&source, d.join(PENDING_RESTORE)).unwrap();
        assert!(apply_pending_restore(&d).is_err());
        assert!(d.join(PENDING_RESTORE).is_file());
        assert!(!d.join("spodeeze.db.avant-restauration").exists());
        assert_eq!(db.get_setting("qui").unwrap().as_deref(), Some("ancienne"));
        // Un fichier qui n'est pas une sauvegarde est refusé.
        std::fs::write(d.join(PENDING_RESTORE), b"nimporte quoi").unwrap();
        assert!(apply_pending_restore(&d).is_err());
        drop(db);
        let _ = std::fs::remove_dir_all(&d);
    }
}
