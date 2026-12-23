//! Menu clic droit et édition d'un morceau.

use super::*;

impl Ctx {
    /// Identifiant du morceau cliqué selon le contexte : 0 bibliothèque, 1 album, 2 playlist.
    pub(super) fn track_id_for(&self, context: i32, index: usize) -> Option<i64> {
        match context {
            0 => self.state.borrow().displayed.get(index).copied(),
            1 => self.album_detail_ids.borrow().get(index).copied(),
            2 => self.playlist.borrow().ids.get(index).copied(),
            3 => self.home.borrow().favorites.get(index).copied(),
            4 => self.home.borrow().top.get(index).copied(),
            _ => None,
        }
    }

    pub(super) fn context_action(&self, context: i32, index: usize, kind: i32) {
        if context >= 5 {
            self.album_context_action(context, index, kind);
            return;
        }
        let Some(id) = self.track_id_for(context, index) else { return };
        match kind {
            0 => match context {
                0 => self.play_row(index),
                1 => self.album_play_track(index),
                3 => self.home_play_favorite(index),
                4 => self.home_play_top(index),
                _ => self.play_playlist(index),
            },
            1 => self.queue_add(id, true),
            2 => self.queue_add(id, false),
            3 => {
                self.toggle_favorite(id);
                if context == 1 {
                    self.refresh_album_detail();
                }
                if context == 3 || context == 4 {
                    self.refresh_home();
                }
            }
            4 => self.show_album_of(id),
            5 => self.open_edit(id),
            6 => self.track_choose_cover(id),
            _ => {}
        }
    }

    pub(super) fn context_add_to(&self, context: i32, index: usize, playlist_index: usize) {
        if context >= 5 {
            let Some((_, _, ids)) = self.album_for_context(context, index) else { return };
            if let Some(ui) = self.ui.upgrade() {
                ui.global::<PlaylistState>().set_target_index(playlist_index as i32);
                self.add_to_target_playlist(&ids);
            }
            return;
        }
        let Some(id) = self.track_id_for(context, index) else { return };
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<PlaylistState>().set_target_index(playlist_index as i32);
            self.add_to_target_playlist(&[id]);
        }
    }

    /// Album visé par un clic droit sur une vignette : (artiste, album, morceaux).
    pub(super) fn album_for_context(&self, context: i32, index: usize) -> Option<(String, String, Vec<i64>)> {
        match context {
            5 => {
                let h = self.home.borrow();
                let key = h.recent_keys.get(index)?;
                let ids = h.recent.get(index)?;
                Some((key.0.clone(), key.1.clone(), ids.clone()))
            }
            6 => {
                let order = self.albums_order.borrow();
                let all = self.albums_all.borrow();
                let a = order.get(index).and_then(|&i| all.get(i))?;
                Some((a.artist.clone(), a.album.clone(), a.ids.clone()))
            }
            7 => {
                let v = self.albums_view.borrow();
                let a = v.get(index)?;
                Some((a.artist.clone(), a.album.clone(), a.ids.clone()))
            }
            _ => None,
        }
    }

    pub(super) fn album_context_action(&self, context: i32, index: usize, kind: i32) {
        let Some((artist, album, ids)) = self.album_for_context(context, index) else { return };
        match kind {
            0 => self.play_ids(ids, 0),
            1 => self.queue_add_many(&ids, true),
            2 => self.queue_add_many(&ids, false),
            3 => {
                *self.album_open.borrow_mut() = Some((artist, album));
                self.refresh_album_detail();
                if let Some(ui) = self.ui.upgrade() {
                    ui.set_current_page(2); // page Albums
                }
            }
            4 => self.open_edit_album(&ids),
            5 => self.choose_cover_for(&artist, &album),
            _ => {}
        }
    }

    pub(super) fn queue_add_many(&self, ids: &[i64], next: bool) {
        if ids.is_empty() {
            return;
        }
        if self.play.borrow().current.is_none() {
            self.play_ids(ids.to_vec(), 0);
            return;
        }
        {
            let mut q = self.queue.borrow_mut();
            if next {
                // À l'envers, pour que l'album soit lu dans son ordre.
                for id in ids.iter().rev() {
                    q.play_next(*id);
                }
            } else {
                for id in ids {
                    q.enqueue(*id);
                }
            }
        }
        self.refresh_queue_ui();
        self.toast(if next { "L'album sera lu ensuite" } else { "Album ajouté à la file d'attente" });
    }

    /// Choisir une image pour un album donné.
    pub(super) fn choose_cover_for(&self, artist: &str, album: &str) {
        let Some(path) = rfd::FileDialog::new().add_filter("Images", &["png", "jpg", "jpeg"]).pick_file()
        else {
            return;
        };
        match scanner::import_cover(&path, &self.cover_dir) {
            Ok(cover) => match self.db.set_covers(&self.album_track_ids(artist, album), &cover) {
                Ok(()) => {
                    self.reload();
                    self.toast("Pochette de l'album mise à jour");
                }
                Err(e) => self.toast(&format!("Pochette impossible : {e}")),
            },
            Err(e) => self.toast(&e),
        }
    }

    /// Modification d'un album entier : fenêtre d'édition sans le titre du morceau.
    pub(super) fn open_edit_album(&self, ids: &[i64]) {
        let Some(&first) = ids.first() else { return };
        self.open_edit(first);
        if let Some(ui) = self.ui.upgrade() {
            let es = ui.global::<EditState>();
            es.set_album_mode(true);
            es.set_whole_album(true);
        }
    }

    /// « Lire ensuite » / « Ajouter à la file d'attente ».
    pub(super) fn queue_add(&self, id: i64, next: bool) {
        if self.play.borrow().current.is_none() {
            self.play_ids(vec![id], 0);
            return;
        }
        {
            let mut q = self.queue.borrow_mut();
            if next {
                q.play_next(id);
            } else {
                q.enqueue(id);
            }
        }
        self.refresh_queue_ui();
        self.toast(if next { "Sera lu ensuite" } else { "Ajouté à la file d'attente" });
    }

    pub(super) fn show_album_of(&self, id: i64) {
        let key = self
            .state
            .borrow()
            .all
            .iter()
            .find(|t| t.id == id)
            .map(|t| (t.artist.clone(), t.album.clone()));
        let Some(key) = key else { return };
        *self.album_open.borrow_mut() = Some(key);
        self.refresh_album_detail();
        if let Some(ui) = self.ui.upgrade() {
            ui.set_current_page(2); // page Albums
        }
    }

    /// Choisir une image pour ce morceau seulement (les autres du même album gardent la leur).
    pub(super) fn track_choose_cover(&self, id: i64) {
        let Some(path) = rfd::FileDialog::new().add_filter("Images", &["png", "jpg", "jpeg"]).pick_file()
        else {
            return;
        };
        match scanner::import_cover(&path, &self.cover_dir) {
            Ok(cover) => match self.db.set_track_cover(id, &cover) {
                Ok(()) => {
                    self.reload();
                    self.toast("Pochette du morceau mise à jour");
                }
                Err(e) => self.toast(&format!("Pochette impossible : {e}")),
            },
            Err(e) => self.toast(&e),
        }
    }

    pub(super) fn open_edit(&self, id: i64) {
        let Some(ui) = self.ui.upgrade() else { return };
        let track = self.state.borrow().all.iter().find(|t| t.id == id).cloned();
        let Some(t) = track else { return };
        let es = ui.global::<EditState>();
        es.set_title(t.title.as_str().into());
        es.set_artist(t.artist.as_str().into());
        es.set_album(t.album.as_str().into());
        let file = Path::new(&t.path)
            .file_name()
            .map(|f| f.to_string_lossy().into_owned())
            .unwrap_or_default();
        es.set_file_name(file.into());
        es.set_error("".into());
        es.set_whole_album(false);
        es.set_album_mode(false);
        let cover = load_cover(&mut self.state.borrow_mut().covers, &t.cover_path);
        es.set_cover(cover);
        self.edit_track_id.set(Some(id));
        *self.edit_cover.borrow_mut() = None;
        es.set_open(true);
    }

    /// Image choisie dans la fenêtre : elle ne sera appliquée qu'à l'enregistrement.
    pub(super) fn edit_choose_cover(&self) {
        let Some(path) = rfd::FileDialog::new().add_filter("Images", &["png", "jpg", "jpeg"]).pick_file()
        else {
            return;
        };
        let Some(ui) = self.ui.upgrade() else { return };
        let es = ui.global::<EditState>();
        match scanner::import_cover(&path, &self.cover_dir) {
            Ok(cover) => {
                let img = load_cover(&mut self.state.borrow_mut().covers, &Some(cover.clone()));
                *self.edit_cover.borrow_mut() = Some(cover);
                es.set_cover(img);
                es.set_error("".into());
            }
            Err(e) => es.set_error(e.into()),
        }
    }

    pub(super) fn save_edit(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let es = ui.global::<EditState>();
        let Some(id) = self.edit_track_id.get() else { return };
        let title = es.get_title().trim().to_string();
        if title.is_empty() {
            es.set_error("Le titre ne peut pas être vide.".into());
            return;
        }
        let fallback = |s: &str, default: &str| {
            if s.trim().is_empty() {
                default.to_string()
            } else {
                s.trim().to_string()
            }
        };
        let artist = fallback(&es.get_artist(), "Artiste inconnu");
        let album = fallback(&es.get_album(), scanner::UNKNOWN_ALBUM);
        // La page de l'album ouvert doit suivre son nouveau nom.
        let old = self.state.borrow().all.iter().find(|t| t.id == id).map(|t| (t.artist.clone(), t.album.clone()));
        let follow = old.is_some()
            && *self.album_open.borrow() == old
            && (es.get_whole_album()
                || old.as_ref().is_some_and(|(a, b)| self.album_track_ids(a, b).len() == 1));
        if let Err(e) = self.db.edit_track(id, &title, &artist, &album, es.get_whole_album()) {
            es.set_error(format!("Enregistrement impossible : {e}").into());
            return;
        }
        if follow {
            *self.album_open.borrow_mut() = Some((artist.clone(), album.clone()));
        }
        let new_cover = self.edit_cover.borrow_mut().take();
        if let Some(cover) = new_cover {
            // « Tout l'album » : pochette commune ; sinon seulement ce morceau.
            let _ = if es.get_whole_album() {
                let tracks = self.db.tracks().unwrap_or_default();
                let ids: Vec<i64> =
                    tracks.iter().filter(|t| t.artist == artist && t.album == album).map(|t| t.id).collect();
                self.db.set_covers(&ids, &cover)
            } else {
                self.db.set_track_cover(id, &cover)
            };
        }
        es.set_open(false);
        self.edit_track_id.set(None);
        self.reload();
        // Le morceau en cours de lecture reprend ses nouvelles informations.
        let updated = self.state.borrow().all.iter().find(|t| t.id == id).cloned();
        if let Some(u) = updated {
            let mut p = self.play.borrow_mut();
            if p.current.as_ref().map(|c| c.id) == Some(id) {
                p.current = Some(u);
            }
        }
        self.refresh_player_ui();
        self.toast("Informations enregistrées");
    }

    pub(super) fn cancel_edit(&self) {
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<EditState>().set_open(false);
        }
        self.edit_track_id.set(None);
        *self.edit_cover.borrow_mut() = None;
    }
}
