//! Optional Lightweight MIDI Controller Binding (`midir`) with 1-Click MIDI Learn.
//! Strictly 0% CPU and 0 open MIDI ports unless the user explicitly connects a device in Settings.
//! On Android / Android TV, compiles to a zero-overhead no-op stub.

#[cfg(not(target_os = "android"))]
mod desktop {
    use crate::audio::AudioEngine;
    use crate::cache::AppCache;
    use crate::models::{MidiBinding, MidiConfig, MidiStatus};
    use crate::windows::MAIN_WINDOW_LABEL;
    use midir::{Ignore, MidiInput, MidiInputConnection};
    use std::sync::{Arc, Mutex};
    use tauri::{AppHandle, Emitter};
    use tracing::{info, warn};

    const MIDI_CONFIG_KEY: &str = "midi_config_v1";

    struct MidiState {
        config: MidiConfig,
        connected_port: Option<String>,
        learning_action: Option<String>,
        connection: Option<MidiInputConnection<()>>,
    }

    pub struct MidiController {
        cache: Arc<AppCache>,
        inner: Arc<Mutex<MidiState>>,
    }

    impl MidiController {
        pub fn new(cache: Arc<AppCache>) -> Arc<Self> {
            let config: MidiConfig = cache.get_json(MIDI_CONFIG_KEY).unwrap_or_default();
            Arc::new(Self {
                cache,
                inner: Arc::new(Mutex::new(MidiState {
                    config,
                    connected_port: None,
                    learning_action: None,
                    connection: None,
                })),
            })
        }

        pub fn list_ports() -> Vec<String> {
            let Ok(midi_in) = MidiInput::new("YouTube Music Desktop") else {
                return Vec::new();
            };
            midi_in
                .ports()
                .into_iter()
                .filter_map(|p| midi_in.port_name(&p).ok())
                .collect()
        }

        pub fn status(&self) -> MidiStatus {
            let ports = Self::list_ports();
            let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            MidiStatus {
                ports,
                connected_port: g.connected_port.clone(),
                learning_action: g.learning_action.clone(),
                bindings: g.config.bindings.clone(),
            }
        }

        pub fn disconnect(&self) -> MidiStatus {
            {
                let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                g.connection = None;
                g.connected_port = None;
                g.learning_action = None;
                g.config.enabled = false;
                g.config.port_name.clear();
                self.cache.set_json(MIDI_CONFIG_KEY, &g.config);
            }
            self.status()
        }

        pub fn start_learn(&self, action: &str) -> MidiStatus {
            let clean = match action.trim() {
                "play_pause" | "next" | "previous" | "volume" | "like" => {
                    Some(action.trim().to_string())
                }
                _ => None,
            };
            if let Ok(mut g) = self.inner.lock() {
                g.learning_action = clean;
            }
            self.status()
        }

        pub fn clear_binding(&self, action: &str) -> MidiStatus {
            if let Ok(mut g) = self.inner.lock() {
                g.config.bindings.retain(|b| b.action != action);
                self.cache.set_json(MIDI_CONFIG_KEY, &g.config);
            }
            self.status()
        }

        pub fn connect_port(
            &self,
            app: AppHandle,
            engine: Arc<AudioEngine>,
            port_name: &str,
        ) -> Result<MidiStatus, String> {
            let clean_name = port_name.trim();
            if clean_name.is_empty() {
                return Ok(self.disconnect());
            }

            let mut midi_in = MidiInput::new("YouTube Music Desktop")
                .map_err(|e| format!("MIDI init failed: {e}"))?;
            midi_in.ignore(Ignore::SysexAndTime);
            let ports = midi_in.ports();
            let target_port = ports
                .into_iter()
                .find(|p| midi_in.port_name(p).ok().as_deref() == Some(clean_name))
                .ok_or_else(|| format!("MIDI device \"{clean_name}\" not found"))?;

            // Drop previous connection cleanly before opening the new one.
            if let Ok(mut g) = self.inner.lock() {
                g.connection = None;
                g.connected_port = None;
            }

            let inner_cb = Arc::clone(&self.inner);
            let cache_cb = Arc::clone(&self.cache);
            let engine_cb = Arc::clone(&engine);
            let app_cb = app.clone();

            let conn = midi_in
                .connect(
                    &target_port,
                    "ytm-midi-in",
                    move |_stamp, msg, _| {
                        if msg.len() < 2 {
                            return;
                        }
                        let status_mask = msg[0] & 0xF0;
                        if status_mask != 0x90 && status_mask != 0xB0 {
                            return;
                        }
                        let data1 = msg[1];
                        let val = if msg.len() >= 3 { msg[2] } else { 127 };
                        // Ignore NoteOn velocity 0 (NoteOff alias).
                        if status_mask == 0x90 && val == 0 {
                            return;
                        }

                        let (learned, matched_action) = {
                            let mut g = inner_cb.lock().unwrap_or_else(|e| e.into_inner());
                            if let Some(act) = g.learning_action.take() {
                                g.config.bindings.retain(|b| b.action != act);
                                g.config.bindings.push(MidiBinding {
                                    action: act.clone(),
                                    status_mask,
                                    data1,
                                });
                                cache_cb.set_json(MIDI_CONFIG_KEY, &g.config);
                                (Some(act), None)
                            } else {
                                let found = g
                                    .config
                                    .bindings
                                    .iter()
                                    .find(|b| b.status_mask == status_mask && b.data1 == data1)
                                    .map(|b| b.action.clone());
                                (None, found)
                            }
                        };

                        if let Some(act) = learned {
                            let _ = app_cb.emit_to(MAIN_WINDOW_LABEL, "midi-learned", &act);
                            return;
                        }

                        if let Some(action) = matched_action {
                            match action.as_str() {
                                "play_pause" => {
                                    if status_mask == 0x90 || val >= 64 {
                                        engine_cb.toggle_play_pause();
                                    }
                                }
                                "next" => {
                                    if status_mask == 0x90 || val >= 64 {
                                        engine_cb.next_track();
                                    }
                                }
                                "previous" => {
                                    if status_mask == 0x90 || val >= 64 {
                                        engine_cb.previous_track();
                                    }
                                }
                                "volume" => {
                                    let vol = (f32::from(val) / 127.0).clamp(0.0, 1.0);
                                    engine_cb.set_volume(vol);
                                    cache_cb.update_settings(|s| s.volume = vol);
                                }
                                "like" if status_mask == 0x90 || val >= 64 => {
                                    let _ = app_cb.emit_to(
                                        MAIN_WINDOW_LABEL,
                                        "midi-like-toggle",
                                        true,
                                    );
                                }
                                _ => {}
                            }
                        }
                    },
                    (),
                )
                .map_err(|e| {
                    warn!(?e, "Failed connecting MIDI port");
                    format!("MIDI connect failed: {e}")
                })?;

            info!(port = clean_name, "Connected optional MIDI controller");
            if let Ok(mut g) = self.inner.lock() {
                g.connection = Some(conn);
                g.connected_port = Some(clean_name.to_string());
                g.config.enabled = true;
                g.config.port_name = clean_name.to_string();
                self.cache.set_json(MIDI_CONFIG_KEY, &g.config);
            }
            Ok(self.status())
        }
    }
}

#[cfg(target_os = "android")]
mod android {
    use crate::audio::AudioEngine;
    use crate::cache::AppCache;
    use crate::models::MidiStatus;
    use std::sync::Arc;
    use tauri::AppHandle;

    pub struct MidiController;

    impl MidiController {
        pub fn new(_cache: Arc<AppCache>) -> Arc<Self> {
            Arc::new(Self)
        }

        pub fn status(&self) -> MidiStatus {
            MidiStatus {
                ports: Vec::new(),
                connected_port: None,
                learning_action: None,
                bindings: Vec::new(),
            }
        }

        pub fn disconnect(&self) -> MidiStatus {
            self.status()
        }

        pub fn start_learn(&self, _action: &str) -> MidiStatus {
            self.status()
        }

        pub fn clear_binding(&self, _action: &str) -> MidiStatus {
            self.status()
        }

        pub fn connect_port(
            &self,
            _app: AppHandle,
            _engine: Arc<AudioEngine>,
            _port_name: &str,
        ) -> Result<MidiStatus, String> {
            Err("MIDI controllers are not supported on Android TV".to_string())
        }
    }
}

#[cfg(not(target_os = "android"))]
pub use desktop::MidiController;
#[cfg(target_os = "android")]
pub use android::MidiController;
