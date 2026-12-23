//! Mini-lecteur, statistiques, réglages.

use super::*;

fn listens(n: i64) -> String {
    format!("{n} écoute{}", if n > 1 { "s" } else { "" })
}

impl Ctx {
    /// Recopie l'état de lecture dans la fenêtre du mini-lecteur.
    pub(super) fn sync_mini(&self) {
        let Some(mini) = self.mini.upgrade() else { return };
        let p = self.play.borrow();
        match &p.current {
            Some(t) => {
                mini.set_has_track(true);
                mini.set_track_title(t.title.as_str().into());
                mini.set_track_artist(t.artist.as_str().into());
                let cover = load_cover(&mut self.state.borrow_mut().covers, &t.cover_path);
                mini.set_cover(cover);
                mini.set_duration_secs(t.duration_secs as f32);
                mini.set_duration_text(format_duration(t.duration_secs).into());
            }
            None => mini.set_has_track(false),
        }
        mini.set_playing(p.active && !p.paused);
        mini.set_position_secs(p.position.as_secs_f32());
        mini.set_position_text(format_duration(p.position.as_secs() as u32).into());
    }

    pub(super) fn sync_mini_position(&self, d: Duration) {
        if let Some(mini) = self.mini.upgrade() {
            mini.set_position_secs(d.as_secs_f32());
            mini.set_position_text(format_duration(d.as_secs() as u32).into());
        }
    }

    /// Mode compact : la fenêtre principale est masquée, le mini-lecteur s'affiche.
    pub(super) fn open_mini(&self) {
        self.sync_mini();
        if let Some(mini) = self.mini.upgrade() {
            let _ = mini.show();
        }
        if let Some(ui) = self.ui.upgrade() {
            let _ = ui.hide();
        }
    }

    /// Retour au lecteur complet (la fenêtre principale est affichée avant de masquer l'autre).
    pub(super) fn close_mini(&self) {
        if let Some(ui) = self.ui.upgrade() {
            let _ = ui.show();
        }
        if let Some(mini) = self.mini.upgrade() {
            let _ = mini.hide();
        }
    }

    pub(super) fn set_volume(&self, v: f32) {
        self.audio.send(AudioCommand::SetVolume(v));
        // Sauvegarde sans écrire à chaque micro-mouvement du curseur.
        if (v - self.saved_volume.get()).abs() >= 0.02 {
            self.saved_volume.set(v);
            let _ = self.db.set_setting("volume", &format!("{v:.2}"));
        }
    }

    pub(super) fn reset_listen(&self) {
        let mut p = self.play.borrow_mut();
        p.listen_id = None;
        p.listened = Duration::ZERO;
        p.last_pos = Duration::ZERO;
        p.saved_secs = 0;
    }

    /// Enregistre la durée finale écoutée de la piste qui se termine.
    pub(super) fn finish_listen(&self) {
        let (id, secs) = {
            let p = self.play.borrow();
            (p.listen_id, p.listened.as_secs())
        };
        if let Some(id) = id {
            let _ = self.db.update_listen_seconds(id, secs as i64);
        }
    }

    /// Cumule le temps réellement écouté et enregistre l'écoute dans l'historique.
    pub(super) fn track_listen(&self, d: Duration) {
        let mut to_record: Option<(i64, u64)> = None;
        let mut to_update: Option<(i64, u64)> = None;
        {
            let mut p = self.play.borrow_mut();
            if let Some(delta) = d.checked_sub(p.last_pos) {
                // Un grand écart = saut dans le morceau : ne compte pas comme écoute.
                if delta < Duration::from_secs(1) {
                    p.listened += delta;
                }
            }
            p.last_pos = d;
            let secs = p.listened.as_secs();
            let duration = p.current.as_ref().map(|t| t.duration_secs as u64).unwrap_or(0);
            let track_id = p.current.as_ref().map(|t| t.id);
            match (p.listen_id, track_id) {
                (None, Some(tid)) if statistics::counts_as_listen(secs, duration) => {
                    to_record = Some((tid, secs));
                }
                (Some(id), _) if secs >= p.saved_secs + 10 => to_update = Some((id, secs)),
                _ => {}
            }
        }
        if let Some((tid, secs)) = to_record {
            if let Ok(id) = self.db.record_listen(tid, secs as i64) {
                let mut p = self.play.borrow_mut();
                p.listen_id = Some(id);
                p.saved_secs = secs;
            }
        }
        if let Some((id, secs)) = to_update {
            if self.db.update_listen_seconds(id, secs as i64).is_ok() {
                self.play.borrow_mut().saved_secs = secs;
            }
        }
    }

    pub(super) fn refresh_stats(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let ss = ui.global::<StatsState>();
        // Période : 0 = 7 jours, 1 = 30 jours, 2 = depuis toujours.
        let period = ss.get_period();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let since = match period {
            0 => now - 7 * 86_400,
            1 => now - 30 * 86_400,
            _ => 0,
        };
        let (count, secs) = self.db.listen_totals(since).unwrap_or((0, 0));
        ss.set_listens(count.to_string().into());
        ss.set_time(statistics::format_listening_time(secs).into());
        ss.set_summary(
            format!("{} · {} d'écoute", listens(count), statistics::format_listening_time(secs)).into(),
        );
        let to_model = |entries: Vec<StatEntry>| {
            let rows: Vec<StatRow> = entries
                .iter()
                .map(|e| StatRow {
                    label: e.label.as_str().into(),
                    sublabel: e.sublabel.as_str().into(),
                    value: format!("{} · {}", listens(e.count), statistics::format_listening_time(e.seconds))
                        .into(),
                })
                .collect();
            ModelRc::new(VecModel::from(rows))
        };
        ss.set_tracks(to_model(self.db.top_tracks(10, since).unwrap_or_default()));
        ss.set_artists(to_model(self.db.top_artists(10, since).unwrap_or_default()));
        ss.set_albums(to_model(self.db.top_albums(10, since).unwrap_or_default()));
        let recent: Vec<StatRow> = self
            .db
            .recent_listens(30)
            .unwrap_or_default()
            .iter()
            .map(|r| StatRow {
                label: r.title.as_str().into(),
                sublabel: format!("{} · {}", r.artist, r.when).into(),
                value: "".into(),
            })
            .collect();
        ss.set_recent(ModelRc::new(VecModel::from(recent)));
        const JOURS: [&str; 7] = ["Dim", "Lun", "Mar", "Mer", "Jeu", "Ven", "Sam"];
        let days: u32 = if period == 0 { 7 } else { 30 };
        ss.set_chart_title(format!("Écoutes des {days} derniers jours").into());
        let week = self.db.listens_per_day(days).unwrap_or_default();
        let max = week.iter().map(|(_, c)| *c).max().unwrap_or(0).max(1);
        let bars: Vec<DayBar> = week
            .iter()
            .enumerate()
            .map(|(i, (d, c))| DayBar {
                label: if days == 7 {
                    JOURS[(*d as usize) % 7].into()
                } else if (week.len() - 1 - i).is_multiple_of(5) {
                    format!("-{}j", week.len() - 1 - i).into()
                } else {
                    "".into()
                },
                count: *c as i32,
                ratio: *c as f32 / max as f32,
            })
            .collect();
        ss.set_week(ModelRc::new(VecModel::from(bars)));
    }
}
