//! Tauri commands exposed to the panel UI.
//!
//! Each `#[tauri::command]` is a thin wrapper around an `*_inner` function
//! that takes `&AppHandle` so the same logic can be called from tray event
//! handlers (which have no `State` parameter).

use std::sync::atomic::Ordering;
use std::time::Instant;

use tauri::{AppHandle, Emitter, Manager, WebviewWindow};
use tauri_plugin_dialog::DialogExt;

use crate::config::{AppConfig, DARK_PROFILE_ID, LIGHT_PROFILE_ID};
use crate::error::{AppError, AppResult, ErrorCode};
use crate::theme::{self, ThemeState};
use crate::AppState;

/// State returned to the panel on startup.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppStateResponse {
    pub config: AppConfig,
    pub current: ThemeState,
    pub version: String,
}

// ---------------------------------------------------------------------------
// Inner implementations (callable from tray handlers)
// ---------------------------------------------------------------------------

pub fn toggle_theme_inner(app: &AppHandle) -> AppResult<ThemeState> {
    let current = theme::read_theme_state()?;
    let target_id = if current.is_light() {
        DARK_PROFILE_ID
    } else {
        LIGHT_PROFILE_ID
    };
    apply_profile_inner(app, target_id)
}

pub fn apply_profile_inner(app: &AppHandle, id: &str) -> AppResult<ThemeState> {
    let app_state = app.state::<AppState>();
    let profile = {
        let config = app_state.config.lock().unwrap_or_else(|e| e.into_inner());
        config.profile(id).cloned().ok_or_else(|| {
            AppError::new(
                ErrorCode::ProfileNotFound,
                format!("profile '{id}' not found"),
            )
        })?
    };

    let started = Instant::now();
    let new_state = theme::apply_profile(&profile).inspect_err(|e| {
        crate::logger::error(format!("apply_profile({id}) failed: {e}"));
    })?;
    crate::logger::info(format!(
        "applied profile '{id}' in {}ms",
        started.elapsed().as_millis()
    ));

    // No config write here on purpose: the profile id is not persisted (the
    // live Windows state is the source of truth), and saving on every toggle
    // meant a disk write per click while holding the config mutex.

    // Remember this state so the echo of our own WM_SETTINGCHANGE broadcast
    // does not trigger a second tray rebuild.
    crate::monitor::note_applied_state(&new_state);
    crate::tray::refresh(app, &new_state);
    let _ = app.emit("theme-applied", &new_state);
    Ok(new_state)
}

/// Persist `next` as the new config. Order: Run key, then config file, then
/// memory. If the file cannot be written, the Run key is restored to
/// `previous`, so the registry, the file and the in-memory state keep agreeing.
fn commit_config(app: &AppHandle, previous: &AppConfig, next: &AppConfig) -> AppResult<()> {
    let app_state = app.state::<AppState>();
    next.validate()?;

    let exe = std::env::current_exe()
        .map_err(|e| AppError::new(ErrorCode::Autostart, e.to_string()))?;
    let exe_path = exe.to_string_lossy().to_string();

    crate::autostart::set_enabled(&exe_path, next.settings.start_with_windows)?;

    if let Err(e) = next.save(&app_state.config_path) {
        if let Err(rollback) =
            crate::autostart::set_enabled(&exe_path, previous.settings.start_with_windows)
        {
            crate::logger::warn(format!("autostart rollback failed: {rollback}"));
        }
        return Err(e);
    }

    *app_state.config.lock().unwrap_or_else(|e| e.into_inner()) = next.clone();
    Ok(())
}

/// Store `wallpaper` on the profile `id` (`None` clears it) and persist.
fn set_profile_wallpaper(
    app: &AppHandle,
    id: &str,
    wallpaper: Option<String>,
) -> AppResult<AppConfig> {
    let app_state = app.state::<AppState>();
    let previous = app_state
        .config
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();

    let mut next = previous.clone();
    next.profile_mut(id)
        .ok_or_else(|| AppError::new(ErrorCode::ProfileNotFound, format!("profile '{id}' not found")))?
        .wallpaper = wallpaper;
    commit_config(app, &previous, &next)?;
    Ok(next)
}

/// Ask the user for an image and make it the wallpaper of mode `id`.
/// Resolves to `None` when the dialog is cancelled.
///
/// Async on purpose: the dialog blocks until closed, and a synchronous
/// command would freeze the UI thread for that whole time.
#[tauri::command]
pub async fn pick_wallpaper(
    app: AppHandle,
    window: WebviewWindow,
    id: String,
) -> AppResult<Option<AppConfig>> {
    let exists = app
        .state::<AppState>()
        .config
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .profile(&id)
        .is_some();
    if !exists {
        return Err(AppError::new(
            ErrorCode::ProfileNotFound,
            format!("profile '{id}' not found"),
        ));
    }

    // The native dialog takes focus away from the panel. Tell the focus
    // handler not to hide the panel (and so lose the pending result).
    crate::PICKER_OPEN.store(true, Ordering::SeqCst);
    let picked = app
        .dialog()
        .file()
        .set_parent(&window)
        .set_title("Choose wallpaper")
        .add_filter("Images", &["jpg", "jpeg", "png", "bmp"])
        .blocking_pick_file();
    crate::PICKER_OPEN.store(false, Ordering::SeqCst);

    let Some(file) = picked else {
        return Ok(None);
    };
    let path = file
        .into_path()
        .map_err(|e| AppError::new(ErrorCode::Io, e.to_string()))?;
    set_profile_wallpaper(&app, &id, Some(path.to_string_lossy().to_string())).map(Some)
}

/// Remove the wallpaper of mode `id`. The current desktop wallpaper is left
/// alone; the mode simply stops changing it.
#[tauri::command]
pub fn clear_wallpaper(app: AppHandle, id: String) -> AppResult<AppConfig> {
    set_profile_wallpaper(&app, &id, None)
}

pub fn toggle_autostart_inner(app: &AppHandle) -> AppResult<bool> {
    let app_state = app.state::<AppState>();
    let previous = app_state
        .config
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();

    let mut next = previous.clone();
    next.settings.start_with_windows = !previous.settings.start_with_windows;
    commit_config(app, &previous, &next)?;

    let new_value = next.settings.start_with_windows;
    crate::logger::info(format!("autostart set to {new_value}"));

    // The menu carries a checkmark for this setting, so rebuild it, and tell
    // an open panel so its toggle does not show the old value.
    let current = theme::read_theme_state().unwrap_or_else(|_| fallback_state());
    crate::tray::refresh(app, &current);
    let _ = app.emit("settings-changed", &next);

    Ok(new_value)
}

// ---------------------------------------------------------------------------
// Tauri commands
// ---------------------------------------------------------------------------

/// Get the config + current Windows theme state.
#[tauri::command]
pub fn get_app_state(app: AppHandle) -> AppResult<AppStateResponse> {
    let app_state = app.state::<AppState>();
    let config = app_state
        .config
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();

    // A failed registry read must never brick the panel: fall back to a
    // neutral state and keep going.
    let current = theme::read_theme_state().unwrap_or_else(|e| {
        crate::logger::warn(format!("read_theme_state failed, using fallback: {e}"));
        fallback_state()
    });

    Ok(AppStateResponse {
        config,
        current,
        version: env!("CARGO_PKG_VERSION").to_string(),
    })
}

/// Toggle between the Light and Dark profiles.
#[tauri::command]
pub fn toggle_theme(app: AppHandle) -> AppResult<ThemeState> {
    toggle_theme_inner(&app)
}

/// Apply a specific profile by id.
#[tauri::command]
pub fn apply_profile(app: AppHandle, id: String) -> AppResult<ThemeState> {
    apply_profile_inner(&app, &id)
}

/// Persist settings (only "start with Windows" and "check updates" exist).
#[tauri::command]
pub fn save_settings(app: AppHandle, settings: crate::config::Settings) -> AppResult<AppConfig> {
    let app_state = app.state::<AppState>();
    let previous = app_state
        .config
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();

    let mut next = previous.clone();
    next.settings = settings;
    commit_config(&app, &previous, &next)?;

    if previous.settings.start_with_windows != next.settings.start_with_windows {
        let current = theme::read_theme_state().unwrap_or_else(|_| fallback_state());
        crate::tray::refresh(&app, &current);
    }

    Ok(next)
}

/// Neutral state used when the registry cannot be read (never fails the UI).
fn fallback_state() -> ThemeState {
    ThemeState {
        app_mode_light: true,
        system_mode_light: true,
        transparency: true,
        accent_color: None,
        wallpaper: None,
    }
}

/// Open the Windows personalization settings page (colors).
#[tauri::command]
pub fn open_windows_settings() -> AppResult<()> {
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::w;

    let result = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            w!("ms-settings:personalization-colors"),
            None,
            None,
            SW_SHOWNORMAL,
        )
    };
    let code = result.0 as isize;
    if code <= 32 {
        return Err(AppError::new(
            ErrorCode::WindowsApi,
            format!("ShellExecuteW failed with code {code}"),
        ));
    }
    Ok(())
}
