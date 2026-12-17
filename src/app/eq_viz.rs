//! Égaliseur et visualiseur.

use super::*;

impl Ctx {
    /// Aligne les curseurs, l'interrupteur et le préréglage affichés sur les réglages réels.
    /// Les lignes sont modifiées sur place (pas de nouveau modèle) pour ne pas interrompre
    /// un glissement en cours.
    pub(super) fn eq_sync_ui(&self) {
        let gains = self.eq.gains();
        for (i, g) in gains.iter().enumerate() {
            if let Some(mut row) = self.eq_model.row_data(i) {
                if row.gain != *g {
                    row.gain = *g;
                    self.eq_model.set_row_data(i, row);
                }
            }
        }
        if let Some(ui) = self.ui.upgrade() {
            let es = ui.global::<EqState>();
            es.set_enabled(self.eq.enabled());
            es.set_preset_index(eq::preset_index(&gains) as i32);
        }
    }

    pub(super) fn eq_persist(&self) {
        let _ = self.db.set_setting("eq_enabled", if self.eq.enabled() { "1" } else { "0" });
        let _ = self.db.set_setting("eq_gains", &eq::format_gains(&self.eq.gains()));
    }

    pub(super) fn eq_changed(&self) {
        self.eq_sync_ui();
        self.eq_persist();
    }

    /// Appelée ~30 fois par seconde ; ne travaille que si la page Visualiseur est affichée
    /// et qu'un morceau joue réellement.
    pub(super) fn tick_visualizer(&self) {
        self.tick_sleep();
        self.mods_tick();
        self.tick_toast();
        self.load_covers_step();
        let Some(ui) = self.ui.upgrade() else { return };
        let page = ui.get_current_page();
        // Rafraîchit les statistiques à l'arrivée sur leur page.
        let previous = self.last_page.replace(page);
        if previous != PAGE_STATS && page == PAGE_STATS {
            self.refresh_stats();
        }
        if previous != PAGE_HOME && page == PAGE_HOME {
            self.refresh_home();
        }
        if page != PAGE_VISUALIZER {
            return;
        }
        {
            let p = self.play.borrow();
            if !p.active || p.paused {
                return;
            }
        }
        let vs = ui.global::<VizState>();
        let mut samples = vec![0.0f32; visualizer::FFT_SIZE];
        self.tap.snapshot(&mut samples);

        match vs.get_mode() {
            2 => vs.set_wide_path(visualizer::wave_path(&samples, 1000.0, 400.0, 256).into()),
            mode => {
                let raw = self.analyzer.borrow_mut().bands(&samples, self.tap.sample_rate(), visualizer::BANDS);
                let levels = {
                    let mut l = self.levels.borrow_mut();
                    for (old, new) in l.iter_mut().zip(raw) {
                        *old = visualizer::smooth(*old, new);
                    }
                    l.clone()
                };
                match mode {
                    0 => vs.set_bars(ModelRc::new(VecModel::from(visualizer::halve(&levels)))),
                    1 => vs.set_wide_path(visualizer::spectrum_path(&levels, 1000.0, 400.0).into()),
                    _ => vs.set_circle_path(visualizer::circle_path(&levels, 400.0).into()),
                }
            }
        }
    }
}
