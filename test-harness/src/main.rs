// Linuxos tesztkörnyezet: a valódi letöltő motor (engine.rs, video.rs) + helyi tesztszerver + HTTP híd a felülethez
#[path = "../../src-tauri/src/engine.rs"]
mod engine;
#[path = "../../src-tauri/src/video.rs"]
mod video;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

pub fn power_action(a: &str) { eprintln!("power_action({a})"); }

const BIG: usize = 64 * 1024 * 1024;
fn byte_at(i: usize) -> u8 { ((i.wrapping_mul(31)) ^ (i >> 9)) as u8 }
static DATA: OnceLock<Vec<u8>> = OnceLock::new();
static SSE: OnceLock<Mutex<Vec<std::sync::mpsc::Sender<String>>>> = OnceLock::new();
static MGR: OnceLock<Arc<engine::Mgr>> = OnceLock::new();
static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
static PER_CONN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(3 * 1024 * 1024);

fn main() {
    DATA.get_or_init(|| (0..BIG).map(byte_at).collect());
    SSE.get_or_init(|| Mutex::new(vec![]));
    let rt = RT.get_or_init(|| tokio::runtime::Runtime::new().unwrap());
    std::env::set_var("LOCALAPPDATA", std::env::var("GD_DATA").unwrap_or("/tmp/gd-data".into()));
    let emit: engine::EmitFn = Box::new(|name, v| {
        let msg = serde_json::json!({"event": name, "payload": v}).to_string();
        let mut l = SSE.get().unwrap().lock().unwrap();
        l.retain(|tx| tx.send(msg.clone()).is_ok());
    });
    let m = engine::Mgr::new(emit, rt.handle().clone());
    let mut s = m.settings();
    s.dir = std::env::var("GD_DIR").unwrap_or("/tmp/gd-dl".into());
    m.set_settings(s);
    MGR.set(m).ok();
    let port: u16 = std::env::var("PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(8787);
    let l = TcpListener::bind(("127.0.0.1", port)).unwrap();
    eprintln!("listening on {port}");
    for c in l.incoming().flatten() {
        std::thread::spawn(move || { let _ = handle(c); });
    }
}

fn handle(mut c: TcpStream) -> std::io::Result<()> {
    let mut r = BufReader::new(c.try_clone()?);
    let mut line = String::new();
    r.read_line(&mut line)?;
    let parts: Vec<&str> = line.split_whitespace().collect();
    if parts.len() < 2 { return Ok(()); }
    let (method, path) = (parts[0].to_string(), parts[1].to_string());
    let mut range = None; let mut clen = 0usize;
    loop {
        let mut h = String::new(); r.read_line(&mut h)?;
        let h = h.trim_end(); if h.is_empty() { break; }
        let lower = h.to_ascii_lowercase();
        if let Some(v) = lower.strip_prefix("range: bytes=") { range = Some(v.to_string()); }
        if let Some(v) = lower.strip_prefix("content-length: ") { clen = v.trim().parse().unwrap_or(0); }
    }
    let mut body = vec![0u8; clen]; r.read_exact(&mut body)?;
    if path.starts_with("/files/") { return serve_file(&mut c, &path, range); }
    if path == "/events" {
        c.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\n\r\n")?;
        let (tx, rx) = std::sync::mpsc::channel();
        SSE.get().unwrap().lock().unwrap().push(tx);
        for m in rx { c.write_all(format!("data: {m}\n\n").as_bytes())?; }
        return Ok(());
    }
    if method == "POST" && path.starts_with("/api/") {
        let cmd = &path[5..];
        let args: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
        let (ok, v) = api(cmd, args);
        let b = v.to_string();
        write!(c, "HTTP/1.1 {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", if ok { "200 OK" } else { "500 ERR" }, b.len(), b)?;
        return Ok(());
    }
    // statikus felület
    let p = if path == "/" { "/index.html".to_string() } else { path.split('?').next().unwrap().to_string() };
    let fp = format!("{}/../src{}", env!("CARGO_MANIFEST_DIR"), p);
    match std::fs::read(&fp) {
        Ok(b) => {
            let ct = if p.ends_with(".css") { "text/css" } else if p.ends_with(".js") { "application/javascript" } else { "text/html; charset=utf-8" };
            write!(c, "HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", b.len())?;
            c.write_all(&b)?;
        }
        Err(_) => { c.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")?; }
    }
    Ok(())
}

fn api(cmd: &str, a: serde_json::Value) -> (bool, serde_json::Value) {
    use serde_json::json;
    let m = MGR.get().unwrap().clone();
    let rt = RT.get().unwrap();
    let id = a["id"].as_u64().unwrap_or(0);
    let r: Result<serde_json::Value, String> = match cmd {
        "app_info" => Ok(json!({"version": "1.0.0", "data_dir": engine::data_dir().display().to_string()})),
        "get_state" => Ok(json!({"snapshot": m.snapshot(), "settings": m.settings()})),
        "set_settings" => { m.set_settings(serde_json::from_value(a["settings"].clone()).unwrap()); Ok(json!(null)) }
        "probe" => rt.block_on(m.probe(a["url"].as_str().unwrap_or(""))).map(|p| json!(p)),
        "add_download" => serde_json::from_value(a["req"].clone()).map_err(|e| e.to_string()).and_then(|r| m.add(r)).map(|i| json!(i)),
        "pause" => { m.pause(id); Ok(json!(null)) }
        "resume" => { m.resume(id); Ok(json!(null)) }
        "pause_all" => { m.pause_all(); Ok(json!(null)) }
        "resume_all" => { m.resume_all(); Ok(json!(null)) }
        "remove" => { m.remove(id, a["deleteFile"].as_bool().unwrap_or(false)); Ok(json!(null)) }
        "clear_done" => { m.clear_done(); Ok(json!(null)) }
        "reschedule" => { m.reschedule(id, a["at"].as_i64()); Ok(json!(null)) }
        "video_info" => rt.block_on(video::info(&m, a["url"].as_str().unwrap_or(""), a["playlist"].as_bool().unwrap_or(false))).map(|v| json!(v)),
        "spotify_info" => rt.block_on(video::spotify_info(&m, a["url"].as_str().unwrap_or(""))).map(|v| json!(v)),
        "tools_status" => Ok(json!(rt.block_on(video::status()))),
        "set_per_conn" => { PER_CONN.store(a["bps"].as_u64().unwrap_or(0), std::sync::atomic::Ordering::Relaxed); Ok(json!(null)) }
        _ => Ok(json!(null)),
    };
    match r { Ok(v) => (true, v), Err(e) => (false, json!(e)) }
}

fn serve_file(c: &mut TcpStream, path: &str, range: Option<String>) -> std::io::Result<()> {
    let data = DATA.get().unwrap();
    let (len, ranges_ok, name) = match path {
        "/files/big.bin" => (BIG, true, None),
        "/files/norange.bin" => (5 * 1024 * 1024, false, None),
        "/files/dl?id=7" => (20 * 1024 * 1024, true, Some("Ubuntu Desktop 24.04.iso")),
        _ => { c.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n")?; return Ok(()); }
    };
    let (mut s, mut e) = (0usize, len - 1);
    let mut partial = false;
    if let (Some(r), true) = (range, ranges_ok) {
        let (a, b) = r.split_once('-').unwrap_or((&r, ""));
        s = a.trim().parse().unwrap_or(0);
        if !b.trim().is_empty() { e = b.trim().parse::<usize>().unwrap_or(len - 1).min(len - 1); }
        partial = true;
    }
    let mut hdr = if partial { format!("HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {s}-{e}/{len}\r\n") } else { "HTTP/1.1 200 OK\r\n".to_string() };
    hdr += &format!("Content-Length: {}\r\nContent-Type: application/octet-stream\r\nConnection: close\r\n", e - s + 1);
    if ranges_ok { hdr += "Accept-Ranges: bytes\r\n"; }
    if let Some(n) = name { hdr += &format!("Content-Disposition: attachment; filename=\"{n}\"\r\n"); }
    hdr += "\r\n";
    c.write_all(hdr.as_bytes())?;
    // kapcsolatonkénti sebességkorlát (hogy a több kapcsolat előnye látszódjon)
    let mut pos = s;
    let t0 = std::time::Instant::now();
    while pos <= e {
        let n = (e + 1 - pos).min(32 * 1024);
        c.write_all(&data[pos..pos + n])?;
        pos += n;
        let bps = PER_CONN.load(std::sync::atomic::Ordering::Relaxed) as f64;
        if bps > 0.0 {
            let want = (pos - s) as f64 / bps;
            let el = t0.elapsed().as_secs_f64();
            if want > el { std::thread::sleep(Duration::from_secs_f64(want - el)); }
        }
    }
    Ok(())
}
