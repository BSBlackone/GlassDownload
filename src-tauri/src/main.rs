// GlassDownload – Tauri (Rust) háttér: gyorsított letöltéskezelő
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod engine;
mod video;
#[cfg(all(windows, target_env = "gnu"))]
mod wv2shim;

use engine::{AddReq, Mgr, Settings};
use serde::Serialize;
use std::sync::{Arc, OnceLock};
use tauri::Emitter;

/* ---------- napló (%LOCALAPPDATA%\GlassDownload\glassdownload.log) ---------- */
struct FileLog(std::sync::Mutex<Option<std::fs::File>>);
impl log::Log for FileLog {
    fn enabled(&self, m: &log::Metadata) -> bool {
        m.level() <= log::Level::Info && (m.target().starts_with("glassdownload") || m.level() <= log::Level::Warn)
    }
    fn log(&self, r: &log::Record) {
        if !self.enabled(r.metadata()) {
            return;
        }
        if let Some(f) = self.0.lock().unwrap().as_mut() {
            use std::io::Write;
            let _ = writeln!(f, "{} {} {}", chrono::Local::now().format("%Y-%m-%d %H:%M:%S"), r.level(), r.args());
        }
    }
    fn flush(&self) {}
}
fn init_log() {
    let dir = engine::data_dir();
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("glassdownload.log");
    if std::fs::metadata(&path).map(|m| m.len() > 2_000_000).unwrap_or(false) {
        let _ = std::fs::remove_file(&path);
    }
    let f = std::fs::OpenOptions::new().create(true).append(true).open(path).ok();
    static LOG: OnceLock<FileLog> = OnceLock::new();
    let l = LOG.get_or_init(|| FileLog(std::sync::Mutex::new(f)));
    if log::set_logger(l).is_ok() {
        log::set_max_level(log::LevelFilter::Info);
    }
}

static MGR: OnceLock<Arc<Mgr>> = OnceLock::new();
fn mgr() -> Arc<Mgr> {
    MGR.get().expect("motor").clone()
}

#[derive(Serialize)]
struct State {
    snapshot: engine::Snapshot,
    settings: Settings,
}

#[tauri::command]
fn get_state() -> State {
    let m = mgr();
    State { snapshot: m.snapshot(), settings: m.settings() }
}
#[tauri::command]
fn set_settings(settings: Settings) {
    mgr().set_settings(settings);
}
#[tauri::command]
async fn probe(url: String) -> Result<engine::Probe, String> {
    mgr().probe(url.trim()).await
}
#[tauri::command]
fn add_download(req: AddReq) -> Result<engine::Item, String> {
    mgr().add(req)
}
#[tauri::command]
fn pause(id: u64) {
    mgr().pause(id);
}
#[tauri::command]
fn resume(id: u64) {
    mgr().resume(id);
}
#[tauri::command]
fn pause_all() {
    mgr().pause_all();
}
#[tauri::command]
fn resume_all() {
    mgr().resume_all();
}
#[tauri::command]
fn remove(id: u64, delete_file: bool) {
    mgr().remove(id, delete_file);
}
#[tauri::command]
fn clear_done() {
    mgr().clear_done();
}
#[tauri::command]
fn reschedule(id: u64, at: Option<i64>) {
    mgr().reschedule(id, at);
}
#[tauri::command]
async fn video_info(url: String, playlist: bool) -> Result<video::VideoInfo, String> {
    video::info(&mgr(), url.trim(), playlist).await
}
#[tauri::command]
async fn spotify_info(url: String) -> Result<video::SpotifyInfo, String> {
    video::spotify_info(&mgr(), url.trim()).await
}
#[tauri::command]
async fn tools_status() -> video::ToolsStatus {
    video::status().await
}
#[tauri::command]
async fn install_tools() -> Result<video::ToolsStatus, String> {
    let m = mgr();
    video::ensure_ytdlp(&m, None).await?;
    video::ensure_ffmpeg(&m, None).await?;
    Ok(video::status().await)
}
#[tauri::command]
async fn update_ytdlp() -> Result<String, String> {
    video::update_ytdlp(&mgr()).await
}

/// fájl megnyitása vagy megmutatása a mappában (Intéző)
#[tauri::command]
fn open_item(id: u64, folder: bool) -> Result<(), String> {
    let it = mgr().item(id).ok_or("nincs ilyen elem")?;
    let path = it.path.clone().unwrap_or_else(|| engine::part_path(&it).display().to_string());
    open_path(&path, folder || it.status != engine::Status::Done, &it.dir)
}
#[tauri::command]
fn open_dir(path: String) -> Result<(), String> {
    let _ = std::fs::create_dir_all(&path);
    open_path(&path, false, &path)
}

fn open_path(path: &str, select: bool, dir: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let p = std::path::Path::new(path);
        let mut c = std::process::Command::new("explorer.exe");
        if select && p.exists() {
            c.raw_arg(format!("/select,\"{}\"", path));
        } else if select || !p.exists() {
            c.arg(dir);
        } else {
            c.arg(path);
        }
        c.creation_flags(0x0800_0000).spawn().map_err(|e| e.to_string())?;
    }
    #[cfg(not(windows))]
    {
        let _ = (path, select, dir);
    }
    Ok(())
}

#[tauri::command]
async fn pick_dir(app: tauri::AppHandle, current: Option<String>) -> Option<String> {
    use tauri_plugin_dialog::DialogExt;
    let mut d = app.dialog().file().set_title("Letöltési mappa kiválasztása");
    if let Some(c) = current.filter(|c| std::path::Path::new(c).is_dir()) {
        d = d.set_directory(c);
    }
    let r = tauri::async_runtime::spawn_blocking(move || d.blocking_pick_folder()).await.ok().flatten();
    r.and_then(|p| p.into_path().ok()).map(|p| p.display().to_string())
}

#[derive(Serialize)]
struct AppInfo {
    version: String,
    data_dir: String,
}
#[tauri::command]
fn app_info(app: tauri::AppHandle) -> AppInfo {
    AppInfo { version: app.package_info().version.to_string(), data_dir: engine::data_dir().display().to_string() }
}

/// "ha minden kész": alvó állapot vagy leállítás
pub fn power_action(action: &str) {
    log::info!("minden letöltés kész, művelet: {action}");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut c = match action {
            "shutdown" => {
                let mut c = std::process::Command::new("shutdown.exe");
                c.args(["/s", "/t", "60", "/c", "A GlassDownload befejezte a letöltéseket. Megszakítás: shutdown /a"]);
                c
            }
            "sleep" => {
                let mut c = std::process::Command::new("rundll32.exe");
                c.args(["powrprof.dll,SetSuspendState", "0,1,0"]);
                c
            }
            _ => return,
        };
        let _ = c.creation_flags(0x0800_0000).spawn();
    }
}
#[tauri::command]
fn cancel_shutdown() {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("shutdown.exe").arg("/a").creation_flags(0x0800_0000).spawn();
    }
}

/* ---------- frissítés GitHub Releases-ből ---------- */
#[tauri::command]
async fn install_update(app: tauri::AppHandle, url: String) -> Result<(), String> {
    if !url.starts_with("https://github.com/") && !url.starts_with("https://objects.githubusercontent.com/") {
        return Err("Csak GitHubról lehet frissíteni".into());
    }
    let exe = do_update(&url).await?;
    log::info!("frissítés: új verzió indítása: {}", exe.display());
    mgr().pause_all();
    let mut c = std::process::Command::new(&exe);
    c.current_dir(exe.parent().unwrap_or(std::path::Path::new(".")));
    if let Err(e) = c.spawn() {
        return Err(format!("A frissítés feltelepült, de nem sikerült elindítani: {e}. Indítsd el kézzel."));
    }
    app.exit(0);
    Ok(())
}

async fn do_update(url: &str) -> Result<std::path::PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let exe = std::fs::canonicalize(&exe)
        .map(|p| {
            let s = p.display().to_string();
            std::path::PathBuf::from(s.strip_prefix(r"\\?\").unwrap_or(&s))
        })
        .unwrap_or(exe);
    let dir = exe.parent().ok_or("ismeretlen programmappa")?.to_path_buf();
    let name = exe.file_name().ok_or("ismeretlen programnév")?.to_string_lossy().to_string();
    let stem = name.trim_end_matches(".exe").trim_end_matches(".EXE").to_string();
    let new_exe = dir.join(format!("{stem}.new.exe"));
    let old_exe = dir.join(format!("{stem}.old.exe"));
    let resp = mgr().client.get(url).send().await.map_err(|e| engine::net_err(&e))?;
    if !resp.status().is_success() {
        return Err(format!("Letöltés sikertelen: HTTP {}", resp.status().as_u16()));
    }
    let bytes = resp.bytes().await.map_err(|e| engine::net_err(&e))?;
    if bytes.len() < 1_000_000 || &bytes[..2] != b"MZ" {
        return Err("A letöltött fájl nem érvényes program".into());
    }
    std::fs::write(&new_exe, &bytes).map_err(|e| format!("Nem írható a programmappa: {e}"))?;
    let _ = std::fs::remove_file(&old_exe);
    std::fs::rename(&exe, &old_exe).map_err(|e| {
        let _ = std::fs::remove_file(&new_exe);
        format!("A régi verziót nem sikerült félretenni: {e}")
    })?;
    if let Err(e) = std::fs::rename(&new_exe, &exe) {
        let _ = std::fs::rename(&old_exe, &exe);
        return Err(format!("Az új verziót nem sikerült a helyére tenni: {e}"));
    }
    Ok(exe)
}

fn cleanup_old_update() {
    if let Ok(exe) = std::env::current_exe() {
        if let (Some(dir), Some(name)) = (exe.parent(), exe.file_name()) {
            let stem = name.to_string_lossy().trim_end_matches(".exe").trim_end_matches(".EXE").to_string();
            for f in [format!("{stem}.old.exe"), format!("{stem}.new.exe")] {
                let p = dir.join(f);
                for _ in 0..20 {
                    if !p.exists() || std::fs::remove_file(&p).is_ok() {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(250));
                }
            }
        }
    }
}

fn main() {
    init_log();
    std::thread::spawn(cleanup_old_update);
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let h = app.handle().clone();
            let emit: engine::EmitFn = Box::new(move |name, v| {
                let _ = h.emit(name, v);
            });
            let rt = tauri::async_runtime::handle().inner().clone();
            let _ = MGR.set(Mgr::new(emit, rt));
            log::info!("GlassDownload v{} elindult", app.package_info().version);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_state, set_settings, probe, add_download, pause, resume, pause_all, resume_all, remove, clear_done, reschedule,
            video_info, spotify_info, tools_status, install_tools, update_ytdlp, open_item, open_dir, pick_dir, app_info, install_update, cancel_shutdown
        ])
        .run(tauri::generate_context!())
        .expect("GlassDownload indítása sikertelen");
}
