// Videó letöltés (YouTube és ~1800 további oldal) a yt-dlp segítségével.
// A yt-dlp.exe és az FFmpeg első használatkor töltődik le a %LOCALAPPDATA%\GlassDownload\bin mappába.
use crate::engine::{net_err, Mgr, Run};
use serde::Serialize;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tokio::io::AsyncBufReadExt;

const YTDLP_URL: &str = "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp.exe";
const FFMPEG_URL: &str = "https://github.com/yt-dlp/FFmpeg-Builds/releases/download/latest/ffmpeg-master-latest-win64-gpl.zip";

pub fn bin_dir() -> PathBuf {
    crate::engine::data_dir().join("bin")
}
fn exe(name: &str) -> PathBuf {
    bin_dir().join(if cfg!(windows) { format!("{name}.exe") } else { name.to_string() })
}
pub fn ytdlp_path() -> PathBuf {
    exe("yt-dlp")
}
pub fn ffmpeg_path() -> PathBuf {
    exe("ffmpeg")
}

fn cmd(p: &std::path::Path) -> tokio::process::Command {
    let mut c = tokio::process::Command::new(p);
    #[cfg(windows)]
    {
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    c.stdin(std::process::Stdio::null());
    c.kill_on_drop(true);
    c
}

#[derive(Serialize, Clone)]
pub struct ToolsStatus {
    pub ytdlp: bool,
    pub ytdlp_version: Option<String>,
    pub ffmpeg: bool,
    pub dir: String,
}

pub async fn status() -> ToolsStatus {
    let y = ytdlp_path();
    let mut ver = None;
    if y.is_file() {
        if let Ok(o) = cmd(&y).arg("--version").output().await {
            ver = Some(String::from_utf8_lossy(&o.stdout).trim().to_string()).filter(|s| !s.is_empty());
        }
    }
    ToolsStatus { ytdlp: y.is_file(), ytdlp_version: ver, ffmpeg: ffmpeg_path().is_file(), dir: bin_dir().display().to_string() }
}

/// letöltés egy fájlba, haladásjelzéssel ("tool" esemény)
async fn fetch_to(m: &Mgr, url: &str, dst: &std::path::Path, label: &str, run: Option<&Run>) -> Result<(), String> {
    use futures_util::StreamExt;
    use tokio::io::AsyncWriteExt;
    let _ = std::fs::create_dir_all(bin_dir());
    let tmp = dst.with_extension("download");
    let resp = m.client.get(url).send().await.map_err(|e| net_err(&e))?;
    if !resp.status().is_success() {
        return Err(format!("{label} letöltése sikertelen: HTTP {}", resp.status().as_u16()));
    }
    let total = resp.content_length().unwrap_or(0);
    let mut f = tokio::fs::File::create(&tmp).await.map_err(|e| e.to_string())?;
    let mut got = 0u64;
    let mut last = std::time::Instant::now();
    let mut s = resp.bytes_stream();
    while let Some(ch) = s.next().await {
        let ch = ch.map_err(|e| net_err(&e))?;
        f.write_all(&ch).await.map_err(|e| e.to_string())?;
        got += ch.len() as u64;
        if last.elapsed().as_millis() > 250 {
            last = std::time::Instant::now();
            m.ev("tool:progress", serde_json::json!({ "label": label, "done": got, "total": total }));
            if let Some(r) = run {
                r.set_phase(Some(&format!("{label} letöltése… {}%", if total > 0 { got * 100 / total } else { 0 })));
            }
        }
    }
    f.flush().await.map_err(|e| e.to_string())?;
    drop(f);
    let _ = std::fs::remove_file(dst);
    std::fs::rename(&tmp, dst).map_err(|e| e.to_string())?;
    m.ev("tool:progress", serde_json::json!({ "label": label, "done": total, "total": total, "finished": true }));
    Ok(())
}

static TOOL_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub async fn ensure_ytdlp(m: &Mgr, run: Option<&Run>) -> Result<PathBuf, String> {
    let _g = TOOL_LOCK.lock().await;
    let p = ytdlp_path();
    if !p.is_file() {
        fetch_to(m, YTDLP_URL, &p, "yt-dlp", run).await?;
    }
    Ok(p)
}

pub async fn ensure_ffmpeg(m: &Mgr, run: Option<&Run>) -> Result<PathBuf, String> {
    let _g = TOOL_LOCK.lock().await;
    let p = ffmpeg_path();
    if p.is_file() {
        return Ok(p);
    }
    let zip = bin_dir().join("ffmpeg.zip");
    fetch_to(m, FFMPEG_URL, &zip, "FFmpeg", run).await?;
    if let Some(r) = run {
        r.set_phase(Some("FFmpeg kicsomagolása…"));
    }
    let z2 = zip.clone();
    tokio::task::spawn_blocking(move || -> Result<(), String> {
        let f = std::fs::File::open(&z2).map_err(|e| e.to_string())?;
        let mut a = zip::ZipArchive::new(f).map_err(|e| format!("Hibás FFmpeg csomag: {e}"))?;
        let mut found = 0;
        for i in 0..a.len() {
            let mut e = a.by_index(i).map_err(|e| e.to_string())?;
            let name = e.name().replace('\\', "/");
            let base = name.rsplit('/').next().unwrap_or("").to_string();
            if name.contains("/bin/") && (base == "ffmpeg.exe" || base == "ffprobe.exe") {
                let dst = bin_dir().join(&base);
                let tmp = dst.with_extension("tmp");
                let mut out = std::fs::File::create(&tmp).map_err(|e| e.to_string())?;
                std::io::copy(&mut e, &mut out).map_err(|e| e.to_string())?;
                drop(out);
                let _ = std::fs::remove_file(&dst);
                std::fs::rename(&tmp, &dst).map_err(|e| e.to_string())?;
                found += 1;
            }
        }
        if found == 0 {
            return Err("Az FFmpeg csomagban nem található ffmpeg.exe".into());
        }
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())??;
    let _ = std::fs::remove_file(&zip);
    Ok(p)
}

pub async fn update_ytdlp(m: &Mgr) -> Result<String, String> {
    let p = ensure_ytdlp(m, None).await?;
    let o = cmd(&p).arg("-U").output().await.map_err(|e| e.to_string())?;
    let out = String::from_utf8_lossy(&o.stdout).to_string() + &String::from_utf8_lossy(&o.stderr);
    Ok(out.lines().filter(|l| !l.trim().is_empty()).last().unwrap_or("").to_string())
}

#[derive(Serialize)]
pub struct Quality {
    pub id: String,
    pub label: String,
    pub size: Option<u64>,
}

#[derive(Serialize)]
pub struct VideoInfo {
    pub title: String,
    pub uploader: Option<String>,
    pub duration: Option<f64>,
    pub thumbnail: Option<String>,
    pub extractor: Option<String>,
    pub qualities: Vec<Quality>,
    pub playlist_count: Option<u64>,
    pub has_ffmpeg: bool,
}

pub async fn info(m: &Mgr, url: &str, playlist: bool) -> Result<VideoInfo, String> {
    let y = ensure_ytdlp(m, None).await?;
    let mut c = cmd(&y);
    c.args(["-J", "--no-warnings", "--encoding", "utf-8"]);
    if playlist {
        c.arg("--flat-playlist");
    } else {
        c.arg("--no-playlist");
    }
    c.arg("--").arg(url);
    let o = tokio::time::timeout(std::time::Duration::from_secs(90), c.output()).await.map_err(|_| "Időtúllépés az adatok lekérésekor".to_string())?.map_err(|e| e.to_string())?;
    if !o.status.success() {
        let err = String::from_utf8_lossy(&o.stderr);
        let line = err.lines().filter(|l| l.contains("ERROR")).last().unwrap_or(err.lines().last().unwrap_or("ismeretlen hiba"));
        return Err(clean_err(line));
    }
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).map_err(|e| format!("Értelmezhetetlen válasz: {e}"))?;
    let title = v["title"].as_str().unwrap_or("Videó").to_string();
    let mut qualities = vec![];
    let has_ffmpeg = ffmpeg_path().is_file();
    let playlist_count = if v["_type"].as_str() == Some("playlist") { v["entries"].as_array().map(|a| a.len() as u64).or(v["playlist_count"].as_u64()) } else { None };
    if let Some(fmts) = v["formats"].as_array() {
        let audio_size = fmts
            .iter()
            .filter(|f| f["vcodec"].as_str() == Some("none") && f["acodec"].as_str().map(|a| a != "none").unwrap_or(false))
            .filter_map(|f| f["filesize"].as_u64().or(f["filesize_approx"].as_u64()))
            .max();
        let mut heights: Vec<u64> = fmts.iter().filter(|f| f["vcodec"].as_str().map(|c| c != "none").unwrap_or(false)).filter_map(|f| f["height"].as_u64()).filter(|&h| h >= 144).collect();
        heights.sort_unstable();
        heights.dedup();
        heights.reverse();
        for h in heights {
            let vs = fmts
                .iter()
                .filter(|f| f["height"].as_u64() == Some(h) && f["vcodec"].as_str().map(|c| c != "none").unwrap_or(false))
                .filter_map(|f| f["filesize"].as_u64().or(f["filesize_approx"].as_u64()))
                .max();
            let label = match h {
                4320 => "8K (4320p)".to_string(),
                2160 => "4K (2160p)".to_string(),
                1440 => "2K (1440p)".to_string(),
                _ => format!("{h}p"),
            };
            qualities.push(Quality { id: h.to_string(), label, size: vs.map(|s| s + audio_size.unwrap_or(0)) });
        }
        if qualities.is_empty() {
            qualities.push(Quality { id: "best".into(), label: "Legjobb".into(), size: None });
        }
        qualities.push(Quality { id: "mp3".into(), label: "Csak hang (MP3)".into(), size: audio_size });
        qualities.push(Quality { id: "m4a".into(), label: "Csak hang (M4A)".into(), size: audio_size });
        qualities.push(Quality { id: "wav".into(), label: "Csak hang (WAV)".into(), size: None });
    } else {
        qualities.push(Quality { id: "best".into(), label: "Legjobb".into(), size: None });
        qualities.push(Quality { id: "mp3".into(), label: "Csak hang (MP3)".into(), size: None });
        qualities.push(Quality { id: "wav".into(), label: "Csak hang (WAV)".into(), size: None });
    }
    Ok(VideoInfo {
        title,
        uploader: v["uploader"].as_str().or(v["channel"].as_str()).map(String::from),
        duration: v["duration"].as_f64(),
        thumbnail: v["thumbnail"].as_str().map(String::from).or_else(|| v["thumbnails"].as_array().and_then(|a| a.last()).and_then(|t| t["url"].as_str()).map(String::from)),
        extractor: v["extractor_key"].as_str().map(String::from),
        qualities,
        playlist_count,
        has_ffmpeg,
    })
}

fn clean_err(s: &str) -> String {
    let s = s.trim().trim_start_matches("ERROR:").trim();
    if s.contains("Unsupported URL") {
        return "Ezt az oldalt a videóletöltő nem támogatja".into();
    }
    if s.contains("Private video") {
        return "Privát videó".into();
    }
    if s.contains("Sign in to confirm") {
        return "A YouTube bejelentkezést kér (korhatáros vagy bot-ellenőrzés). Próbáld újra később.".into();
    }
    if s.contains("Video unavailable") {
        return "A videó nem elérhető".into();
    }
    s.chars().take(300).collect()
}

/// yt-dlp sablon-literál: a % és a : jeleket védeni kell
fn tpl_lit(s: &str) -> String {
    s.replace('%', "%%").replace(':', "\\:")
}

pub async fn run_video(m: Arc<Mgr>, id: u64, run: Arc<Run>) -> Result<(), String> {
    let it = m.item(id).ok_or("eltűnt elem")?;
    let opts = it.video.clone().unwrap_or_default();
    run.set_phase(Some("Előkészítés…"));
    let y = ensure_ytdlp(&m, Some(&run)).await?;
    // FFmpeg kell az összefűzéshez (1080p felett a YouTube külön adja a képet és a hangot), az MP3-hoz és a WAV-hoz
    let ff = match ensure_ffmpeg(&m, Some(&run)).await {
        Ok(p) => Some(p),
        Err(e) => {
            log::warn!("FFmpeg nem elérhető: {e}");
            None
        }
    };
    if run.cancelled() {
        return Ok(());
    }
    let q = if opts.quality.is_empty() { "1080".to_string() } else { opts.quality.clone() };
    if q == "wav" && ff.is_none() {
        return Err("A WAV-hoz FFmpeg kell, de nem sikerült letölteni".into());
    }
    let _ = std::fs::create_dir_all(&it.dir);
    // Spotify szám: a YouTube-on keressük meg (a Spotify saját, másolásvédett hangját nem töltjük le)
    let attempts: Vec<(String, Option<String>)> = match &opts.search {
        Some(sq) => {
            let dur = opts.meta.as_ref().and_then(|m| m.duration_ms).map(|d| d / 1000);
            let mut v = vec![];
            if let Some(d) = dur {
                // 5 találatból az első, aminek a hossza ±15 mp-en belül egyezik
                v.push((format!("ytsearch5:{sq}"), Some(format!("duration > {} & duration < {}", d.saturating_sub(15), d + 15))));
            }
            v.push((format!("ytsearch1:{sq}"), None));
            v
        }
        None => vec![(it.url.clone(), None)],
    };
    let mut files: Vec<String> = vec![];
    let mut last_err = None;
    for (target, filter) in attempts {
        match run_ytdlp(&m, id, &run, &y, ff.as_deref(), &it, &opts, &q, &target, filter.as_deref()).await {
            Ok(f) if run.cancelled() => {
                let _ = f;
                return Ok(());
            }
            Ok(f) if !f.is_empty() => {
                files = f;
                break;
            }
            Ok(_) => last_err = Some("Nem található megfelelő hang a YouTube-on".to_string()),
            Err(e) => {
                if run.cancelled() {
                    return Ok(());
                }
                last_err = Some(e);
            }
        }
    }
    if run.cancelled() {
        return Ok(());
    }
    if files.is_empty() {
        if opts.search.is_some() || last_err.is_some() {
            return Err(last_err.unwrap_or_else(|| "A letöltés nem hozott létre fájlt".into()));
        }
    }
    // borító beágyazása (Spotify borító MP3/M4A-ba)
    if let (Some(meta), Some(ff), Some(f)) = (&opts.meta, &ff, files.last()) {
        if let Some(cover) = &meta.cover {
            if f.ends_with(".mp3") || f.ends_with(".m4a") {
                run.set_phase(Some("Borító beágyazása…"));
                if let Err(e) = embed_cover(&m, ff, f, cover).await {
                    log::warn!("borító: {e}");
                }
            }
        }
    }
    // végleges méret és út
    let total: u64 = files.iter().filter_map(|f| std::fs::metadata(f).ok()).map(|m| m.len()).sum();
    let path = if opts.playlist { files.first().and_then(|f| std::path::Path::new(f).parent().map(|p| p.display().to_string())) } else { files.last().cloned() };
    let single = !opts.playlist;
    let fname = files.last().and_then(|f| std::path::Path::new(f).file_name().map(|n| n.to_string_lossy().to_string()));
    m.with_item(id, move |x| {
        x.path = path;
        if total > 0 {
            x.total = Some(total);
            x.done = total;
        }
        if single {
            if let Some(n) = fname {
                x.name = n;
            }
        }
    });
    run.v_total.store(total, Ordering::Relaxed);
    run.v_done.store(total, Ordering::Relaxed);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn run_ytdlp(
    m: &Arc<Mgr>, id: u64, run: &Arc<Run>, y: &std::path::Path, ff: Option<&std::path::Path>, it: &crate::engine::Item, opts: &crate::engine::VideoOpts, q: &str, target: &str,
    filter: Option<&str>,
) -> Result<Vec<String>, String> {
    let mut c = cmd(y);
    c.args(["--newline", "--no-colors", "--encoding", "utf-8", "--no-mtime", "--windows-filenames", "-N", "4", "--retries", "10", "--fragment-retries", "10"]);
    c.args(["--progress-template", "download:GDP %(progress.downloaded_bytes)s|%(progress.total_bytes)s|%(progress.total_bytes_estimate)s|%(progress.speed)s|%(info.playlist_index)s|%(info.n_entries)s"]);
    c.args(["--print", "before_dl:GDT %(title)s"]);
    c.args(["--print", "after_move:GDF %(filepath)s"]);
    c.arg("-P").arg(&it.dir);
    if let Some(meta) = &opts.meta {
        // Spotify: "Előadó - Cím" fájlnév és a Spotify adatai a címkékben
        let base = crate::engine::sanitize(&format!("{} - {}", meta.artist, meta.title));
        c.arg("-o").arg(format!("{}.%(ext)s", base.replace('%', "%%")));
        c.arg("--parse-metadata").arg(format!("{}:(?P<meta_title>.+)", tpl_lit(&meta.title)));
        c.arg("--parse-metadata").arg(format!("{}:(?P<meta_artist>.+)", tpl_lit(&meta.artist)));
        if let Some(al) = meta.album.as_deref().filter(|a| !a.is_empty()) {
            c.arg("--parse-metadata").arg(format!("{}:(?P<meta_album>.+)", tpl_lit(al)));
        }
        c.arg("--embed-metadata");
    } else if opts.playlist {
        c.args(["--yes-playlist", "-o", "%(playlist_title,playlist|Lejátszási lista).120B/%(playlist_index)03d - %(title).150B.%(ext)s"]);
    } else {
        c.args(["--no-playlist", "-o", "%(title).150B [%(id)s].%(ext)s"]);
    }
    if let Some(f) = filter {
        c.arg("--match-filter").arg(f).args(["--max-downloads", "1"]);
    }
    if let Some(ff) = ff {
        c.arg("--ffmpeg-location").arg(ff.parent().unwrap_or(&bin_dir()));
    }
    let audio_meta = opts.meta.is_none();
    match q {
        "wav" => {
            // a legjobb hangsáv veszteségmentesen WAV-ba (PCM); jobb a forrásnál nem lehet
            c.args(["-f", "ba/b", "-x", "--audio-format", "wav"]);
        }
        "mp3" if ff.is_some() => {
            c.args(["-f", "ba/b", "-x", "--audio-format", "mp3", "--audio-quality", "0"]);
            if audio_meta {
                c.arg("--embed-metadata");
            }
        }
        "mp3" | "m4a" => {
            c.args(["-f", "ba[ext=m4a]/ba/b"]);
            if ff.is_some() {
                c.args(["-x", "--audio-format", "m4a"]);
                if audio_meta {
                    c.arg("--embed-metadata");
                }
            }
        }
        "best" => {
            if ff.is_some() {
                c.args(["-f", "bv*+ba/b", "--merge-output-format", "mp4/mkv"]);
            } else {
                c.args(["-f", "b"]);
            }
        }
        h => {
            let h: u32 = h.parse().unwrap_or(1080);
            if ff.is_some() {
                // MP4-kompatibilis (H.264/AAC) előnyben, ha nincs, bármi
                c.arg("-f").arg(format!("bv*[height<={h}][ext=mp4]+ba[ext=m4a]/bv*[height<={h}]+ba/b[height<={h}]/b"));
                c.args(["--merge-output-format", "mp4/mkv"]);
            } else {
                c.arg("-f").arg(format!("b[height<={h}]/b"));
            }
        }
    }
    let lim = m.limiter.rate();
    if lim > 0 {
        c.arg("--limit-rate").arg(format!("{}K", (lim / 1024).max(16)));
    }
    c.arg("--").arg(target);
    c.stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    run.set_phase(Some(if opts.search.is_some() { "Keresés a YouTube-on…" } else { "Kapcsolódás…" }));
    let mut child = c.spawn().map_err(|e| format!("A yt-dlp nem indult el: {e}"))?;
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let errs = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let e2 = errs.clone();
    tokio::spawn(async move {
        let mut r = tokio::io::BufReader::new(stderr).lines();
        while let Ok(Some(l)) = r.next_line().await {
            let mut g = e2.lock().unwrap();
            g.push(l);
            if g.len() > 40 {
                g.remove(0);
            }
        }
    });
    let mut lines = tokio::io::BufReader::new(stdout).lines();
    let mut files: Vec<String> = vec![];
    let mut base_done = 0u64; // a korábban befejezett részfájlok (kép + hang) mérete
    let mut last_total = 0u64;
    let mut last_done = 0u64;
    loop {
        let l = tokio::select! {
            l = lines.next_line() => l,
            _ = tokio::time::sleep(std::time::Duration::from_millis(300)) => {
                if run.cancelled() { let _ = child.kill().await; return Ok(files); }
                continue;
            }
        };
        let Ok(Some(l)) = l else { break };
        if run.cancelled() {
            let _ = child.kill().await;
            return Ok(files);
        }
        if let Some(p) = l.strip_prefix("GDP ") {
            let f: Vec<&str> = p.split('|').collect();
            let num = |i: usize| f.get(i).and_then(|s| s.trim().parse::<f64>().ok());
            let done = num(0).unwrap_or(0.0) as u64;
            let total = num(1).or(num(2)).unwrap_or(0.0) as u64;
            // új részfájl kezdődött (pl. a kép után a hang)
            if done + 1024 < last_done && last_total > 0 {
                base_done += last_total;
            }
            last_done = done;
            last_total = total;
            run.v_done.store(base_done + done, Ordering::Relaxed);
            if total > 0 {
                run.v_total.store(base_done + total, Ordering::Relaxed);
            }
            run.v_speed.store(num(3).unwrap_or(0.0) as u64, Ordering::Relaxed);
            let idx = f.get(4).and_then(|s| s.trim().parse::<u64>().ok());
            let n = f.get(5).and_then(|s| s.trim().parse::<u64>().ok());
            match (idx, n) {
                (Some(i), Some(n)) if opts.playlist => run.set_phase(Some(&format!("{i} / {n}. videó"))),
                _ => run.set_phase(None),
            }
        } else if let Some(t) = l.strip_prefix("GDT ") {
            if !opts.playlist && opts.meta.is_none() {
                let t = t.trim().to_string();
                m.ev("dl:title", serde_json::json!({ "id": id, "title": t }));
                rename_item(m, id, &t);
            }
            base_done = 0;
            last_done = 0;
            last_total = 0;
        } else if let Some(fp) = l.strip_prefix("GDF ") {
            files.push(fp.trim().to_string());
        } else if l.starts_with("[Merger]") || l.starts_with("[ExtractAudio]") || l.starts_with("[VideoConvertor]") || l.starts_with("[FixupM3u8]") || l.starts_with("[Metadata]") {
            run.set_phase(Some("Feldolgozás (FFmpeg)…"));
            run.v_speed.store(0, Ordering::Relaxed);
        } else if l.contains("has already been downloaded") {
            run.set_phase(Some("Már le van töltve"));
        }
    }
    let st = child.wait().await.map_err(|e| e.to_string())?;
    if run.cancelled() {
        return Ok(files);
    }
    // 101 = elérte a --max-downloads határt (ez nálunk siker)
    if !st.success() && st.code() != Some(101) {
        let g = errs.lock().unwrap();
        let line = g.iter().filter(|l| l.contains("ERROR")).last().or(g.last()).cloned().unwrap_or_else(|| format!("yt-dlp kilépési kód: {:?}", st.code()));
        return Err(clean_err(&line));
    }
    Ok(files)
}

/// Spotify borító beágyazása FFmpeg-gel (másolás, újrakódolás nélkül)
async fn embed_cover(m: &Mgr, ff: &std::path::Path, file: &str, cover_url: &str) -> Result<(), String> {
    let bytes = m.client.get(cover_url).send().await.map_err(|e| net_err(&e))?.bytes().await.map_err(|e| net_err(&e))?;
    let p = std::path::Path::new(file);
    let jpg = p.with_extension("cover.jpg");
    let ext = p.extension().map(|e| e.to_string_lossy().to_string()).unwrap_or_default();
    let tmp = p.with_extension(format!("tmp.{ext}"));
    std::fs::write(&jpg, &bytes).map_err(|e| e.to_string())?;
    let mut c = cmd(ff);
    c.args(["-y", "-loglevel", "error", "-i"]).arg(p).arg("-i").arg(&jpg);
    c.args(["-map", "0:a", "-map", "1:v", "-c", "copy", "-disposition:v:0", "attached_pic", "-metadata:s:v", "title=Album cover", "-metadata:s:v", "comment=Cover (front)"]);
    if ext == "mp3" {
        c.args(["-id3v2_version", "3"]);
    }
    c.arg(&tmp);
    let o = c.output().await.map_err(|e| e.to_string());
    let _ = std::fs::remove_file(&jpg);
    let o = o?;
    if !o.status.success() {
        let _ = std::fs::remove_file(&tmp);
        return Err(String::from_utf8_lossy(&o.stderr).trim().to_string());
    }
    std::fs::rename(&tmp, p).map_err(|e| e.to_string())
}

/* ---------- Spotify (csak az adatok: cím, előadó, borító; a hang a YouTube-ról jön) ---------- */
#[derive(Serialize, Clone)]
pub struct SpotifyTrack {
    pub title: String,
    pub artist: String,
    pub duration_ms: Option<u64>,
}
#[derive(Serialize)]
pub struct SpotifyInfo {
    pub kind: String,
    pub title: String,
    pub subtitle: String,
    pub cover: Option<String>,
    pub tracks: Vec<SpotifyTrack>,
    pub has_ffmpeg: bool,
}

pub fn spotify_ref(url: &str) -> Option<(String, String)> {
    let u = url.split(['?', '#']).next()?;
    let rest = u.split("open.spotify.com/").nth(1)?;
    let parts: Vec<&str> = rest.split('/').filter(|p| !p.is_empty()).collect();
    let k = parts.iter().position(|p| matches!(*p, "track" | "album" | "playlist"))?;
    let id = parts.get(k + 1)?;
    if id.chars().all(|c| c.is_ascii_alphanumeric()) {
        Some((parts[k].to_string(), id.to_string()))
    } else {
        None
    }
}

pub fn parse_spotify_embed(html: &str) -> Result<(String, String, String, Option<String>, Vec<SpotifyTrack>), String> {
    let start = html.find("id=\"__NEXT_DATA__\"").ok_or("A Spotify oldal szerkezete megváltozott")?;
    let s = &html[start..];
    let a = s.find('>').ok_or("hibás oldal")? + 1;
    let b = s[a..].find("</script>").ok_or("hibás oldal")? + a;
    let v: serde_json::Value = serde_json::from_str(&s[a..b]).map_err(|e| format!("Spotify adat: {e}"))?;
    let e = &v["props"]["pageProps"]["state"]["data"]["entity"];
    if e.is_null() {
        return Err("A Spotify nem adott adatot (privát vagy nem létező lista?)".into());
    }
    let kind = e["type"].as_str().unwrap_or("").to_string();
    let title = e["name"].as_str().or(e["title"].as_str()).unwrap_or("Spotify").to_string();
    let artists_of = |x: &serde_json::Value| -> String {
        x["artists"].as_array().map(|a| a.iter().filter_map(|y| y["name"].as_str()).collect::<Vec<_>>().join(", ")).filter(|s| !s.is_empty()).or_else(|| x["subtitle"].as_str().map(String::from)).unwrap_or_default()
    };
    let subtitle = artists_of(e);
    let cover = e["visualIdentity"]["image"].as_array().and_then(|a| a.iter().max_by_key(|i| i["maxWidth"].as_u64().unwrap_or(0))).and_then(|i| i["url"].as_str()).map(String::from);
    let tracks = if kind == "track" {
        vec![SpotifyTrack { title: title.clone(), artist: subtitle.clone(), duration_ms: e["duration"].as_u64() }]
    } else {
        e["trackList"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter(|t| t["entityType"].as_str().map(|x| x == "track").unwrap_or(true))
                    .filter_map(|t| Some(SpotifyTrack { title: t["title"].as_str()?.to_string(), artist: artists_of(t), duration_ms: t["duration"].as_u64() }))
                    .collect()
            })
            .unwrap_or_default()
    };
    if tracks.is_empty() {
        return Err("Nem találtam számokat ezen a Spotify linken".into());
    }
    Ok((kind, title, subtitle, cover, tracks))
}

pub async fn spotify_info(m: &Mgr, url: &str) -> Result<SpotifyInfo, String> {
    let (kind, id) = spotify_ref(url).ok_or("Ez nem Spotify szám, album vagy lejátszási lista link")?;
    let resp = m.client.get(format!("https://open.spotify.com/embed/{kind}/{id}")).header("Accept-Language", "hu-HU,hu;q=0.9,en;q=0.8").send().await.map_err(|e| net_err(&e))?;
    if !resp.status().is_success() {
        return Err(format!("A Spotify hibát adott: HTTP {}", resp.status().as_u16()));
    }
    let html = resp.text().await.map_err(|e| net_err(&e))?;
    let (kind, title, subtitle, cover, tracks) = parse_spotify_embed(&html)?;
    Ok(SpotifyInfo { kind, title, subtitle, cover, tracks, has_ffmpeg: ffmpeg_path().is_file() })
}

fn rename_item(m: &Mgr, id: u64, title: &str) {
    let t = crate::engine::sanitize(title);
    m.with_item(id, move |x| x.name = t);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn spotify() {
        assert_eq!(spotify_ref("https://open.spotify.com/intl-hu/track/2iblMMIgSznA464mNov7A8?si=x"), Some(("track".into(), "2iblMMIgSznA464mNov7A8".into())));
        assert_eq!(spotify_ref("https://open.spotify.com/playlist/37i9dQZF1DXcBWIGoYBM5M"), Some(("playlist".into(), "37i9dQZF1DXcBWIGoYBM5M".into())));
        let album = r#"<html><script id="__NEXT_DATA__" type="application/json">{"props":{"pageProps":{"state":{"data":{"entity":{"type":"album","name":"Global Warming","subtitle":"Pitbull","visualIdentity":{"image":[{"url":"https://i/300","maxWidth":300},{"url":"https://i/640","maxWidth":640}]},"trackList":[{"title":"Don't Stop the Party (feat. TJR)","subtitle":"Pitbull, TJR","duration":206120,"entityType":"track"}]}}}}}}</script></html>"#;
        let (k, t, sub, cover, tr) = parse_spotify_embed(album).unwrap();
        assert_eq!((k.as_str(), t.as_str(), sub.as_str(), cover.as_deref()), ("album", "Global Warming", "Pitbull", Some("https://i/640")));
        assert_eq!(tr[0].artist, "Pitbull, TJR");
        let track = r#"<script id="__NEXT_DATA__" type="application/json">{"props":{"pageProps":{"state":{"data":{"entity":{"type":"track","name":"X","artists":[{"name":"A"},{"name":"B"}],"duration":1000}}}}}}</script>"#;
        let (_, _, sub, _, tr) = parse_spotify_embed(track).unwrap();
        assert_eq!(sub, "A, B");
        assert_eq!(tr[0].duration_ms, Some(1000));
        assert_eq!(tpl_lit("a:b%"), "a\\:b%%");
    }
}
