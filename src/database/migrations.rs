//! Migrations SQLite. La version courante est stockée dans `PRAGMA user_version`.
//! Pour faire évoluer le schéma : AJOUTER une entrée à la fin de `MIGRATIONS`, ne jamais
//! modifier une entrée existante.

use rusqlite::Connection;

pub const MIGRATIONS: &[&str] = &[
    // v1 : schéma initial
    "
    CREATE TABLE artists (
        id   INTEGER PRIMARY KEY,
        name TEXT NOT NULL UNIQUE
    );
    CREATE TABLE albums (
        id         INTEGER PRIMARY KEY,
        title      TEXT NOT NULL,
        artist_id  INTEGER NOT NULL REFERENCES artists(id),
        year       INTEGER,
        cover_path TEXT,
        UNIQUE (title, artist_id)
    );
    CREATE TABLE tracks (
        id            INTEGER PRIMARY KEY,
        path          TEXT NOT NULL UNIQUE,
        title         TEXT NOT NULL,
        artist_id     INTEGER NOT NULL REFERENCES artists(id),
        album_id      INTEGER NOT NULL REFERENCES albums(id),
        genre         TEXT NOT NULL DEFAULT '',
        track_no      INTEGER,
        duration_secs INTEGER NOT NULL DEFAULT 0,
        file_size     INTEGER NOT NULL DEFAULT 0,
        modified_secs INTEGER NOT NULL DEFAULT 0,
        added_at      INTEGER NOT NULL
    );
    CREATE TABLE watched_folders (
        id   INTEGER PRIMARY KEY,
        path TEXT NOT NULL UNIQUE
    );
    CREATE TABLE playlists (
        id         INTEGER PRIMARY KEY,
        name       TEXT NOT NULL,
        created_at INTEGER NOT NULL
    );
    CREATE TABLE playlist_tracks (
        playlist_id INTEGER NOT NULL REFERENCES playlists(id) ON DELETE CASCADE,
        track_id    INTEGER NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
        position    INTEGER NOT NULL,
        PRIMARY KEY (playlist_id, position)
    );
    CREATE TABLE listening_history (
        id               INTEGER PRIMARY KEY,
        track_id         INTEGER NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
        played_at        INTEGER NOT NULL,
        seconds_listened INTEGER NOT NULL DEFAULT 0
    );
    CREATE TABLE settings (
        key   TEXT PRIMARY KEY,
        value TEXT NOT NULL
    );
    CREATE INDEX idx_tracks_artist ON tracks(artist_id);
    CREATE INDEX idx_tracks_album  ON tracks(album_id);
    CREATE INDEX idx_history_track ON listening_history(track_id);
    ",
    // v2 : morceaux favoris
    "ALTER TABLE tracks ADD COLUMN favorite INTEGER NOT NULL DEFAULT 0;",
    // v3 : informations (titre, artiste, album) modifiées à la main : jamais écrasées par un scan
    "ALTER TABLE tracks ADD COLUMN edited INTEGER NOT NULL DEFAULT 0;",
    // v4 : pochette propre à chaque morceau (celle du fichier, ou celle choisie à la main)
    "ALTER TABLE tracks ADD COLUMN cover_path TEXT;
     ALTER TABLE tracks ADD COLUMN cover_edited INTEGER NOT NULL DEFAULT 0;
     -- Les morceaux déjà connus gardent la pochette qu'ils affichent aujourd'hui (celle de leur album).
     UPDATE tracks SET cover_path = (SELECT cover_path FROM albums WHERE albums.id = tracks.album_id),
                       cover_edited = 1;",
    // v5 : copie de sécurité de chaque morceau (chemin relatif au dossier de sauvegarde) et état
    // du fichier d'origine au moment de la copie
    "ALTER TABLE tracks ADD COLUMN copy_path TEXT;
     ALTER TABLE tracks ADD COLUMN copy_size INTEGER;
     ALTER TABLE tracks ADD COLUMN copy_mtime INTEGER;",
];

/// Applique les migrations manquantes, chacune dans sa transaction.
pub fn migrate(conn: &mut Connection) -> rusqlite::Result<()> {
    let current: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    for (i, sql) in MIGRATIONS.iter().enumerate().skip(current as usize) {
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        tx.execute_batch(&format!("PRAGMA user_version = {}", i + 1))?;
        tx.commit()?;
    }
    Ok(())
}
