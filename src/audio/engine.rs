//! Moteur audio : un thread dédié possède la sortie audio (rodio/cpal) et reçoit des
//! commandes par canal. Il renvoie des événements (position, fin de piste, erreurs).
//! Il est indépendant de l'interface : changer de page ne coupe jamais la lecture.
//!
//! Si Windows invalide la sortie audio (changement de périphérique par défaut, casque
//! débranché, changement de fréquence...), la sortie est rouverte (plusieurs tentatives) et la
//! piste reprend là où elle en était. Les erreurs tardives d'une ancienne sortie sont ignorées.

use super::eq::EqShared;
use super::processor::Processed;
use super::tap::SampleTap;
use rodio::{Decoder, DeviceSinkBuilder, MixerDeviceSink, Player};
use std::fs::File;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const DEFAULT_VOLUME: f32 = 0.8;

/// Nombre de tentatives de réouverture de la sortie avant d'abandonner.
const REOPEN_ATTEMPTS: u32 = 6;

pub enum AudioCommand {
    /// Lit ce fichier (remplace la piste en cours).
    Play(String),
    Pause,
    Resume,
    Stop,
    Seek(Duration),
    /// Volume linéaire de 0.0 à 1.0.
    SetVolume(f32),
    /// Vitesse de lecture (1.0 = normale ; modifie aussi la hauteur du son).
    SetSpeed(f32),
    /// Durée du fondu d'entrée et de sortie, en secondes (0 = désactivé).
    SetFade(f32),
    /// Durée de la piste en cours (nécessaire au fondu de sortie).
    SetDuration(Duration),
    /// Gain propre à la piste (égalisation du volume), multiplicateur linéaire.
    SetGain(String, f32),
}

pub enum AudioEvent {
    Position(Duration),
    /// La piste est arrivée à son terme naturellement.
    Ended,
    /// La piste demandée n'a pas pu démarrer (fichier absent, format non pris en charge...).
    PlayFailed(String),
    /// Information non bloquante (ex. déplacement impossible dans ce format).
    Notice(String),
}

#[derive(Clone)]
pub struct AudioHandle {
    tx: mpsc::Sender<AudioCommand>,
}

impl AudioHandle {
    pub fn send(&self, cmd: AudioCommand) {
        let _ = self.tx.send(cmd);
    }
}

/// Démarre le thread audio. Les événements sont à lire sur le récepteur retourné.
pub fn spawn(eq: Arc<EqShared>, tap: Arc<SampleTap>) -> (AudioHandle, mpsc::Receiver<AudioEvent>) {
    let (cmd_tx, cmd_rx) = mpsc::channel();
    let (ev_tx, ev_rx) = mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("spodeeze-audio".into())
        .spawn(move || run(cmd_rx, ev_tx, eq, tap));
    if let Err(e) = spawned {
        eprintln!("Impossible de démarrer le thread audio : {e}");
    }
    (AudioHandle { tx: cmd_tx }, ev_rx)
}

/// Facteur de fondu (0 à 1) : montée au début de la piste, descente avant sa fin.
fn fade_factor(pos: Duration, duration: Option<Duration>, fade_secs: f32) -> f32 {
    if fade_secs <= 0.0 {
        return 1.0;
    }
    let fade_in = (pos.as_secs_f32() / fade_secs).clamp(0.0, 1.0);
    // Durée inconnue (0) : pas de fondu de fin. La durée est arrondie à la seconde inférieure :
    // on ajoute une seconde pour ne pas couper la toute fin du morceau.
    let fade_out = match duration {
        Some(d) if !d.is_zero() => ((d.as_secs_f32() + 1.0 - pos.as_secs_f32()) / fade_secs).clamp(0.0, 1.0),
        _ => 1.0,
    };
    fade_in.min(fade_out)
}

fn load(player: &Player, path: &str, eq: &Arc<EqShared>, tap: &Arc<SampleTap>) -> Result<(), String> {
    let file = File::open(path).map_err(|e| format!("Fichier inaccessible ({path}) : {e}"))?;
    let source = Decoder::try_from(file)
        .map_err(|e| format!("Format non pris en charge ou fichier corrompu ({path}) : {e}"))?;
    // Égaliseur puis copie du signal pour le visualiseur.
    player.append(Processed::new(source, eq.clone(), tap.clone()));
    Ok(())
}

/// Ouvre la sortie sur le périphérique par défaut. En cas d'erreur de flux (périphérique
/// invalidé), `lost` passe à `true`. Chaque sortie a un numéro de génération : les erreurs
/// tardives d'une sortie déjà remplacée sont ignorées (sinon elles relanceraient en boucle la
/// réouverture).
fn open_device(lost: &Arc<AtomicBool>, generation: &Arc<AtomicUsize>) -> Result<MixerDeviceSink, String> {
    let mine = generation.fetch_add(1, Ordering::SeqCst) + 1;
    let flag = lost.clone();
    let current = generation.clone();
    let mut sink = DeviceSinkBuilder::from_default_device()
        .map_err(|e| format!("Sortie audio indisponible : {e}"))?
        .with_error_callback(move |_err| {
            if current.load(Ordering::SeqCst) == mine {
                flag.store(true, Ordering::Relaxed);
            }
        })
        .open_stream()
        .map_err(|e| format!("Sortie audio indisponible : {e}"))?;
    // Pas de message console quand une sortie est remplacée.
    sink.log_on_drop(false);
    Ok(sink)
}

fn run(
    rx: mpsc::Receiver<AudioCommand>,
    ev: mpsc::Sender<AudioEvent>,
    eq: Arc<EqShared>,
    tap: Arc<SampleTap>,
) {
    let lost = Arc::new(AtomicBool::new(false));
    let generation = Arc::new(AtomicUsize::new(0));
    // La sortie doit vivre aussi longtemps que la lecture. Le lecteur (`player`) est
    // toujours détruit avant elle.
    let mut device: Option<MixerDeviceSink> = match open_device(&lost, &generation) {
        Ok(d) => Some(d),
        Err(msg) => {
            let _ = ev.send(AudioEvent::Notice(msg));
            None
        }
    };
    let mut player: Option<Player> = None;
    let mut volume = DEFAULT_VOLUME;
    let mut speed = 1.0f32;
    let mut fade_secs = 0.0f32;
    let mut duration: Option<Duration> = None;
    let mut gain = 1.0f32;
    let mut applied = -1.0f32; // dernier volume réellement appliqué
    let mut active = false; // une piste est chargée et n'est pas terminée
    let mut paused = false;
    let mut current_path: Option<String> = None;
    let mut last_pos = Duration::ZERO;
    // Réouverture planifiée de la sortie après une perte
    let mut reopen_at: Option<Instant> = None;
    let mut reopen_attempts: u32 = 0;

    loop {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(AudioCommand::Play(path)) => {
                player = None; // arrête la piste précédente
                duration = None;
                gain = 1.0;
                applied = -1.0;
                active = false;
                paused = false;
                reopen_at = None;
                let mut open_error: Option<String> = None;
                if device.is_none() {
                    // Nouvelle tentative (périphérique branché ou rétabli depuis).
                    match open_device(&lost, &generation) {
                        Ok(d) => device = Some(d),
                        Err(e) => open_error = Some(e),
                    }
                }
                match &device {
                    None => {
                        let msg = open_error.unwrap_or_else(|| "Aucune sortie audio disponible.".into());
                        let _ = ev.send(AudioEvent::PlayFailed(msg));
                    }
                    Some(dev) => {
                        let p = Player::connect_new(dev.mixer());
                        p.set_volume(volume * fade_factor(Duration::ZERO, duration, fade_secs) * gain);
                        p.set_speed(speed);
                        match load(&p, &path, &eq, &tap) {
                            Ok(()) => {
                                player = Some(p);
                                active = true;
                                current_path = Some(path);
                                last_pos = Duration::ZERO;
                                let _ = ev.send(AudioEvent::Position(Duration::ZERO));
                            }
                            Err(msg) => {
                                let _ = ev.send(AudioEvent::PlayFailed(msg));
                            }
                        }
                    }
                }
            }
            Ok(AudioCommand::Pause) => {
                paused = true;
                if let Some(p) = &player {
                    p.pause();
                }
            }
            Ok(AudioCommand::Resume) => {
                paused = false;
                if let Some(p) = &player {
                    p.play();
                }
            }
            Ok(AudioCommand::Stop) => {
                player = None;
                active = false;
                paused = false;
                current_path = None;
            }
            Ok(AudioCommand::Seek(pos)) => {
                if let Some(p) = &player {
                    if p.try_seek(pos).is_err() {
                        let _ = ev.send(AudioEvent::Notice(
                            "Le déplacement dans le morceau n'est pas pris en charge pour ce fichier.".into(),
                        ));
                    } else {
                        last_pos = pos;
                    }
                }
            }
            Ok(AudioCommand::SetVolume(v)) => {
                volume = v.clamp(0.0, 5.0);
                applied = -1.0; // forcé au prochain tour
            }
            Ok(AudioCommand::SetSpeed(s)) => {
                speed = s.clamp(0.25, 3.0);
                if let Some(p) = &player {
                    p.set_speed(speed);
                }
            }
            Ok(AudioCommand::SetFade(f)) => {
                fade_secs = f.clamp(0.0, 12.0);
                applied = -1.0;
            }
            Ok(AudioCommand::SetDuration(d)) => duration = Some(d),
            Ok(AudioCommand::SetGain(for_path, g)) => {
                // Ignoré si la piste a changé entre-temps.
                if current_path.as_deref() == Some(for_path.as_str()) {
                    gain = g.clamp(0.05, 4.0);
                    applied = -1.0;
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break, // l'application se ferme
        }

        // Sortie audio invalidée par le système : on détruit l'ancienne et on planifie la
        // réouverture.
        if lost.swap(false, Ordering::Relaxed) {
            player = None;
            device = None;
            reopen_attempts = 0;
            reopen_at = Some(Instant::now());
        }

        // Réouverture (plusieurs tentatives espacées) puis reprise de la piste.
        if let Some(at) = reopen_at {
            if Instant::now() >= at {
                match open_device(&lost, &generation) {
                    Ok(d) => {
                        device = Some(d);
                        reopen_at = None;
                        if active {
                            let resumed = match (&device, &current_path) {
                                (Some(dev), Some(path)) => {
                                    let p = Player::connect_new(dev.mixer());
                                    p.set_volume(volume * gain);
                                    p.set_speed(speed);
                                    match load(&p, path, &eq, &tap) {
                                        Ok(()) => {
                                            let _ = p.try_seek(last_pos);
                                            if paused {
                                                p.pause();
                                            }
                                            Ok(p)
                                        }
                                        Err(e) => Err(e),
                                    }
                                }
                                _ => Err("Aucune piste à reprendre.".to_string()),
                            };
                            match resumed {
                                Ok(p) => {
                                    player = Some(p);
                                    let _ = ev.send(AudioEvent::Notice("Sortie audio rétablie.".into()));
                                }
                                Err(e) => {
                                    active = false;
                                    let _ = ev.send(AudioEvent::PlayFailed(e));
                                }
                            }
                        }
                    }
                    Err(e) => {
                        reopen_attempts += 1;
                        if reopen_attempts >= REOPEN_ATTEMPTS {
                            reopen_at = None;
                            if active {
                                active = false;
                                let _ = ev.send(AudioEvent::PlayFailed(format!(
                                    "Sortie audio perdue ({e}). Vérifiez le périphérique de sortie de Windows, puis relancez la lecture."
                                )));
                            }
                        } else {
                            reopen_at = Some(Instant::now() + Duration::from_millis(700));
                        }
                    }
                }
            }
        }

        if active {
            if let Some(p) = &player {
                if p.empty() {
                    active = false;
                    player = None;
                    let _ = ev.send(AudioEvent::Ended);
                } else {
                    last_pos = p.get_pos();
                    let target = volume * fade_factor(last_pos, duration, fade_secs) * gain;
                    if (target - applied).abs() > 0.002 {
                        p.set_volume(target);
                        applied = target;
                    }
                    if !p.is_paused() {
                        let _ = ev.send(AudioEvent::Position(last_pos));
                    }
                }
            }
        }
    }
}
