//! Détection des doublons : même titre et même artiste (sans tenir compte de la casse ni des
//! espaces), à quelques secondes de durée près.

use crate::models::Track;
use std::collections::{HashMap, HashSet};

/// Identifiants des morceaux qui existent en plusieurs exemplaires.
pub fn duplicate_ids(tracks: &[Track]) -> HashSet<i64> {
    let mut groups: HashMap<(String, String), Vec<&Track>> = HashMap::new();
    for t in tracks {
        let title = t.title.trim().to_lowercase();
        if title.is_empty() {
            continue;
        }
        groups.entry((title, t.artist.trim().to_lowercase())).or_default().push(t);
    }
    let mut out = HashSet::new();
    for group in groups.values().filter(|g| g.len() > 1) {
        for a in group {
            if group.iter().any(|b| b.id != a.id && a.duration_secs.abs_diff(b.duration_secs) <= 3) {
                out.insert(a.id);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: i64, title: &str, artist: &str, secs: u32) -> Track {
        Track {
            id,
            title: title.into(),
            artist: artist.into(),
            path: format!("{id}.mp3"),
            album: String::new(),
            genre: String::new(),
            year: None,
            track_no: None,
            duration_secs: secs,
            cover_path: None,
            favorite: false,
            added_at: 0
        }
    }

    #[test]
    fn repere_les_doublons_sans_toucher_aux_autres() {
        let tracks = vec![
            track(1, "Fatal", "Gemn", 200),
            track(2, " fatal ", "GEMN", 201),
            track(3, "Fatal", "Gemn", 320), // même titre mais autre version : pas un doublon
            track(4, "Autre", "Gemn", 200),
        ];
        let d = duplicate_ids(&tracks);
        assert!(d.contains(&1) && d.contains(&2));
        assert!(!d.contains(&3) && !d.contains(&4));
    }
}
