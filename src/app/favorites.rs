//! Favoris, file « À suivre », minuterie de veille.

use super::*;

/// Durées proposées par la minuterie : désactivée -> 15 -> 30 -> 60 min -> désactivée.
pub(super) fn next_sleep_option(current: Option<u32>) -> Option<u32> {
    match current {
        None => Some(15),
        Some(15) => Some(30),
        Some(30) => Some(60),
        _ => None,
    }
}

impl Ctx {
    pub(super) fn toggle_favorite(&self, id: i64) {
        let new_value = {
            let st = self.state.borrow();
            match st.all.iter().find(|t| t.id == id) {
                Some(t) => !t.favorite,
                None => return,
            }
        };
        if let Err(e) = self.db.set_favorite(id, new_value) {
            self.set_message(&format!("Favori impossible : {e}"));
            return;
        }
        {
            let mut st = self.state.borrow_mut();
            if let Some(t) = st.all.iter_mut().find(|t| t.id == id) {
                t.favorite = new_value;
            }
        }
        {
            let mut p = self.play.borrow_mut();
            if let Some(t) = p.current.as_mut() {
                if t.id == id {
                    t.favorite = new_value;
                }
            }
        }
        // Liste : si le filtre « favoris » est actif, la ligne doit disparaître ; sinon on
        // met seulement à jour le cœur de la ligne (sans perdre la position de défilement).
        if self.state.borrow().filters.favorites_only {
            self.show();
        } else {
            let index = self.state.borrow().displayed.iter().position(|d| *d == id);
            if let Some(i) = index {
                if let Some(mut row) = self.rows_model.row_data(i) {
                    row.favorite = new_value;
                    self.rows_model.set_row_data(i, row);
                }
            }
        }
        self.refresh_player_ui();
        self.refresh_album_detail();
        self.refresh_playlists();
        self.refresh_home();
        self.toast(if new_value { "Ajouté aux favoris" } else { "Retiré des favoris" });
        self.mods_on_favorite(id, new_value);
    }

    pub(super) fn toggle_favorite_row(&self, index: usize) {
        let id = self.state.borrow().displayed.get(index).copied();
        if let Some(id) = id {
            self.toggle_favorite(id);
        }
    }

    pub(super) fn toggle_favorite_current(&self) {
        let id = self.play.borrow().current.as_ref().map(|t| t.id);
        if let Some(id) = id {
            self.toggle_favorite(id);
        }
    }

    /// Met à jour la liste « À suivre » du lecteur plein écran.
    pub(super) fn refresh_queue_ui(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let ids = self.queue.borrow().upcoming(12);
        let rows: Vec<TrackRow> = {
            let mut st = self.state.borrow_mut();
            let State { all, covers, .. } = &mut *st;
            ids.iter()
                .filter_map(|id| all.iter().find(|t| t.id == *id))
                .map(|t| to_row(t, covers))
                .collect()
        };
        ui.global::<PlayerState>().set_upcoming(ModelRc::new(VecModel::from(rows)));
    }

    pub(super) fn play_upcoming(&self, n: usize) {
        let next = self.queue.borrow_mut().jump_ahead(n);
        if let Some(id) = next {
            self.start_track(id);
        }
    }

    pub(super) fn set_sleep_label(&self, label: &str) {
        if *self.sleep_label.borrow() == label {
            return;
        }
        *self.sleep_label.borrow_mut() = label.to_string();
        if let Some(ui) = self.ui.upgrade() {
            let ps = ui.global::<PlayerState>();
            ps.set_sleep_label(label.into());
            ps.set_sleep_short(label.strip_prefix("Veille : ").filter(|s| *s != "off").unwrap_or("").into());
        }
    }

    pub(super) fn cycle_sleep(&self) {
        let next = next_sleep_option(self.sleep_minutes.get());
        self.sleep_minutes.set(next);
        match next {
            Some(m) => {
                self.sleep_until.set(Some(Instant::now() + Duration::from_secs(m as u64 * 60)));
                self.set_sleep_label(&format!("Veille : {m} min"));
                self.toast(&format!("La lecture s'arrêtera dans {m} minutes"));
            }
            None => {
                self.sleep_until.set(None);
                self.set_sleep_label("Veille : off");
            }
        }
    }

    /// Arrête la lecture à l'échéance et tient le libellé à jour.
    pub(super) fn tick_sleep(&self) {
        let Some(deadline) = self.sleep_until.get() else { return };
        let now = Instant::now();
        if now >= deadline {
            self.sleep_until.set(None);
            self.sleep_minutes.set(None);
            // Pause et non arrêt : la position est gardée.
            let playing = {
                let p = self.play.borrow();
                p.active && !p.paused
            };
            if playing {
                self.toggle_play_pause();
            }
            self.set_sleep_label("Veille : off");
            self.set_message("Minuterie de veille : lecture en pause.");
        } else {
            let remaining_min = (deadline - now).as_secs().div_ceil(60);
            self.set_sleep_label(&format!("Veille : {remaining_min} min"));
        }
    }
}
