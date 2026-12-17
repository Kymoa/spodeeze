//! Playlists.

use super::*;

impl Ctx {
    pub(super) fn set_playlist_message(&self, msg: &str) {
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<PlaylistState>().set_message(msg.into());
        }
    }

    pub(super) fn selected_playlist(&self) -> Option<i64> {
        self.playlist.borrow().selected
    }

    /// Relit les playlists (noms, compteurs) puis le contenu de la playlist sélectionnée.
    pub(super) fn refresh_playlists(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let infos = match self.db.playlists() {
            Ok(v) => v,
            Err(e) => {
                self.set_playlist_message(&format!("Lecture des playlists impossible : {e}"));
                return;
            }
        };
        let ps = ui.global::<PlaylistState>();
        let rows: Vec<PlaylistRow> = infos
            .iter()
            .map(|p| PlaylistRow { name: p.name.as_str().into(), count: p.track_count as i32 })
            .collect();
        ps.set_playlists(ModelRc::new(VecModel::from(rows)));
        let names: Vec<SharedString> = infos.iter().map(|p| p.name.as_str().into()).collect();
        ps.set_names(ModelRc::new(VecModel::from(names)));
        if ps.get_target_index() as usize >= infos.len() {
            ps.set_target_index(0);
        }
        {
            let mut pv = self.playlist.borrow_mut();
            if let Some(id) = pv.selected {
                if !infos.iter().any(|p| p.id == id) {
                    pv.selected = None;
                }
            }
            pv.infos = infos;
        }
        self.refresh_playlist_tracks();
    }

    pub(super) fn refresh_playlist_tracks(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let ps = ui.global::<PlaylistState>();
        let (selected, index, name) = {
            let pv = self.playlist.borrow();
            let idx = pv.selected.and_then(|id| pv.infos.iter().position(|p| p.id == id));
            (pv.selected, idx, idx.map(|i| pv.infos[i].name.clone()))
        };
        ps.set_selected(index.map(|i| i as i32).unwrap_or(-1));
        ps.set_rename_text(name.unwrap_or_default().into());
        let Some(pid) = selected.filter(|_| index.is_some()) else {
            ps.set_rows(ModelRc::new(VecModel::<TrackRow>::default()));
            ps.set_summary("".into());
            self.playlist.borrow_mut().ids.clear();
            return;
        };
        let ids = match self.db.playlist_track_ids(pid) {
            Ok(v) => v,
            Err(e) => {
                self.set_playlist_message(&format!("Lecture de la playlist impossible : {e}"));
                return;
            }
        };
        let mut shown_ids = Vec::new();
        let mut rows = Vec::new();
        let mut total_secs = 0i64;
        {
            let mut st = self.state.borrow_mut();
            let State { all, covers, .. } = &mut *st;
            let by_id: HashMap<i64, &Track> = all.iter().map(|t| (t.id, t)).collect();
            for id in ids {
                if let Some(t) = by_id.get(&id) {
                    rows.push(to_row(t, covers));
                    shown_ids.push(id);
                    total_secs += t.duration_secs as i64;
                }
            }
        }
        ps.set_summary(
            format!("{} morceau(x) · {}", shown_ids.len(), statistics::format_listening_time(total_secs)).into(),
        );
        ps.set_rows(ModelRc::new(VecModel::from(rows)));
        self.playlist.borrow_mut().ids = shown_ids;
    }

    pub(super) fn create_playlist(&self, name: &str) {
        let name = name.trim();
        if name.is_empty() {
            self.set_playlist_message("Donnez un nom à la playlist.");
            return;
        }
        match self.db.create_playlist(name) {
            Ok(id) => {
                self.playlist.borrow_mut().selected = Some(id);
                self.set_playlist_message("");
                self.refresh_playlists();
            }
            Err(e) => self.set_playlist_message(&format!("Création impossible : {e}")),
        }
    }

    pub(super) fn rename_playlist(&self, name: &str) {
        let name = name.trim();
        let Some(id) = self.selected_playlist() else { return };
        if name.is_empty() {
            self.set_playlist_message("Le nom ne peut pas être vide.");
            return;
        }
        match self.db.rename_playlist(id, name) {
            Ok(()) => {
                self.set_playlist_message("");
                self.refresh_playlists();
            }
            Err(e) => self.set_playlist_message(&format!("Renommage impossible : {e}")),
        }
    }

    pub(super) fn delete_selected_playlist(&self) {
        let Some(id) = self.selected_playlist() else { return };
        match self.db.delete_playlist(id) {
            Ok(()) => {
                self.playlist.borrow_mut().selected = None;
                self.set_playlist_message("");
                self.refresh_playlists();
            }
            Err(e) => self.set_playlist_message(&format!("Suppression impossible : {e}")),
        }
    }

    /// Enregistre la playlist sélectionnée dans un fichier .m3u.
    pub(super) fn export_playlist_m3u(&self) {
        let Some(id) = self.selected_playlist() else { return };
        let name = self.playlist.borrow().infos.iter().find(|p| p.id == id).map(|p| p.name.clone()).unwrap_or_default();
        let ids = self.db.playlist_track_ids(id).unwrap_or_default();
        let entries: Vec<(u32, String, String)> = {
            let st = self.state.borrow();
            ids.iter()
                .filter_map(|i| st.all.iter().find(|t| t.id == *i))
                .map(|t| (t.duration_secs, format!("{} - {}", t.artist, t.title), t.path.clone()))
                .collect()
        };
        let Some(dest) = rfd::FileDialog::new()
            .set_title("Exporter la playlist")
            .set_file_name(format!("{name}.m3u"))
            .add_filter("Playlist M3U", &["m3u", "m3u8"])
            .save_file()
        else {
            return;
        };
        match std::fs::write(&dest, crate::playlists::build_m3u(&entries)) {
            Ok(()) => self.set_playlist_message(&format!("{} morceaux exportés.", entries.len())),
            Err(e) => self.set_playlist_message(&format!("Export impossible : {e}")),
        }
    }

    /// Crée une playlist à partir d'un fichier .m3u (seuls les morceaux déjà dans la bibliothèque sont gardés).
    pub(super) fn import_playlist_m3u(&self) {
        let Some(file) = rfd::FileDialog::new().set_title("Importer une playlist").add_filter("Playlist M3U", &["m3u", "m3u8"]).pick_file() else {
            return;
        };
        let bytes = match std::fs::read(&file) {
            Ok(b) => b,
            Err(e) => return self.set_playlist_message(&format!("Lecture impossible : {e}")),
        };
        let text = String::from_utf8_lossy(&bytes);
        let base = file.parent().map(Path::to_path_buf).unwrap_or_default();
        let paths = crate::playlists::parse_m3u(&text, &base);
        let norm = |p: &str| p.replace('\\', "/").to_lowercase();
        let ids: Vec<i64> = {
            let st = self.state.borrow();
            let index: HashMap<String, i64> = st.all.iter().map(|t| (norm(&t.path), t.id)).collect();
            paths.iter().filter_map(|p| index.get(&norm(p)).copied()).collect()
        };
        if ids.is_empty() {
            return self.set_playlist_message("Aucun morceau de ce fichier n'est dans la bibliothèque.");
        }
        let name = file.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "Playlist importée".into());
        match self.db.create_playlist(&name).and_then(|id| self.db.add_to_playlist(id, &ids).map(|()| id)) {
            Ok(id) => {
                self.playlist.borrow_mut().selected = Some(id);
                self.refresh_playlists();
                self.set_playlist_message(&format!("{} sur {} morceaux importés.", ids.len(), paths.len()));
            }
            Err(e) => self.set_playlist_message(&format!("Import impossible : {e}")),
        }
    }

    pub(super) fn select_playlist(&self, index: usize) {
        let id = self.playlist.borrow().infos.get(index).map(|p| p.id);
        self.playlist.borrow_mut().selected = id;
        self.set_playlist_message("");
        self.refresh_playlist_tracks();
    }

    /// Lance la playlist sélectionnée à partir de l'entrée `start`.
    pub(super) fn play_playlist(&self, start: usize) {
        let ids = self.playlist.borrow().ids.clone();
        if start >= ids.len() {
            return;
        }
        self.queue.borrow_mut().set(ids, start);
        let current = self.queue.borrow().current();
        if let Some(id) = current {
            self.start_track(id);
        }
    }

    /// Applique une modification à la playlist sélectionnée puis rafraîchit l'affichage.
    pub(super) fn edit_playlist(&self, f: impl FnOnce(&Database, i64) -> DbResult<()>) {
        let Some(pid) = self.selected_playlist() else { return };
        if let Err(e) = f(&self.db, pid) {
            self.set_playlist_message(&format!("Modification impossible : {e}"));
        }
        self.refresh_playlists();
    }

    /// Ajoute des morceaux de la bibliothèque à la playlist cible.
    pub(super) fn add_to_target_playlist(&self, track_ids: &[i64]) {
        let Some(ui) = self.ui.upgrade() else { return };
        let target = ui.global::<PlaylistState>().get_target_index();
        let found = {
            let pv = self.playlist.borrow();
            usize::try_from(target)
                .ok()
                .and_then(|t| pv.infos.get(t))
                .map(|p| (p.id, p.name.clone()))
        };
        let Some((pid, name)) = found else {
            self.set_playlist_message("Créez d'abord une playlist.");
            return;
        };
        if track_ids.is_empty() {
            return;
        }
        match self.db.add_to_playlist(pid, track_ids) {
            Ok(()) => {
                let msg = format!("{} morceau(x) ajouté(s) à « {name} »", track_ids.len());
                self.set_playlist_message(&msg);
                self.toast(&msg);
            }
            Err(e) => self.set_playlist_message(&format!("Ajout impossible : {e}")),
        }
        self.refresh_playlists();
    }
}
