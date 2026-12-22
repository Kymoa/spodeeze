//! Accès à la base SQLite. Seuls les chemins des fichiers sont stockés, jamais les fichiers.
//! Une `Database` n'est pas partageable entre threads : chaque thread ouvre la sienne.

pub mod migrations;

use crate::models::{PlaylistInfo, RecentListen, ScannedTrack, StatEntry, Track};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::HashMap;
use std::path::Path;

pub type DbResult<T> = rusqlite::Result<T>;

/// Réglage posé quand l'utilisateur retire lui-même son dernier dossier.
pub const EMPTIED_BY_USER: &str = "emptied_by_user";

/// Un morceau et sa copie de sécurité.
pub struct TrackCopy {
    pub id: i64,
    pub path: String,
    pub copy: Option<String>,
    pub size: Option<i64>,
    pub mtime: Option<i64>,
}

pub struct Database {
    conn: Connection,
}

impl Database {
    pub fn open(path: &Path) -> DbResult<Self> {
        Self::init(Connection::open(path)?)
    }

    pub fn open_in_memory() -> DbResult<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(mut conn: Connection) -> DbResult<Self> {
        conn.execute_batch(
            "PRAGMA foreign_keys = ON; PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;",
        )?;
        migrations::migrate(&mut conn)?;
        Ok(Self { conn })
    }

    // ---- Accueil ---------------------------------------------------------------------------

    /// Identifiants des morceaux les plus écoutés.
    pub fn top_track_ids(&self, limit: usize) -> DbResult<Vec<i64>> {
        let mut stmt = self.conn.prepare(
            "SELECT track_id FROM listening_history GROUP BY track_id
             ORDER BY COUNT(*) DESC, SUM(seconds_listened) DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map([limit as i64], |r| r.get::<_, i64>(0))?;
        rows.collect()
    }

    /// Identifiants de tous les morceaux déjà écoutés au moins une fois.
    pub fn played_track_ids(&self) -> DbResult<std::collections::HashSet<i64>> {
        let mut stmt = self.conn.prepare("SELECT DISTINCT track_id FROM listening_history")?;
        let rows = stmt.query_map([], |r| r.get::<_, i64>(0))?;
        rows.collect()
    }

    pub fn last_listened_track_id(&self) -> DbResult<Option<i64>> {
        self.conn
            .query_row(
                "SELECT track_id FROM listening_history ORDER BY played_at DESC, id DESC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .optional()
    }

    /// Heure locale (0-23), pour le message d'accueil.
    pub fn local_hour(&self) -> DbResult<i64> {
        self.conn.query_row(
            "SELECT CAST(strftime('%H', 'now', 'localtime') AS INTEGER)",
            [],
            |r| r.get(0),
        )
    }

    /// Modifie titre / artiste / album d'un morceau (ou de tout son album). Seule la base de
    /// Spodeeze est modifiée : les fichiers musicaux ne sont jamais touchés, et un nouveau scan
    /// ne remplace pas ces informations.
    pub fn edit_track(
        &self,
        id: i64,
        title: &str,
        artist: &str,
        album: &str,
        whole_album: bool,
    ) -> DbResult<()> {
        let (old_artist, old_album): (i64, i64) = self.conn.query_row(
            "SELECT artist_id, album_id FROM tracks WHERE id = ?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let new_artist = self.artist_id(artist)?;
        // Album cible : même titre sous le nouvel artiste ; année et pochette recopiées.
        self.conn.execute(
            "INSERT OR IGNORE INTO albums(title, artist_id, year, cover_path)
             SELECT ?1, ?2, year, cover_path FROM albums WHERE id = ?3",
            params![album, new_artist, old_album],
        )?;
        let new_album: i64 = self.conn.query_row(
            "SELECT id FROM albums WHERE title = ?1 AND artist_id = ?2",
            params![album, new_artist],
            |r| r.get(0),
        )?;
        let tx = self.conn.unchecked_transaction()?;
        if whole_album {
            tx.execute(
                "UPDATE tracks SET artist_id = ?1, album_id = ?2, edited = 1
                 WHERE album_id = ?3 AND artist_id = ?4",
                params![new_artist, new_album, old_album, old_artist],
            )?;
        } else {
            tx.execute(
                "UPDATE tracks SET artist_id = ?1, album_id = ?2, edited = 1 WHERE id = ?3",
                params![new_artist, new_album, id],
            )?;
        }
        tx.execute("UPDATE tracks SET title = ?1, edited = 1 WHERE id = ?2", params![title, id])?;
        tx.commit()
    }

    /// Pochette choisie pour un album affiché : appliquée à ses morceaux, un par un. L'écran sépare
    /// les albums par artiste alors que la base peut en réunir plusieurs : on vise donc les morceaux.
    pub fn set_covers(&self, ids: &[i64], cover: &str) -> DbResult<()> {
        let tx = self.conn.unchecked_transaction()?;
        for id in ids {
            tx.execute("UPDATE tracks SET cover_path = ?1, cover_edited = 1 WHERE id = ?2", params![cover, id])?;
        }
        tx.commit()
    }

    /// Remplace la pochette d'un seul morceau : les autres morceaux du même album ne changent pas.
    pub fn set_track_cover(&self, id: i64, cover: &str) -> DbResult<()> {
        self.conn.execute("UPDATE tracks SET cover_path = ?1, cover_edited = 1 WHERE id = ?2", params![cover, id])?;
        Ok(())
    }

    // ---- Favoris --------------------------------------------------------------------------

    pub fn set_favorite(&self, track_id: i64, favorite: bool) -> DbResult<()> {
        self.conn.execute(
            "UPDATE tracks SET favorite = ?1 WHERE id = ?2",
            params![favorite as i64, track_id],
        )?;
        Ok(())
    }

    // ---- Transactions manuelles (scan : des milliers d'écritures par lots) ----------------

    pub fn begin(&self) -> DbResult<()> {
        self.conn.execute_batch("BEGIN")
    }

    pub fn commit(&self) -> DbResult<()> {
        self.conn.execute_batch("COMMIT")
    }

    // ---- Dossiers surveillés ----------------------------------------------------------

    pub fn add_folder(&self, path: &str) -> DbResult<()> {
        self.conn
            .execute("INSERT OR IGNORE INTO watched_folders(path) VALUES (?1)", [path])?;
        self.conn.execute("DELETE FROM settings WHERE key = ?1", [EMPTIED_BY_USER])?;
        Ok(())
    }

    pub fn folders(&self) -> DbResult<Vec<String>> {
        let mut stmt = self.conn.prepare("SELECT path FROM watched_folders ORDER BY path")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        rows.collect()
    }

    /// Morceaux que seul ce dossier surveillé couvre : ceux qu'un autre dossier surveillé (parent
    /// ou imbriqué) contient aussi n'en font pas partie.
    pub fn tracks_only_in_folder(&self, path: &str) -> DbResult<Vec<i64>> {
        let prefix = |folder: &str| {
            format!("{}{}", folder.trim_end_matches(['\\', '/']), std::path::MAIN_SEPARATOR)
        };
        let removed = prefix(path);
        let kept: Vec<String> =
            self.folders()?.iter().filter(|f| f.as_str() != path).map(|f| prefix(f)).collect();
        let mut stmt = self
            .conn
            .prepare("SELECT id, path FROM tracks WHERE substr(path, 1, length(?1)) = ?1")?;
        let rows: Vec<(i64, String)> = stmt
            .query_map([removed], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<DbResult<_>>()?;
        Ok(rows
            .into_iter()
            .filter(|(_, p)| !kept.iter().any(|k| p.starts_with(k.as_str())))
            .map(|(id, _)| id)
            .collect())
    }

    /// Retire un dossier surveillé et les morceaux que lui seul couvre DE LA BIBLIOTHÈQUE.
    /// Les fichiers (les originaux comme les copies de sécurité) ne sont jamais touchés.
    pub fn remove_folder(&self, path: &str) -> DbResult<()> {
        let ids = self.tracks_only_in_folder(path)?;
        let tx = self.conn.unchecked_transaction()?;
        tx.execute("DELETE FROM watched_folders WHERE path = ?1", [path])?;
        for id in ids {
            tx.execute("DELETE FROM tracks WHERE id = ?1", [id])?;
        }
        tx.commit()?;
        // Bibliothèque vidée volontairement : ne pas proposer de restauration au prochain démarrage.
        if self.track_count()? == 0 {
            self.set_setting(EMPTIED_BY_USER, "1")?;
        }
        Ok(())
    }

    // ---- Copies de sécurité --------------------------------------------------------------

    pub fn track_count(&self) -> DbResult<i64> {
        self.conn.query_row("SELECT COUNT(*) FROM tracks", [], |r| r.get(0))
    }

    /// Nombre de modifications faites par cette connexion depuis son ouverture.
    pub fn change_count(&self) -> DbResult<i64> {
        self.conn.query_row("SELECT total_changes()", [], |r| r.get(0))
    }

    pub fn copies(&self) -> DbResult<Vec<TrackCopy>> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, path, copy_path, copy_size, copy_mtime FROM tracks ORDER BY id")?;
        let rows = stmt.query_map([], |r| {
            Ok(TrackCopy { id: r.get(0)?, path: r.get(1)?, copy: r.get(2)?, size: r.get(3)?, mtime: r.get(4)? })
        })?;
        rows.collect()
    }

    pub fn set_copy(&self, id: i64, copy: &str, size: i64, mtime: i64) -> DbResult<()> {
        self.conn.execute(
            "UPDATE tracks SET copy_path = ?1, copy_size = ?2, copy_mtime = ?3 WHERE id = ?4",
            params![copy, size, mtime, id],
        )?;
        Ok(())
    }

    /// Copie de sécurité d'un morceau (chemin relatif au dossier de sauvegarde).
    pub fn copy_of(&self, id: i64) -> DbResult<Option<String>> {
        self.conn
            .query_row("SELECT copy_path FROM tracks WHERE id = ?1", [id], |r| r.get(0))
            .optional()
            .map(Option::flatten)
    }

    /// Le fichier d'un morceau a été déplacé ou renommé : même ligne, donc favori, playlists,
    /// historique, titre corrigé et pochette sont conservés.
    pub fn move_track(&self, old: &str, new: &str) -> DbResult<()> {
        self.conn.execute("UPDATE tracks SET path = ?1 WHERE path = ?2", params![new, old])?;
        Ok(())
    }

    // ---- Morceaux ------------------------------------------------------------------------

    /// Empreinte (taille, date de modification) des fichiers connus : permet de ne pas
    /// ré-analyser ce qui n'a pas changé.
    pub fn known_files(&self) -> DbResult<HashMap<String, (i64, i64)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT path, file_size, modified_secs FROM tracks")?;
        let rows = stmt.query_map([], |r| {
            Ok((r.get::<_, String>(0)?, (r.get::<_, i64>(1)?, r.get::<_, i64>(2)?)))
        })?;
        rows.collect()
    }

    fn artist_id(&self, name: &str) -> DbResult<i64> {
        self.conn
            .execute("INSERT OR IGNORE INTO artists(name) VALUES (?1)", [name])?;
        self.conn
            .query_row("SELECT id FROM artists WHERE name = ?1", [name], |r| r.get(0))
    }

    fn album_id(&self, title: &str, artist_id: i64, year: Option<u32>) -> DbResult<i64> {
        self.conn.execute(
            "INSERT OR IGNORE INTO albums(title, artist_id, year) VALUES (?1, ?2, ?3)",
            params![title, artist_id, year],
        )?;
        self.conn.query_row(
            "SELECT id FROM albums WHERE title = ?1 AND artist_id = ?2",
            params![title, artist_id],
            |r| r.get(0),
        )
    }

    /// Album du même titre déjà présent dans le même dossier, quel que soit l'artiste :
    /// des morceaux rangés ensemble sous « opening » forment un seul album, pas un par artiste.
    /// (« Album inconnu » reste séparé par artiste : ce n'est pas un vrai titre.)
    fn album_in_same_folder(&self, title: &str, path: &str) -> DbResult<Option<i64>> {
        if title == "Album inconnu" {
            return Ok(None);
        }
        let Some(dir) = std::path::Path::new(path).parent() else { return Ok(None) };
        let prefix = format!("{}{}", dir.to_string_lossy().trim_end_matches(['\\', '/']), std::path::MAIN_SEPARATOR);
        self.conn
            .query_row(
                "SELECT al.id FROM albums al JOIN tracks t ON t.album_id = al.id
                 WHERE al.title = ?1 AND substr(t.path, 1, length(?2)) = ?2
                   AND instr(substr(t.path, length(?2) + 1), '\\') = 0
                   AND instr(substr(t.path, length(?2) + 1), '/') = 0
                 ORDER BY al.id LIMIT 1",
                params![title, prefix],
                |r| r.get(0),
            )
            .optional()
    }

    /// Insère ou met à jour un morceau (clé : son chemin). Idempotent.
    pub fn upsert_track(&self, t: &ScannedTrack) -> DbResult<()> {
        let artist_id = self.artist_id(&t.artist)?;
        let album_id = match self.album_in_same_folder(&t.album, &t.path)? {
            Some(id) => id,
            None => self.album_id(&t.album, artist_id, t.year)?,
        };
        if let Some(cover) = &t.cover_path {
            self.conn.execute(
                "UPDATE albums SET cover_path = ?1 WHERE id = ?2 AND cover_path IS NULL",
                params![cover, album_id],
            )?;
        }
        // Fichier modifié : son volume d'égalisation est à remesurer.
        self.conn.execute(
            "DELETE FROM settings WHERE key = (SELECT 'gain:' || id FROM tracks
                 WHERE path = ?1 AND (file_size <> ?2 OR modified_secs <> ?3))",
            params![t.path, t.file_size as i64, t.modified_secs],
        )?;
        self.conn.execute(
            "INSERT INTO tracks(path, title, artist_id, album_id, genre, track_no,
                                duration_secs, file_size, modified_secs, added_at, cover_path)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, strftime('%s','now'), ?10)
             ON CONFLICT(path) DO UPDATE SET
                title = CASE WHEN tracks.edited = 1 THEN tracks.title ELSE excluded.title END,
                artist_id = CASE WHEN tracks.edited = 1 THEN tracks.artist_id ELSE excluded.artist_id END,
                album_id = CASE WHEN tracks.edited = 1 THEN tracks.album_id ELSE excluded.album_id END,
                genre = excluded.genre,
                cover_path = CASE WHEN tracks.cover_edited = 1 THEN tracks.cover_path ELSE excluded.cover_path END,
                track_no = excluded.track_no, duration_secs = excluded.duration_secs,
                file_size = excluded.file_size, modified_secs = excluded.modified_secs",
            params![
                t.path,
                t.title,
                artist_id,
                album_id,
                t.genre,
                t.track_no,
                t.duration_secs,
                t.file_size as i64,
                t.modified_secs,
                t.cover_path
            ],
        )?;
        Ok(())
    }

    /// Retire un morceau de la bibliothèque (jamais le fichier).
    pub fn delete_track(&self, path: &str) -> DbResult<()> {
        self.conn.execute("DELETE FROM tracks WHERE path = ?1", [path])?;
        Ok(())
    }

    // ---- Réglages -------------------------------------------------------------------------

    pub fn get_setting(&self, key: &str) -> DbResult<Option<String>> {
        self.conn
            .query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| r.get(0))
            .optional()
    }

    pub fn set_setting(&self, key: &str, value: &str) -> DbResult<()> {
        self.conn.execute(
            "INSERT INTO settings(key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    // ---- Playlists ------------------------------------------------------------------------

    pub fn create_playlist(&self, name: &str) -> DbResult<i64> {
        self.conn.execute(
            "INSERT INTO playlists(name, created_at) VALUES (?1, strftime('%s','now'))",
            [name],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn rename_playlist(&self, id: i64, name: &str) -> DbResult<()> {
        self.conn
            .execute("UPDATE playlists SET name = ?1 WHERE id = ?2", params![name, id])?;
        Ok(())
    }

    /// Supprime la playlist (pas les morceaux ni les fichiers).
    pub fn delete_playlist(&self, id: i64) -> DbResult<()> {
        self.conn.execute("DELETE FROM playlists WHERE id = ?1", [id])?;
        Ok(())
    }

    pub fn playlists(&self) -> DbResult<Vec<PlaylistInfo>> {
        let mut stmt = self.conn.prepare(
            "SELECT p.id, p.name,
                    (SELECT COUNT(*) FROM playlist_tracks WHERE playlist_id = p.id)
             FROM playlists p ORDER BY p.name COLLATE NOCASE",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(PlaylistInfo {
                id: r.get(0)?,
                name: r.get(1)?,
                track_count: r.get::<_, i64>(2)? as usize,
            })
        })?;
        rows.collect()
    }

    /// Identifiants des morceaux d'une playlist, dans l'ordre.
    pub fn playlist_track_ids(&self, id: i64) -> DbResult<Vec<i64>> {
        let mut stmt = self.conn.prepare(
            "SELECT track_id FROM playlist_tracks WHERE playlist_id = ?1 ORDER BY position",
        )?;
        let rows = stmt.query_map([id], |r| r.get::<_, i64>(0))?;
        rows.collect()
    }

    /// Réécrit toute la playlist (transaction) : simple et sans conflit de positions.
    fn rewrite_playlist(&self, id: i64, ids: &[i64]) -> DbResult<()> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute("DELETE FROM playlist_tracks WHERE playlist_id = ?1", [id])?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO playlist_tracks(playlist_id, track_id, position) VALUES (?1, ?2, ?3)",
            )?;
            for (pos, track_id) in ids.iter().enumerate() {
                stmt.execute(params![id, track_id, pos as i64])?;
            }
        }
        tx.commit()
    }

    /// Ajoute des morceaux à la fin (un même morceau peut apparaître plusieurs fois).
    pub fn add_to_playlist(&self, id: i64, track_ids: &[i64]) -> DbResult<()> {
        let mut ids = self.playlist_track_ids(id)?;
        ids.extend_from_slice(track_ids);
        self.rewrite_playlist(id, &ids)
    }

    /// Retire l'entrée à la position `index` (le morceau reste dans la bibliothèque).
    pub fn remove_from_playlist(&self, id: i64, index: usize) -> DbResult<()> {
        let mut ids = self.playlist_track_ids(id)?;
        if index < ids.len() {
            ids.remove(index);
            self.rewrite_playlist(id, &ids)?;
        }
        Ok(())
    }

    pub fn move_in_playlist(&self, id: i64, from: usize, to: usize) -> DbResult<()> {
        let mut ids = self.playlist_track_ids(id)?;
        if crate::playlists::move_item(&mut ids, from, to) {
            self.rewrite_playlist(id, &ids)?;
        }
        Ok(())
    }

    // ---- Statistiques d'écoute ------------------------------------------------------------

    /// Enregistre une écoute ; renvoie son identifiant pour pouvoir mettre à jour la durée.
    pub fn record_listen(&self, track_id: i64, seconds: i64) -> DbResult<i64> {
        self.conn.execute(
            "INSERT INTO listening_history(track_id, played_at, seconds_listened)
             VALUES (?1, strftime('%s','now'), ?2)",
            params![track_id, seconds],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    /// Copie cohérente de toute la base (bibliothèque, playlists, favoris, statistiques, réglages)
    /// dans un fichier. La copie est écrite à côté puis renommée : un échec ne détruit jamais
    /// le fichier de destination déjà présent.
    pub fn backup_to(&self, dest: &Path) -> Result<(), String> {
        let tmp = crate::paths::temp_path(dest);
        let _ = std::fs::remove_file(&tmp); // reste éventuel d'un essai précédent
        let sql = tmp.to_string_lossy().replace('\'', "''");
        self.conn
            .execute_batch(&format!("VACUUM INTO '{sql}'"))
            .map_err(|e| e.to_string())
            .and_then(|()| std::fs::rename(&tmp, dest).map_err(|e| e.to_string()))
            .inspect_err(|_| {
                let _ = std::fs::remove_file(&tmp);
            })
    }

    /// Adapte une base qu'on vient de restaurer : les pochettes sont désormais dans `cover_dir`
    /// et aucun mod n'est réactivé tout seul.
    pub fn prepare_restored(&self, cover_dir: &Path) -> DbResult<()> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute("DELETE FROM settings WHERE substr(key, 1, 12) = 'mod_enabled:'", [])?;
        tx.execute("DELETE FROM settings WHERE substr(key, 1, 12) = 'mod_exec_ok:'", [])?;
        for table in ["tracks", "albums"] {
            let rows: Vec<(i64, String)> = tx
                .prepare(&format!("SELECT id, cover_path FROM {table} WHERE cover_path <> ''"))?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<DbResult<_>>()?;
            for (id, old) in rows {
                let Some(name) = old.rsplit(['\\', '/']).next() else { continue };
                let new = cover_dir.join(name).to_string_lossy().into_owned();
                tx.execute(
                    &format!("UPDATE {table} SET cover_path = ?1 WHERE id = ?2"),
                    params![new, id],
                )?;
            }
        }
        tx.commit()?;
        // Un seul fichier : rien ne doit rester dans un journal à côté de la copie.
        self.conn.execute_batch("PRAGMA journal_mode = DELETE")
    }

    /// Vérifie qu'un fichier est bien une sauvegarde de Spodeeze (base SQLite avec nos tables).
    pub fn is_valid_backup(path: &Path) -> bool {
        let Ok(conn) = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY) else {
            return false;
        };
        ["tracks", "settings", "listening_history"].iter().all(|t| {
            conn.query_row("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1", [t], |_| Ok(())).is_ok()
        })
    }

    /// Efface tout l'historique d'écoute (jamais les morceaux ni les playlists).
    pub fn clear_history(&self) -> DbResult<()> {
        self.conn.execute("DELETE FROM listening_history", [])?;
        Ok(())
    }

    pub fn update_listen_seconds(&self, id: i64, seconds: i64) -> DbResult<()> {
        self.conn.execute(
            "UPDATE listening_history SET seconds_listened = ?1 WHERE id = ?2",
            params![seconds, id],
        )?;
        Ok(())
    }

    /// (nombre d'écoutes, secondes d'écoute au total).
    /// Nombre d'écoutes et temps total depuis `since` (secondes Unix ; 0 = depuis toujours).
    pub fn listen_totals(&self, since: i64) -> DbResult<(i64, i64)> {
        self.conn.query_row(
            "SELECT COUNT(*), COALESCE(SUM(seconds_listened), 0) FROM listening_history WHERE played_at >= ?1",
            [since],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
    }

    fn ranking(&self, sql: &str, limit: usize, since: i64) -> DbResult<Vec<StatEntry>> {
        let mut stmt = self.conn.prepare(sql)?;
        let rows = stmt.query_map(params![limit as i64, since], |r| {
            Ok(StatEntry {
                label: r.get(0)?,
                sublabel: r.get(1)?,
                count: r.get(2)?,
                seconds: r.get(3)?,
            })
        })?;
        rows.collect()
    }

    pub fn top_tracks(&self, limit: usize, since: i64) -> DbResult<Vec<StatEntry>> {
        self.ranking(
            "SELECT t.title, ar.name, COUNT(*), SUM(h.seconds_listened)
             FROM listening_history h
             JOIN tracks t ON t.id = h.track_id
             JOIN artists ar ON ar.id = t.artist_id
             WHERE h.played_at >= ?2
             GROUP BY t.id
             ORDER BY COUNT(*) DESC, SUM(h.seconds_listened) DESC LIMIT ?1",
            limit,
            since,
        )
    }

    pub fn top_artists(&self, limit: usize, since: i64) -> DbResult<Vec<StatEntry>> {
        self.ranking(
            "SELECT ar.name, '', COUNT(*), SUM(h.seconds_listened)
             FROM listening_history h
             JOIN tracks t ON t.id = h.track_id
             JOIN artists ar ON ar.id = t.artist_id
             WHERE h.played_at >= ?2
             GROUP BY ar.id
             ORDER BY COUNT(*) DESC, SUM(h.seconds_listened) DESC LIMIT ?1",
            limit,
            since,
        )
    }

    pub fn top_albums(&self, limit: usize, since: i64) -> DbResult<Vec<StatEntry>> {
        self.ranking(
            "SELECT al.title, ar.name, COUNT(*), SUM(h.seconds_listened)
             FROM listening_history h
             JOIN tracks t ON t.id = h.track_id
             JOIN albums al ON al.id = t.album_id
             JOIN artists ar ON ar.id = al.artist_id
             WHERE h.played_at >= ?2
             GROUP BY al.id
             ORDER BY COUNT(*) DESC, SUM(h.seconds_listened) DESC LIMIT ?1",
            limit,
            since,
        )
    }

    /// Nombre d'écoutes par jour sur les `days` derniers jours (le plus ancien d'abord) :
    /// `(jour de la semaine, 0 = dimanche, nombre d'écoutes)`.
    pub fn listens_per_day(&self, days: u32) -> DbResult<Vec<(u32, i64)>> {
        let mut out = Vec::new();
        for back in (0..days).rev() {
            let offset = format!("-{back} days");
            let (weekday, count): (String, i64) = self.conn.query_row(
                "SELECT strftime('%w', date('now', 'localtime', ?1)),
                        (SELECT COUNT(*) FROM listening_history
                          WHERE date(played_at, 'unixepoch', 'localtime') = date('now', 'localtime', ?1))",
                [&offset],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            out.push((weekday.parse().unwrap_or(0), count));
        }
        Ok(out)
    }

    pub fn recent_listens(&self, limit: usize) -> DbResult<Vec<RecentListen>> {
        let mut stmt = self.conn.prepare(
            "SELECT t.title, ar.name, datetime(h.played_at, 'unixepoch', 'localtime')
             FROM listening_history h
             JOIN tracks t ON t.id = h.track_id
             JOIN artists ar ON ar.id = t.artist_id
             ORDER BY h.played_at DESC, h.id DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map([limit as i64], |r| {
            Ok(RecentListen { title: r.get(0)?, artist: r.get(1)?, when: r.get(2)? })
        })?;
        rows.collect()
    }

    pub fn tracks(&self) -> DbResult<Vec<Track>> {
        let mut stmt = self.conn.prepare(
            "SELECT t.id, t.path, t.title, ar.name, al.title, t.genre, al.year,
                    t.track_no, t.duration_secs, COALESCE(t.cover_path, al.cover_path), t.favorite, t.added_at
             FROM tracks t
             JOIN artists ar ON ar.id = t.artist_id
             JOIN albums  al ON al.id = t.album_id
             ORDER BY ar.name COLLATE NOCASE, al.title COLLATE NOCASE,
                      t.track_no, t.title COLLATE NOCASE",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(Track {
                id: r.get(0)?,
                path: r.get(1)?,
                title: r.get(2)?,
                artist: r.get(3)?,
                album: r.get(4)?,
                genre: r.get(5)?,
                year: r.get(6)?,
                track_no: r.get(7)?,
                duration_secs: r.get(8)?,
                cover_path: r.get(9)?,
                favorite: r.get::<_, i64>(10)? != 0,
                added_at: r.get(11)?,
            })
        })?;
        rows.collect()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn sauvegarde_puis_validation() {
        let d = std::env::temp_dir().join(format!("spodeeze-backup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let db = Database::open_in_memory().unwrap();
        db.set_setting("palette", "3").unwrap();
        let dest = d.join("copie.db");
        db.backup_to(&dest).unwrap();
        // Une deuxième sauvegarde au même endroit remplace la première.
        db.backup_to(&dest).unwrap();
        assert!(Database::is_valid_backup(&dest));
        // Une sauvegarde qui échoue laisse l'ancienne intacte.
        db.begin().unwrap(); // VACUUM est impossible dans une transaction
        assert!(db.backup_to(&dest).is_err());
        db.commit().unwrap();
        assert!(Database::is_valid_backup(&dest));
        let restored = Database::open(&dest).unwrap();
        assert_eq!(restored.get_setting("palette").unwrap().as_deref(), Some("3"));
        std::fs::write(d.join("faux.db"), b"pas une base").unwrap();
        assert!(!Database::is_valid_backup(&d.join("faux.db")));
        let _ = std::fs::remove_dir_all(&d);
    }

    use super::*;

    fn sample(path: &str, title: &str) -> ScannedTrack {
        ScannedTrack {
            path: path.into(),
            title: title.into(),
            artist: "Artiste".into(),
            album: "Album".into(),
            genre: "Rock".into(),
            year: Some(2020),
            track_no: Some(1),
            duration_secs: 200,
            file_size: 1234,
            modified_secs: 42,
            cover_path: None,
        }
    }

    #[test]
    fn migrations_appliquees_et_idempotentes() {
        let mut conn = Connection::open_in_memory().unwrap();
        migrations::migrate(&mut conn).unwrap();
        migrations::migrate(&mut conn).unwrap();
        let v: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(v as usize, migrations::MIGRATIONS.len());
    }

    #[test]
    fn upsert_deux_fois_donne_une_ligne_mise_a_jour() {
        let db = Database::open_in_memory().unwrap();
        db.upsert_track(&sample("C:\\m\\a.mp3", "Ancien")).unwrap();
        db.upsert_track(&sample("C:\\m\\a.mp3", "Nouveau")).unwrap();
        let tracks = db.tracks().unwrap();
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].title, "Nouveau");
    }

    #[test]
    fn dossiers_ajout_sans_doublon_et_retrait() {
        let db = Database::open_in_memory().unwrap();
        db.add_folder("C:\\Musique").unwrap();
        db.add_folder("C:\\Musique").unwrap();
        assert_eq!(db.folders().unwrap().len(), 1);
        db.remove_folder("C:\\Musique").unwrap();
        assert!(db.folders().unwrap().is_empty());
    }

    #[test]
    fn retrait_dossier_ne_touche_pas_un_dossier_au_prefixe_voisin() {
        let db = Database::open_in_memory().unwrap();
        let sep = std::path::MAIN_SEPARATOR;
        let dans = format!("base{sep}Musique{sep}a.mp3");
        let voisin = format!("base{sep}Musique2{sep}b.mp3");
        db.upsert_track(&sample(&dans, "A")).unwrap();
        db.upsert_track(&sample(&voisin, "B")).unwrap();
        db.add_folder(&format!("base{sep}Musique")).unwrap();
        db.remove_folder(&format!("base{sep}Musique")).unwrap();
        let restants = db.tracks().unwrap();
        assert_eq!(restants.len(), 1);
        assert_eq!(restants[0].title, "B");
    }

    #[test]
    fn retrait_d_un_dossier_garde_ce_qu_un_autre_dossier_couvre() {
        let sep = std::path::MAIN_SEPARATOR;
        let parent = format!("base{sep}Musique");
        let enfant = format!("{parent}{sep}Anime");
        for (retire, restants) in [(&parent, "dedans"), (&enfant, "dedans+dehors")] {
            let db = Database::open_in_memory().unwrap();
            db.upsert_track(&sample(&format!("{parent}{sep}a.mp3"), "dehors")).unwrap();
            db.upsert_track(&sample(&format!("{enfant}{sep}b.mp3"), "dedans")).unwrap();
            db.add_folder(&parent).unwrap();
            db.add_folder(&enfant).unwrap();
            db.remove_folder(retire).unwrap();
            let mut titres: Vec<String> = db.tracks().unwrap().into_iter().map(|t| t.title).collect();
            titres.sort();
            assert_eq!(titres.join("+"), restants);
        }
    }

    #[test]
    fn empreintes_connues() {
        let db = Database::open_in_memory().unwrap();
        db.upsert_track(&sample("x.mp3", "T")).unwrap();
        assert_eq!(db.known_files().unwrap().get("x.mp3"), Some(&(1234, 42)));
    }
}

#[cfg(test)]
mod playlist_tests {
    use super::*;

    fn with_tracks(db: &Database, n: usize) -> Vec<i64> {
        for i in 0..n {
            db.upsert_track(&ScannedTrack {
                path: format!("t{i}.mp3"),
                title: format!("Titre {i}"),
                artist: "A".into(),
                album: "B".into(),
                genre: String::new(),
                year: None,
                track_no: Some(i as u32),
                duration_secs: 10,
                file_size: 1,
                modified_secs: 1,
                cover_path: None,
            })
            .unwrap();
        }
        db.tracks().unwrap().iter().map(|t| t.id).collect()
    }

    #[test]
    fn creer_ajouter_compter() {
        let db = Database::open_in_memory().unwrap();
        let ids = with_tracks(&db, 3);
        let p = db.create_playlist("Ma liste").unwrap();
        db.add_to_playlist(p, &ids[..2]).unwrap();
        let infos = db.playlists().unwrap();
        assert_eq!(infos.len(), 1);
        assert_eq!(infos[0].track_count, 2);
        assert_eq!(db.playlist_track_ids(p).unwrap(), ids[..2].to_vec());
    }

    #[test]
    fn retirer_et_reordonner() {
        let db = Database::open_in_memory().unwrap();
        let ids = with_tracks(&db, 3);
        let p = db.create_playlist("P").unwrap();
        db.add_to_playlist(p, &ids).unwrap();
        db.move_in_playlist(p, 2, 0).unwrap();
        assert_eq!(db.playlist_track_ids(p).unwrap(), vec![ids[2], ids[0], ids[1]]);
        db.remove_from_playlist(p, 1).unwrap();
        assert_eq!(db.playlist_track_ids(p).unwrap(), vec![ids[2], ids[1]]);
        // Le morceau retiré reste dans la bibliothèque.
        assert_eq!(db.tracks().unwrap().len(), 3);
    }

    #[test]
    fn doublons_permis() {
        let db = Database::open_in_memory().unwrap();
        let ids = with_tracks(&db, 1);
        let p = db.create_playlist("P").unwrap();
        db.add_to_playlist(p, &[ids[0], ids[0]]).unwrap();
        assert_eq!(db.playlist_track_ids(p).unwrap().len(), 2);
    }

    #[test]
    fn renommer_et_supprimer_ne_touche_pas_aux_morceaux() {
        let db = Database::open_in_memory().unwrap();
        let ids = with_tracks(&db, 2);
        let p = db.create_playlist("Ancien").unwrap();
        db.add_to_playlist(p, &ids).unwrap();
        db.rename_playlist(p, "Nouveau").unwrap();
        assert_eq!(db.playlists().unwrap()[0].name, "Nouveau");
        db.delete_playlist(p).unwrap();
        assert!(db.playlists().unwrap().is_empty());
        assert_eq!(db.tracks().unwrap().len(), 2);
    }

    #[test]
    fn reglages() {
        let db = Database::open_in_memory().unwrap();
        assert_eq!(db.get_setting("k").unwrap(), None);
        db.set_setting("k", "v1").unwrap();
        db.set_setting("k", "v2").unwrap();
        assert_eq!(db.get_setting("k").unwrap(), Some("v2".to_string()));
    }
}

#[cfg(test)]
mod stats_tests {
    use super::*;

    fn add(db: &Database, path: &str, title: &str, artist: &str, album: &str) -> i64 {
        db.upsert_track(&ScannedTrack {
            path: path.into(),
            title: title.into(),
            artist: artist.into(),
            album: album.into(),
            genre: String::new(),
            year: None,
            track_no: None,
            duration_secs: 100,
            file_size: 1,
            modified_secs: 1,
            cover_path: None,
        })
        .unwrap();
        db.tracks().unwrap().into_iter().find(|t| t.path == path).unwrap().id
    }

    #[test]
    fn totaux_classements_et_historique() {
        let db = Database::open_in_memory().unwrap();
        assert_eq!(db.listen_totals(0).unwrap(), (0, 0));
        let a = add(&db, "a", "Alpha", "X", "Album1");
        let b = add(&db, "b", "Beta", "Y", "Album2");
        db.record_listen(a, 30).unwrap();
        db.record_listen(a, 40).unwrap();
        let last = db.record_listen(b, 30).unwrap();
        db.update_listen_seconds(last, 90).unwrap();

        assert_eq!(db.listen_totals(0).unwrap(), (3, 160));
        let tracks = db.top_tracks(10, 0).unwrap();
        assert_eq!(tracks[0].label, "Alpha");
        assert_eq!((tracks[0].count, tracks[0].seconds), (2, 70));
        assert_eq!(db.top_artists(10, 0).unwrap()[0].label, "X");
        assert_eq!(db.top_albums(10, 0).unwrap()[0].label, "Album1");
        assert_eq!(db.recent_listens(10).unwrap().len(), 3);
        assert_eq!(db.top_tracks(1, 0).unwrap().len(), 1);
    }
}

#[cfg(test)]
mod history_tests {
    use super::*;

    #[test]
    fn effacer_l_historique_ne_touche_pas_aux_morceaux() {
        let db = Database::open_in_memory().unwrap();
        db.upsert_track(&ScannedTrack {
            path: "a".into(),
            title: "T".into(),
            artist: "A".into(),
            album: "B".into(),
            genre: String::new(),
            year: None,
            track_no: None,
            duration_secs: 10,
            file_size: 1,
            modified_secs: 1,
            cover_path: None,
        })
        .unwrap();
        let id = db.tracks().unwrap()[0].id;
        db.record_listen(id, 30).unwrap();
        db.clear_history().unwrap();
        assert_eq!(db.listen_totals(0).unwrap(), (0, 0));
        assert_eq!(db.tracks().unwrap().len(), 1);
    }

    #[test]
    fn transaction_manuelle() {
        let db = Database::open_in_memory().unwrap();
        db.begin().unwrap();
        db.add_folder("x").unwrap();
        db.commit().unwrap();
        assert_eq!(db.folders().unwrap().len(), 1);
    }
}

#[cfg(test)]
mod favorite_tests {
    use super::*;

    #[test]
    fn favori_active_desactive_et_conserve_apres_rescan() {
        let db = Database::open_in_memory().unwrap();
        let t = ScannedTrack {
            path: "a".into(),
            title: "T".into(),
            artist: "A".into(),
            album: "B".into(),
            genre: String::new(),
            year: None,
            track_no: None,
            duration_secs: 10,
            file_size: 1,
            modified_secs: 1,
            cover_path: None,
        };
        db.upsert_track(&t).unwrap();
        let id = db.tracks().unwrap()[0].id;
        assert!(!db.tracks().unwrap()[0].favorite);
        db.set_favorite(id, true).unwrap();
        assert!(db.tracks().unwrap()[0].favorite);
        // Une nouvelle analyse du fichier ne doit pas effacer le favori.
        db.upsert_track(&ScannedTrack { title: "Autre".into(), ..t }).unwrap();
        assert!(db.tracks().unwrap()[0].favorite);
        db.set_favorite(id, false).unwrap();
        assert!(!db.tracks().unwrap()[0].favorite);
    }
}

#[cfg(test)]
mod home_tests {
    use super::*;

    fn add(db: &Database, path: &str) -> i64 {
        db.upsert_track(&ScannedTrack {
            path: path.into(),
            title: path.into(),
            artist: "A".into(),
            album: "B".into(),
            genre: String::new(),
            year: None,
            track_no: None,
            duration_secs: 10,
            file_size: 1,
            modified_secs: 1,
            cover_path: None,
        })
        .unwrap();
        db.tracks().unwrap().into_iter().find(|t| t.path == path).unwrap().id
    }

    #[test]
    fn plus_ecoutes_et_derniere_ecoute() {
        let db = Database::open_in_memory().unwrap();
        let (a, b) = (add(&db, "a"), add(&db, "b"));
        assert_eq!(db.last_listened_track_id().unwrap(), None);
        db.record_listen(a, 30).unwrap();
        db.record_listen(b, 30).unwrap();
        db.record_listen(b, 30).unwrap();
        assert_eq!(db.top_track_ids(5).unwrap(), vec![b, a]);
        assert_eq!(db.last_listened_track_id().unwrap(), Some(b));
        let h = db.local_hour().unwrap();
        assert!((0..24).contains(&h));
    }

    #[test]
    fn date_d_ajout_renseignee() {
        let db = Database::open_in_memory().unwrap();
        add(&db, "x");
        assert!(db.tracks().unwrap()[0].added_at > 0);
    }
}

#[cfg(test)]
mod album_cover_tests {
    use super::*;

    #[test]
    fn pochette_choisie_non_ecrasee_par_un_scan() {
        let db = Database::open_in_memory().unwrap();
        let t = ScannedTrack {
            path: "a".into(),
            title: "T".into(),
            artist: "Art".into(),
            album: "Alb".into(),
            genre: String::new(),
            year: Some(2020),
            track_no: None,
            duration_secs: 10,
            file_size: 1,
            modified_secs: 1,
            cover_path: None,
        };
        db.upsert_track(&t).unwrap();
        assert_eq!(db.tracks().unwrap()[0].cover_path, None);
        db.set_covers(&[db.tracks().unwrap()[0].id], "choisie.png").unwrap();
        assert_eq!(db.tracks().unwrap()[0].cover_path.as_deref(), Some("choisie.png"));
        db.upsert_track(&ScannedTrack { cover_path: Some("tags.png".into()), ..t }).unwrap();
        assert_eq!(db.tracks().unwrap()[0].cover_path.as_deref(), Some("choisie.png"));
    }

    #[test]
    fn une_pochette_par_morceau() {
        let db = Database::open_in_memory().unwrap();
        let mk = |p: &str, c: Option<&str>| ScannedTrack {
            path: p.into(),
            title: p.into(),
            artist: "Art".into(),
            album: "Alb".into(),
            genre: String::new(),
            year: None,
            track_no: None,
            duration_secs: 10,
            file_size: 1,
            modified_secs: 1,
            cover_path: c.map(String::from),
        };
        db.upsert_track(&mk("a", Some("a.png"))).unwrap();
        db.upsert_track(&mk("b", Some("b.png"))).unwrap();
        db.upsert_track(&mk("c", None)).unwrap();
        let cover = |db: &Database, p: &str| db.tracks().unwrap().into_iter().find(|t| t.path == p).unwrap().cover_path;
        // Chaque morceau garde la sienne ; sans pochette propre, celle de l'album.
        assert_eq!(cover(&db, "a").as_deref(), Some("a.png"));
        assert_eq!(cover(&db, "b").as_deref(), Some("b.png"));
        assert_eq!(cover(&db, "c").as_deref(), Some("a.png"));
        // Changer celle d'un morceau ne touche pas les autres, même après un nouveau scan.
        let id_b = db.tracks().unwrap().into_iter().find(|t| t.path == "b").unwrap().id;
        db.set_track_cover(id_b, "choisie.png").unwrap();
        db.upsert_track(&mk("b", Some("b2.png"))).unwrap();
        assert_eq!(cover(&db, "a").as_deref(), Some("a.png"));
        assert_eq!(cover(&db, "b").as_deref(), Some("choisie.png"));
        // Changer celle de l'album change tous les morceaux.
        let ids: Vec<i64> = db.tracks().unwrap().iter().map(|t| t.id).collect();
        db.set_covers(&ids, "album.png").unwrap();
        assert!(["a", "b", "c"].iter().all(|p| cover(&db, p).as_deref() == Some("album.png")));
    }
}

#[cfg(test)]
mod edit_tests {
    use super::*;

    fn add(db: &Database, path: &str, title: &str, artist: &str, album: &str) -> i64 {
        db.upsert_track(&ScannedTrack {
            path: path.into(),
            title: title.into(),
            artist: artist.into(),
            album: album.into(),
            genre: String::new(),
            year: Some(2001),
            track_no: None,
            duration_secs: 10,
            file_size: 1,
            modified_secs: 1,
            cover_path: Some("c.png".into()),
        })
        .unwrap();
        db.tracks().unwrap().into_iter().find(|t| t.path == path).unwrap().id
    }

    #[test]
    fn meme_album_dans_un_dossier_malgre_des_artistes_differents() {
        let db = Database::open_in_memory().unwrap();
        let sep = std::path::MAIN_SEPARATOR;
        add(&db, &format!("d1{sep}a.mp3"), "A", "Art1", "opening");
        add(&db, &format!("d1{sep}b.mp3"), "B", "Art2", "opening");
        add(&db, &format!("d2{sep}c.mp3"), "C", "Art3", "opening");
        let tracks = db.tracks().unwrap();
        let album = |p: &str| tracks.iter().find(|t| t.path.ends_with(p)).unwrap().album.clone();
        let ids: Vec<i64> = ["a.mp3", "b.mp3", "c.mp3"]
            .iter()
            .map(|p| db.conn.query_row("SELECT album_id FROM tracks WHERE path LIKE ?1", [format!("%{p}")], |r| r.get(0)).unwrap())
            .collect();
        assert_eq!(album("a.mp3"), "opening");
        assert_eq!(ids[0], ids[1]);
        assert_ne!(ids[0], ids[2]);
    }

    #[test]
    fn modifier_un_seul_morceau() {
        let db = Database::open_in_memory().unwrap();
        let a = add(&db, "a", "Un", "Inconnu", "Album inconnu");
        let b = add(&db, "b", "Deux", "Inconnu", "Album inconnu");
        db.edit_track(a, "Un (live)", "Calogero", "1987", false).unwrap();
        let tracks = db.tracks().unwrap();
        let ta = tracks.iter().find(|t| t.id == a).unwrap();
        let tb = tracks.iter().find(|t| t.id == b).unwrap();
        assert_eq!((ta.title.as_str(), ta.artist.as_str(), ta.album.as_str()), ("Un (live)", "Calogero", "1987"));
        assert_eq!(tb.artist, "Inconnu");
        // la pochette et l'année suivent le morceau
        assert_eq!(ta.cover_path.as_deref(), Some("c.png"));
        assert_eq!(ta.year, Some(2001));
    }

    #[test]
    fn modifier_tout_l_album() {
        let db = Database::open_in_memory().unwrap();
        let a = add(&db, "a", "Un", "X", "Vieil album");
        let b = add(&db, "b", "Deux", "X", "Vieil album");
        let autre = add(&db, "c", "Trois", "X", "Autre album");
        db.edit_track(a, "Un", "Y", "Nouvel album", true).unwrap();
        let tracks = db.tracks().unwrap();
        let get = |id: i64| tracks.iter().find(|t| t.id == id).unwrap();
        assert_eq!(get(a).album, "Nouvel album");
        assert_eq!(get(b).album, "Nouvel album");
        assert_eq!(get(b).artist, "Y");
        assert_eq!(get(autre).album, "Autre album"); // un autre album n'est pas touché
        assert_eq!(get(b).title, "Deux"); // le titre ne concerne que le morceau choisi
    }

    #[test]
    fn un_scan_ne_remplace_pas_les_modifications() {
        let db = Database::open_in_memory().unwrap();
        let id = add(&db, "a", "Titre fichier", "Artiste fichier", "Album fichier");
        db.edit_track(id, "Mon titre", "Mon artiste", "Mon album", false).unwrap();
        add(&db, "a", "Titre fichier", "Artiste fichier", "Album fichier"); // nouveau scan
        let t = db.tracks().unwrap().into_iter().find(|t| t.id == id).unwrap();
        assert_eq!((t.title.as_str(), t.artist.as_str(), t.album.as_str()), ("Mon titre", "Mon artiste", "Mon album"));
    }
}
