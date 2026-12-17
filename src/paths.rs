//! Emplacement des données de l'application (base SQLite, cache de pochettes).

use std::path::PathBuf;

/// Nom du fichier déposé par « Restaurer une sauvegarde » : appliqué au prochain démarrage.
pub const PENDING_RESTORE: &str = "spodeeze.db.restauration";

/// Applique une restauration en attente : l'ancienne base est gardée sous `spodeeze.db.avant-restauration`.
pub fn apply_pending_restore(dir: &std::path::Path) {
    let pending = dir.join(PENDING_RESTORE);
    if !pending.is_file() {
        return;
    }
    let db = dir.join("spodeeze.db");
    let _ = std::fs::remove_file(dir.join("spodeeze.db-wal"));
    let _ = std::fs::remove_file(dir.join("spodeeze.db-shm"));
    if db.exists() {
        let _ = std::fs::rename(&db, dir.join("spodeeze.db.avant-restauration"));
    }
    if std::fs::rename(&pending, &db).is_err() {
        let _ = std::fs::copy(&pending, &db).and_then(|_| std::fs::remove_file(&pending));
    }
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
