//! Recherche globale (Ctrl + K) : morceaux, albums et playlists.

use super::*;

/// Ce qu'une ligne de résultat ouvre.
#[derive(Clone)]
pub(super) enum Hit {
    Track(i64),
    Album(String, String),
    Playlist(usize),
}

impl Ctx {
    pub(super) fn global_search(&self, query: &str) {
        let Some(ui) = self.ui.upgrade() else { return };
        let q = query.trim().to_lowercase();
        let mut hits: Vec<Hit> = Vec::new();
        let mut rows: Vec<SearchHit> = Vec::new();
        if !q.is_empty() {
            let words: Vec<&str> = q.split_whitespace().collect();
            let st = self.state.borrow();
            for t in search::filter(&st.all, &q).into_iter().take(8) {
                rows.push(SearchHit {
                    kind: 0,
                    label: t.title.as_str().into(),
                    sub: format!("{} · {}", t.artist, t.album).into(),
                });
                hits.push(Hit::Track(t.id));
            }
            let mut seen: HashSet<(String, String)> = HashSet::new();
            let mut albums = 0;
            for t in st.all.iter() {
                if albums >= 4 {
                    break;
                }
                let name = t.album.to_lowercase();
                if !t.album.is_empty()
                    && words.iter().all(|w| name.contains(w))
                    && seen.insert((t.artist.clone(), t.album.clone()))
                {
                    rows.push(SearchHit { kind: 1, label: t.album.as_str().into(), sub: t.artist.as_str().into() });
                    hits.push(Hit::Album(t.artist.clone(), t.album.clone()));
                    albums += 1;
                }
            }
            for (i, p) in self.playlist.borrow().infos.iter().enumerate().filter(|(_, p)| {
                let n = p.name.to_lowercase();
                words.iter().all(|w| n.contains(w))
            }).take(4) {
                rows.push(SearchHit { kind: 2, label: p.name.as_str().into(), sub: format!("{} morceau(x)", p.track_count).into() });
                hits.push(Hit::Playlist(i));
            }
        }
        *self.gs_hits.borrow_mut() = hits;
        ui.global::<SearchState>().set_hits(ModelRc::new(VecModel::from(rows)));
    }

    pub(super) fn global_search_activate(&self, index: usize) {
        let Some(hit) = self.gs_hits.borrow().get(index).cloned() else { return };
        let Some(ui) = self.ui.upgrade() else { return };
        let ss = ui.global::<SearchState>();
        ss.set_open(false);
        ss.set_query("".into());
        ss.set_hits(ModelRc::new(VecModel::from(Vec::<SearchHit>::new())));
        match hit {
            Hit::Track(id) => self.play_ids(vec![id], 0),
            Hit::Album(artist, album) => {
                {
                    let mut st = self.state.borrow_mut();
                    st.filters = Filters { artist: Some(artist), album: Some(album), ..Filters::default() };
                    st.query.clear();
                }
                ui.global::<LibraryState>().set_query("".into());
                ui.set_library_favorites_only(false);
                ui.set_library_smart_index(0);
                ui.global::<LibraryState>().set_view_mode(0);
                self.refresh_options(&ui);
                self.show();
                ui.set_current_page(1);
            }
            Hit::Playlist(i) => {
                ui.set_current_page(3);
                self.select_playlist(i);
            }
        }
    }
}
