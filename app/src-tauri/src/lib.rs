#![forbid(unsafe_code)]

//! Thin Tauri 2 desktop shell library for Mind Place Workstation (`MPW-WP24`).
//!
//! One click opens the whole Workstation:
//!
//! 1. The window first shows `app/shell/`, which starts the daemon at once; its folder choices
//!    appear only when something is wrong or the owner asks for them.
//! 2. [`start_workstation`] attaches to the `mpw-daemon` of the data folder (`MPW_HOME`) or
//!    starts one on loopback with the built `ui/`, and the window moves to that daemon's origin.
//!    The UI is therefore same-origin with `/v1/operator/*`, which is what the daemon requires.
//!    Projects are on the daemon's list; the project of a WP24 setup is put there once.
//! 3. The UI asks [`operator_credential`] for the owner credential, [`pick_project_folder`] for
//!    a folder and [`change_home`] to use another data folder. Only the window's own daemon page
//!    may ask; the credential never appears in a URL, a log or a command line.
//! 4. When the app ends, a daemon it started is stopped (and a job object ends it even if the
//!    app is killed). A daemon that was already running is left alone.

mod config;
mod daemon;

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::Serialize;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::{AppHandle, Manager, RunEvent, State, WebviewWindow, WebviewWindowBuilder};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons};

use config::Config;
use daemon::{Running, Settings};

const MAIN_WINDOW: &str = "main";
const MENU_CHANGE: &str = "mpw-change-folders";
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
    /// The chosen data folder; `None` is the default one.
    home: Option<String>,
    default_home: Option<String>,
    eval_root: Option<String>,
    /// Why the app cannot start yet, if it cannot.
    problem: Option<String>,
    /// True when the app can start without asking anything.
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
    if let Some(home) = env_choice("MPW_HOME") {
        config.home = Some(PathBuf::from(home));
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
    let default_home = path_text(&config::default_home().ok());
    match effective_config(&state.config_dir) {
        Err(problem) => StateView {
            home: None,
            default_home,
            eval_root: None,
            problem: Some(problem),
            ready: false,
        },
        Ok(config) => {
            let problem = programs().err().or_else(|| home_of(&config).err());
            StateView {
                home: path_text(&config.home),
                default_home,
                eval_root: path_text(&config.eval_root),
                ready: problem.is_none(),
                problem,
            }
        }
    }
}

/// The data folder in use: the chosen one, else the default.
fn home_of(config: &Config) -> Result<PathBuf, String> {
    match &config.home {
        Some(home) => config::validate_home(home),
        None => config::default_home(),
    }
}

/// The native folder dialog, over the window that asked.
fn pick_folder(window: &WebviewWindow, title: &str) -> Option<PathBuf> {
    window
        .dialog()
        .file()
        .set_title(title)
        .set_parent(window)
        .blocking_pick_folder()
        .and_then(|chosen| chosen.into_path().ok())
}

/// Opens the native folder dialog for the first page. `kind` is `home` or `eval_root`.
#[tauri::command]
async fn choose_folder(window: WebviewWindow, kind: String) -> Result<Option<String>, String> {
    let title = match kind.as_str() {
        "home" => "Pilih lokasi data Mind Place Workstation",
        "eval_root" => "Pilih folder data evaluasi",
        _ => return Err("unknown folder kind".into()),
    };
    tauri::async_runtime::spawn_blocking(move || {
        let Some(picked) = pick_folder(&window, title) else {
            return Ok(None);
        };
        let chosen = if kind == "home" {
            config::home_in(&picked)?
        } else {
            picked
        };
        Ok(Some(chosen.to_string_lossy().into_owned()))
    })
    .await
    .map_err(|err| err.to_string())?
}

/// The folder the owner picks for a new project. Adding and checking it is the daemon's work.
#[tauri::command]
async fn pick_project_folder(
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> Result<Option<String>, String> {
    from_daemon_page(&window, &state, |_| ())?;
    tauri::async_runtime::spawn_blocking(move || {
        pick_folder(&window, "Pilih folder proyek").map(|path| path.to_string_lossy().into_owned())
    })
    .await
    .map_err(|err| err.to_string())
}

/// Lets the owner use another data folder. The app then starts again with it; what is in the old
/// folder stays there. Returns the new folder, or `None` when the owner decided otherwise.
#[tauri::command]
async fn change_home(
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> Result<Option<String>, String> {
    from_daemon_page(&window, &state, |_| ())?;
    if env_choice("MPW_HOME").is_some() {
        return Err("MPW_HOME decides the data location for this run".into());
    }
    tauri::async_runtime::spawn_blocking(move || {
        let Some(picked) = pick_folder(&window, "Pilih lokasi data Mind Place Workstation") else {
            return Ok(None);
        };
        let home = config::home_in(&picked)?;
        let agreed = window
            .dialog()
            .message(format!(
                "Pakai {}?\n\nSesi yang sedang berjalan ditutup dan aplikasi dimulai ulang. \
                 Data di lokasi lama tidak dipindah atau dihapus.",
                home.display()
            ))
            .title("Lokasi data")
            .parent(&window)
            .buttons(MessageDialogButtons::OkCancelCustom(
                "Pakai lokasi ini".into(),
                "Batal".into(),
            ))
            .blocking_show();
        if !agreed {
            return Ok(None);
        }
        let app = window.app_handle();
        let dir = &app.state::<AppState>().config_dir;
        let mut saved = Config::load(dir)?;
        saved.home = Some(home.clone());
        saved.save(dir)?;
        back_to_shell(app, "");
        Ok(Some(home.to_string_lossy().into_owned()))
    })
    .await
    .map_err(|err| err.to_string())?
}

/// Saves the folder choices, attaches to or starts the daemon, and returns where the UI is.
#[tauri::command]
async fn start_workstation(
    app: AppHandle,
    home: Option<String>,
    eval_root: Option<String>,
) -> Result<StartView, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let _lifecycle = state.lifecycle.lock().map_err(|_| "state is poisoned")?;
        let chosen = |text: Option<String>| {
            text.map(|text| PathBuf::from(text.trim()))
                .filter(|path| !path.as_os_str().is_empty())
        };
        let mut config = effective_config(&state.config_dir)?;
        config.home = chosen(home);
        config.eval_root = chosen(eval_root)
            .map(|path| config::validate_eval_root(&path))
            .transpose()?;
        let home = home_of(&config)?;
        let (daemon_program, ui) = programs()?;
        let import = config.take_over();
        state.stop();
        let running = daemon::start(&Settings {
            home: home.clone(),
            import: import.clone(),
            eval_root: config.eval_root.clone(),
            daemon: daemon_program,
            ui,
        })?;
        let handed_over = import
            .as_deref()
            .is_some_and(|project| config::on_daemon_list(&home, project));
        if handed_over && running.owned() {
            config.project = None;
        }
        remember(&state.config_dir, config)?;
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

/// Saves the choices. What the environment decided is for one run and is not saved.
fn remember(dir: &Path, mut config: Config) -> Result<(), String> {
    let saved = Config::load(dir)?;
    if env_choice("MPW_HOME").is_some() {
        config.home = saved.home.clone();
    }
    if env_choice("MPW_APP_EVAL_ROOT").is_some() {
        config.eval_root = saved.eval_root.clone();
    }
    if env_choice("MPW_APP_PROJECT").is_some() {
        config.project = saved.project.clone();
    }
    if config == saved {
        return Ok(());
    }
    config.save(dir)
}

/// Runs `read` for the UI page of the daemon this window is showing, and for nobody else.
fn from_daemon_page<T>(
    window: &WebviewWindow,
    state: &AppState,
    read: impl FnOnce(&Running) -> T,
) -> Result<T, String> {
    let denied = || "this is not available here".to_owned();
    if window.label() != MAIN_WINDOW {
        return Err(denied());
    }
    let url = window.url().map_err(|_| denied())?;
    let running = state.running.lock().map_err(|_| denied())?;
    let daemon = running.as_ref().ok_or_else(denied)?;
    if !daemon::same_origin(url.as_str(), daemon.origin()) {
        return Err(denied());
    }
    Ok(read(daemon))
}

/// The owner credential of the daemon this window is showing.
#[tauri::command]
fn operator_credential(
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> Result<String, String> {
    from_daemon_page(&window, &state, |daemon| daemon.token().expose().to_owned())
}

/// Whether the window may load `url`: the first page, or the daemon this app is using.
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

/// Stops the daemon this app started and returns the window to the first page. It waits for a start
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
            &MenuItem::with_id(app, MENU_CHANGE, "Lokasi data…", true, None::<&str>)?,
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
            operator_credential,
            pick_project_folder,
            change_home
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
            home: Some(PathBuf::from("D:/saved")),
            ..Config::default()
        };
        saved.save(dir.path()).expect("save");
        if ["MPW_APP_PROJECT", "MPW_APP_EVAL_ROOT", "MPW_HOME"]
            .iter()
            .all(|name| std::env::var_os(name).is_none())
        {
            assert_eq!(effective_config(dir.path()), Ok(saved));
            remember(dir.path(), Config::default()).expect("save");
            assert_eq!(Config::load(dir.path()), Ok(Config::default()));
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
