//! Recherche texte et filtres (artiste, album, genre) dans la bibliothèque.

use crate::models::Track;

/// Filtres exacts ; `None` = pas de filtre.
#[derive(Debug, Default, Clone)]
pub struct Filters {
    pub artist: Option<String>,
    pub album: Option<String>,
    pub genre: Option<String>,
    pub favorites_only: bool,
    /// Liste intelligente : seuls ces morceaux sont gardés.
    pub only_ids: Option<std::collections::HashSet<i64>>,
}

fn matches(t: &Track, needle: &str) -> bool {
    [&t.title, &t.artist, &t.album, &t.genre]
        .iter()
        .any(|field| field.to_lowercase().contains(needle))
}

/// Filtre par texte : insensible à la casse, tous les mots doivent être trouvés.
pub fn filter<'a>(tracks: &'a [Track], query: &str) -> Vec<&'a Track> {
    let words: Vec<String> = query.split_whitespace().map(|w| w.to_lowercase()).collect();
    tracks
        .iter()
        .filter(|t| words.iter().all(|w| matches(t, w)))
        .collect()
}

/// Recherche texte puis filtres artiste / album / genre.
pub fn apply<'a>(tracks: &'a [Track], query: &str, f: &Filters) -> Vec<&'a Track> {
    filter(tracks, query)
        .into_iter()
        .filter(|t| {
            f.artist.as_deref().is_none_or(|a| t.artist == a)
                && f.album.as_deref().is_none_or(|a| t.album == a)
                && f.genre.as_deref().is_none_or(|g| t.genre == g)
                && (!f.favorites_only || t.favorite)
                && f.only_ids.as_ref().is_none_or(|ids| ids.contains(&t.id))
        })
        .collect()
}

/// Valeurs distinctes (non vides) d'un champ, triées sans tenir compte de la casse.
pub fn distinct(tracks: &[Track], field: impl Fn(&Track) -> &str) -> Vec<String> {
    let mut v: Vec<String> = tracks
        .iter()
        .map(|t| field(t).to_string())
        .filter(|s| !s.is_empty())
        .collect();
    v.sort_by_key(|s| s.to_lowercase());
    v.dedup();
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(title: &str, artist: &str, album: &str, genre: &str) -> Track {
        Track {
            id: 0,
            path: String::new(),
            title: title.into(),
            artist: artist.into(),
            album: album.into(),
            genre: genre.into(),
            year: None,
            track_no: None,
            duration_secs: 0,
            cover_path: None,
            favorite: false,
            added_at: 0,
        }
    }

    #[test]
    fn requete_vide_retourne_tout() {
        let t = vec![track("A", "B", "C", ""), track("D", "E", "F", "")];
        assert_eq!(filter(&t, "  ").len(), 2);
    }

    #[test]
    fn insensible_a_la_casse_et_multi_mots() {
        let t = vec![track("Hello", "Adele", "25", ""), track("Hello", "Lionel", "Autre", "")];
        assert_eq!(filter(&t, "hello ADELE").len(), 1);
        assert_eq!(filter(&t, "zzz").len(), 0);
    }

    #[test]
    fn filtres_combines_avec_la_recherche() {
        let t = vec![
            track("A", "X", "Al1", "Rock"),
            track("B", "X", "Al2", "Jazz"),
            track("C", "Y", "Al1", "Rock"),
        ];
        let f = Filters { artist: Some("X".into()), genre: Some("Rock".into()), ..Default::default() };
        assert_eq!(apply(&t, "", &f).len(), 1);
        assert_eq!(apply(&t, "b", &Filters::default()).len(), 1);
    }

    #[test]
    fn filtre_favoris() {
        let mut t = vec![track("A", "X", "", ""), track("B", "X", "", "")];
        t[1].favorite = true;
        let f = Filters { favorites_only: true, ..Default::default() };
        let r = apply(&t, "", &f);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].title, "B");
    }

    #[test]
    fn valeurs_distinctes_triees_sans_vides() {
        let t = vec![
            track("1", "beta", "", ""),
            track("2", "Alpha", "", ""),
            track("3", "beta", "", ""),
        ];
        assert_eq!(distinct(&t, |t| t.artist.as_str()), vec!["Alpha", "beta"]);
        assert!(distinct(&t, |t| t.album.as_str()).is_empty());
    }
}
