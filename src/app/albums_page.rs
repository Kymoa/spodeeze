//! Page Albums.

use super::*;

impl Ctx {
    /// Regroupe toute la bibliothèque par (artiste, album).
    pub(super) fn rebuild_albums_all(&self) {
        let st = self.state.borrow();
        let mut tracks: Vec<&Track> = st.all.iter().collect();
        tracks.sort_by_key(|t| (t.track_no.unwrap_or(u32::MAX), t.title.to_lowercase()));
        let mut index: HashMap<(String, String), usize> = HashMap::new();
        let mut out: Vec<AlbumFull> = Vec::new();
        for t in tracks {
            let idx = *index.entry((t.artist.clone(), t.album.clone())).or_insert_with(|| {
                out.push(AlbumFull {
                    artist: t.artist.clone(),
                    album: t.album.clone(),
                    year: t.year,
                    cover_path: t.cover_path.clone(),
                    ids: Vec::new(),
                    total_secs: 0,
                    added_at: 0,
                });
                out.len() - 1
            });
            let a = &mut out[idx];
            a.ids.push(t.id);
            a.total_secs += t.duration_secs as i64;
            a.added_at = a.added_at.max(t.added_at);
            if a.year.is_none() {
                a.year = t.year;
            }
            if a.cover_path.is_none() {
                a.cover_path = t.cover_path.clone();
            }
        }
        *self.albums_all.borrow_mut() = out;
    }

    /// Applique recherche et tri, puis met à jour la grille de la page Albums.
    pub(super) fn show_albums(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let all = self.albums_all.borrow();
        let words: Vec<String> =
            self.album_query.borrow().split_whitespace().map(|w| w.to_lowercase()).collect();
        let mut order: Vec<usize> = (0..all.len())
            .filter(|&i| {
                let a = &all[i];
                words.iter().all(|w| {
                    a.album.to_lowercase().contains(w) || a.artist.to_lowercase().contains(w)
                })
            })
            .collect();
        match self.album_sort.get() {
            1 => order.sort_by_cached_key(|&i| (all[i].artist.to_lowercase(), all[i].album.to_lowercase())),
            2 => order.sort_by(|&a, &b| {
                all[b]
                    .year
                    .cmp(&all[a].year)
                    .then_with(|| all[a].album.to_lowercase().cmp(&all[b].album.to_lowercase()))
            }),
            3 => order.sort_by(|&a, &b| {
                all[b]
                    .added_at
                    .cmp(&all[a].added_at)
                    .then_with(|| all[a].album.to_lowercase().cmp(&all[b].album.to_lowercase()))
            }),
            // Sur les textes affichés, sinon les albums sans nom semblent mal rangés.
            _ => order.sort_by_cached_key(|&i| {
                let (title, subtitle) = tile_texts(&all[i].album, &all[i].artist);
                (title.to_lowercase(), subtitle.to_lowercase())
            }),
        }

        let mut rows_map: HashMap<String, Vec<usize>> = HashMap::new();
        let mut pending: Vec<String> = Vec::new();
        let tiles: Vec<Tile> = {
            let st = self.state.borrow();
            order
                .iter()
                .enumerate()
                .map(|(pos, &i)| {
                    let a = &all[i];
                    let cover = self.tile_cover(&a.cover_path).unwrap_or_else(|| match &a.cover_path {
                        Some(p) => match st.covers.get(p) {
                            Some(img) => img.clone(),
                            None => {
                                rows_map.entry(p.clone()).or_default().push(pos);
                                pending.push(p.clone());
                                slint::Image::default()
                            }
                        },
                        None => slint::Image::default(),
                    });
                    let n = a.ids.len();
                    let (title, subtitle) = tile_texts(&a.album, &a.artist);
                    Tile {
                        title: title.into(),
                        subtitle: format!("{} · {} titre{}", subtitle, n, if n > 1 { "s" } else { "" }).into(),
                        cover,
                        favorite: false,
                    }
                })
                .collect()
        };
        {
            let mut queue = self.cover_pending.borrow_mut();
            let mut queued = self.cover_queued.borrow_mut();
            for p in pending {
                if queued.insert(p.clone()) {
                    queue.push_back(p);
                }
            }
        }
        let (shown, total) = (order.len(), all.len());
        drop(all);
        self.albums_page_model.set_vec(tiles);
        *self.albums_page_rows.borrow_mut() = rows_map;
        *self.albums_order.borrow_mut() = order;
        let count = if shown == total {
            format!("{total} album{}", if total > 1 { "s" } else { "" })
        } else {
            format!("{shown} sur {total} albums")
        };
        ui.global::<AlbumsState>().set_count(count.into());
    }

    /// Met à jour (ou ferme) la page détail de l'album ouvert.
    pub(super) fn refresh_album_detail(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let al = ui.global::<AlbumsState>();
        let key = self.album_open.borrow().clone();
        let Some((artist, album)) = key else {
            al.set_detail_open(false);
            return;
        };
        let found = {
            let all = self.albums_all.borrow();
            all.iter().find(|a| a.artist == artist && a.album == album).map(|a| {
                (a.ids.clone(), a.year, a.total_secs, a.cover_path.clone())
            })
        };
        let Some((ids, year, total_secs, cover_path)) = found else {
            // L'album a disparu de la bibliothèque (dossier retiré...).
            *self.album_open.borrow_mut() = None;
            al.set_detail_open(false);
            return;
        };
        let rows: Vec<TrackRow> = {
            let mut st = self.state.borrow_mut();
            let State { all, covers, .. } = &mut *st;
            ids.iter()
                .filter_map(|id| all.iter().find(|t| t.id == *id))
                .map(|t| to_row(t, covers))
                .collect()
        };
        let n = ids.len();
        let meta = format!(
            "{}{} titre{} · {}",
            year.map(|y| format!("{y} · ")).unwrap_or_default(),
            n,
            if n > 1 { "s" } else { "" },
            statistics::format_listening_time(total_secs)
        );
        al.set_detail_title(album.as_str().into());
        al.set_detail_artist(artist.as_str().into());
        al.set_detail_meta(meta.into());
        al.set_detail_cover(load_cover_large(&cover_path));
        al.set_detail_tracks(ModelRc::new(VecModel::from(rows)));
        al.set_detail_open(true);
        *self.album_detail_ids.borrow_mut() = ids;
    }

    /// Les morceaux que l'écran range sous cet album et cet artiste.
    pub(super) fn album_track_ids(&self, artist: &str, album: &str) -> Vec<i64> {
        self.state.borrow().all.iter().filter(|t| t.artist == artist && t.album == album).map(|t| t.id).collect()
    }

    pub(super) fn album_key_at(&self, pos: usize) -> Option<(String, String)> {
        let order = self.albums_order.borrow();
        let all = self.albums_all.borrow();
        order.get(pos).and_then(|&i| all.get(i)).map(|a| (a.artist.clone(), a.album.clone()))
    }

    pub(super) fn album_open_at(&self, pos: usize) {
        if let Some(key) = self.album_key_at(pos) {
            *self.album_open.borrow_mut() = Some(key);
            self.refresh_album_detail();
        }
    }

    pub(super) fn album_close(&self) {
        *self.album_open.borrow_mut() = None;
        self.refresh_album_detail();
    }

    /// Bouton lecture d'une tuile : joue l'album sans l'ouvrir.
    pub(super) fn album_play_tile(&self, pos: usize) {
        let ids = {
            let order = self.albums_order.borrow();
            let all = self.albums_all.borrow();
            order.get(pos).and_then(|&i| all.get(i)).map(|a| a.ids.clone())
        };
        if let Some(ids) = ids {
            self.play_ids(ids, 0);
        }
    }

    pub(super) fn album_play_all(&self) {
        let ids = self.album_detail_ids.borrow().clone();
        self.play_ids(ids, 0);
    }

    pub(super) fn album_shuffle_all(&self) {
        let ids = self.album_detail_ids.borrow().clone();
        if ids.is_empty() {
            return;
        }
        self.queue.borrow_mut().set_shuffle(true);
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<PlayerState>().set_shuffle_on(true);
        }
        // Départ sur un morceau tiré au hasard (horloge système, sans dépendance).
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos() as usize)
            .unwrap_or(0);
        let n = ids.len();
        self.play_ids(ids, nanos % n);
    }

    pub(super) fn album_play_track(&self, i: usize) {
        let ids = self.album_detail_ids.borrow().clone();
        self.play_ids(ids, i);
    }

    pub(super) fn album_toggle_favorite(&self, i: usize) {
        let id = self.album_detail_ids.borrow().get(i).copied();
        if let Some(id) = id {
            self.toggle_favorite(id);
            self.refresh_album_detail();
        }
    }

    pub(super) fn album_add_all_to(&self, playlist_index: usize) {
        let ids = self.album_detail_ids.borrow().clone();
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<PlaylistState>().set_target_index(playlist_index as i32);
            self.add_to_target_playlist(&ids);
        }
    }

    pub(super) fn album_add_track_to(&self, i: usize, playlist_index: usize) {
        let id = self.album_detail_ids.borrow().get(i).copied();
        if let (Some(id), Some(ui)) = (id, self.ui.upgrade()) {
            ui.global::<PlaylistState>().set_target_index(playlist_index as i32);
            self.add_to_target_playlist(&[id]);
        }
    }

    /// Choisir une image comme pochette de l'album ouvert.
    pub(super) fn album_choose_cover(&self) {
        let key = self.album_open.borrow().clone();
        let Some((artist, album)) = key else { return };
        let Some(path) = rfd::FileDialog::new().add_filter("Images", &["png", "jpg", "jpeg"]).pick_file()
        else {
            return;
        };
        match scanner::import_cover(&path, &self.cover_dir) {
            Ok(cover) => match self.db.set_covers(&self.album_track_ids(&artist, &album), &cover) {
                Ok(()) => {
                    self.reload();
                    self.toast("Pochette de l'album mise à jour");
                }
                Err(e) => self.toast(&format!("Pochette impossible : {e}")),
            },
            Err(e) => self.toast(&e),
        }
    }
}
