//! Touches multimédia de Windows et vignette de contrôle (volume / médias) : lecture, pause,
//! précédent, suivant. Windows affiche aussi le titre et l'artiste en cours.

use crate::app::{MainWindow, PlayerState};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use slint::ComponentHandle;
use souvlaki::{MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, MediaPosition, PlatformConfig};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

struct Shown {
    title: String,
    artist: String,
    playing: bool,
    has_track: bool,
}

/// Branche les touches multimédia. À appeler quand la fenêtre est affichée.
/// Retourne le minuteur qui met à jour la vignette Windows (à garder en vie).
pub fn start(ui: &MainWindow) -> Option<slint::Timer> {
    let hwnd = match ui.window().window_handle().window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(h) => h.hwnd.get() as *mut std::ffi::c_void,
        _ => return None,
    };
    let mut controls = MediaControls::new(PlatformConfig {
        dbus_name: "spodeeze",
        display_name: "Spodeeze",
        hwnd: Some(hwnd),
    })
    .ok()?;
    let weak = ui.as_weak();
    controls
        .attach(move |event| {
            let _ = weak.upgrade_in_event_loop(move |ui| {
                let ps = ui.global::<PlayerState>();
                match event {
                    MediaControlEvent::Toggle => ps.invoke_play_pause(),
                    MediaControlEvent::Play if !ps.get_playing() => ps.invoke_play_pause(),
                    MediaControlEvent::Pause if ps.get_playing() => ps.invoke_play_pause(),
                    MediaControlEvent::Next => ps.invoke_next(),
                    MediaControlEvent::Previous => ps.invoke_previous(),
                    _ => {}
                }
            });
        })
        .ok()?;

    let controls = Rc::new(RefCell::new(controls));
    let last: Rc<RefCell<Option<Shown>>> = Rc::new(RefCell::new(None));
    let weak = ui.as_weak();
    let timer = slint::Timer::default();
    timer.start(slint::TimerMode::Repeated, Duration::from_millis(500), move || {
        let Some(ui) = weak.upgrade() else { return };
        let ps = ui.global::<PlayerState>();
        let now = Shown {
            title: ps.get_now_title().to_string(),
            artist: ps.get_now_artist().to_string(),
            playing: ps.get_playing(),
            has_track: ps.get_has_track(),
        };
        let mut last = last.borrow_mut();
        let same = last.as_ref().is_some_and(|l| {
            l.title == now.title && l.artist == now.artist && l.playing == now.playing && l.has_track == now.has_track
        });
        if same {
            return;
        }
        let mut c = controls.borrow_mut();
        if now.has_track {
            let _ = c.set_metadata(MediaMetadata {
                title: Some(&now.title),
                artist: Some(&now.artist),
                album: None,
                cover_url: None,
                duration: Some(Duration::from_secs_f32(ps.get_duration_secs().max(0.0))),
            });
            let progress = Some(MediaPosition(Duration::from_secs_f32(ps.get_position_secs().max(0.0))));
            let _ = c.set_playback(if now.playing {
                MediaPlayback::Playing { progress }
            } else {
                MediaPlayback::Paused { progress }
            });
        } else {
            let _ = c.set_playback(MediaPlayback::Stopped);
        }
        *last = Some(now);
    });
    Some(timer)
}
