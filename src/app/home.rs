//! Notifications, albums, accueil.

use super::*;

impl Ctx {
    /// Affiche une notification flottante pendant 3 secondes.
    pub(super) fn toast(&self, msg: &str) {
        if let Some(ui) = self.ui.upgrade() {
            ui.set_toast(msg.into());
            ui.set_toast_visible(true);
        }
        self.toast_until.set(Some(Instant::now() + Duration::from_secs(3)));
    }

    pub(super) fn tick_toast(&self) {
        if let Some(until) = self.toast_until.get() {
            if Instant::now() >= until {
                self.toast_until.set(None);
                if let Some(ui) = self.ui.upgrade() {
                    ui.set_toast_visible(false);
                }
            }
        }
    }

    /// Lance une liste de morceaux à partir de l'index `start`.
    pub(super) fn play_ids(&self, ids: Vec<i64>, start: usize) {
        if start >= ids.len() {
            return;
        }
        self.queue.borrow_mut().set(ids, start);
        let current = self.queue.borrow().current();
        if let Some(id) = current {
            self.start_track(id);
        }
    }

    // ---- Grille d'albums ----

    pub(super) fn play_album(&self, index: usize) {
        let ids = self.albums_view.borrow().get(index).map(|a| a.ids.clone());
        if let Some(ids) = ids {
            self.play_ids(ids, 0);
        }
    }

    /// Ouvrir un album : filtre exact artiste + album, retour à la vue en liste.
    pub(super) fn open_album(&self, index: usize) {
        let target = self.albums_view.borrow().get(index).map(|a| (a.artist.clone(), a.album.clone()));
        let Some((artist, album)) = target else { return };
        let Some(ui) = self.ui.upgrade() else { return };
        {
            let mut st = self.state.borrow_mut();
            st.filters.artist = Some(artist);
            st.filters.album = Some(album);
        }
        ui.global::<LibraryState>().set_view_mode(0);
        self.refresh_options(&ui);
        self.show();
    }

    /// Listes intelligentes de la bibliothèque : 0 = toutes, puis jamais écoutés, ajoutés ce mois-ci,
    /// les plus écoutés, doublons.
    pub(super) fn select_smart_list(&self, kind: i32) {
        let ids: Option<std::collections::HashSet<i64>> = match kind {
            1 => {
                let played = self.db.played_track_ids().unwrap_or_default();
                Some(self.state.borrow().all.iter().map(|t| t.id).filter(|id| !played.contains(id)).collect())
            }
            2 => {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs() as i64)
                    .unwrap_or(0);
                let since = now - 30 * 86_400;
                Some(self.state.borrow().all.iter().filter(|t| t.added_at >= since).map(|t| t.id).collect())
            }
            3 => Some(self.db.top_track_ids(50).unwrap_or_default().into_iter().collect()),
            4 => Some(crate::library::duplicates::duplicate_ids(&self.state.borrow().all)),
            _ => None,
        };
        self.state.borrow_mut().filters.only_ids = ids;
        self.show();
    }

    pub(super) fn reset_filters(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        self.state.borrow_mut().filters = Filters::default();
        ui.set_library_favorites_only(false);
        ui.set_library_smart_index(0);
        self.refresh_options(&ui);
        self.show();
    }

    // ---- Accueil ----

    pub(super) fn refresh_home(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let hs = ui.global::<HomeState>();
        let hour = self.db.local_hour().unwrap_or(12);
        let greeting = match hour {
            5..=11 => "Bonjour",
            12..=17 => "Bon après-midi",
            18..=22 => "Bonsoir",
            _ => "Bonne nuit",
        };
        hs.set_greeting(greeting.into());

        let mut data = HomeData::default();
        let mut st = self.state.borrow_mut();
        let State { all, covers, .. } = &mut *st;
        hs.set_library_empty(all.is_empty());

        let cover_of = |t: &Track, covers: &mut HashMap<String, slint::Image>| {
            self.home_tile_cover(&t.cover_path).unwrap_or_else(|| load_cover(covers, &t.cover_path))
        };
        let tile_of = |t: &Track, covers: &mut HashMap<String, slint::Image>| Tile {
            title: t.title.as_str().into(),
            subtitle: t.artist.as_str().into(),
            cover: cover_of(t, covers),
            favorite: t.favorite,
        };

        // Albums ajoutés récemment (12 au plus)
        let mut by_date: Vec<&Track> = all.iter().collect();
        by_date.sort_by(|a, b| b.added_at.cmp(&a.added_at).then(b.id.cmp(&a.id)));
        let mut seen: HashSet<(String, String)> = HashSet::new();
        let mut recent_tiles: Vec<Tile> = Vec::new();
        for t in by_date {
            if recent_tiles.len() >= 12 {
                break;
            }
            if !seen.insert((t.artist.clone(), t.album.clone())) {
                continue;
            }
            let mut album: Vec<&Track> =
                all.iter().filter(|x| x.artist == t.artist && x.album == t.album).collect();
            album.sort_by_key(|x| (x.track_no.unwrap_or(u32::MAX), x.id));
            data.recent.push(album.iter().map(|x| x.id).collect());
            data.recent_keys.push((t.artist.clone(), t.album.clone()));
            let (title, subtitle) = tile_texts(&t.album, &t.artist);
            data.covers[0].push(t.cover_path.clone());
            recent_tiles.push(Tile {
                title: title.into(),
                subtitle: subtitle.into(),
                cover: cover_of(t, covers),
                favorite: false,
            });
        }

        // Favoris et plus écoutés
        let mut fav_tiles: Vec<Tile> = Vec::new();
        for t in all.iter().filter(|t| t.favorite).take(12) {
            data.favorites.push(t.id);
            data.covers[1].push(t.cover_path.clone());
            fav_tiles.push(tile_of(t, covers));
        }
        let mut top_tiles: Vec<Tile> = Vec::new();
        for id in self.db.top_track_ids(12).unwrap_or_default() {
            if let Some(t) = all.iter().find(|t| t.id == id) {
                data.top.push(id);
                data.covers[2].push(t.cover_path.clone());
                top_tiles.push(tile_of(t, covers));
            }
        }

        // Dernière écoute
        data.last = self.db.last_listened_track_id().ok().flatten();
        match data.last.and_then(|id| all.iter().find(|t| t.id == id)) {
            Some(t) => {
                hs.set_has_last(true);
                hs.set_last_title(t.title.as_str().into());
                hs.set_last_artist(t.artist.as_str().into());
                hs.set_last_cover(load_cover_large(&t.cover_path));
                let ambient = covers::ambient_of(&load_cover(covers, &t.cover_path));
                hs.set_last_ambient(ambient.unwrap_or_default());
                hs.set_has_last_ambient(ambient.is_some());
            }
            None => {
                hs.set_has_last(false);
                hs.set_has_last_ambient(false);
                data.last = None;
            }
        }
        drop(st);

        hs.set_recent(ModelRc::new(VecModel::from(recent_tiles)));
        hs.set_favorites(ModelRc::new(VecModel::from(fav_tiles)));
        hs.set_top(ModelRc::new(VecModel::from(top_tiles)));
        *self.home.borrow_mut() = data;
    }

    pub(super) fn home_resume(&self) {
        let last = self.home.borrow().last;
        if let Some(id) = last {
            self.play_ids(vec![id], 0);
        }
    }

    pub(super) fn home_play_recent(&self, i: usize) {
        let ids = self.home.borrow().recent.get(i).cloned();
        if let Some(ids) = ids {
            self.play_ids(ids, 0);
        }
    }

    /// Clic sur un album récent : sa page s'ouvre.
    pub(super) fn home_open_recent(&self, i: usize) {
        let key = self.home.borrow().recent_keys.get(i).cloned();
        let Some(key) = key else { return };
        *self.album_open.borrow_mut() = Some(key);
        self.refresh_album_detail();
        if let Some(ui) = self.ui.upgrade() {
            ui.set_current_page(2);
        }
    }

    pub(super) fn home_play_favorite(&self, i: usize) {
        let ids = self.home.borrow().favorites.clone();
        self.play_ids(ids, i);
    }

    pub(super) fn home_play_top(&self, i: usize) {
        let ids = self.home.borrow().top.clone();
        self.play_ids(ids, i);
    }

    // ---- Ajout à une playlist choisie dans un menu ----

    pub(super) fn add_track_to_playlist(&self, row: usize, playlist_index: usize) {
        let id = self.state.borrow().displayed.get(row).copied();
        if let (Some(id), Some(ui)) = (id, self.ui.upgrade()) {
            ui.global::<PlaylistState>().set_target_index(playlist_index as i32);
            self.add_to_target_playlist(&[id]);
        }
    }

    pub(super) fn add_all_to_playlist(&self, playlist_index: usize) {
        let ids = self.state.borrow().displayed.clone();
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<PlaylistState>().set_target_index(playlist_index as i32);
            self.add_to_target_playlist(&ids);
        }
    }
}
