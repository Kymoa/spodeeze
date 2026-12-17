//! Tris de la liste de morceaux.

use crate::models::Track;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SortKey {
    #[default]
    Artist,
    Title,
    Album,
    Duration,
    /// Années les plus récentes d'abord ; morceaux sans année à la fin.
    Year,
}

impl SortKey {
    /// Index de la liste déroulante de l'interface.
    pub fn from_index(i: i32) -> Self {
        match i {
            1 => Self::Title,
            2 => Self::Album,
            3 => Self::Duration,
            4 => Self::Year,
            _ => Self::Artist,
        }
    }
}

pub fn sort_tracks(tracks: &mut [&Track], key: SortKey) {
    match key {
        SortKey::Artist => tracks.sort_by_cached_key(|t| {
            (
                t.artist.to_lowercase(),
                t.album.to_lowercase(),
                t.track_no.unwrap_or(u32::MAX),
                t.title.to_lowercase(),
            )
        }),
        SortKey::Title => tracks.sort_by_cached_key(|t| t.title.to_lowercase()),
        SortKey::Album => tracks.sort_by_cached_key(|t| {
            (
                t.album.to_lowercase(),
                t.track_no.unwrap_or(u32::MAX),
                t.title.to_lowercase(),
            )
        }),
        SortKey::Duration => tracks.sort_by_key(|t| t.duration_secs),
        SortKey::Year => tracks.sort_by_key(|t| std::cmp::Reverse(t.year)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(title: &str, duration: u32, year: Option<u32>) -> Track {
        Track {
            id: 0,
            path: String::new(),
            title: title.into(),
            artist: "A".into(),
            album: "B".into(),
            genre: String::new(),
            year,
            track_no: None,
            duration_secs: duration,
            cover_path: None,
            favorite: false,
            added_at: 0,
        }
    }

    fn titles(v: &[&Track]) -> Vec<String> {
        v.iter().map(|t| t.title.clone()).collect()
    }

    #[test]
    fn tri_par_titre_sans_casse() {
        let (a, b) = (t("beta", 1, None), t("Alpha", 2, None));
        let mut v = vec![&a, &b];
        sort_tracks(&mut v, SortKey::Title);
        assert_eq!(titles(&v), vec!["Alpha", "beta"]);
    }

    #[test]
    fn tri_par_duree_croissante() {
        let (a, b) = (t("long", 300, None), t("court", 10, None));
        let mut v = vec![&a, &b];
        sort_tracks(&mut v, SortKey::Duration);
        assert_eq!(titles(&v), vec!["court", "long"]);
    }

    #[test]
    fn tri_par_annee_recente_d_abord_et_sans_annee_a_la_fin() {
        let (a, b, c) = (t("sans", 1, None), t("vieux", 1, Some(1990)), t("recent", 1, Some(2020)));
        let mut v = vec![&a, &b, &c];
        sort_tracks(&mut v, SortKey::Year);
        assert_eq!(titles(&v), vec!["recent", "vieux", "sans"]);
    }

    #[test]
    fn index_inconnu_retombe_sur_artiste() {
        assert_eq!(SortKey::from_index(99), SortKey::Artist);
        assert_eq!(SortKey::from_index(3), SortKey::Duration);
    }
}
