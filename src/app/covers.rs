//! Pochettes progressives.

use super::*;

impl Ctx {
    /// Charge quelques pochettes par appel (~30 fois par seconde) et les place dans la liste.
    pub(super) fn load_covers_step(&self) {
        let mut loaded: Vec<(String, slint::Image)> = Vec::new();
        {
            let mut queue = self.cover_pending.borrow_mut();
            for _ in 0..40 {
                let Some(path) = queue.pop_front() else { break };
                self.cover_queued.borrow_mut().remove(&path);
                let cached = self.state.borrow().covers.get(&path).cloned();
                let img = cached.unwrap_or_else(|| {
                    slint::Image::load_from_path(Path::new(&path)).unwrap_or_default()
                });
                loaded.push((path, img));
            }
        }
        if loaded.is_empty() {
            return;
        }
        let users = self.cover_rows.borrow();
        let album_users = self.album_cover_rows.borrow();
        let page_users = self.albums_page_rows.borrow();
        let mut st = self.state.borrow_mut();
        for (path, img) in loaded {
            if let Some(indices) = page_users.get(&path) {
                for &i in indices {
                    if let Some(mut tile) = self.albums_page_model.row_data(i) {
                        tile.cover = img.clone();
                        self.albums_page_model.set_row_data(i, tile);
                    }
                }
            }
            if let Some(indices) = album_users.get(&path) {
                for &i in indices {
                    if let Some(mut tile) = self.albums_model.row_data(i) {
                        tile.cover = img.clone();
                        self.albums_model.set_row_data(i, tile);
                    }
                }
            }
            if let Some(indices) = users.get(&path) {
                for &i in indices {
                    if let Some(mut row) = self.rows_model.row_data(i) {
                        row.cover = img.clone();
                        self.rows_model.set_row_data(i, row);
                    }
                }
            }
            st.covers.insert(path, img);
        }
    }
}
