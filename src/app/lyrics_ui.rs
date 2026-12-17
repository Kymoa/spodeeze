//! Paroles.

use super::*;

impl Ctx {
    pub(super) fn lyrics_key(track: &Track) -> String {
        format!("lyrics_path:{}", track.id)
    }

    pub(super) fn set_lyrics_view(&self, lines: Vec<LyricLine>, status: &str) {
        if let Some(ui) = self.ui.upgrade() {
            let ls = ui.global::<LyricsState>();
            ls.set_lines(ModelRc::new(VecModel::from(lines)));
            ls.set_status(status.into());
        }
    }

    /// Cherche les paroles du morceau en cours : fichier choisi manuellement, sinon
    /// `.lrc` du même nom dans le même dossier. Rien n'est inventé en leur absence.
    pub(super) fn load_lyrics(&self) {
        let track = self.play.borrow().current.clone();
        let Some(track) = track else { return };
        let saved = self
            .db
            .get_setting(&Self::lyrics_key(&track))
            .ok()
            .flatten()
            .map(PathBuf::from)
            .filter(|p| p.is_file());
        let path = saved.or_else(|| lyrics::find_sibling(Path::new(&track.path)));
        let loaded = match path {
            None => Err("Aucun fichier de paroles (.lrc) trouvé pour ce morceau.".to_string()),
            Some(p) => lyrics::load(&p).and_then(|l| {
                if l.is_empty() {
                    Err("Ce fichier .lrc ne contient aucune ligne synchronisée.".to_string())
                } else {
                    Ok(l)
                }
            }),
        };
        match loaded {
            Ok(l) => {
                *self.lyr.borrow_mut() = LyricsCtx { lyrics: Some(l), index: None };
                self.set_lyrics_view(Vec::new(), "");
                self.render_lyrics(None);
            }
            Err(msg) => {
                *self.lyr.borrow_mut() = LyricsCtx::default();
                self.set_lyrics_view(Vec::new(), &msg);
            }
        }
    }

    pub(super) fn render_lyrics(&self, idx: Option<usize>) {
        let window = {
            let l = self.lyr.borrow();
            match &l.lyrics {
                Some(ly) => ly.window(idx, LYRICS_RADIUS),
                None => return,
            }
        };
        let lines: Vec<LyricLine> = window
            .into_iter()
            .enumerate()
            .map(|(k, (text, current))| LyricLine {
                text: text.into(),
                current,
                distance: (k as i32 - LYRICS_RADIUS as i32).abs(),
            })
            .collect();
        self.set_lyrics_view(lines, "");
    }

    /// Met à jour la ligne en cours ; ne redessine que lorsqu'elle change.
    pub(super) fn update_lyrics(&self, pos: Duration) {
        let idx = {
            let l = self.lyr.borrow();
            let Some(ly) = &l.lyrics else { return };
            let idx = ly.current_index(pos.as_millis() as i64);
            if idx == l.index {
                return;
            }
            idx
        };
        self.lyr.borrow_mut().index = idx;
        self.render_lyrics(idx);
    }

    /// Recherche manuelle d'un fichier de paroles, mémorisée pour ce morceau.
    pub(super) fn choose_lyrics_file(&self) {
        let track = self.play.borrow().current.clone();
        let Some(track) = track else { return };
        let Some(path) = rfd::FileDialog::new()
            .add_filter("Paroles synchronisées", &["lrc"])
            .pick_file()
        else {
            return;
        };
        if let Err(e) = self.db.set_setting(&Self::lyrics_key(&track), &path.to_string_lossy()) {
            self.set_lyrics_view(Vec::new(), &format!("Enregistrement du choix impossible : {e}"));
            return;
        }
        self.load_lyrics();
        let pos = self.play.borrow().position;
        self.update_lyrics(pos);
    }
}
