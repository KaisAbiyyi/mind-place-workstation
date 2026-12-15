#![forbid(unsafe_code)]

//! Thin Tauri 2 desktop shell library for Mind Place Workstation (`MPW-WP24`).
//!
//! One click opens the whole Workstation:
//!
//! 1. The window first shows `app/shell/` (a small folder picker, skipped once a project is
//!    chosen). Only the commands below can be called from it.
//! 2. [`start_workstation`] attaches to the project's `mpw-daemon` or starts one on loopback
//!    with the built `ui/`, and the window moves to that daemon's origin. The UI is therefore
//!    same-origin with `/v1/operator/*`, which is what the daemon requires.
//! 3. The UI asks [`operator_credential`] for the owner credential. Only the window's own
//!    daemon page may ask; the value never appears in a URL, a log or a command line.
//! 4. When the app ends, a daemon it started is stopped (and a job object ends it even if the
//!    app is killed). A daemon that was already running is left alone.

mod config;
mod daemon;

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::Serialize;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::{AppHandle, Manager, RunEvent, State, WebviewWindow, WebviewWindowBuilder};
use tauri_plugin_dialog::DialogExt;

use config::Config;
use daemon::{Running, Settings};

const MAIN_WINDOW: &str = "main";
const MENU_CHANGE: &str = "mpw-change-project";
const MENU_RESTART: &str = "mpw-restart";

struct AppState {
    config_dir: PathBuf,
    /// Serializes starting a daemon, so two starts (a click and a menu restart) cannot attach to
    /// or replace each other's daemon half-way.
    lifecycle: Mutex<()>,
    running: Mutex<Option<Running>>,
    /// The daemon origin the window may navigate to; `None` while no daemon is in use.
    daemon_origin: Mutex<Option<String>>,
}

impl AppState {
    fn stop(&self) {
        if let Ok(mut origin) = self.daemon_origin.lock() {
            *origin = None;
        }
        if let Ok(mut running) = self.running.lock() {
            if let Some(mut daemon) = running.take() {
                daemon.stop();
            }
        }
    }
}

/// What the picker page shows. It carries paths and facts, never the credential.
#[derive(Serialize)]
struct StateView {
    project: Option<String>,
    eval_root: Option<String>,
    /// Why the app cannot start yet, if it cannot.
    problem: Option<String>,
    /// True when the saved choices are enough to start without asking.
    ready: bool,
}

#[derive(Serialize)]
struct StartView {
    url: String,
    /// True when an already running daemon was used (the app will not stop it).
    attached: bool,
}

fn path_text(path: &Option<PathBuf>) -> Option<String> {
    path.as_ref()
        .map(|path| path.to_string_lossy().into_owned())
}

/// A setting from the environment; an empty value counts as not set, everywhere.
fn env_choice(name: &str) -> Option<std::ffi::OsString> {
    std::env::var_os(name).filter(|value| !value.is_empty())
}

fn effective_config(dir: &Path) -> Result<Config, String> {
    let mut config = Config::load(dir)?;
    if let Some(project) = env_choice("MPW_APP_PROJECT") {
        config.project = Some(PathBuf::from(project));
    }
    if let Some(root) = env_choice("MPW_APP_EVAL_ROOT") {
        config.eval_root = Some(PathBuf::from(root));
    }
    Ok(config)
}

fn programs() -> Result<(PathBuf, PathBuf), String> {
    let exe = std::env::current_exe().map_err(|err| format!("cannot find this program: {err}"))?;
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let daemon = daemon::locate_daemon(std::env::var_os("MPW_DAEMON"), &exe, manifest).ok_or(
        "mpw-daemon is not built; run `npm --prefix app run build:daemon` (or set MPW_DAEMON)",
    )?;
    let ui = daemon::locate_ui(std::env::var_os("MPW_UI_DIR"), &exe, manifest)
        .ok_or("the UI is not built; run `npm --prefix app run build:ui` (or set MPW_UI_DIR)")?;
    Ok((daemon, ui))
}

#[tauri::command]
fn app_state(state: State<'_, AppState>) -> StateView {
    match effective_config(&state.config_dir) {
        Err(problem) => StateView {
            project: None,
            eval_root: None,
            problem: Some(problem),
            ready: false,
        },
        Ok(config) => {
            let problem = programs().err().or_else(|| {
                config
                    .project
                    .as_deref()
                    .map(config::validate_project)
                    .and_then(Result::err)
            });
            StateView {
                ready: config.project.is_some() && problem.is_none(),
                project: path_text(&config.project),
                eval_root: path_text(&config.eval_root),
                problem,
            }
        }
    }
}

/// Opens the native folder dialog. `kind` is `project` or `eval_root`.
#[tauri::command]
async fn choose_folder(app: AppHandle, kind: String) -> Result<Option<String>, String> {
    let title = match kind.as_str() {
        "project" => "Pilih folder proyek (root repositori git)",
        "eval_root" => "Pilih folder data evaluasi",
        _ => return Err("unknown folder kind".into()),
    };
    tauri::async_runtime::spawn_blocking(move || {
        app.dialog()
            .file()
            .set_title(title)
            .blocking_pick_folder()
            .and_then(|chosen| chosen.into_path().ok())
            .map(|path| path.to_string_lossy().into_owned())
    })
    .await
    .map_err(|err| err.to_string())
}

/// Saves the folder choices, attaches to or starts the daemon, and returns where the UI is.
#[tauri::command]
async fn start_workstation(
    app: AppHandle,
    project: String,
    eval_root: Option<String>,
) -> Result<StartView, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let _lifecycle = state.lifecycle.lock().map_err(|_| "state is poisoned")?;
        let project = config::validate_project(Path::new(&project))?;
        let eval_root = match eval_root
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty())
        {
            Some(text) => Some(config::validate_eval_root(Path::new(text))?),
            None => None,
        };
        let (daemon_program, ui) = programs()?;
        let saved = Config {
            project: Some(project.clone()),
            eval_root: eval_root.clone(),
        };
        // Folder choices made through the environment are for one run and are not saved.
        if env_choice("MPW_APP_PROJECT").is_none() {
            saved.save(&state.config_dir)?;
        }
        state.stop();
        let running = daemon::start(&Settings {
            project,
            eval_root,
            daemon: daemon_program,
            ui,
        })?;
        let view = StartView {
            url: format!("{}/", running.origin()),
            attached: !running.owned(),
        };
        *state
            .daemon_origin
            .lock()
            .map_err(|_| "state is poisoned")? = Some(running.origin().to_owned());
        *state.running.lock().map_err(|_| "state is poisoned")? = Some(running);
        Ok(view)
    })
    .await
    .map_err(|err| err.to_string())?
}

/// The owner credential, for the UI page of the daemon this window is showing and nobody else.
#[tauri::command]
fn operator_credential(
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> Result<String, String> {
    let denied = || "the operator credential is not available here".to_owned();
    if window.label() != MAIN_WINDOW {
        return Err(denied());
    }
    let url = window.url().map_err(|_| denied())?;
    let running = state.running.lock().map_err(|_| denied())?;
    let daemon = running.as_ref().ok_or_else(denied)?;
    if !daemon::same_origin(url.as_str(), daemon.origin()) {
        return Err(denied());
    }
    Ok(daemon.token().expose().to_owned())
}

/// Whether the window may load `url`: the picker page, or the daemon this app is using.
fn navigation_allowed(app: &AppHandle, url: &tauri::Url) -> bool {
    let local = matches!(url.scheme(), "tauri" | "about")
        || (matches!(url.scheme(), "http" | "https") && url.host_str() == Some("tauri.localhost"));
    if local {
        return true;
    }
    app.state::<AppState>()
        .daemon_origin
        .lock()
        .ok()
        .and_then(|origin| origin.clone())
        .is_some_and(|origin| daemon::same_origin(url.as_str(), &origin))
}

fn shell_url() -> &'static str {
    if cfg!(windows) {
        "http://tauri.localhost/"
    } else {
        "tauri://localhost/"
    }
}

/// Stops the daemon this app started and returns the window to the picker. It waits for a start
/// that is still running (the lifecycle lock), so it runs off the UI thread.
fn back_to_shell(app: &AppHandle, query: &'static str) {
    let app = app.clone();
    std::thread::spawn(move || {
        let state = app.state::<AppState>();
        {
            let _lifecycle = state.lifecycle.lock();
            state.stop();
        }
        if let Some(window) = app.get_webview_window(MAIN_WINDOW) {
            let _ = window.eval(format!("window.location.replace('{}{query}')", shell_url()));
        }
    });
}

fn build_menu(app: &AppHandle) -> tauri::Result<Menu<tauri::Wry>> {
    let file = Submenu::with_items(
        app,
        "Berkas",
        true,
        &[
            &MenuItem::with_id(app, MENU_CHANGE, "Ganti folder proyek…", true, None::<&str>)?,
            &MenuItem::with_id(app, MENU_RESTART, "Mulai ulang daemon", true, None::<&str>)?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::quit(app, Some("Keluar"))?,
        ],
    )?;
    Menu::with_items(app, &[&file])
}

/// Starts the Tauri 2 shell application.
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(tauri::generate_handler![
            app_state,
            choose_folder,
            start_workstation,
            operator_credential
        ])
        .setup(|app| {
            let config_dir = match std::env::var_os("MPW_APP_CONFIG_DIR").filter(|v| !v.is_empty())
            {
                Some(dir) => PathBuf::from(dir),
                None => app.path().app_config_dir()?,
            };
            app.manage(AppState {
                config_dir,
                lifecycle: Mutex::new(()),
                running: Mutex::new(None),
                daemon_origin: Mutex::new(None),
            });
            let window_config = app
                .config()
                .app
                .windows
                .iter()
                .find(|window| window.label == MAIN_WINDOW)
                .ok_or("the main window is not configured")?
                .clone();
            let handle = app.handle().clone();
            let guard = handle.clone();
            WebviewWindowBuilder::from_config(app, &window_config)?
                .menu(build_menu(&handle)?)
                .on_navigation(move |url| navigation_allowed(&guard, url))
                .build()?;
            Ok(())
        })
        .on_menu_event(|app, event| match event.id().as_ref() {
            MENU_CHANGE => back_to_shell(app, "?setup=1"),
            MENU_RESTART => back_to_shell(app, ""),
            _ => {}
        })
        .build(tauri::generate_context!())
        .expect("error while building Mind Place Workstation Tauri shell");
    app.run(|handle, event| {
        if matches!(event, RunEvent::Exit) {
            handle.state::<AppState>().stop();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn environment_choices_override_the_saved_ones() {
        // Only the saved file is read when the environment is silent.
        let dir = tempfile::tempdir().expect("tempdir");
        let saved = Config {
            project: Some(PathBuf::from("D:/saved")),
            eval_root: None,
        };
        saved.save(dir.path()).expect("save");
        if std::env::var_os("MPW_APP_PROJECT").is_none()
            && std::env::var_os("MPW_APP_EVAL_ROOT").is_none()
        {
            assert_eq!(effective_config(dir.path()), Ok(saved));
        }
    }

    #[test]
    fn an_empty_setting_counts_as_not_set() {
        let name = "MPW_APP_TEST_EMPTY_SETTING";
        std::env::remove_var(name);
        assert_eq!(env_choice(name), None);
        std::env::set_var(name, "");
        assert_eq!(env_choice(name), None);
        std::env::set_var(name, "D:/work");
        assert_eq!(env_choice(name), Some("D:/work".into()));
        std::env::remove_var(name);
    }

    #[test]
    fn shell_url_is_the_local_app_origin() {
        let url = tauri::Url::parse(shell_url()).expect("url");
        assert!(url.host_str().is_some());
        assert!(!url.as_str().contains('@'));
    }

    #[test]
    fn stopping_with_nothing_running_is_a_no_op() {
        let state = AppState {
            config_dir: PathBuf::new(),
            lifecycle: Mutex::new(()),
            running: Mutex::new(None),
            daemon_origin: Mutex::new(Some("http://127.0.0.1:1".into())),
        };
        state.stop();
        state.stop();
        assert!(state.daemon_origin.lock().expect("lock").is_none());
    }
}
