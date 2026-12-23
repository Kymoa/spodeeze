//! Pochettes progressives.

use super::*;

/// Côté des pochettes nettes, en pixels : assez pour une vignette sur un écran agrandi.
const TILE_SIZE: u32 = 384;
/// Au-delà, les vignettes suivantes gardent la miniature (environ 0,6 Mo par pochette nette).
const TILE_MAX: usize = 120;

/// Couleur d'ambiance d'une pochette déjà chargée.
pub(super) fn ambient_of(cover: &slint::Image) -> Option<slint::Color> {
    let pixels = cover.to_rgba8()?;
    let (r, g, b) = crate::theme::ambient(pixels.as_slice().iter().map(|p| (p.r, p.g, p.b)))?;
    Some(slint::Color::from_rgb_u8(r, g, b))
}

fn set_tile_cover(model: &dyn Model<Data = Tile>, i: usize, img: &slint::Image) {
    if let Some(mut tile) = model.row_data(i) {
        tile.cover = img.clone();
        model.set_row_data(i, tile);
    }
}

/// Version nette d'une pochette, réduite depuis la grande image.
fn load_tile(small: &str) -> Option<slint::Image> {
    let img = image::open(scanner::large_cover_path(small)?).ok()?.thumbnail(TILE_SIZE, TILE_SIZE).to_rgb8();
    let (w, h) = img.dimensions();
    Some(slint::Image::from_rgb8(slint::SharedPixelBuffer::clone_from_slice(img.as_raw(), w, h)))
}

impl Ctx {
    /// Pochette nette si elle est prête ; sinon la demande et l'appelant affiche la miniature.
    pub(super) fn tile_cover(&self, path: &Option<String>) -> Option<slint::Image> {
        self.request_tile(path, false)
    }

    /// Même chose pour l'accueil, première page vue : ses vignettes passent devant, sans limite.
    pub(super) fn home_tile_cover(&self, path: &Option<String>) -> Option<slint::Image> {
        self.request_tile(path, true)
    }

    fn request_tile(&self, path: &Option<String>, first: bool) -> Option<slint::Image> {
        let path = path.as_ref()?;
        let ready = self.tile_covers.borrow();
        if let Some(img) = ready.get(path) {
            // Image vide : la grande version n'existe pas.
            return (img.size().width > 0).then(|| img.clone());
        }
        let mut pending = self.tile_pending.borrow_mut();
        if pending.contains(path) {
            return None;
        }
        if first {
            pending.push_front(path.clone());
        } else if ready.len() + pending.len() < TILE_MAX {
            pending.push_back(path.clone());
        }
        None
    }

    /// Libère les pochettes nettes qui ne servent plus, et celles dont la grande version manquait :
    /// « Reconstruire les pochettes » a pu la créer.
    pub(super) fn prune_tile_covers(&self, tracks: &[Track]) {
        let used: HashSet<&str> = tracks.iter().filter_map(|t| t.cover_path.as_deref()).collect();
        self.tile_covers.borrow_mut().retain(|p, img| img.size().width > 0 && used.contains(p.as_str()));
        self.tile_pending.borrow_mut().retain(|p| used.contains(p.as_str()));
    }

    /// Prépare une pochette nette par appel, une fois les miniatures affichées.
    fn sharpen_step(&self) {
        let Some(path) = self.tile_pending.borrow_mut().pop_front() else { return };
        let img = load_tile(&path);
        self.tile_covers.borrow_mut().insert(path.clone(), img.clone().unwrap_or_default());
        let Some(img) = img else { return };
        {
            let (order, all) = (self.albums_order.borrow(), self.albums_all.borrow());
            for (i, &a) in order.iter().enumerate() {
                if all.get(a).is_some_and(|a| a.cover_path.as_ref() == Some(&path)) {
                    set_tile_cover(&*self.albums_page_model, i, &img);
                }
            }
        }
        for (i, a) in self.albums_view.borrow().iter().enumerate() {
            if a.cover_path.as_ref() == Some(&path) {
                set_tile_cover(&*self.albums_model, i, &img);
            }
        }
        let Some(ui) = self.ui.upgrade() else { return };
        let hs = ui.global::<HomeState>();
        let models = [hs.get_recent(), hs.get_favorites(), hs.get_top()];
        for (model, paths) in models.iter().zip(&self.home.borrow().covers) {
            for (i, p) in paths.iter().enumerate() {
                if p.as_ref() == Some(&path) {
                    set_tile_cover(model, i, &img);
                }
            }
        }
    }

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
            self.sharpen_step();
            return;
        }
        let users = self.cover_rows.borrow();
        let album_users = self.album_cover_rows.borrow();
        let page_users = self.albums_page_rows.borrow();
        let mut st = self.state.borrow_mut();
        for (path, img) in loaded {
            if let Some(indices) = page_users.get(&path) {
                for &i in indices {
                    set_tile_cover(&*self.albums_page_model, i, &img);
                }
            }
            if let Some(indices) = album_users.get(&path) {
                for &i in indices {
                    set_tile_cover(&*self.albums_model, i, &img);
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
