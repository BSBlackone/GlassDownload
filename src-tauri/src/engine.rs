// GlassDownload – letöltő motor
// Többszálú (több kapcsolatos) HTTP letöltés dinamikus szelet-felosztással, szünet/folytatás,
// globális sebességkorlát, várólista, ütemezés. A videós letöltéseket a video.rs (yt-dlp) végzi.
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
pub type EmitFn = Box<dyn Fn(&str, serde_json::Value) + Send + Sync>;

pub const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0 Safari/537.36";
const MIN_SPLIT: u64 = 2 * 1024 * 1024; // ennél kisebb maradékot már nem darabolunk tovább
const FLUSH_BYTES: usize = 256 * 1024;

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Queued,
    Scheduled,
    Downloading,
    Paused,
    Done,
    Error,
}

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Http,
    Video,
}

#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct Seg {
    pub start: u64,
    pub end: u64, // zárt intervallum vége
    pub pos: u64, // következő írandó bájt
}

#[derive(Clone, Serialize, Deserialize, Debug, Default)]
pub struct VideoOpts {
    #[serde(default)]
    pub quality: String, // "best", "2160", "1080", …, "mp3", "m4a"
    #[serde(default)]
    pub playlist: bool,
    #[serde(default)]
    pub thumb: Option<String>,
    #[serde(default)]
    pub search: Option<String>, // Spotify: YouTube keresőkifejezés
    #[serde(default)]
    pub meta: Option<TrackMeta>,
}

#[derive(Clone, Serialize, Deserialize, Debug, Default)]
pub struct TrackMeta {
    pub title: String,
    pub artist: String,
    #[serde(default)]
    pub album: Option<String>,
    #[serde(default)]
    pub cover: Option<String>,
    #[serde(default)]
    pub duration_ms: Option<u64>,
}

#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct Item {
    pub id: u64,
    pub url: String,
    pub kind: Kind,
    pub name: String,
    pub dir: String,
    #[serde(default)]
    pub total: Option<u64>,
    #[serde(default)]
    pub done: u64,
    pub status: Status,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub segs: Vec<Seg>,
    #[serde(default)]
    pub conns: u32,
    #[serde(default)]
    pub resumable: bool,
    #[serde(default)]
    pub created: i64,
    #[serde(default)]
    pub finished: Option<i64>,
    #[serde(default)]
    pub schedule_at: Option<i64>,
    #[serde(default)]
    pub video: Option<VideoOpts>,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub force: bool, // kézzel indítva: az ütemezési idősáv nem állítja meg
    // futás közbeni adatok (a felületnek)
    #[serde(default)]
    pub speed: f64,
    #[serde(default)]
    pub eta: Option<u64>,
    #[serde(default)]
    pub active: u32,
    #[serde(default)]
    pub phase: Option<String>,
}

#[derive(Clone, Serialize, Deserialize, Debug)]
#[serde(default)]
pub struct Settings {
    pub dir: String,
    pub conns: u32,
    pub max_active: u32,
    pub speed_limit: u64, // KB/s, 0 = korlátlan
    pub sched_enabled: bool,
    pub sched_from: String,
    pub sched_to: String,
    pub video_quality: String,
    pub done_action: String, // none | sleep | shutdown
    pub sort_folders: bool,  // típus szerinti almappák
}
impl Default for Settings {
    fn default() -> Self {
        let dir = std::env::var("USERPROFILE")
            .map(|h| PathBuf::from(h).join("Downloads"))
            .unwrap_or_else(|_| std::env::temp_dir())
            .display()
            .to_string();
        Settings {
            dir,
            conns: 8,
            max_active: 3,
            speed_limit: 0,
            sched_enabled: false,
            sched_from: "01:00".into(),
            sched_to: "07:00".into(),
            video_quality: "1080".into(),
            done_action: "none".into(),
            sort_folders: false,
        }
    }
}

#[derive(Serialize, Deserialize, Default)]
struct Saved {
    items: Vec<Item>,
    settings: Settings,
    next_id: u64,
}

/* ---------- sebességkorlát (token-vödör, minden letöltésre közös) ---------- */
pub struct Limiter {
    rate: AtomicU64, // bájt/s, 0 = korlátlan
    st: Mutex<(Instant, f64)>,
}
impl Limiter {
    fn new() -> Self {
        Limiter { rate: AtomicU64::new(0), st: Mutex::new((Instant::now(), 0.0)) }
    }
    pub fn set(&self, bps: u64) {
        self.rate.store(bps, Ordering::Relaxed);
    }
    pub fn rate(&self) -> u64 {
        self.rate.load(Ordering::Relaxed)
    }
    pub async fn take(&self, n: usize) {
        loop {
            let rate = self.rate.load(Ordering::Relaxed) as f64;
            if rate <= 0.0 {
                return;
            }
            let wait = {
                let mut g = self.st.lock().unwrap();
                let now = Instant::now();
                let el = now.duration_since(g.0).as_secs_f64();
                g.0 = now;
                // legfeljebb fél másodpercnyi "tartalék"
                g.1 = (g.1 + el * rate).min(rate * 0.5).max(-rate);
                if g.1 >= n as f64 {
                    g.1 -= n as f64;
                    return;
                }
                let need = n as f64 - g.1;
                g.1 -= n as f64; // előre lefoglaljuk, így a várakozók sorban jönnek
                need / rate
            };
            tokio::time::sleep(Duration::from_secs_f64(wait.min(2.0))).await;
            return;
        }
    }
}

/* ---------- futó letöltés ---------- */
pub struct SegLive {
    pub start: u64,
    pub end: AtomicU64,
    pub pos: AtomicU64,     // fájlba írt
    pub pending: AtomicU64, // pufferben
}
impl SegLive {
    fn new(start: u64, end: u64, pos: u64) -> Arc<Self> {
        Arc::new(SegLive { start, end: AtomicU64::new(end), pos: AtomicU64::new(pos), pending: AtomicU64::new(0) })
    }
    fn cur(&self) -> u64 {
        self.pos.load(Ordering::Relaxed) + self.pending.load(Ordering::Relaxed)
    }
}

pub struct Run {
    pub cancel: AtomicBool,
    pub segs: Mutex<Vec<Arc<SegLive>>>,
    pub active: AtomicU64,
    // videó (yt-dlp) állapota
    pub v_done: AtomicU64,
    pub v_total: AtomicU64,
    pub v_speed: AtomicU64,
    pub phase: Mutex<Option<String>>,
    last: Mutex<(Instant, u64, f64)>,
}
impl Run {
    fn new() -> Arc<Self> {
        Arc::new(Run {
            cancel: AtomicBool::new(false),
            segs: Mutex::new(Vec::new()),
            active: AtomicU64::new(0),
            v_done: AtomicU64::new(0),
            v_total: AtomicU64::new(0),
            v_speed: AtomicU64::new(0),
            phase: Mutex::new(None),
            last: Mutex::new((Instant::now(), 0, 0.0)),
        })
    }
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
    pub fn set_phase(&self, p: Option<&str>) {
        *self.phase.lock().unwrap() = p.map(|s| s.to_string());
    }
}

pub struct Mgr {
    emit_fn: EmitFn,
    pub rt: tokio::runtime::Handle,
    st: Mutex<Saved>,
    runs: Mutex<HashMap<u64, Arc<Run>>>,
    pub limiter: Limiter,
    pub client: reqwest::Client,
    pub data_dir: PathBuf,
    dirty: AtomicBool,
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

pub fn data_dir() -> PathBuf {
    std::env::var("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(|_| std::env::temp_dir()).join("GlassDownload")
}

#[derive(Serialize, Clone)]
pub struct Snapshot {
    pub items: Vec<Item>,
    pub speed: f64,
    pub active: usize,
    pub limit: u64,
    pub in_window: bool,
}

#[derive(Deserialize)]
pub struct AddReq {
    pub url: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub dir: Option<String>,
    #[serde(default)]
    pub conns: Option<u32>,
    #[serde(default)]
    pub schedule_at: Option<i64>,
    #[serde(default)]
    pub paused: bool,
    #[serde(default)]
    pub video: Option<VideoOpts>,
    #[serde(default)]
    pub size: Option<u64>,
}

impl Mgr {
    pub fn new(emit_fn: EmitFn, rt: tokio::runtime::Handle) -> Arc<Self> {
        let data_dir = data_dir();
        let _ = std::fs::create_dir_all(&data_dir);
        let mut saved: Saved = std::fs::read(data_dir.join("downloads.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        if saved.settings.conns == 0 {
            saved.settings = Settings::default();
        }
        // ami leálláskor futott, az a várólistára kerül (automatikusan folytatódik)
        for it in saved.items.iter_mut() {
            if it.status == Status::Downloading {
                it.status = Status::Queued;
            }
            it.speed = 0.0;
            it.eta = None;
            it.active = 0;
            it.phase = None;
        }
        if saved.next_id == 0 {
            saved.next_id = saved.items.iter().map(|i| i.id).max().unwrap_or(0) + 1;
        }
        let client = reqwest::Client::builder()
            .user_agent(UA)
            .connect_timeout(Duration::from_secs(20))
            .redirect(reqwest::redirect::Policy::limited(15))
            .tcp_nodelay(true)
            .build()
            .expect("http kliens");
        let limiter = Limiter::new();
        limiter.set(saved.settings.speed_limit * 1024);
        let m = Arc::new(Mgr { emit_fn, rt: rt.clone(), st: Mutex::new(saved), runs: Mutex::new(HashMap::new()), limiter, client, data_dir, dirty: AtomicBool::new(false) });
        let m2 = m.clone();
        rt.spawn(async move { m2.ticker().await });
        m
    }

    fn mark(&self) {
        self.dirty.store(true, Ordering::Relaxed);
    }

    fn save(&self) {
        let json = {
            let st = self.st.lock().unwrap();
            serde_json::to_vec_pretty(&*st).unwrap_or_default()
        };
        let tmp = self.data_dir.join("downloads.json.tmp");
        if std::fs::write(&tmp, json).is_ok() {
            let _ = std::fs::rename(&tmp, self.data_dir.join("downloads.json"));
        }
    }

    pub fn settings(&self) -> Settings {
        self.st.lock().unwrap().settings.clone()
    }

    pub fn set_settings(&self, s: Settings) {
        self.limiter.set(s.speed_limit * 1024);
        self.st.lock().unwrap().settings = s;
        self.save();
        self.emit();
    }

    pub fn item(&self, id: u64) -> Option<Item> {
        self.st.lock().unwrap().items.iter().find(|i| i.id == id).cloned()
    }

    pub fn with_item<R>(&self, id: u64, f: impl FnOnce(&mut Item) -> R) -> Option<R> {
        let mut st = self.st.lock().unwrap();
        let r = st.items.iter_mut().find(|i| i.id == id).map(f);
        drop(st);
        self.mark();
        r
    }

    pub fn snapshot(&self) -> Snapshot {
        let st = self.st.lock().unwrap();
        let speed = st.items.iter().filter(|i| i.status == Status::Downloading).map(|i| i.speed).sum();
        let active = st.items.iter().filter(|i| i.status == Status::Downloading).count();
        Snapshot { items: st.items.clone(), speed, active, limit: self.limiter.rate(), in_window: in_window(&st.settings) }
    }

    pub fn ev(&self, name: &str, v: serde_json::Value) {
        (self.emit_fn)(name, v);
    }

    pub fn emit(&self) {
        self.ev("dl:snapshot", serde_json::to_value(self.snapshot()).unwrap_or_default());
    }

    pub fn add(self: &Arc<Self>, req: AddReq) -> Result<Item, String> {
        let url = req.url.trim().to_string();
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            return Err("Csak http:// vagy https:// cím adható meg".into());
        }
        let kind = if req.video.is_some() { Kind::Video } else { Kind::Http };
        let it = {
            let mut st = self.st.lock().unwrap();
            let id = st.next_id;
            st.next_id += 1;
            let mut name = req.name.clone().map(|n| sanitize(&n)).filter(|n| !n.is_empty()).unwrap_or_else(|| name_from_url(&url));
            let mut dir = req.dir.clone().filter(|d| !d.trim().is_empty()).unwrap_or_else(|| st.settings.dir.clone());
            if kind == Kind::Http && req.dir.is_none() && st.settings.sort_folders {
                dir = Path::new(&dir).join(category_folder(&name)).display().to_string();
            }
            if kind == Kind::Http {
                name = unique_name(&dir, &name, &st.items);
            }
            let status = if req.paused {
                Status::Paused
            } else if req.schedule_at.map(|t| t > now_ms()).unwrap_or(false) {
                Status::Scheduled
            } else {
                Status::Queued
            };
            let it = Item {
                id,
                url,
                kind,
                name,
                dir,
                total: req.size,
                done: 0,
                status,
                error: None,
                segs: vec![],
                conns: req.conns.unwrap_or(st.settings.conns).clamp(1, 32),
                resumable: false,
                created: now_ms(),
                finished: None,
                schedule_at: req.schedule_at,
                video: req.video,
                path: None,
                force: false,
                speed: 0.0,
                eta: None,
                active: 0,
                phase: None,
            };
            st.items.insert(0, it.clone());
            it
        };
        self.save();
        self.schedule();
        self.emit();
        Ok(it)
    }

    pub fn pause(&self, id: u64) {
        if let Some(r) = self.runs.lock().unwrap().get(&id) {
            r.cancel.store(true, Ordering::Relaxed);
        }
        self.with_item(id, |it| {
            if matches!(it.status, Status::Downloading | Status::Queued | Status::Scheduled) {
                it.status = Status::Paused;
                it.speed = 0.0;
                it.force = false;
            }
        });
        self.save();
        self.emit();
    }

    pub fn resume(self: &Arc<Self>, id: u64) {
        self.with_item(id, |it| {
            if matches!(it.status, Status::Paused | Status::Error | Status::Scheduled | Status::Queued) {
                it.status = Status::Queued;
                it.error = None;
                it.force = true;
                it.schedule_at = None;
            }
        });
        self.save();
        self.schedule();
        self.emit();
    }

    pub fn pause_all(&self) {
        let ids: Vec<u64> = self.st.lock().unwrap().items.iter().filter(|i| matches!(i.status, Status::Downloading | Status::Queued)).map(|i| i.id).collect();
        for id in ids {
            self.pause(id);
        }
    }

    pub fn resume_all(self: &Arc<Self>) {
        let ids: Vec<u64> = self.st.lock().unwrap().items.iter().filter(|i| matches!(i.status, Status::Paused | Status::Error)).map(|i| i.id).collect();
        for id in ids {
            self.with_item(id, |it| {
                it.status = Status::Queued;
                it.error = None;
            });
        }
        self.save();
        self.schedule();
        self.emit();
    }

    pub fn reschedule(self: &Arc<Self>, id: u64, at: Option<i64>) {
        self.with_item(id, |it| {
            if it.status == Status::Done {
                return;
            }
            it.schedule_at = at;
            if matches!(it.status, Status::Queued | Status::Paused | Status::Scheduled | Status::Error) {
                it.status = if at.map(|t| t > now_ms()).unwrap_or(false) { Status::Scheduled } else { Status::Queued };
            }
        });
        self.save();
        self.schedule();
        self.emit();
    }

    pub fn remove(&self, id: u64, delete_file: bool) {
        if let Some(r) = self.runs.lock().unwrap().get(&id) {
            r.cancel.store(true, Ordering::Relaxed);
        }
        let it = {
            let mut st = self.st.lock().unwrap();
            let pos = st.items.iter().position(|i| i.id == id);
            pos.map(|p| st.items.remove(p))
        };
        self.save();
        self.emit();
        if let Some(it) = it {
            // részleges fájl mindig törlődik, a kész fájl csak kérésre
            self.rt.spawn(async move {
                tokio::time::sleep(Duration::from_millis(800)).await;
                if it.kind == Kind::Http {
                    let _ = std::fs::remove_file(part_path(&it));
                }
                if delete_file && it.status == Status::Done {
                    if let Some(p) = &it.path {
                        let _ = std::fs::remove_file(p);
                    }
                }
            });
        }
    }

    pub fn clear_done(&self) {
        self.st.lock().unwrap().items.retain(|i| i.status != Status::Done);
        self.save();
        self.emit();
    }

    /// várólista: annyi letöltést indít, amennyit a beállítás enged
    pub fn schedule(self: &Arc<Self>) {
        let now = now_ms();
        let mut to_start = vec![];
        let mut to_requeue = vec![];
        {
            let mut st = self.st.lock().unwrap();
            let win = in_window(&st.settings);
            let sched = st.settings.sched_enabled;
            let max = st.settings.max_active.max(1) as usize;
            for it in st.items.iter_mut() {
                if it.status == Status::Scheduled && it.schedule_at.map(|t| t <= now).unwrap_or(true) {
                    it.status = Status::Queued;
                    it.force = true; // egyedi időpontra ütemezett: az idősávtól függetlenül indul
                }
            }
            // idősávon kívül a nem kézzel indított letöltések visszakerülnek a sorba
            if sched && !win {
                for it in st.items.iter_mut() {
                    if it.status == Status::Downloading && !it.force {
                        it.status = Status::Queued;
                        to_requeue.push(it.id);
                    }
                }
            }
            let mut running = st.items.iter().filter(|i| i.status == Status::Downloading).count();
            // legrégebbi először
            let mut queued: Vec<usize> = st.items.iter().enumerate().filter(|(_, i)| i.status == Status::Queued).map(|(k, _)| k).collect();
            queued.sort_by_key(|&k| st.items[k].created);
            for k in queued {
                if running >= max {
                    break;
                }
                let it = &mut st.items[k];
                if sched && !win && !it.force {
                    continue;
                }
                it.status = Status::Downloading;
                it.error = None;
                running += 1;
                to_start.push(it.id);
            }
        }
        for id in to_requeue {
            if let Some(r) = self.runs.lock().unwrap().get(&id) {
                r.cancel.store(true, Ordering::Relaxed);
            }
        }
        for id in to_start {
            self.start(id);
        }
    }

    fn start(self: &Arc<Self>, id: u64) {
        let run = Run::new();
        {
            let mut runs = self.runs.lock().unwrap();
            if let Some(old) = runs.get(&id) {
                // a régi futás még le sem állt (pl. gyors szünet→folytatás): megvárjuk
                old.cancel.store(true, Ordering::Relaxed);
            }
            runs.insert(id, run.clone());
        }
        let m = self.clone();
        self.rt.spawn(async move {
            // ha egy előző futás még tart ugyanerre az elemre, adjunk neki időt leállni
            tokio::time::sleep(Duration::from_millis(50)).await;
            let kind = m.item(id).map(|i| i.kind);
            let res = match kind {
                Some(Kind::Http) => m.clone().run_http(id, run.clone()).await,
                Some(Kind::Video) => crate::video::run_video(m.clone(), id, run.clone()).await,
                None => Ok(()),
            };
            m.finish(id, &run, res);
        });
    }

    fn finish(self: &Arc<Self>, id: u64, run: &Arc<Run>, res: Result<(), String>) {
        {
            let mut runs = self.runs.lock().unwrap();
            if runs.get(&id).map(|r| Arc::ptr_eq(r, run)).unwrap_or(false) {
                runs.remove(&id);
            }
        }
        let cancelled = run.cancelled();
        let mut done_name = None;
        let mut err_name = None;
        self.with_item(id, |it| {
            sync_item(it, run);
            it.speed = 0.0;
            it.eta = None;
            it.active = 0;
            it.phase = None;
            if it.status != Status::Downloading {
                return; // közben szüneteltették / visszatették a sorba
            }
            match &res {
                Ok(()) if cancelled => it.status = Status::Paused,
                Ok(()) => {
                    it.status = Status::Done;
                    it.finished = Some(now_ms());
                    it.force = false;
                    if let Some(t) = it.total {
                        it.done = t;
                    } else {
                        it.total = Some(it.done);
                    }
                    done_name = Some(it.name.clone());
                }
                Err(e) => {
                    it.status = Status::Error;
                    it.error = Some(e.clone());
                    err_name = Some((it.name.clone(), e.clone()));
                }
            }
        });
        if let Some(n) = done_name {
            self.ev("dl:done", serde_json::json!({ "id": id, "name": n }));
        }
        if let Some((n, e)) = err_name {
            log::warn!("letöltés hiba ({n}): {e}");
            self.ev("dl:error", serde_json::json!({ "id": id, "name": n, "error": e }));
        }
        self.save();
        self.schedule();
        self.emit();
    }

    async fn ticker(self: Arc<Self>) {
        let mut n: u64 = 0;
        let mut had_active = false;
        let mut finished_any = false;
        loop {
            tokio::time::sleep(Duration::from_millis(500)).await;
            n += 1;
            let runs: Vec<(u64, Arc<Run>)> = self.runs.lock().unwrap().iter().map(|(k, v)| (*k, v.clone())).collect();
            if !runs.is_empty() {
                let mut st = self.st.lock().unwrap();
                for (id, run) in &runs {
                    if let Some(it) = st.items.iter_mut().find(|i| i.id == *id) {
                        if it.status != Status::Downloading {
                            continue;
                        }
                        sync_item(it, run);
                        let mut l = run.last.lock().unwrap();
                        let now = Instant::now();
                        let dt = now.duration_since(l.0).as_secs_f64();
                        if dt > 0.2 {
                            let inst = if it.kind == Kind::Video && run.v_speed.load(Ordering::Relaxed) > 0 {
                                run.v_speed.load(Ordering::Relaxed) as f64
                            } else {
                                (it.done.saturating_sub(l.1)) as f64 / dt
                            };
                            l.2 = if l.2 == 0.0 { inst } else { l.2 * 0.65 + inst * 0.35 };
                            l.0 = now;
                            l.1 = it.done;
                        }
                        it.speed = l.2;
                        it.eta = match it.total {
                            Some(t) if l.2 > 1.0 && t > it.done => Some(((t - it.done) as f64 / l.2) as u64),
                            _ => None,
                        };
                    }
                }
            }
            let snap = self.snapshot();
            if !runs.is_empty() || n % 4 == 0 {
                self.ev("dl:snapshot", serde_json::to_value(&snap).unwrap_or_default());
            }
            if n % 2 == 0 {
                self.schedule();
            }
            if self.dirty.swap(false, Ordering::Relaxed) && (n % 6 == 0 || runs.is_empty()) {
                self.save();
            } else if !runs.is_empty() && n % 6 == 0 {
                self.save();
            }
            // "ha minden kész" művelet
            let active = snap.items.iter().any(|i| matches!(i.status, Status::Downloading | Status::Queued));
            if active {
                had_active = true;
                if snap.items.iter().any(|i| i.status == Status::Done && i.finished.map(|f| now_ms() - f < 5000).unwrap_or(false)) {
                    finished_any = true;
                }
            } else if had_active {
                had_active = false;
                let action = self.settings().done_action;
                let any_done = finished_any || snap.items.iter().any(|i| i.status == Status::Done && i.finished.map(|f| now_ms() - f < 10_000).unwrap_or(false));
                finished_any = false;
                if any_done && action != "none" {
                    self.ev("dl:alldone", serde_json::json!(action));
                    let act = action.clone();
                    self.rt.spawn(async move {
                        tokio::time::sleep(Duration::from_secs(2)).await;
                        crate::power_action(&act);
                    });
                }
            }
        }
    }

    /* ---------- HTTP letöltés ---------- */
    pub async fn probe(&self, url: &str) -> Result<Probe, String> {
        let resp = self
            .client
            .get(url)
            .header(reqwest::header::RANGE, "bytes=0-")
            .header(reqwest::header::ACCEPT_ENCODING, "identity")
            .send()
            .await
            .map_err(|e| net_err(&e))?;
        let status = resp.status();
        if !status.is_success() {
            return Err(format!("A szerver hibát adott: HTTP {}", status.as_u16()));
        }
        let h = resp.headers();
        let ctype = h.get(reqwest::header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
        let mut total = None;
        let mut resumable = false;
        if status.as_u16() == 206 {
            if let Some(cr) = h.get(reqwest::header::CONTENT_RANGE).and_then(|v| v.to_str().ok()) {
                total = cr.rsplit('/').next().and_then(|s| s.trim().parse::<u64>().ok());
                resumable = total.is_some();
            }
        } else {
            total = resp.content_length().filter(|&l| l > 0);
            resumable = h.get(reqwest::header::ACCEPT_RANGES).and_then(|v| v.to_str().ok()).map(|v| v.contains("bytes")).unwrap_or(false) && total.is_some();
        }
        let final_url = resp.url().to_string();
        let mut name = h
            .get(reqwest::header::CONTENT_DISPOSITION)
            .and_then(|v| v.to_str().ok())
            .and_then(disposition_name)
            .unwrap_or_else(|| name_from_url(&final_url));
        if !name.contains('.') {
            if let Some(ext) = ext_from_mime(&ctype) {
                name.push('.');
                name.push_str(ext);
            }
        }
        drop(resp);
        Ok(Probe { name: sanitize(&name), size: total, resumable, final_url, mime: ctype })
    }

    async fn run_http(self: Arc<Self>, id: u64, run: Arc<Run>) -> Result<(), String> {
        let it = self.item(id).ok_or("eltűnt elem")?;
        let _ = std::fs::create_dir_all(&it.dir);
        let fresh = it.segs.is_empty();
        let mut url = it.url.clone();
        let (total, resumable) = if fresh {
            run.set_phase(Some("Kapcsolódás…"));
            let p = self.probe(&it.url).await?;
            url = p.final_url.clone();
            // ha a felhasználó nem adott saját nevet, a szerver által küldött nevet használjuk
            let auto_name = name_from_url(&it.url);
            if it.name == auto_name || it.name.is_empty() || unique_base(&it.name) == auto_name {
                let nm = {
                    let st = self.st.lock().unwrap();
                    unique_name(&it.dir, &p.name, &st.items.iter().filter(|x| x.id != id).cloned().collect::<Vec<_>>())
                };
                self.with_item(id, |x| x.name = nm);
            }
            let total = p.size;
            let resumable = p.resumable;
            let segs = match total {
                Some(t) if resumable && t > 0 => {
                    let n = (it.conns.max(1) as u64).min((t / MIN_SPLIT).max(1));
                    let chunk = t / n;
                    (0..n)
                        .map(|k| {
                            let s = k * chunk;
                            let e = if k == n - 1 { t - 1 } else { (k + 1) * chunk - 1 };
                            Seg { start: s, end: e, pos: s }
                        })
                        .collect()
                }
                _ => vec![Seg { start: 0, end: u64::MAX, pos: 0 }],
            };
            self.with_item(id, |x| {
                x.total = total;
                x.resumable = resumable;
                x.segs = segs;
                x.done = 0;
            });
            (total, resumable)
        } else {
            (it.total, it.resumable)
        };
        run.set_phase(None);
        let it = self.item(id).ok_or("eltűnt elem")?;
        let part = part_path(&it);
        // részfájl előkészítése
        let exists = part.is_file();
        let mut segs = it.segs.clone();
        if !resumable || !exists {
            for s in segs.iter_mut() {
                s.pos = s.start;
            }
        }
        let file = std::fs::OpenOptions::new().create(true).write(true).read(true).open(&part).map_err(|e| format!("A fájl nem hozható létre ({}): {e}", part.display()))?;
        if !resumable {
            let _ = file.set_len(0);
        } else if let Some(t) = total {
            if file.metadata().map(|m| m.len()).unwrap_or(0) != t {
                file.set_len(t).map_err(|e| format!("Nincs elég hely a lemezen? {e}"))?;
            }
        }
        let file = Arc::new(file);
        {
            let mut live = run.segs.lock().unwrap();
            *live = segs.iter().map(|s| SegLive::new(s.start, s.end, s.pos)).collect();
        }
        let ranged = resumable;
        let conns = if ranged { it.conns.max(1) as usize } else { 1 };
        let err: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let mut set = tokio::task::JoinSet::new();
        let initial: Vec<Arc<SegLive>> = run.segs.lock().unwrap().iter().filter(|s| s.pos.load(Ordering::Relaxed) <= s.end.load(Ordering::Relaxed)).cloned().collect();
        let mut started = 0;
        for s in initial {
            started += 1;
            set.spawn(worker(self.clone(), run.clone(), url.clone(), file.clone(), s, ranged, err.clone()));
        }
        // ha kevesebb szelet maradt, mint kapcsolat, darabolunk
        while ranged && started < conns {
            match steal(&run) {
                Some(s) => {
                    started += 1;
                    set.spawn(worker(self.clone(), run.clone(), url.clone(), file.clone(), s, ranged, err.clone()));
                }
                None => break,
            }
        }
        while set.join_next().await.is_some() {}
        let _ = file.sync_all();
        drop(file);
        if let Some(e) = err.lock().unwrap().clone() {
            return Err(e);
        }
        if run.cancelled() {
            return Ok(());
        }
        // ellenőrzés
        if let Some(t) = total.filter(|_| ranged) {
            let got: u64 = run.segs.lock().unwrap().iter().map(|s| s.pos.load(Ordering::Relaxed).min(s.end.load(Ordering::Relaxed) + 1) - s.start).sum();
            if got < t {
                return Err(format!("Hiányos letöltés ({got} / {t} bájt)"));
            }
        }
        // átnevezés a végleges névre
        let it = self.item(id).ok_or("eltűnt elem")?;
        let mut fin = Path::new(&it.dir).join(&it.name);
        if fin.exists() {
            let nm = unique_name(&it.dir, &it.name, &[]);
            fin = Path::new(&it.dir).join(&nm);
            self.with_item(id, |x| x.name = nm);
        }
        std::fs::rename(&part, &fin).map_err(|e| format!("Átnevezés sikertelen: {e}"))?;
        let fp = fin.display().to_string();
        self.with_item(id, |x| x.path = Some(fp));
        Ok(())
    }
}

#[derive(Serialize)]
pub struct Probe {
    pub name: String,
    pub size: Option<u64>,
    pub resumable: bool,
    pub final_url: String,
    pub mime: String,
}

fn sync_item(it: &mut Item, run: &Run) {
    if it.kind == Kind::Video {
        let t = run.v_total.load(Ordering::Relaxed);
        it.done = run.v_done.load(Ordering::Relaxed);
        if t > 0 {
            it.total = Some(t);
        }
    } else {
        let live = run.segs.lock().unwrap();
        if !live.is_empty() {
            it.segs = live
                .iter()
                .map(|s| {
                    let end = s.end.load(Ordering::Relaxed);
                    Seg { start: s.start, end, pos: s.pos.load(Ordering::Relaxed).min(end.saturating_add(1)) }
                })
                .collect();
            it.done = live.iter().map(|s| s.cur().min(s.end.load(Ordering::Relaxed).saturating_add(1)) - s.start).sum();
        }
    }
    it.active = run.active.load(Ordering::Relaxed) as u32;
    it.phase = run.phase.lock().unwrap().clone();
}

/// a legnagyobb hátralévő szelet felezése egy új kapcsolatnak
fn steal(run: &Run) -> Option<Arc<SegLive>> {
    let mut segs = run.segs.lock().unwrap();
    let mut best: Option<(usize, u64)> = None;
    for (k, s) in segs.iter().enumerate() {
        let end = s.end.load(Ordering::Relaxed);
        if end == u64::MAX {
            continue;
        }
        let cur = s.cur();
        let rem = (end + 1).saturating_sub(cur);
        if rem > MIN_SPLIT * 2 && best.map(|b| rem > b.1).unwrap_or(true) {
            best = Some((k, rem));
        }
    }
    let (k, rem) = best?;
    let s = segs[k].clone();
    let end = s.end.load(Ordering::Relaxed);
    let mid = s.cur() + rem / 2;
    s.end.store(mid - 1, Ordering::Relaxed);
    let n = SegLive::new(mid, end, mid);
    segs.push(n.clone());
    Some(n)
}

async fn worker(m: Arc<Mgr>, run: Arc<Run>, url: String, file: Arc<std::fs::File>, mut seg: Arc<SegLive>, ranged: bool, err: Arc<Mutex<Option<String>>>) {
    run.active.fetch_add(1, Ordering::Relaxed);
    loop {
        match fetch_seg(&m, &run, &url, &file, &seg, ranged).await {
            Ok(()) => {}
            Err(e) => {
                let mut g = err.lock().unwrap();
                if g.is_none() {
                    *g = Some(e);
                }
                run.cancel.store(true, Ordering::Relaxed);
                break;
            }
        }
        if run.cancelled() || !ranged {
            break;
        }
        match steal(&run) {
            Some(s) => seg = s,
            None => break,
        }
    }
    run.active.fetch_sub(1, Ordering::Relaxed);
}

fn write_at(f: &std::fs::File, buf: &[u8], off: u64) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileExt;
        let mut done = 0;
        while done < buf.len() {
            let n = f.seek_write(&buf[done..], off + done as u64)?;
            if n == 0 {
                return Err(std::io::Error::new(std::io::ErrorKind::WriteZero, "írás sikertelen"));
            }
            done += n;
        }
        Ok(())
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileExt;
        f.write_all_at(buf, off)
    }
}

async fn flush(file: &Arc<std::fs::File>, seg: &Arc<SegLive>, buf: &mut Vec<u8>) -> Result<(), String> {
    if buf.is_empty() {
        return Ok(());
    }
    let data = std::mem::take(buf);
    let f = file.clone();
    let off = seg.pos.load(Ordering::Relaxed);
    let len = data.len() as u64;
    let r = tokio::task::spawn_blocking(move || write_at(&f, &data, off).map(|_| data)).await.map_err(|e| e.to_string())?;
    match r {
        Ok(mut data) => {
            seg.pos.fetch_add(len, Ordering::Relaxed);
            seg.pending.fetch_sub(len, Ordering::Relaxed);
            data.clear();
            *buf = data;
            Ok(())
        }
        Err(e) => Err(format!("Lemezírási hiba: {e}")),
    }
}

async fn fetch_seg(m: &Mgr, run: &Run, url: &str, file: &Arc<std::fs::File>, seg: &Arc<SegLive>, ranged: bool) -> Result<(), String> {
    use futures_util::StreamExt;
    let mut attempts = 0u32;
    let mut buf: Vec<u8> = Vec::with_capacity(FLUSH_BYTES + 65536);
    loop {
        if run.cancelled() {
            return Ok(());
        }
        let pos = seg.pos.load(Ordering::Relaxed);
        if ranged && pos > seg.end.load(Ordering::Relaxed) {
            return Ok(());
        }
        if !ranged {
            // folytatás nélküli szerver: elölről
            seg.pos.store(0, Ordering::Relaxed);
            let _ = file.set_len(0);
        }
        let mut req = m.client.get(url).header(reqwest::header::ACCEPT_ENCODING, "identity");
        if ranged {
            let end = seg.end.load(Ordering::Relaxed);
            req = req.header(reqwest::header::RANGE, format!("bytes={}-{}", pos, end));
        }
        let res: Result<bool, String> = async {
            let resp = req.send().await.map_err(|e| net_err(&e))?;
            let st = resp.status();
            if ranged && st.as_u16() == 200 && pos > 0 {
                return Err("A szerver már nem támogatja a folytatást".into());
            }
            if st.as_u16() == 416 {
                return Ok(true);
            }
            if !st.is_success() {
                return Err(format!("HTTP {}", st.as_u16()));
            }
            let mut stream = resp.bytes_stream();
            let mut last_flush = Instant::now();
            loop {
                let next = tokio::time::timeout(Duration::from_secs(30), stream.next()).await.map_err(|_| "Időtúllépés: a szerver nem küld adatot".to_string())?;
                let Some(chunk) = next else { break };
                let chunk = chunk.map_err(|e| net_err(&e))?;
                if run.cancelled() {
                    break;
                }
                let mut data: &[u8] = &chunk;
                if ranged {
                    let end = seg.end.load(Ordering::Relaxed);
                    let cur = seg.cur();
                    if cur > end {
                        break;
                    }
                    let allow = (end + 1 - cur) as usize;
                    if data.len() > allow {
                        data = &data[..allow];
                    }
                }
                m.limiter.take(data.len()).await;
                buf.extend_from_slice(data);
                seg.pending.fetch_add(data.len() as u64, Ordering::Relaxed);
                attempts = 0;
                if buf.len() >= FLUSH_BYTES || last_flush.elapsed() > Duration::from_millis(400) {
                    flush(file, seg, &mut buf).await?;
                    last_flush = Instant::now();
                }
                if ranged && seg.cur() > seg.end.load(Ordering::Relaxed) {
                    break;
                }
            }
            flush(file, seg, &mut buf).await?;
            if run.cancelled() {
                return Ok(true);
            }
            if ranged {
                Ok(seg.pos.load(Ordering::Relaxed) > seg.end.load(Ordering::Relaxed))
            } else {
                Ok(true)
            }
        }
        .await;
        // a pufferben maradt adatot kiírjuk (hiba esetén is), hogy a pozíció pontos legyen
        if !buf.is_empty() {
            flush(file, seg, &mut buf).await?;
        }
        match res {
            Ok(true) => return Ok(()),
            Ok(false) => {
                attempts += 1;
            }
            Err(e) => {
                attempts += 1;
                if attempts > 8 || e.starts_with("Lemez") || e.contains("nem támogatja") {
                    return Err(e);
                }
                log::info!("újrapróbálás ({attempts}): {e}");
            }
        }
        if attempts > 8 {
            return Err("A kapcsolat többször megszakadt".into());
        }
        let wait = Duration::from_millis((500u64 << attempts.min(6)).min(20_000));
        let t0 = Instant::now();
        while t0.elapsed() < wait {
            if run.cancelled() {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }
}

/* ---------- segédek ---------- */
pub fn net_err(e: &reqwest::Error) -> String {
    if e.is_timeout() {
        "Időtúllépés".into()
    } else if e.is_connect() {
        "Nem sikerült kapcsolódni a szerverhez".into()
    } else {
        let mut s = e.to_string();
        let mut src = std::error::Error::source(e);
        while let Some(x) = src {
            s = format!("{s}: {x}");
            src = x.source();
        }
        s
    }
}

pub fn part_path(it: &Item) -> PathBuf {
    Path::new(&it.dir).join(format!("{}.gdpart", it.name))
}

pub fn in_window(s: &Settings) -> bool {
    if !s.sched_enabled {
        return true;
    }
    let parse = |t: &str| -> Option<u32> {
        let (h, m) = t.split_once(':')?;
        Some(h.trim().parse::<u32>().ok()? * 60 + m.trim().parse::<u32>().ok()?)
    };
    let (Some(a), Some(b)) = (parse(&s.sched_from), parse(&s.sched_to)) else { return true };
    use chrono::Timelike;
    let now = chrono::Local::now();
    let cur = now.hour() * 60 + now.minute();
    if a == b {
        true
    } else if a < b {
        cur >= a && cur < b
    } else {
        cur >= a || cur < b // éjfélen átnyúló sáv
    }
}

pub fn sanitize(name: &str) -> String {
    let mut s: String = name.chars().map(|c| if "<>:\"/\\|?*".contains(c) || c.is_control() { '_' } else { c }).collect();
    s = s.trim().trim_matches('.').trim().to_string();
    if s.chars().count() > 180 {
        // a kiterjesztést megtartjuk
        let ext = Path::new(&s).extension().map(|e| e.to_string_lossy().to_string()).filter(|e| e.len() <= 8);
        let base: String = s.chars().take(170).collect();
        s = match ext {
            Some(e) => format!("{base}.{e}"),
            None => base,
        };
    }
    let upper = s.split('.').next().unwrap_or("").to_ascii_uppercase();
    if ["CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "LPT1", "LPT2"].contains(&upper.as_str()) {
        s = format!("_{s}");
    }
    if s.is_empty() {
        "letoltes".into()
    } else {
        s
    }
}

pub fn name_from_url(url: &str) -> String {
    let path = url.split(['?', '#']).next().unwrap_or("");
    let path = path.splitn(4, '/').nth(3).unwrap_or("");
    let last = path.rsplit('/').find(|s| !s.is_empty()).unwrap_or("");
    let dec = percent_encoding::percent_decode_str(last).decode_utf8_lossy().to_string();
    let n = sanitize(&dec);
    if n.is_empty() || n == "letoltes" {
        let host = url.split('/').nth(2).unwrap_or("letoltes");
        sanitize(&format!("{host}.html"))
    } else {
        n
    }
}

fn disposition_name(v: &str) -> Option<String> {
    // filename*=UTF-8''…  elsőbbséget élvez
    for part in v.split(';') {
        let p = part.trim();
        if let Some(rest) = p.strip_prefix("filename*=").or_else(|| p.strip_prefix("FILENAME*=")) {
            let rest = rest.trim_matches('"');
            let enc = rest.splitn(3, '\'').nth(2).unwrap_or(rest);
            let d = percent_encoding::percent_decode_str(enc).decode_utf8_lossy().to_string();
            if !d.is_empty() {
                return Some(d);
            }
        }
    }
    for part in v.split(';') {
        let p = part.trim();
        if let Some(rest) = p.strip_prefix("filename=").or_else(|| p.strip_prefix("FILENAME=")) {
            let d = rest.trim().trim_matches('"').to_string();
            if !d.is_empty() {
                return Some(d);
            }
        }
    }
    None
}

fn ext_from_mime(m: &str) -> Option<&'static str> {
    let m = m.split(';').next().unwrap_or("").trim();
    Some(match m {
        "application/zip" => "zip",
        "application/pdf" => "pdf",
        "application/x-msdownload" | "application/x-msdos-program" => "exe",
        "video/mp4" => "mp4",
        "audio/mpeg" => "mp3",
        "image/jpeg" => "jpg",
        "image/png" => "png",
        "text/html" => "html",
        "application/x-7z-compressed" => "7z",
        "application/vnd.rar" | "application/x-rar-compressed" => "rar",
        _ => return None,
    })
}

fn unique_base(name: &str) -> String {
    // "fajl (2).zip" → "fajl.zip"
    let p = Path::new(name);
    let stem = p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let ext = p.extension().map(|s| format!(".{}", s.to_string_lossy())).unwrap_or_default();
    if let Some(i) = stem.rfind(" (") {
        if stem.ends_with(')') && stem[i + 2..stem.len() - 1].chars().all(|c| c.is_ascii_digit()) {
            return format!("{}{}", &stem[..i], ext);
        }
    }
    name.to_string()
}

pub fn unique_name(dir: &str, name: &str, items: &[Item]) -> String {
    let p = Path::new(name);
    let stem = p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| name.to_string());
    let ext = p.extension().map(|s| format!(".{}", s.to_string_lossy())).unwrap_or_default();
    let taken = |n: &str| {
        let fp = Path::new(dir).join(n);
        fp.exists() || Path::new(dir).join(format!("{n}.gdpart")).exists() || items.iter().any(|i| i.kind == Kind::Http && i.dir == dir && i.name == n && i.status != Status::Done)
    };
    if !taken(name) {
        return name.to_string();
    }
    for k in 2..10_000 {
        let n = format!("{stem} ({k}){ext}");
        if !taken(&n) {
            return n;
        }
    }
    name.to_string()
}

pub fn category_folder(name: &str) -> &'static str {
    let ext = Path::new(name).extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "mp4" | "mkv" | "avi" | "mov" | "webm" | "wmv" | "flv" | "m4v" => "Videók",
        "mp3" | "flac" | "wav" | "m4a" | "aac" | "ogg" | "opus" | "wma" => "Zenék",
        "zip" | "rar" | "7z" | "tar" | "gz" | "xz" | "bz2" | "iso" => "Tömörített",
        "exe" | "msi" | "msix" | "appx" | "bat" | "apk" => "Programok",
        "pdf" | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "txt" | "epub" | "odt" => "Dokumentumok",
        "jpg" | "jpeg" | "png" | "gif" | "webp" | "bmp" | "svg" | "heic" => "Képek",
        _ => "Egyéb",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn names() {
        assert_eq!(name_from_url("https://a.com/x/My%20File.zip?x=1"), "My File.zip");
        assert_eq!(disposition_name("attachment; filename=\"a b.txt\"").unwrap(), "a b.txt");
        assert_eq!(disposition_name("attachment; filename*=UTF-8''%C3%A1rv%C3%ADz.pdf").unwrap(), "árvíz.pdf");
        assert_eq!(sanitize("a:b?.txt"), "a_b_.txt");
        assert_eq!(unique_base("fajl (2).zip"), "fajl.zip");
    }
}
