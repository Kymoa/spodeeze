//! Types partagés entre les modules.

/// Morceau tel que lu sur le disque (avant enregistrement en base).
#[derive(Debug, Clone, PartialEq)]
pub struct ScannedTrack {
    pub path: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub genre: String,
    pub year: Option<u32>,
    pub track_no: Option<u32>,
    pub duration_secs: u32,
    pub file_size: u64,
    pub modified_secs: i64,
    /// Chemin de la miniature de pochette dans le cache, si le fichier en contient une.
    pub cover_path: Option<String>,
}

/// Morceau tel que stocké en base.
#[derive(Debug, Clone, PartialEq)]
pub struct Track {
    pub id: i64,
    pub path: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub genre: String,
    pub year: Option<u32>,
    pub track_no: Option<u32>,
    pub duration_secs: u32,
    pub cover_path: Option<String>,
    pub favorite: bool,
    /// Date d'ajout à la bibliothèque (secondes Unix).
    pub added_at: i64,
}

/// Playlist avec son nombre de morceaux.
#[derive(Debug, Clone, PartialEq)]
pub struct PlaylistInfo {
    pub id: i64,
    pub name: String,
    pub track_count: usize,
}

/// Ligne de classement : morceau, artiste ou album.
#[derive(Debug, Clone, PartialEq)]
pub struct StatEntry {
    pub label: String,
    pub sublabel: String,
    pub count: i64,
    pub seconds: i64,
}

/// Écoute récente de l'historique.
#[derive(Debug, Clone, PartialEq)]
pub struct RecentListen {
    pub title: String,
    pub artist: String,
    /// Date et heure locales, déjà formatées par SQLite.
    pub when: String,
}

/// Formate une durée : `3:07` ou `1:02:03`.
pub fn format_duration(secs: u32) -> String {
    let (h, m, s) = (secs / 3600, (secs % 3600) / 60, secs % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duree_courte() {
        assert_eq!(format_duration(0), "0:00");
        assert_eq!(format_duration(187), "3:07");
    }

    #[test]
    fn duree_longue() {
        assert_eq!(format_duration(3723), "1:02:03");
    }
}
