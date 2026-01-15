//! Fn key handling module using rdev for low-level keyboard event capture.
//!
//! The Fn key on macOS cannot be captured by standard global shortcut APIs.
//! This module uses rdev to listen for Fn key events at a lower level.

use log::{debug, error, info, warn};
use rdev::{listen, Event, EventType, Key};
use serde::Serialize;
use specta::Type;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use tauri::{AppHandle, Emitter, Manager};

use crate::actions::ACTION_MAP;
use crate::managers::audio::AudioRecordingManager;
use crate::settings::get_settings;
use crate::ManagedToggleState;

/// Event payload sent to frontend when Fn key state changes
#[derive(Clone, Serialize, Type)]
pub struct FnKeyEvent {
    pub pressed: bool,
}

/// State for tracking if we're currently recording a shortcut.
/// Module-level because the rdev listener runs on a separate thread.
static RECORDING_SHORTCUT: AtomicBool = AtomicBool::new(false);

/// State for tracking if Fn key binding is active
static FN_BINDING_ACTIVE: AtomicBool = AtomicBool::new(false);

/// The binding ID that uses Fn key (if any)
static FN_BINDING_ID: std::sync::OnceLock<std::sync::Mutex<Option<String>>> =
    std::sync::OnceLock::new();

fn get_fn_binding_id() -> &'static std::sync::Mutex<Option<String>> {
    FN_BINDING_ID.get_or_init(|| std::sync::Mutex::new(None))
}

/// Set whether we're currently recording a shortcut (frontend is in edit mode)
pub fn set_recording_shortcut(recording: bool) {
    RECORDING_SHORTCUT.store(recording, Ordering::SeqCst);
    debug!("Fn key recording mode: {}", recording);
}

/// Update the Fn key binding state based on current settings
pub fn update_fn_binding_state(app: &AppHandle) {
    let settings = get_settings(app);
    let mut fn_binding_id = match get_fn_binding_id().lock() {
        Ok(guard) => guard,
        Err(poisoned) => {
            warn!("Fn binding mutex was poisoned, recovering");
            poisoned.into_inner()
        }
    };

    for (id, binding) in &settings.bindings {
        if binding.current_binding.to_lowercase() == "fn" {
            FN_BINDING_ACTIVE.store(true, Ordering::SeqCst);
            *fn_binding_id = Some(id.clone());
            info!("Fn key binding activated for: {}", id);
            return;
        }
    }

    FN_BINDING_ACTIVE.store(false, Ordering::SeqCst);
    *fn_binding_id = None;
}

/// Initialize the Fn key listener.
/// Spawns a background thread that runs for the application's lifetime.
pub fn init_fn_key_listener(app: AppHandle) {
    update_fn_binding_state(&app);

    thread::spawn(move || {
        info!("Starting Fn key listener thread");

        let callback = move |event: Event| match event.event_type {
            EventType::KeyPress(Key::Function) => {
                debug!("Fn key pressed");
                handle_fn_key_event(&app, true);
            }
            EventType::KeyRelease(Key::Function) => {
                debug!("Fn key released");
                handle_fn_key_event(&app, false);
            }
            _ => {}
        };

        if let Err(e) = listen(callback) {
            error!(
                "Fn key listener failed: {:?}. Fn key shortcuts will not work.",
                e
            );
        }
    });
}

/// Handle Fn key press/release events
fn handle_fn_key_event(app: &AppHandle, pressed: bool) {
    if RECORDING_SHORTCUT.load(Ordering::SeqCst) {
        if let Err(e) = app.emit("fn-key-event", FnKeyEvent { pressed }) {
            error!("Failed to emit fn-key-event: {}", e);
        }
        return;
    }

    if FN_BINDING_ACTIVE.load(Ordering::SeqCst) {
        let binding_id = {
            let guard = match get_fn_binding_id().lock() {
                Ok(g) => g,
                Err(poisoned) => {
                    warn!("Fn binding mutex was poisoned, recovering");
                    poisoned.into_inner()
                }
            };
            guard.clone()
        };

        if let Some(id) = binding_id {
            trigger_fn_action(app, &id, pressed);
        }
    }
}

/// Trigger the action associated with the Fn key binding.
/// Handles push-to-talk mode (start on press, stop on release) and
/// toggle mode (toggle state on press only).
fn trigger_fn_action(app: &AppHandle, binding_id: &str, pressed: bool) {
    let Some(action) = ACTION_MAP.get(binding_id) else {
        warn!("No action defined for Fn binding ID: {}", binding_id);
        return;
    };

    if binding_id == "cancel" {
        let audio_manager = app.state::<Arc<AudioRecordingManager>>();
        if audio_manager.is_recording() && pressed {
            action.start(app, binding_id, "fn");
        }
        return;
    }

    let settings = get_settings(app);
    if settings.push_to_talk {
        if pressed {
            action.start(app, binding_id, "fn");
        } else {
            action.stop(app, binding_id, "fn");
        }
    } else if pressed {
        let should_start: bool;
        {
            let toggle_state_manager = app.state::<ManagedToggleState>();
            let mut states = match toggle_state_manager.lock() {
                Ok(guard) => guard,
                Err(poisoned) => {
                    warn!("Toggle state mutex was poisoned, recovering");
                    poisoned.into_inner()
                }
            };

            let is_currently_active = states
                .active_toggles
                .entry(binding_id.to_string())
                .or_insert(false);

            should_start = !*is_currently_active;
            *is_currently_active = should_start;
        }

        if should_start {
            action.start(app, binding_id, "fn");
        } else {
            action.stop(app, binding_id, "fn");
        }
    }
}

#[tauri::command]
#[specta::specta]
pub fn start_fn_key_recording() {
    set_recording_shortcut(true);
}

#[tauri::command]
#[specta::specta]
pub fn stop_fn_key_recording() {
    set_recording_shortcut(false);
}

#[tauri::command]
#[specta::specta]
pub fn refresh_fn_binding_state(app: AppHandle) {
    update_fn_binding_state(&app);
}
