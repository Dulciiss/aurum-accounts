#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use keyring::Entry;
use reqwest::{Client, Method};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::atomic::{AtomicBool, Ordering};
use std::{
    collections::HashMap,
    env, fs,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};
use tauri::{
    menu::{Menu, MenuItem, PredefinedMenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    AppHandle, Emitter, Manager, State,
};
use tauri_plugin_autostart::ManagerExt as AutostartExt;
use tauri_plugin_clipboard_manager::ClipboardExt;
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};
use tauri_plugin_notification::NotificationExt;
use tauri_plugin_opener::OpenerExt;

const KEYRING_SERVICE: &str = "com.leagueaccounts.app";
const TRAY_ICON_ID: &str = "aurum-tray";
const CREATE_NO_WINDOW: u32 = 0x08000000;

#[cfg(windows)]
fn hidden_command(program: &str) -> Command {
    use std::os::windows::process::CommandExt;

    let mut command = Command::new(program);
    command.creation_flags(CREATE_NO_WINDOW);
    command
}

#[cfg(not(windows))]
fn hidden_command(program: &str) -> Command {
    Command::new(program)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct BuildInfo {
    version: &'static str,
    channel: &'static str,
    architecture: &'static str,
    runtime: &'static str,
    packaged: bool,
    commit: Option<&'static str>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LegacyData {
    accounts: Option<String>,
    settings: Option<String>,
    accounts_recovered: bool,
}

#[derive(Serialize)]
struct LcuResponse {
    ok: bool,
    status: u16,
    body: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ExternalHttpResponse {
    status: u16,
    headers: HashMap<String, String>,
    text: String,
}

#[derive(Clone)]
struct ClientLock {
    port: u16,
    password: String,
}

#[derive(Default)]
struct LoginProcesses(Mutex<HashMap<String, Arc<Mutex<Child>>>>);

#[derive(Default)]
struct TrayState {
    config: Mutex<TrayConfig>,
    model: Mutex<TrayModel>,
    quitting: AtomicBool,
}

#[derive(Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct TrayConfig {
    tray_icon: bool,
    close_to_tray: bool,
    tray_shortcut_on: bool,
    tray_shortcut: String,
}

#[derive(Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct TrayModel {
    accounts: Vec<TrayAccount>,
    #[serde(default)]
    more: usize,
    streamer: bool,
    strings: TrayStrings,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TrayAccount {
    id: String,
    label: String,
}

#[derive(Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct TrayStrings {
    open: String,
    login_with: String,
    no_accounts: String,
    more: String,
    streamer: String,
    quit: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ImportResult {
    canceled: bool,
    contents: Option<String>,
}

#[tauri::command]
fn greet(name: &str) -> String {
    format!("Hola, {name}. Aurum Accounts está ejecutándose con Tauri.")
}

#[tauri::command]
fn app_build_info() -> BuildInfo {
    BuildInfo {
        version: env!("CARGO_PKG_VERSION"),
        channel: if cfg!(debug_assertions) {
            "development"
        } else {
            "stable"
        },
        architecture: env::consts::ARCH,
        runtime: if cfg!(target_os = "windows") {
            "Tauri · WebView2"
        } else {
            "Tauri · WebKit"
        },
        packaged: !cfg!(debug_assertions),
        commit: option_env!("AURUM_GIT_COMMIT"),
    }
}

#[tauri::command]
fn load_legacy_data() -> Result<LegacyData, String> {
    let data_dir = app_data_dir();
    let primary_path = data_dir.join("accounts.json");
    let backup_path = data_dir.join("accounts.json.bak");
    let primary = read_optional_file(&primary_path)?;
    let (accounts, accounts_recovered) = match primary {
        Some(contents) if serde_json::from_str::<Value>(&contents).is_ok() => {
            (Some(contents), false)
        }
        Some(_) => match read_optional_file(&backup_path)? {
            Some(backup) if serde_json::from_str::<Value>(&backup).is_ok() => (Some(backup), true),
            _ => (None, false),
        },
        None => (read_optional_file(&backup_path)?, false),
    };
    Ok(LegacyData {
        accounts,
        settings: read_optional_file(&data_dir.join("settings.json"))?,
        accounts_recovered,
    })
}

#[tauri::command]
fn save_document(name: String, contents: String) -> Result<(), String> {
    let file_name = match name.as_str() {
        "accounts.json" | "settings.json" => name,
        _ => return Err("Unsupported application data file".to_string()),
    };
    if file_name == "accounts.json" {
        let accounts: Value = serde_json::from_str(&contents).map_err(|error| error.to_string())?;
        let accounts = accounts
            .as_array()
            .ok_or_else(|| "Account data must be a JSON array".to_string())?;
        if has_plaintext_password(accounts) {
            return Err("Refusing to save a plaintext password".to_string());
        }
    }
    let data_dir = app_data_dir();
    fs::create_dir_all(&data_dir).map_err(|error| {
        format!(
            "Could not create application data directory '{}': {error}",
            data_dir.display()
        )
    })?;
    let path = data_dir.join(&file_name);
    let temporary_path = data_dir.join(format!("{file_name}.tmp"));
    if file_name == "accounts.json" {
        let current = match fs::read_to_string(&path) {
            Ok(contents) => Some(contents),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => {
                return Err(format!(
                    "Could not read existing accounts file '{}': {error}",
                    path.display()
                ));
            }
        };
        if let Some(current) = current {
            if serde_json::from_str::<Value>(&current)
                .ok()
                .and_then(|value| value.as_array().cloned())
                .is_some_and(|accounts| {
                    !accounts.is_empty() || !data_dir.join("accounts.json.bak").exists()
                })
            {
                let backup_path = data_dir.join("accounts.json.bak");
                let backup_temporary_path = data_dir.join("accounts.json.bak.tmp");
                fs::write(&backup_temporary_path, current).map_err(|error| {
                    format!(
                        "Could not write accounts backup temporary file '{}': {error}",
                        backup_temporary_path.display()
                    )
                })?;
                replace_file(&backup_temporary_path, &backup_path).map_err(|error| {
                    format!(
                        "Could not replace accounts backup '{}': {error}",
                        backup_path.display()
                    )
                })?;
            }
        }
    }
    fs::write(&temporary_path, contents).map_err(|error| {
        format!(
            "Could not write temporary application data file '{}': {error}",
            temporary_path.display()
        )
    })?;
    replace_file(&temporary_path, &path).map_err(|error| {
        format!(
            "Could not replace application data file '{}': {error}",
            path.display()
        )
    })
}

#[cfg(windows)]
fn replace_file(source: &Path, destination: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;

    let source: Vec<u16> = source.as_os_str().encode_wide().chain(Some(0)).collect();
    let destination: Vec<u16> = destination
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect();
    let result = unsafe {
        windows_sys::Win32::Storage::FileSystem::MoveFileExW(
            source.as_ptr(),
            destination.as_ptr(),
            windows_sys::Win32::Storage::FileSystem::MOVEFILE_REPLACE_EXISTING
                | windows_sys::Win32::Storage::FileSystem::MOVEFILE_WRITE_THROUGH,
        )
    };
    if result == 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(not(windows))]
fn replace_file(source: &Path, destination: &Path) -> std::io::Result<()> {
    fs::rename(source, destination)
}

#[tauri::command]
fn app_data_directory() -> String {
    app_data_dir().to_string_lossy().into_owned()
}

#[tauri::command]
fn secure_store_password(account_id: String, password: String) -> Result<(), String> {
    let entry = password_entry(&account_id)?;
    entry
        .set_password(&password)
        .map_err(|error| error.to_string())
}

#[tauri::command]
fn secure_get_password(account_id: String) -> Result<Option<String>, String> {
    let entry = password_entry(&account_id)?;
    match entry.get_password() {
        Ok(password) => Ok(Some(password)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(error) => Err(error.to_string()),
    }
}

#[tauri::command]
fn secure_delete_password(account_id: String) -> Result<(), String> {
    let entry = password_entry(&account_id)?;
    match entry.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(error) => Err(error.to_string()),
    }
}

fn locate_league_lockfile() -> Result<Option<ClientLock>, String> {
    for directory in league_install_dirs() {
        let path = directory.join("lockfile");
        if let Ok(contents) = fs::read_to_string(path) {
            if let Some(lock) = parse_lockfile(&contents) {
                return Ok(Some(lock));
            }
        }
    }
    let output = hidden_command("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "Get-CimInstance Win32_Process -Filter \"name = 'LeagueClientUx.exe'\" | ForEach-Object { $_.CommandLine }",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .map_err(|error| error.to_string())?;
    let command_line = String::from_utf8_lossy(&output.stdout);
    Ok(parse_client_process_args(&command_line))
}

#[tauri::command]
fn league_client_available() -> Result<bool, String> {
    if locate_league_lockfile()?.is_some() {
        return Ok(true);
    }
    let output = hidden_command("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "Get-Process -Name LeagueClient,LeagueClientUx -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty Id",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .map_err(|error| error.to_string())?;
    Ok(!String::from_utf8_lossy(&output.stdout).trim().is_empty())
}

#[tauri::command]
async fn lcu_request(
    method: String,
    endpoint: String,
    body: Option<Value>,
    timeout_ms: Option<u64>,
) -> Result<LcuResponse, String> {
    if !valid_lcu_endpoint(&endpoint) {
        return Err("Invalid League Client API endpoint".to_string());
    }
    let lock = locate_league_lockfile()?
        .ok_or_else(|| "League Client lockfile was not found".to_string())?;
    request_local_client(lock, method, endpoint, body, timeout_ms).await
}

#[tauri::command]
async fn riot_client_request(
    method: String,
    endpoint: String,
    body: Option<Value>,
    timeout_ms: Option<u64>,
) -> Result<LcuResponse, String> {
    if !matches!(
        endpoint.as_str(),
        "/product-launcher/v1/products/league_of_legends/patchlines/live"
    ) {
        return Err("Unsupported Riot Client API endpoint".to_string());
    }
    let local_app_data =
        env::var_os("LOCALAPPDATA").ok_or_else(|| "LOCALAPPDATA is unavailable".to_string())?;
    let lock_path = PathBuf::from(local_app_data)
        .join("Riot Games")
        .join("Riot Client")
        .join("Config")
        .join("lockfile");
    let lock_contents = fs::read_to_string(lock_path).map_err(|error| error.to_string())?;
    let lock = parse_lockfile(&lock_contents)
        .ok_or_else(|| "Riot Client lockfile is invalid".to_string())?;
    request_local_client(lock, method, endpoint, body, timeout_ms).await
}

#[tauri::command]
async fn public_http_request(
    url: String,
    method: String,
    headers: HashMap<String, String>,
    body: Option<String>,
) -> Result<ExternalHttpResponse, String> {
    let parsed_url = reqwest::Url::parse(&url).map_err(|error| error.to_string())?;
    if parsed_url.scheme() != "https"
        || !matches!(
            parsed_url.host_str(),
            Some("op.gg" | "mcp-api.op.gg" | "ddragon.leagueoflegends.com" | "api.github.com")
        )
        || parsed_url.port().is_some_and(|port| port != 443)
    {
        return Err("External HTTPS host is not allow-listed".to_string());
    }
    let method = match method.as_str() {
        "GET" => Method::GET,
        "POST" => Method::POST,
        _ => return Err("Unsupported external HTTP method".to_string()),
    };
    let client = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|error| error.to_string())?;
    let mut request = client.request(method, parsed_url);
    for (name, value) in headers {
        if !matches!(
            name.to_ascii_lowercase().as_str(),
            "accept" | "accept-language" | "content-type" | "mcp-session-id" | "user-agent"
        ) || value.len() > 4096
        {
            return Err("Unsupported external HTTP header".to_string());
        }
        request = request.header(name, value);
    }
    if let Some(body) = body {
        if body.len() > 1_000_000 {
            return Err("External HTTP request body is too large".to_string());
        }
        request = request.body(body);
    }
    let response = request.send().await.map_err(|error| error.to_string())?;
    let status = response.status().as_u16();
    let response_headers = response
        .headers()
        .iter()
        .filter_map(|(name, value)| {
            value
                .to_str()
                .ok()
                .map(|value| (name.as_str().to_string(), value.to_string()))
        })
        .collect();
    let bytes = response.bytes().await.map_err(|error| error.to_string())?;
    if bytes.len() > 2_000_000 {
        return Err("External HTTP response is too large".to_string());
    }
    let text = String::from_utf8(bytes.to_vec()).map_err(|error| error.to_string())?;
    Ok(ExternalHttpResponse {
        status,
        headers: response_headers,
        text,
    })
}

#[tauri::command]
fn import_accounts(app: AppHandle) -> Result<ImportResult, String> {
    let selected = app
        .dialog()
        .file()
        .add_filter("JSON", &["json"])
        .blocking_pick_file();
    let Some(selected) = selected else {
        return Ok(ImportResult {
            canceled: true,
            contents: None,
        });
    };
    let path = selected.into_path().map_err(|error| error.to_string())?;
    let contents = fs::read_to_string(path).map_err(|error| error.to_string())?;
    if contents.len() > 20_000_000 {
        return Err("Account import file exceeds the 20 MB limit".to_string());
    }
    Ok(ImportResult {
        canceled: false,
        contents: Some(contents),
    })
}

#[tauri::command]
fn export_accounts(app: AppHandle) -> Result<bool, String> {
    let selected = app
        .dialog()
        .file()
        .add_filter("JSON", &["json"])
        .set_file_name("accounts.json")
        .blocking_save_file();
    let Some(selected) = selected else {
        return Ok(false);
    };
    let path = selected.into_path().map_err(|error| error.to_string())?;
    let source = app_data_dir().join("accounts.json");
    let contents = fs::read_to_string(source).map_err(|error| error.to_string())?;
    fs::write(path, contents).map_err(|error| error.to_string())?;
    Ok(true)
}

#[tauri::command]
fn native_clipboard_write(app: AppHandle, text: String) -> Result<(), String> {
    if text.len() > 1_000_000 {
        return Err("Clipboard text exceeds the 1 MB limit".to_string());
    }
    app.clipboard()
        .write_text(text)
        .map_err(|error| error.to_string())
}

#[tauri::command]
fn native_clipboard_read(app: AppHandle) -> Result<String, String> {
    app.clipboard()
        .read_text()
        .map_err(|error| error.to_string())
}

#[tauri::command]
fn native_clipboard_clear(app: AppHandle) -> Result<(), String> {
    app.clipboard().clear().map_err(|error| error.to_string())
}

#[tauri::command]
fn native_notification(app: AppHandle, title: String, body: String) -> Result<(), String> {
    if title.len() > 120 || body.len() > 512 {
        return Err("Notification content exceeds the supported length".to_string());
    }
    app.notification()
        .builder()
        .title(title)
        .body(body)
        .show()
        .map_err(|error| error.to_string())
}

#[tauri::command]
fn set_startup_settings(app: AppHandle, enabled: bool, _minimized: bool) -> Result<(), String> {
    let manager = app.autolaunch();
    if enabled {
        manager.enable().map_err(|error| error.to_string())
    } else {
        manager.disable().map_err(|error| error.to_string())
    }
}

#[tauri::command]
fn open_external(app: AppHandle, url: String) -> Result<(), String> {
    if url == "riotclient://" {
        return app
            .opener()
            .open_url(url, None::<&str>)
            .map_err(|error| error.to_string());
    }
    let parsed = reqwest::Url::parse(&url).map_err(|error| error.to_string())?;
    if !matches!(parsed.scheme(), "https" | "http")
        || parsed.host_str().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err("External URL is not allow-listed".to_string());
    }
    app.opener()
        .open_url(parsed.as_str(), None::<&str>)
        .map_err(|error| error.to_string())
}

#[tauri::command]
fn reveal_data_file(app: AppHandle, file_path: String) -> Result<(), String> {
    let root = app_data_dir();
    let path = PathBuf::from(file_path);
    let canonical_root = fs::canonicalize(&root).map_err(|error| error.to_string())?;
    let canonical_path = fs::canonicalize(&path).map_err(|error| error.to_string())?;
    if !canonical_path.starts_with(canonical_root) {
        return Err("Path is outside application data".to_string());
    }
    app.opener()
        .open_path(canonical_path.to_string_lossy(), None::<&str>)
        .map_err(|error| error.to_string())
}

#[tauri::command]
fn write_debug_file(name: String, contents: String) -> Result<(), String> {
    if !matches!(name.as_str(), "opgg-mcp-debug.json" | "opgg-debug.html")
        || contents.len() > 2_000_000
    {
        return Err("Invalid debug file request".to_string());
    }
    let directory = app_data_dir();
    fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
    fs::write(directory.join(name), contents).map_err(|error| error.to_string())
}

#[tauri::command]
fn configure_tray(
    app: AppHandle,
    state: State<'_, TrayState>,
    config: TrayConfig,
) -> Result<bool, String> {
    let config = config;
    if config.tray_shortcut.len() > 40 {
        return Err("Invalid tray shortcut".to_string());
    }
    {
        let mut current = state.config.lock().map_err(|error| error.to_string())?;
        *current = config.clone();
    }
    if let Some(tray) = app.tray_by_id(TRAY_ICON_ID) {
        tray.set_visible(config.tray_icon)
            .map_err(|error| error.to_string())?;
    }
    let shortcuts = app.global_shortcut();
    shortcuts
        .unregister_all()
        .map_err(|error| error.to_string())?;
    if config.tray_shortcut_on && !config.tray_shortcut.is_empty() {
        let accelerator = config
            .tray_shortcut
            .replace("Control", "CommandOrControl")
            .replace("Super", "Super");
        shortcuts
            .on_shortcut(accelerator.as_str(), |app, _, event| {
                if event.state == ShortcutState::Pressed {
                    toggle_main_window(app);
                }
            })
            .map_err(|error| error.to_string())?;
        Ok(true)
    } else {
        Ok(true)
    }
}

#[tauri::command]
fn update_tray_model(
    app: AppHandle,
    state: State<'_, TrayState>,
    mut model: TrayModel,
) -> Result<(), String> {
    if model.accounts.len() > 10_000
        || model.accounts.iter().any(|account| {
            account.id.is_empty()
                || account.id.len() > 128
                || !account
                    .id
                    .chars()
                    .all(|character| character.is_ascii_alphanumeric() || "-_".contains(character))
                || account.label.len() > 256
        })
    {
        return Err("Invalid tray account list".to_string());
    }
    let more = model.accounts.len().saturating_sub(25);
    model.accounts.truncate(25);
    model.more = more;
    *state.model.lock().map_err(|error| error.to_string())? = model;
    rebuild_tray_menu(&app)
}

#[tauri::command]
fn stop_riot_client() -> Result<(), String> {
    let output = hidden_command("taskkill")
        .args([
            "/f",
            "/im",
            "RiotClientServices.exe",
            "/im",
            "Riot Client.exe",
            "/im",
            "RiotClientUx.exe",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|error| error.to_string())?;
    if output.status.success() || output.status.code() == Some(128) {
        Ok(())
    } else {
        Err("Riot Client could not be stopped".to_string())
    }
}

#[tauri::command]
fn show_tray_notification(app: AppHandle, title: String, body: String) -> Result<(), String> {
    native_notification(app, title, body)
}

fn toggle_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        if window.is_visible().unwrap_or(false) {
            let _ = window.hide();
        } else {
            let _ = window.show();
            let _ = window.set_focus();
        }
    }
}

fn rebuild_tray_menu(app: &AppHandle) -> Result<(), String> {
    let Some(tray) = app.tray_by_id(TRAY_ICON_ID) else {
        return Ok(());
    };
    let model = app
        .state::<TrayState>()
        .model
        .lock()
        .map_err(|error| error.to_string())?
        .clone();
    let open = MenuItem::with_id(app, "tray-open", model.strings.open, true, None::<&str>)
        .map_err(|error| error.to_string())?;
    let separator = PredefinedMenuItem::separator(app).map_err(|error| error.to_string())?;
    let login_with = MenuItem::with_id(
        app,
        "tray-login-label",
        model.strings.login_with,
        false,
        None::<&str>,
    )
    .map_err(|error| error.to_string())?;
    let no_accounts = MenuItem::with_id(
        app,
        "tray-empty",
        model.strings.no_accounts,
        false,
        None::<&str>,
    )
    .map_err(|error| error.to_string())?;
    let streamer = MenuItem::with_id(
        app,
        "tray-streamer",
        if model.streamer {
            format!("{} ✓", model.strings.streamer)
        } else {
            model.strings.streamer
        },
        true,
        None::<&str>,
    )
    .map_err(|error| error.to_string())?;
    let quit = MenuItem::with_id(app, "tray-quit", model.strings.quit, true, None::<&str>)
        .map_err(|error| error.to_string())?;
    let menu = Menu::with_items(app, &[&open, &separator, &login_with])
        .map_err(|error| error.to_string())?;
    if model.accounts.is_empty() {
        menu.append(&no_accounts)
            .map_err(|error| error.to_string())?;
    } else {
        for account in model.accounts {
            let item = MenuItem::with_id(
                app,
                format!("tray-login-{}", account.id),
                account.label,
                true,
                None::<&str>,
            )
            .map_err(|error| error.to_string())?;
            menu.append(&item).map_err(|error| error.to_string())?;
        }
    }
    if model.more > 0 {
        let more = MenuItem::with_id(
            app,
            "tray-more",
            model.strings.more.replace("{n}", &model.more.to_string()),
            true,
            None::<&str>,
        )
        .map_err(|error| error.to_string())?;
        menu.append(&more).map_err(|error| error.to_string())?;
    }
    let streamer_separator =
        PredefinedMenuItem::separator(app).map_err(|error| error.to_string())?;
    menu.append(&streamer_separator)
        .map_err(|error| error.to_string())?;
    menu.append(&streamer).map_err(|error| error.to_string())?;
    let quit_separator = PredefinedMenuItem::separator(app).map_err(|error| error.to_string())?;
    menu.append(&quit_separator)
        .map_err(|error| error.to_string())?;
    menu.append(&quit).map_err(|error| error.to_string())?;
    tray.set_menu(Some(menu)).map_err(|error| error.to_string())
}

#[tauri::command]
fn run_login_flow(
    app: AppHandle,
    state: State<'_, LoginProcesses>,
    id: String,
    mode: String,
    login_user: String,
    password: String,
) -> Result<(), String> {
    if id.len() > 64
        || !id
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || "-_".contains(character))
        || login_user.is_empty()
        || login_user.len() > 512
        || password.is_empty()
        || password.len() > 4096
    {
        return Err("Invalid login request".to_string());
    }
    let script = build_login_script(&mode, &login_user, &password)?;
    let encoded = base64::Engine::encode(
        &base64::engine::general_purpose::STANDARD,
        script
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>(),
    );
    let mut child = hidden_command("powershell.exe")
        .args([
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-EncodedCommand",
            &encoded,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| error.to_string())?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "Failed to capture login progress".to_string())?;
    let child = Arc::new(Mutex::new(child));
    {
        let mut processes = state.0.lock().map_err(|error| error.to_string())?;
        if processes.contains_key(&id) {
            let _ = child.lock().map(|mut child| child.kill());
            return Err("Login process identifier is already active".to_string());
        }
        processes.insert(id.clone(), child.clone());
    }
    thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            match line {
                Ok(line) => {
                    let _ = app.emit(&format!("login:line:{id}"), line);
                }
                Err(error) => {
                    let _ = app.emit(
                        &format!("login:line:{id}"),
                        format!("Login output error: {error}"),
                    );
                    break;
                }
            }
        }
        let code = child
            .lock()
            .ok()
            .and_then(|mut child| child.wait().ok())
            .and_then(|status| status.code())
            .unwrap_or(-1);
        app.state::<LoginProcesses>()
            .0
            .lock()
            .ok()
            .map(|mut processes| processes.remove(&id));
        let _ = app.emit(&format!("login:exit:{id}"), code);
    });
    Ok(())
}

#[tauri::command]
fn cancel_login_flow(state: State<'_, LoginProcesses>, id: String) -> Result<(), String> {
    let child = state
        .0
        .lock()
        .map_err(|error| error.to_string())?
        .get(&id)
        .cloned();
    if let Some(child) = child {
        child
            .lock()
            .map_err(|error| error.to_string())?
            .kill()
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn build_login_script(mode: &str, login_user: &str, password: &str) -> Result<String, String> {
    if !matches!(mode, "riotClient" | "previousWindow") {
        return Err("Unsupported login template".to_string());
    }
    let ps_quote = |value: &str| format!("'{}'", value.replace('\'', "''"));
    let send_keys = |value: &str| {
        let escaped = value
            .chars()
            .flat_map(|character| {
                if "+^%~(){}[]".contains(character) {
                    vec!['{', character, '}']
                } else {
                    vec![character]
                }
            })
            .collect::<String>();
        ps_quote(&escaped)
    };
    let prelude = "Add-Type -AssemblyName System.Windows.Forms\n$wshell = New-Object -ComObject wscript.shell\nfunction Step($name) { [Console]::Out.WriteLine(\"STEP:$name\"); [Console]::Out.Flush() }\n";
    let mut script = String::from(prelude);
    if mode == "previousWindow" {
        script.push_str("Step 'switchWindow'\n[System.Windows.Forms.SendKeys]::SendWait('%{TAB}')\nStart-Sleep -Milliseconds 800\n");
    } else {
        script.push_str("Step 'waitClient'\n$ok = $false\nfor ($i = 0; $i -lt 120; $i++) { if (Get-Process -Name 'Riot Client', 'RiotClientUx' -ErrorAction SilentlyContinue) { $ok = $true; break }; Start-Sleep -Milliseconds 500 }\nif (-not $ok) { exit 2 }\nStep 'findLogin'\n$found = $false\nfor ($i = 0; $i -lt 180; $i++) { if ($wshell.AppActivate('Riot Client')) { $found = $true; break }; Start-Sleep -Milliseconds 500 }\nif (-not $found) { exit 3 }\nStep 'waitReady'\nStart-Sleep -Seconds 4\nStep 'bringFront'\n$null = $wshell.AppActivate('Riot Client')\nStart-Sleep -Milliseconds 800\n");
    }
    script.push_str(&format!(
        "Step 'typeCreds'\n[System.Windows.Forms.SendKeys]::SendWait({})\nStart-Sleep -Milliseconds 600\n[System.Windows.Forms.SendKeys]::SendWait('{{TAB}}')\nStart-Sleep -Milliseconds 600\n[System.Windows.Forms.SendKeys]::SendWait({})\nStart-Sleep -Milliseconds 600\nStep 'confirm'\n[System.Windows.Forms.SendKeys]::SendWait('{{ENTER}}')\nStart-Sleep -Seconds 2\nexit 0\n",
        send_keys(login_user),
        send_keys(password),
    ));
    Ok(script)
}

#[tauri::command]
async fn gamer_card_assets(champion_key: Option<String>) -> Result<GamerCardAssets, String> {
    let logo_data_url = format!(
        "data:image/svg+xml;base64,{}",
        base64::Engine::encode(
            &base64::engine::general_purpose::STANDARD,
            include_bytes!("../../logo.svg")
        )
    );
    let splash_data_url = if let Some(key) = champion_key {
        if !key.is_empty()
            && key.len() <= 32
            && key
                .chars()
                .all(|character| character.is_ascii_alphanumeric())
        {
            let url =
                format!("https://ddragon.leagueoflegends.com/cdn/img/champion/splash/{key}_0.jpg");
            let response = Client::builder()
                .timeout(Duration::from_secs(8))
                .build()
                .map_err(|error| error.to_string())?
                .get(url)
                .header("Accept", "image/jpeg")
                .send()
                .await
                .map_err(|error| error.to_string())?;
            if response.status().is_success()
                && response
                    .headers()
                    .get("content-type")
                    .and_then(|value| value.to_str().ok())
                    .is_some_and(|value| value.starts_with("image/"))
            {
                let content_type = response
                    .headers()
                    .get("content-type")
                    .and_then(|value| value.to_str().ok())
                    .unwrap_or("image/jpeg")
                    .split(';')
                    .next()
                    .unwrap_or("image/jpeg")
                    .to_string();
                let bytes = response.bytes().await.map_err(|error| error.to_string())?;
                if bytes.len() > 15 * 1024 * 1024 {
                    return Err("Champion splash image exceeded the 15 MB limit".to_string());
                }
                Some(format!(
                    "data:{content_type};base64,{}",
                    base64::Engine::encode(&base64::engine::general_purpose::STANDARD, bytes)
                ))
            } else {
                None
            }
        } else {
            return Err("Invalid champion key".to_string());
        }
    } else {
        None
    };
    Ok(GamerCardAssets {
        logo_data_url,
        splash_data_url,
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct GamerCardAssets {
    logo_data_url: String,
    splash_data_url: Option<String>,
}

#[tauri::command]
fn diagnostics_collect() -> Value {
    serde_json::json!({
        "appVersion": env!("CARGO_PKG_VERSION"),
        "packaged": !cfg!(debug_assertions),
        "platform": env::consts::OS,
        "osVersion": if cfg!(target_os = "windows") { "Windows" } else { env::consts::OS },
        "osArchitecture": env::consts::ARCH,
        "processArchitecture": env::consts::ARCH,
        "runtime": if cfg!(target_os = "windows") { "Tauri · WebView2" } else { "Tauri · WebKit" },
        "secureStorageAvailable": true,
        "trayAvailable": true,
        "notificationsAvailable": true
    })
}

async fn request_local_client(
    lock: ClientLock,
    method: String,
    endpoint: String,
    body: Option<Value>,
    timeout_ms: Option<u64>,
) -> Result<LcuResponse, String> {
    let method = match method.as_str() {
        "GET" => Method::GET,
        "POST" => Method::POST,
        _ => return Err("Unsupported local client API method".to_string()),
    };
    let client = Client::builder()
        .danger_accept_invalid_certs(true)
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(3))
        .timeout(Duration::from_millis(
            timeout_ms.unwrap_or(5000).clamp(250, 10000),
        ))
        .build()
        .map_err(|error| error.to_string())?;
    let url = format!("https://127.0.0.1:{}{endpoint}", lock.port);
    let mut request = client
        .request(method, url)
        .basic_auth("riot", Some(lock.password));
    if let Some(body) = body {
        request = request.json(&body);
    }
    let response = request.send().await.map_err(|error| error.to_string())?;
    let status = response.status().as_u16();
    let body = response.text().await.map_err(|error| error.to_string())?;
    Ok(LcuResponse {
        ok: (200..300).contains(&status),
        status,
        body,
    })
}

#[tauri::command]
fn league_process_ids() -> Result<Vec<u32>, String> {
    let mut pids = Vec::new();
    for image in [
        "LeagueClient.exe",
        "LeagueClientUx.exe",
        "LeagueClientUX.exe",
    ] {
        let output = hidden_command("tasklist")
            .args(["/fi", &format!("imagename eq {image}"), "/fo", "csv", "/nh"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .output()
            .map_err(|error| error.to_string())?;
        for line in String::from_utf8_lossy(&output.stdout).lines() {
            let fields: Vec<_> = line.trim_matches('"').split("\",\"").collect();
            if fields.len() > 1 {
                if let Ok(pid) = fields[1].parse::<u32>() {
                    pids.push(pid);
                }
            }
        }
    }
    pids.sort_unstable();
    pids.dedup();
    Ok(pids)
}

#[tauri::command]
fn launch_league_client() -> Result<(), String> {
    let installs = riot_installs().unwrap_or_default();
    let mut candidates = Vec::new();
    if let Some(path) = installs.get("rc_live").and_then(Value::as_str) {
        candidates.push(PathBuf::from(path));
    }
    if let Some(path) = installs.get("rc_default").and_then(Value::as_str) {
        candidates.push(PathBuf::from(path));
    }
    candidates.extend([
        PathBuf::from(r"C:\Riot Games\Riot Client\RiotClientServices.exe"),
        env::var_os("ProgramFiles")
            .map(PathBuf::from)
            .unwrap_or_default()
            .join(r"Riot Games\Riot Client\RiotClientServices.exe"),
    ]);

    let executable = candidates
        .into_iter()
        .find(|path| path.is_file())
        .ok_or_else(|| "Riot Client was not found".to_string())?;
    Command::new(executable)
        .args([
            "--launch-product=league_of_legends",
            "--launch-patchline=live",
        ])
        .spawn()
        .map(|_| ())
        .map_err(|error| error.to_string())
}

#[tauri::command]
fn open_data_folder(_app: tauri::AppHandle) -> Result<(), String> {
    let path = app_data_dir();
    fs::create_dir_all(&path).map_err(|error| error.to_string())?;
    #[cfg(target_os = "windows")]
    Command::new("explorer")
        .arg(path)
        .spawn()
        .map(|_| ())
        .map_err(|error| error.to_string())?;
    #[cfg(not(target_os = "windows"))]
    return Err("Opening the data folder is not supported on this platform".to_string());
    Ok(())
}

fn app_data_dir() -> PathBuf {
    if let Some(app_data) = env::var_os("APPDATA") {
        let base = PathBuf::from(app_data);
        let candidates = [base.join("league-accounts"), base.join("League Accounts")];
        return candidates
            .iter()
            .filter_map(|path| {
                let modified = fs::metadata(path.join("accounts.json"))
                    .and_then(|metadata| metadata.modified())
                    .ok()
                    .or_else(|| {
                        fs::metadata(path.join("Local State"))
                            .and_then(|metadata| metadata.modified())
                            .ok()
                    });
                modified.map(|modified| (path, modified))
            })
            .max_by_key(|(_, modified)| *modified)
            .map(|(path, _)| path.clone())
            .unwrap_or_else(|| candidates[0].clone());
    }
    env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(env::temp_dir)
        .join(".local")
        .join("share")
        .join("league-accounts")
}

fn read_optional_file(path: &Path) -> Result<Option<String>, String> {
    match fs::read_to_string(path) {
        Ok(contents) => Ok(Some(contents)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.to_string()),
    }
}

fn password_entry(account_id: &str) -> Result<Entry, String> {
    if account_id.is_empty()
        || account_id.len() > 128
        || !account_id
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || "-_".contains(character))
    {
        return Err("Invalid account identifier".to_string());
    }
    Entry::new(KEYRING_SERVICE, account_id).map_err(|error| error.to_string())
}

fn parse_lockfile(contents: &str) -> Option<ClientLock> {
    let fields: Vec<_> = contents.trim().split(':').collect();
    let port = fields.get(2)?.parse::<u16>().ok()?;
    let password = *fields.get(3)?;
    if port == 0 || password.is_empty() {
        return None;
    }
    Some(ClientLock {
        port,
        password: password.to_string(),
    })
}

fn parse_client_process_args(command_line: &str) -> Option<ClientLock> {
    let port = regex_capture(command_line, r"--app-port(?:=|\s+)(\d+)")?
        .parse::<u16>()
        .ok()?;
    let password = regex_capture(
        command_line,
        r#"--remoting-auth-token(?:=|\s+)["']?([^\s"']+)"#,
    )?;
    if port == 0 || password.is_empty() {
        return None;
    }
    Some(ClientLock {
        port,
        password: password.to_string(),
    })
}

fn regex_capture<'a>(text: &'a str, pattern: &str) -> Option<&'a str> {
    let expression = regex::Regex::new(pattern).ok()?;
    expression
        .captures(text)?
        .get(1)
        .map(|capture| capture.as_str())
}

fn valid_lcu_endpoint(endpoint: &str) -> bool {
    endpoint.starts_with('/')
        && !endpoint.starts_with("//")
        && !endpoint.contains("..")
        && !endpoint.contains("://")
        && endpoint.len() <= 2048
}

fn has_plaintext_password(accounts: &[Value]) -> bool {
    accounts.iter().any(|account| {
        account
            .get("password")
            .and_then(Value::as_str)
            .is_some_and(|password| !password.is_empty())
    })
}

fn league_install_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(installs) = riot_installs() {
        if let Some(path) = installs
            .get("product_install_full_path")
            .and_then(Value::as_str)
        {
            let install_path = PathBuf::from(path);
            dirs.push(if install_path.extension().is_some() {
                install_path.parent().unwrap_or(&install_path).to_path_buf()
            } else {
                install_path
            });
        }
        if let Some(path) = installs.get("product_install_root").and_then(Value::as_str) {
            dirs.push(PathBuf::from(path).join("League of Legends"));
        }
        if let Some(path) = installs.get("league_of_legends").and_then(Value::as_str) {
            dirs.push(PathBuf::from(path));
        }
        for path in ["rc_default", "rc_live"]
            .into_iter()
            .filter_map(|key| installs.get(key).and_then(Value::as_str))
        {
            if let Some(client_parent) = Path::new(path).parent().and_then(Path::parent) {
                dirs.push(client_parent.join("League of Legends"));
            }
        }
    }
    for root in [
        env::var_os("ProgramFiles").map(PathBuf::from),
        env::var_os("ProgramFiles(x86)").map(PathBuf::from),
        Some(PathBuf::from(r"C:\Riot Games")),
    ]
    .into_iter()
    .flatten()
    {
        dirs.push(root.join("Riot Games").join("League of Legends"));
        dirs.push(root.join("League of Legends"));
    }
    dirs
}

fn riot_installs() -> Option<Value> {
    let path = env::var_os("ProgramData")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"))
        .join("Riot Games")
        .join("RiotClientInstalls.json");
    serde_json::from_str(&fs::read_to_string(path).ok()?).ok()
}

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            Some(vec!["--startup"]),
        ))
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(LoginProcesses::default())
        .manage(TrayState::default())
        .setup(|app| {
            if std::env::args().any(|argument| argument == "--startup")
                && fs::read_to_string(app_data_dir().join("settings.json"))
                    .ok()
                    .and_then(|contents| serde_json::from_str::<Value>(&contents).ok())
                    .and_then(|settings| settings.get("startMinimized").and_then(Value::as_bool))
                    .unwrap_or(false)
            {
                if let Some(window) = app.get_webview_window("main") {
                    window.hide()?;
                }
            }
            let menu = Menu::with_items(
                app,
                &[
                    &MenuItem::with_id(
                        app,
                        "tray-open",
                        "Open Aurum Accounts",
                        true,
                        None::<&str>,
                    )?,
                    &PredefinedMenuItem::separator(app)?,
                    &MenuItem::with_id(app, "tray-quit", "Quit", true, None::<&str>)?,
                ],
            )?;
            let icon = tauri::image::Image::from_bytes(include_bytes!("../../icon.ico"))?;
            TrayIconBuilder::with_id(TRAY_ICON_ID)
                .icon(icon)
                .tooltip("Aurum Accounts")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        toggle_main_window(tray.app_handle());
                    }
                })
                .build(app)?;

            app.on_menu_event(move |app, event| {
                let id = event.id().as_ref();
                if id == "tray-open" {
                    if let Some(window) = app.get_webview_window("main") {
                        let _ = window.show();
                        let _ = window.set_focus();
                    }
                } else if id == "tray-more" {
                    if let Some(window) = app.get_webview_window("main") {
                        let _ = window.show();
                        let _ = window.set_focus();
                    }
                } else if id == "tray-quit" {
                    app.state::<TrayState>()
                        .quitting
                        .store(true, Ordering::SeqCst);
                    app.exit(0);
                } else if id == "tray-streamer" {
                    if let Ok(mut model) = app.state::<TrayState>().model.lock() {
                        model.streamer = !model.streamer;
                    }
                    let _ = rebuild_tray_menu(app);
                    let _ = app.emit("tray:toggle-streamer", ());
                } else if let Some(account_id) = id.strip_prefix("tray-login-") {
                    let _ = app.emit("tray:login", account_id);
                }
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            greet,
            app_build_info,
            load_legacy_data,
            save_document,
            app_data_directory,
            secure_store_password,
            secure_get_password,
            secure_delete_password,
            league_client_available,
            lcu_request,
            riot_client_request,
            public_http_request,
            league_process_ids,
            launch_league_client,
            open_data_folder,
            import_accounts,
            export_accounts,
            native_clipboard_write,
            native_clipboard_read,
            native_clipboard_clear,
            native_notification,
            set_startup_settings,
            open_external,
            reveal_data_file,
            configure_tray,
            update_tray_model,
            show_tray_notification,
            run_login_flow,
            cancel_login_flow,
            stop_riot_client,
            gamer_card_assets,
            diagnostics_collect,
            write_debug_file
        ])
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                let state = window.state::<TrayState>();
                let config = state.config.lock().ok();
                if !state.quitting.load(Ordering::SeqCst)
                    && config.is_some_and(|config| config.tray_icon && config.close_to_tray)
                {
                    api.prevent_close();
                    let _ = window.hide();
                    let _ = window.emit("tray:hidden", ());
                }
            }
            if matches!(
                event,
                tauri::WindowEvent::Resized(_) | tauri::WindowEvent::Focused(_)
            ) {
                let minimized = match window.is_minimized() {
                    Ok(minimized) => minimized,
                    Err(error) => {
                        eprintln!("No se pudo consultar si la ventana está minimizada: {error}");
                        return;
                    }
                };
                let state = serde_json::json!({
                    "maximized": window.is_maximized().unwrap_or(false),
                    "fullscreen": window.is_fullscreen().unwrap_or(false),
                    "minimized": minimized
                });
                let _ = window.emit("win:state", state);
            }
            if let tauri::WindowEvent::Focused(focused) = event {
                let event_name = if *focused {
                    "christmas:resume-music"
                } else {
                    "christmas:stop-music"
                };
                let _ = window.emit(event_name, ());
            }
        })
        .run(tauri::generate_context!())
        .expect("No se pudo iniciar Aurum Accounts con Tauri.");
}

#[cfg(test)]
mod tests {
    use super::{
        greet, has_plaintext_password, parse_client_process_args, parse_lockfile, replace_file,
        valid_lcu_endpoint,
    };
    use std::{fs, time::SystemTime};

    #[test]
    fn greet_returns_a_testable_rust_command_result() {
        assert_eq!(
            greet("Aurum"),
            "Hola, Aurum. Aurum Accounts está ejecutándose con Tauri."
        );
    }

    #[test]
    fn parses_lockfile_and_rejects_invalid_ports() {
        let lock = parse_lockfile("LeagueClient:123:2999:secret:https");
        assert_eq!(lock.map(|value| value.port), Some(2999));
        assert!(parse_lockfile("LeagueClient:123:0:secret:https").is_none());
    }

    #[test]
    fn parses_client_process_command_line_credentials() {
        let lock = parse_client_process_args(
            r#"LeagueClientUx.exe --app-port=2999 --remoting-auth-token="local-secret""#,
        );
        assert_eq!(lock.map(|value| value.port), Some(2999));
    }

    #[test]
    fn restricts_lcu_requests_to_local_api_paths() {
        assert!(valid_lcu_endpoint("/lol-summoner/v1/current-summoner"));
        assert!(!valid_lcu_endpoint("https://example.com/"));
        assert!(!valid_lcu_endpoint("//example.com"));
        assert!(!valid_lcu_endpoint("/../../etc/passwd"));
    }

    #[test]
    fn rejects_plaintext_passwords_in_account_documents() {
        let accounts = serde_json::json!([
            { "id": "acc_safe", "passwordEnc": "ciphertext" },
            { "id": "acc_plain", "password": "not-safe" }
        ]);
        assert!(has_plaintext_password(accounts.as_array().unwrap()));

        let accounts = serde_json::json!([{ "id": "acc_safe", "passwordEnc": "ciphertext" }]);
        assert!(!has_plaintext_password(accounts.as_array().unwrap()));
    }

    #[test]
    fn replaces_existing_files() {
        let unique = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = std::env::temp_dir().join(format!(
            "aurum-accounts-replace-{}-{unique}",
            std::process::id()
        ));
        fs::create_dir_all(&directory).unwrap();
        let source = directory.join("document.tmp");
        let destination = directory.join("document.json");
        fs::write(&source, "new contents").unwrap();
        fs::write(&destination, "old contents").unwrap();

        replace_file(&source, &destination).unwrap();

        assert_eq!(fs::read_to_string(destination).unwrap(), "new contents");
        fs::remove_dir_all(directory).unwrap();
    }
}
