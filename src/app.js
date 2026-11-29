// GlassDownload – felület logika
'use strict';
const $ = s => document.querySelector(s);
const $$ = s => [...document.querySelectorAll(s)];
const TAURI = window.__TAURI__;

/* ================= háttér elérése ================= */
// Tauri alatt invoke + események; böngészős teszteléskor egy HTTP híd (/api, /events) ugyanazt adja.
const api = (() => {
  if (TAURI) {
    const inv = TAURI.core.invoke, win = () => TAURI.window.getCurrentWindow();
    return {
      call: (cmd, args = {}) => inv(cmd, args),
      on: (ev, fn) => TAURI.event.listen(ev, e => fn(e.payload)),
      minimize: () => win().minimize(),
      maximize: () => win().toggleMaximize(),
      close: () => win().destroy(),
    };
  }
  const listeners = {};
  try {
    const es = new EventSource('/events');
    es.onmessage = m => { const { event, payload } = JSON.parse(m.data); (listeners[event] || []).forEach(f => f(payload)); };
  } catch {}
  return {
    call: async (cmd, args = {}) => {
      const r = await fetch('/api/' + cmd, { method: 'POST', body: JSON.stringify(args) });
      const t = await r.text();
      const v = t ? JSON.parse(t) : null;
      if (!r.ok) throw v;
      return v;
    },
    on: (ev, fn) => (listeners[ev] = listeners[ev] || []).push(fn),
    minimize() {}, maximize() {}, close() {},
  };
})();

/* ================= helyi (felület) beállítások ================= */
const UI_DEFAULTS = { fx: true, tilt: true, updateRepo: 'BSBlackone/GlassDownload', filter: 'all' };
const U = Object.assign({}, UI_DEFAULTS, safeJSON(localStorage.getItem('gd.ui')) || {});
if (/^Blackone111\//i.test(U.updateRepo)) U.updateRepo = U.updateRepo.replace(/^Blackone111/i, 'BSBlackone');
function saveUi() { try { localStorage.setItem('gd.ui', JSON.stringify(U)); } catch {} }
function safeJSON(s) { try { return JSON.parse(s); } catch { return null; } }

let S = null;        // háttér beállítások (Rust)
let snap = { items: [], speed: 0, active: 0, limit: 0, in_window: true };
let appVersion = '0.0.0';

/* ================= segédek ================= */
const esc = s => String(s ?? '').replace(/[&<>"']/g, c => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[c]);
function fmtBytes(b) {
  if (b == null || isNaN(b)) return '—';
  const u = ['B', 'KB', 'MB', 'GB', 'TB']; let i = 0;
  while (b >= 1024 && i < u.length - 1) { b /= 1024; i++; }
  return (i === 0 ? b : b.toFixed(b >= 100 ? 0 : b >= 10 ? 1 : 2)) + ' ' + u[i];
}
const fmtSpeed = b => fmtBytes(b) + '/s';
function fmtEta(s) {
  if (s == null) return '';
  if (s < 60) return s + ' mp';
  if (s < 3600) return Math.floor(s / 60) + ' p ' + (s % 60) + ' mp';
  return Math.floor(s / 3600) + ' ó ' + Math.floor((s % 3600) / 60) + ' p';
}
function fmtDate(ms) {
  const d = new Date(ms), now = new Date();
  const t = d.toLocaleTimeString('hu-HU', { hour: '2-digit', minute: '2-digit' });
  if (d.toDateString() === now.toDateString()) return 'ma ' + t;
  const tm = new Date(now); tm.setDate(now.getDate() + 1);
  if (d.toDateString() === tm.toDateString()) return 'holnap ' + t;
  return d.toLocaleDateString('hu-HU', { month: 'short', day: 'numeric' }) + ' ' + t;
}
function fmtDur(s) { if (!s) return ''; s = Math.round(s); const h = Math.floor(s / 3600), m = Math.floor(s % 3600 / 60), x = s % 60; return (h ? h + ':' + String(m).padStart(2, '0') : m) + ':' + String(x).padStart(2, '0'); }
const errMsg = e => (e && (e.message || e.error)) || String(e);
function toLocalInput(ms) { const d = new Date(ms); d.setMinutes(d.getMinutes() - d.getTimezoneOffset()); return d.toISOString().slice(0, 16); }

function toast(text, kind = '') {
  const t = document.createElement('div');
  t.className = 'toast ' + kind;
  t.innerHTML = '<i></i><span></span>';
  t.lastChild.textContent = text;
  $('#toasts').appendChild(t);
  setTimeout(() => { t.classList.add('out'); setTimeout(() => t.remove(), 400); }, 4200);
}
function openModal(el) { el.classList.remove('hidden', 'closing'); }
function closeModal(el) {
  if (el.classList.contains('hidden')) return;
  el.classList.add('closing');
  setTimeout(() => { el.classList.add('hidden'); el.classList.remove('closing'); }, 300);
}
function setSeg(seg, v) {
  const btns = [...seg.querySelectorAll('button')];
  const i = Math.max(0, btns.findIndex(b => b.dataset.v === v));
  btns.forEach((b, j) => b.classList.toggle('on', j === i));
  seg.querySelector('.seg-pill').style.transform = `translateX(${i * 100}%)`;
}

/* fájltípus → szín + felirat */
const CATS = [
  { re: /^(mp4|mkv|avi|mov|webm|wmv|flv|m4v)$/, c1: '#f43f5e', c2: '#fb923c', icon: 'video' },
  { re: /^(mp3|flac|wav|m4a|aac|ogg|opus|wma)$/, c1: '#ec4899', c2: '#a855f7', icon: 'music' },
  { re: /^(zip|rar|7z|tar|gz|xz|bz2|iso)$/, c1: '#f59e0b', c2: '#eab308', icon: 'zip' },
  { re: /^(exe|msi|msix|appx|apk|bat)$/, c1: '#3b82f6', c2: '#22d3ee', icon: 'app' },
  { re: /^(pdf|docx?|xlsx?|pptx?|txt|epub|odt)$/, c1: '#10b981', c2: '#14b8a6', icon: 'doc' },
  { re: /^(jpe?g|png|gif|webp|bmp|svg|heic)$/, c1: '#8b5cf6', c2: '#06b6d4', icon: 'img' },
];
const ICONS = {
  video: '<svg viewBox="0 0 24 24"><rect x="3" y="5" width="13" height="14" rx="2"/><path d="m16 10 5-3v10l-5-3"/></svg>',
  music: '<svg viewBox="0 0 24 24"><path d="M9 18V5l12-2v13"/><circle cx="6" cy="18" r="3"/><circle cx="18" cy="16" r="3"/></svg>',
  file: '<svg viewBox="0 0 24 24"><path d="M14 3H6a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V9z"/><path d="M14 3v6h6"/></svg>',
  play: '<svg viewBox="0 0 24 24"><path d="M7 4l13 8-13 8z"/></svg>',
};
function extOf(name) { const m = /\.([a-z0-9]{1,6})$/i.exec(name || ''); return m ? m[1].toLowerCase() : ''; }
function catOf(name) { const e = extOf(name); return CATS.find(c => c.re.test(e)) || { c1: '#7c5cff', c2: '#22d3ee' }; }

const VIDEO_SITES = /(^|\.)(youtube\.com|youtu\.be|music\.youtube\.com|vimeo\.com|tiktok\.com|twitter\.com|x\.com|facebook\.com|fb\.watch|instagram\.com|twitch\.tv|dailymotion\.com|soundcloud\.com|reddit\.com|bilibili\.com|rumble\.com|kick\.com|streamable\.com|bandcamp\.com|mixcloud\.com|vk\.com|ok\.ru|indavideo\.hu|videa\.hu)$/i;
function isSpotifyUrl(u) { try { return /(^|\.)open\.spotify\.com$/i.test(new URL(u).hostname); } catch { return false; } }
function isVideoUrl(u) { try { return VIDEO_SITES.test(new URL(u).hostname); } catch { return false; } }
function normUrl(u) {
  u = String(u || '').trim();
  if (!u) return '';
  if (!/^https?:\/\//i.test(u) && /^[\w-]+(\.[\w-]+)+(\/|$)/.test(u)) u = 'https://' + u;
  return u;
}

/* ================= hozzáadás + előnézet ================= */
const pv = { url: '', kind: 'http', probe: null, info: null, quality: '1080', seq: 0 };
const urlIn = $('#url');

async function analyze() {
  const url = normUrl(urlIn.value);
  if (!/^https?:\/\/[^\s/]+/i.test(url)) { $('#url').parentElement.classList.remove('shake'); void urlIn.offsetWidth; urlIn.parentElement.classList.add('shake'); toast('Adj meg egy érvényes http(s) linket', 'bad'); return; }
  urlIn.value = url;
  const seq = ++pv.seq;
  pv.url = url; pv.kind = isSpotifyUrl(url) ? 'spotify' : isVideoUrl(url) ? 'video' : 'http'; pv.probe = null; pv.info = null; pv.sp = null;
  const btn = $('#addBtn');
  btn.classList.add('loading');
  showPreview(true);
  try {
    if (pv.kind === 'spotify') {
      setPvLoading('video', 'Spotify adatok lekérése…');
      const sp = await api.call('spotify_info', { url });
      if (seq !== pv.seq) return;
      pv.sp = sp;
      renderSpotifyPreview(sp);
    } else if (pv.kind === 'video') {
      const playlist = /[?&]list=/.test(url) && !/[?&]v=/.test(url);
      setPvLoading(pv.kind, playlist ? 'Lejátszási lista adatainak lekérése…' : 'Videó adatainak lekérése…');
      const info = await api.call('video_info', { url, playlist });
      if (seq !== pv.seq) return;
      pv.info = info; pv.playlist = playlist;
      renderVideoPreview(info);
    } else {
      setPvLoading(pv.kind, 'Fájl adatainak lekérése…');
      const p = await api.call('probe', { url });
      if (seq !== pv.seq) return;
      // ha egy weboldal (HTML), lehet, hogy videó van rajta: megpróbáljuk a yt-dlp-vel
      if (/^text\/html/i.test(p.mime || '')) {
        try {
          setPvLoading('video', 'Videó keresése az oldalon…');
          const info = await api.call('video_info', { url, playlist: false });
          if (seq !== pv.seq) return;
          pv.kind = 'video'; pv.info = info; renderVideoPreview(info); return;
        } catch {}
      }
      pv.probe = p;
      renderFilePreview(p);
    }
  } catch (e) {
    if (seq !== pv.seq) return;
    showPreview(false);
    toast('Nem sikerült: ' + errMsg(e), 'bad');
  } finally {
    if (seq === pv.seq) btn.classList.remove('loading');
  }
}

function showPreview(on) {
  const el = $('#preview');
  if (on) { el.classList.remove('hidden'); el.style.animation = 'none'; void el.offsetWidth; el.style.animation = ''; }
  else { el.classList.add('hidden'); pv.seq++; $('#addBtn').classList.remove('loading'); }
}
function setPvLoading(kind, text) {
  $('#preview').classList.add('loading');
  $('#pvKind').textContent = text;
  $('#pvName').value = '';
  $('#pvThumb').innerHTML = '<div class="skeleton" style="width:100%;height:100%;border-radius:0"></div>';
  $('#pvBadges').innerHTML = '';
  $('#pvQualityWrap').classList.add('hidden');
  $('#pvConnsField').classList.toggle('hidden', kind === 'video');
  $$('#preview .pv-actions .btn').forEach(b => b.disabled = true);
}
function pvReady() { $('#preview').classList.remove('loading'); $$('#preview .pv-actions .btn').forEach(b => b.disabled = false); }

function renderFilePreview(p) {
  pvReady();
  const cat = catOf(p.name);
  $('#pvKind').textContent = 'Fájl';
  $('#pvName').value = p.name;
  const th = $('#pvThumb');
  th.style.background = `linear-gradient(135deg, ${cat.c1}, ${cat.c2})`;
  th.innerHTML = extOf(p.name) ? `<span class="ext">${esc(extOf(p.name))}</span>` : ICONS.file;
  const b = [];
  b.push(`<span class="badge acc">${p.size ? fmtBytes(p.size) : 'Ismeretlen méret'}</span>`);
  b.push(p.resumable ? '<span class="badge ok"><svg viewBox="0 0 24 24"><path d="m5 12 5 5L20 7"/></svg>Folytatható, gyorsítható</span>' : '<span class="badge warn">Nem folytatható – egy kapcsolat</span>');
  try { b.push(`<span class="badge">${esc(new URL(p.final_url).hostname)}</span>`); } catch {}
  $('#pvBadges').innerHTML = b.join('');
  $('#pvConnsField').classList.toggle('hidden', !p.resumable);
}

function renderVideoPreview(info) {
  pvReady();
  $('#pvKind').textContent = (info.extractor || 'Videó') + (info.playlist_count ? ` · lejátszási lista (${info.playlist_count} videó)` : '');
  $('#pvName').value = info.title;
  const th = $('#pvThumb');
  th.style.background = '';
  th.innerHTML = info.thumbnail ? `<img src="${esc(info.thumbnail)}" referrerpolicy="no-referrer" alt="">` : ICONS.video;
  const b = [];
  if (info.uploader) b.push(`<span class="badge">${esc(info.uploader)}</span>`);
  if (info.duration) b.push(`<span class="badge acc">${fmtDur(info.duration)}</span>`);
  if (!info.has_ffmpeg) b.push('<span class="badge warn">Az FFmpeg az első letöltéskor települ</span>');
  $('#pvBadges').innerHTML = b.join('');
  // minőség
  const qs = info.qualities || [];
  const want = S.video_quality;
  let pick = qs.find(q => q.id === want) || qs.find(q => /^\d+$/.test(q.id) && /^\d+$/.test(want) && +q.id <= +want) || qs[0];
  if (want === 'best') pick = qs[0];
  pv.quality = pick ? pick.id : 'best';
  $('#pvQuality').innerHTML = qs.map((q, i) => `<button class="q-btn${q.id === pv.quality ? ' on' : ''}" data-q="${esc(q.id)}" style="animation-delay:${i * 0.03}s">${esc(q.label)}<small>${q.size ? '~' + fmtBytes(q.size) : '&nbsp;'}</small></button>`).join('');
  $('#pvQualityWrap').classList.remove('hidden');
  const sw = $('#pvPlaylistSw');
  sw.classList.toggle('hidden', !info.playlist_count);
  $('#pvPlaylist').checked = !!info.playlist_count;
  if (info.playlist_count) $('#pvPlaylistText').textContent = `A teljes lejátszási lista letöltése (${info.playlist_count} videó)`;
}
function renderSpotifyPreview(sp) {
  pvReady();
  const kinds = { track: 'Spotify szám', album: 'Spotify album', playlist: 'Spotify lejátszási lista' };
  $('#pvKind').textContent = (kinds[sp.kind] || 'Spotify') + (sp.tracks.length > 1 ? ` · ${sp.tracks.length} szám` : '');
  $('#pvName').value = sp.kind === 'track' ? `${sp.subtitle} - ${sp.title}` : sp.title;
  const th = $('#pvThumb');
  th.style.background = 'linear-gradient(135deg, #1db954, #0ea5e9)';
  th.innerHTML = sp.cover ? `<img src="${esc(sp.cover)}" referrerpolicy="no-referrer" alt="">` : ICONS.music;
  const b = [];
  if (sp.subtitle && sp.kind !== 'track') b.push(`<span class="badge">${esc(sp.subtitle)}</span>`);
  b.push('<span class="badge acc">A hang a YouTube-ról jön, Spotify címkékkel és borítóval</span>');
  if (!sp.has_ffmpeg) b.push('<span class="badge warn">Az FFmpeg az első letöltéskor települ</span>');
  $('#pvBadges').innerHTML = b.join('');
  const qs = [{ id: 'mp3', label: 'MP3 (legjobb VBR)' }, { id: 'm4a', label: 'M4A (AAC)' }, { id: 'wav', label: 'WAV (veszteségmentes)' }];
  pv.quality = ['mp3', 'm4a', 'wav'].includes(S.video_quality) ? S.video_quality : 'mp3';
  $('#pvQuality').innerHTML = qs.map((q, i) => `<button class="q-btn${q.id === pv.quality ? ' on' : ''}" data-q="${q.id}" style="animation-delay:${i * 0.03}s">${q.label}<small>&nbsp;</small></button>`).join('');
  $('#pvQualityWrap').classList.remove('hidden');
  $('#pvPlaylistSw').classList.add('hidden');
}
$('#pvQuality').addEventListener('click', e => {
  const b = e.target.closest('.q-btn'); if (!b) return;
  pv.quality = b.dataset.q;
  $$('#pvQuality .q-btn').forEach(x => x.classList.toggle('on', x === b));
});

async function submitAdd(paused) {
  if (!pv.probe && !pv.info && !pv.sp) return;
  const req = { url: pv.url, dir: $('#pvDir').value.trim() || null, paused: !!paused };
  if ($('#pvSchedOn').checked) {
    const t = new Date($('#pvSchedAt').value).getTime();
    if (!t || isNaN(t)) { toast('Add meg az indítás idejét', 'bad'); return; }
    if (t > Date.now()) req.schedule_at = t;
  }
  if (pv.kind === 'spotify' && pv.sp) {
    const sp = pv.sp;
    let dir = req.dir || S.dir;
    if (sp.kind !== 'track') {
      const folder = ($('#pvName').value.trim() || sp.title).replace(/[<>:"/\\|?*\u0000-\u001f]/g, '_').replace(/[. ]+$/, '').slice(0, 120) || 'Spotify';
      dir = dir.replace(/[\\/]+$/, '') + (dir.includes('/') && !dir.includes('\\') ? '/' : '\\') + folder;
    }
    try {
      for (const t of sp.tracks) {
        await api.call('add_download', { req: { url: pv.url, dir, paused: !!paused, schedule_at: req.schedule_at, name: `${t.artist} - ${t.title}`,
          video: { quality: pv.quality, playlist: false, thumb: sp.cover || null, search: `${t.artist} - ${t.title} audio`,
            meta: { title: t.title, artist: t.artist, album: sp.kind === 'album' ? sp.title : null, cover: sp.cover || null, duration_ms: t.duration_ms } } } });
      }
      toast(sp.tracks.length > 1 ? `${sp.tracks.length} szám hozzáadva` : 'Letöltés elindítva', 'ok');
      urlIn.value = ''; showPreview(false);
    } catch (e) { toast('Nem sikerült hozzáadni: ' + errMsg(e), 'bad'); }
    return;
  }
  if (pv.kind === 'video' && pv.info) {
    req.name = $('#pvName').value.trim() || pv.info.title;
    req.video = { quality: pv.quality, playlist: !!(pv.info.playlist_count && $('#pvPlaylist').checked), thumb: pv.info.thumbnail || null };
    const q = (pv.info.qualities || []).find(q => q.id === pv.quality);
    if (q && q.size) req.size = q.size;
  } else {
    req.name = $('#pvName').value.trim() || pv.probe.name;
    req.conns = +$('#pvConns').value;
    if (pv.probe.size) req.size = pv.probe.size;
  }
  if (req.dir === S.dir) req.dir = null;
  try {
    const it = await api.call('add_download', { req });
    toast(req.schedule_at ? `Időzítve: ${fmtDate(req.schedule_at)}` : paused ? 'Hozzáadva (szüneteltetve)' : 'Letöltés elindítva', 'ok');
    urlIn.value = '';
    showPreview(false);
    if (U.filter === 'done' || U.filter === 'error') { U.filter = 'all'; setSeg($('#filterSeg'), 'all'); }
    pendingFlash = it.id;
  } catch (e) { toast('Nem sikerült hozzáadni: ' + errMsg(e), 'bad'); }
}
let pendingFlash = null;

$('#addBtn').onclick = analyze;
urlIn.addEventListener('keydown', e => { if (e.key === 'Enter') analyze(); if (e.key === 'Escape') showPreview(false); });
urlIn.addEventListener('paste', () => setTimeout(() => { if (/^\s*https?:\/\//i.test(urlIn.value)) analyze(); }, 30));
$('#pasteBtn').onclick = async () => {
  try {
    const t = (await navigator.clipboard.readText()).trim();
    if (!t) { toast('A vágólap üres'); return; }
    urlIn.value = t; analyze();
  } catch { urlIn.focus(); toast('Nyomd meg a Ctrl+V-t a beillesztéshez'); }
};
$('#pvCancel').onclick = () => showPreview(false);
$('#pvStart').onclick = () => submitAdd(false);
$('#pvLater').onclick = () => submitAdd(true);
$('#pvSchedOn').onchange = e => {
  const dt = $('#pvSchedAt');
  dt.classList.toggle('hidden', !e.target.checked);
  if (e.target.checked && !dt.value) { const d = new Date(Date.now() + 3600e3); d.setMinutes(0, 0, 0); dt.value = toLocalInput(d.getTime()); }
  $('#pvStart .btn-label').textContent = e.target.checked ? 'Időzítés' : 'Letöltés indítása';
};
$('#pvConns').oninput = e => { $('#pvConnsOut').textContent = e.target.value; FX.fillRange(e.target); };
$('#pvDirPick').onclick = async () => { const d = await api.call('pick_dir', { current: $('#pvDir').value }).catch(() => null); if (d) $('#pvDir').value = d; };

/* húzd-és-ejtsd link */
let dragDepth = 0;
addEventListener('dragenter', e => { if ([...(e.dataTransfer?.types || [])].some(t => /uri-list|text\/plain/.test(t))) { dragDepth++; $('#dropZone').classList.remove('hidden'); } });
addEventListener('dragleave', () => { if (--dragDepth <= 0) { dragDepth = 0; $('#dropZone').classList.add('hidden'); } });
addEventListener('dragover', e => e.preventDefault());
addEventListener('drop', e => {
  e.preventDefault(); dragDepth = 0; $('#dropZone').classList.add('hidden');
  const t = (e.dataTransfer.getData('text/uri-list') || e.dataTransfer.getData('text/plain') || '').split('\n').find(l => /^https?:/i.test(l.trim()));
  if (t) { goView('home'); urlIn.value = t.trim(); analyze(); }
});

/* ================= lista ================= */
const rows = new Map(); // id → { el, refs }

function statusInfo(it) {
  switch (it.status) {
    case 'downloading': return it.phase ? [it.phase, 'acc'] : ['Letöltés', 'acc'];
    case 'queued': return ['Várakozik', ''];
    case 'scheduled': return ['Időzítve: ' + fmtDate(it.schedule_at), 'warn'];
    case 'paused': return ['Szüneteltetve', 'warn'];
    case 'done': return ['Kész', 'ok'];
    case 'error': return ['Hiba', 'bad'];
  }
  return [it.status, ''];
}
function matchFilter(it) {
  switch (U.filter) {
    case 'active': return ['downloading', 'queued', 'scheduled', 'paused'].includes(it.status);
    case 'done': return it.status === 'done';
    case 'error': return it.status === 'error';
  }
  return true;
}

function createRow(it) {
  const el = document.createElement('div');
  el.className = 'dl';
  el.dataset.id = it.id;
  el.innerHTML = `
    <div class="dl-ico"></div>
    <div class="dl-body">
      <div class="dl-name"></div>
      <div class="bar"><div class="fill"></div></div>
      <div class="dl-meta"><span class="st"></span><span class="sz"></span><span class="sp"></span><span class="eta"></span><span class="cn"></span></div>
    </div>
    <div class="dl-right">
      <div class="dl-pct"></div>
      <div class="dl-actions"></div>
    </div>`;
  const r = { el, ico: el.querySelector('.dl-ico'), name: el.querySelector('.dl-name'), bar: el.querySelector('.bar'), fill: el.querySelector('.fill'),
    st: el.querySelector('.st'), sz: el.querySelector('.sz'), sp: el.querySelector('.sp'), eta: el.querySelector('.eta'), cn: el.querySelector('.cn'),
    pct: el.querySelector('.dl-pct'), act: el.querySelector('.dl-actions'), segs: [], key: {} };
  el.addEventListener('click', e => {
    const b = e.target.closest('[data-a]'); if (!b) return;
    action(b.dataset.a, +el.dataset.id);
  });
  el.addEventListener('dblclick', e => { if (!e.target.closest('[data-a]')) { const x = snap.items.find(i => i.id === +el.dataset.id); if (x && x.status === 'done') action('open', x.id); } });
  rows.set(it.id, r);
  return r;
}

const BTN = {
  pause: '<button class="icon-btn main" data-a="pause" title="Szünet"><svg viewBox="0 0 24 24"><path d="M9 5v14M15 5v14"/></svg></button>',
  resume: '<button class="icon-btn main" data-a="resume" title="Folytatás"><svg viewBox="0 0 24 24"><path d="m7 4 13 8-13 8z"/></svg></button>',
  retry: '<button class="icon-btn main" data-a="resume" title="Újra"><svg viewBox="0 0 24 24"><path d="M3 12a9 9 0 1 0 3-6.7L3 8"/><path d="M3 3v5h5"/></svg></button>',
  start: '<button class="icon-btn main" data-a="resume" title="Indítás most"><svg viewBox="0 0 24 24"><path d="m7 4 13 8-13 8z"/></svg></button>',
  open: '<button class="icon-btn main" data-a="open" title="Megnyitás"><svg viewBox="0 0 24 24"><path d="M14 4h6v6M20 4l-9 9M18 14v5a1 1 0 0 1-1 1H5a1 1 0 0 1-1-1V7a1 1 0 0 1 1-1h5"/></svg></button>',
  folder: '<button class="icon-btn" data-a="folder" title="Megjelenítés mappában"><svg viewBox="0 0 24 24"><path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2Z"/></svg></button>',
  sched: '<button class="icon-btn" data-a="sched" title="Időzítés"><svg viewBox="0 0 24 24"><circle cx="12" cy="13" r="8"/><path d="M12 9v4l2.5 2.5"/></svg></button>',
  copy: '<button class="icon-btn" data-a="copy" title="Link másolása"><svg viewBox="0 0 24 24"><rect x="9" y="9" width="11" height="11" rx="2"/><path d="M5 15V5a2 2 0 0 1 2-2h10"/></svg></button>',
  del: '<button class="icon-btn del" data-a="remove" title="Eltávolítás"><svg viewBox="0 0 24 24"><path d="M6 6l12 12M18 6 6 18"/></svg></button>',
};
function actionsFor(it) {
  switch (it.status) {
    case 'downloading': case 'queued': return [BTN.pause, BTN.folder, BTN.del];
    case 'scheduled': return [BTN.start, BTN.sched, BTN.del];
    case 'paused': return [BTN.resume, BTN.sched, BTN.folder, BTN.del];
    case 'error': return [BTN.retry, BTN.copy, BTN.del];
    case 'done': return [BTN.open, BTN.folder, BTN.del];
  }
  return [BTN.del];
}

function updateRow(r, it) {
  const k = r.key;
  if (k.status !== it.status) {
    r.el.className = 'dl st-' + it.status + (k.status === 'downloading' && it.status === 'done' ? ' flash' : '');
    r.act.innerHTML = actionsFor(it).join('');
  }
  if (k.name !== it.name) r.name.textContent = it.name, r.name.title = it.url;
  const thumb = it.video && it.video.thumb;
  const icoKey = (thumb || '') + '|' + extOf(it.name) + '|' + it.kind;
  if (k.ico !== icoKey) {
    const c = catOf(it.name);
    r.ico.style.setProperty('--c1', c.c1); r.ico.style.setProperty('--c2', c.c2);
    if (thumb) r.ico.innerHTML = `<img src="${esc(thumb)}" referrerpolicy="no-referrer" alt=""><div class="play">${ICONS.play}</div>`;
    else if (it.kind === 'video') r.ico.innerHTML = ICONS.video;
    else r.ico.innerHTML = extOf(it.name) ? `<span>${esc(extOf(it.name))}</span>` : ICONS.file;
  }
  // haladás
  const total = it.total || 0;
  const pct = total ? Math.min(100, it.done / total * 100) : (it.status === 'done' ? 100 : 0);
  const indet = it.status === 'downloading' && !total;
  r.bar.classList.toggle('indet', indet && !it.segs?.length);
  const segs = it.kind === 'http' && total && it.segs && it.segs.length > 1 && it.status !== 'done' ? it.segs : null;
  if (segs) {
    r.fill.style.display = 'none';
    while (r.segs.length < segs.length) { const s = document.createElement('div'); s.className = 'seg'; s.innerHTML = '<b></b>'; r.bar.appendChild(s); r.segs.push(s); }
    while (r.segs.length > segs.length) r.segs.pop().remove();
    segs.forEach((s, i) => {
      const el = r.segs[i], len = s.end - s.start + 1;
      el.style.left = (s.start / total * 100) + '%';
      el.style.width = (len / total * 100) + '%';
      el.firstChild.style.width = Math.min(100, (s.pos - s.start) / len * 100) + '%';
    });
  } else {
    if (r.segs.length) { r.segs.forEach(s => s.remove()); r.segs = []; }
    r.fill.style.display = '';
    r.fill.style.width = pct + '%';
  }
  r.pct.textContent = total || it.status === 'done' ? Math.floor(pct) + '%' : '';
  const [stText, stCls] = statusInfo(it);
  r.st.textContent = stText; r.st.className = 'st ' + stCls;
  r.sz.textContent = it.status === 'done' ? fmtBytes(it.total) : total ? `${fmtBytes(it.done)} / ${fmtBytes(total)}` : it.done ? fmtBytes(it.done) : '';
  r.sp.textContent = it.status === 'downloading' && it.speed > 0 ? fmtSpeed(it.speed) : '';
  r.eta.textContent = it.status === 'downloading' && it.eta ? 'még ' + fmtEta(it.eta) : it.status === 'done' && it.finished ? fmtDate(it.finished) : '';
  if (it.status === 'error') { r.cn.textContent = it.error || ''; r.cn.className = 'err'; r.cn.title = it.error || ''; }
  else { r.cn.className = 'cn'; r.cn.textContent = it.status === 'downloading' && it.kind === 'http' && it.active > 1 ? `${it.active} kapcsolat` : ''; }
  k.status = it.status; k.name = it.name; k.ico = icoKey;
}

function render() {
  const list = $('#list');
  const items = snap.items;
  const seen = new Set();
  let prev = null;
  for (const it of items) {
    if (!matchFilter(it)) continue;
    seen.add(it.id);
    let r = rows.get(it.id);
    const fresh = !r;
    if (!r) r = createRow(it);
    updateRow(r, it);
    const want = prev ? prev.nextSibling : list.firstChild;
    if (r.el !== want) list.insertBefore(r.el, want);
    if (fresh && pendingFlash === it.id) { pendingFlash = null; }
    prev = r.el;
  }
  for (const [id, r] of rows) {
    if (!seen.has(id)) {
      rows.delete(id);
      if (!snap.items.some(i => i.id === id)) { r.el.classList.add('out'); setTimeout(() => r.el.remove(), 400); }
      else r.el.remove();
    }
  }
  $('#empty').classList.toggle('hidden', seen.size > 0);
  $('#empty b').textContent = items.length ? 'Ebben a nézetben nincs semmi' : 'Még nincs letöltés';
  // számlálók
  const c = { all: items.length, active: 0, done: 0, error: 0 };
  for (const it of items) { if (['downloading', 'queued', 'scheduled', 'paused'].includes(it.status)) c.active++; else if (it.status === 'done') c.done++; else if (it.status === 'error') c.error++; }
  $('#cntAll').textContent = c.all || ''; $('#cntActive').textContent = c.active || ''; $('#cntDone').textContent = c.done || ''; $('#cntError').textContent = c.error || '';
  const nb = $('#navBadge'); nb.textContent = snap.active; nb.classList.toggle('hidden', !snap.active);
  // címsor
  const pill = $('#speedPill');
  pill.classList.toggle('ok', snap.active > 0);
  $('#speedText').textContent = snap.active ? `${fmtSpeed(snap.speed)} · ${snap.active} aktív` : (S && S.sched_enabled && !snap.in_window && items.some(i => i.status === 'queued') ? 'Várakozás az idősávra' : 'Tétlen');
  const lp = $('#limitPill');
  lp.classList.toggle('hidden', !snap.limit);
  if (snap.limit) $('#limitText').textContent = 'max ' + fmtSpeed(snap.limit);
  renderSchedList();
}

let rmId = null;
async function action(a, id) {
  const it = snap.items.find(i => i.id === id); if (!it) return;
  try {
    switch (a) {
      case 'pause': await api.call('pause', { id }); break;
      case 'resume': await api.call('resume', { id }); break;
      case 'open': await api.call('open_item', { id, folder: false }); break;
      case 'folder': await api.call('open_item', { id, folder: true }); break;
      case 'copy': await navigator.clipboard.writeText(it.url).then(() => toast('Link másolva', 'ok')); break;
      case 'sched': openSchedModal(it); break;
      case 'remove':
        rmId = id;
        $('#rmText').textContent = `Eltávolítod a listáról: „${it.name}”?` + (it.status !== 'done' ? ' A félkész fájl törlődik.' : '');
        $('#rmFileSw').classList.toggle('hidden', it.status !== 'done');
        $('#rmFile').checked = false;
        openModal($('#removeModal'));
        break;
    }
  } catch (e) { toast(errMsg(e), 'bad'); }
}
$('#rmCancel').onclick = () => closeModal($('#removeModal'));
$('#rmOk').onclick = async () => { closeModal($('#removeModal')); if (rmId != null) await api.call('remove', { id: rmId, deleteFile: $('#rmFile').checked }).catch(e => toast(errMsg(e), 'bad')); };
$('#removeModal').addEventListener('click', e => { if (e.target.id === 'removeModal') closeModal(e.currentTarget); });

let smId = null;
function openSchedModal(it) {
  smId = it.id;
  $('#smText').textContent = it.name;
  const d = it.schedule_at && it.schedule_at > Date.now() ? it.schedule_at : (() => { const x = new Date(Date.now() + 3600e3); x.setMinutes(0, 0, 0); return x.getTime(); })();
  $('#smAt').value = toLocalInput(d);
  openModal($('#schedModal'));
}
$('#smCancel').onclick = () => closeModal($('#schedModal'));
$('#smOk').onclick = async () => {
  const t = new Date($('#smAt').value).getTime();
  if (!t) { toast('Adj meg egy időpontot', 'bad'); return; }
  closeModal($('#schedModal'));
  await api.call('reschedule', { id: smId, at: t }).then(() => toast('Időzítve: ' + fmtDate(t), 'ok')).catch(e => toast(errMsg(e), 'bad'));
};
$('#schedModal').addEventListener('click', e => { if (e.target.id === 'schedModal') closeModal(e.currentTarget); });

$('#filterSeg').querySelectorAll('button').forEach(b => b.onclick = () => { U.filter = b.dataset.v; saveUi(); setSeg($('#filterSeg'), U.filter); render(); });
$('#pauseAll').onclick = () => api.call('pause_all');
$('#resumeAll').onclick = () => api.call('resume_all');
$('#clearDone').onclick = () => api.call('clear_done');

/* ================= ütemező ================= */
function renderSchedList() {
  const ul = $('#schedList');
  const items = snap.items.filter(i => i.status === 'scheduled').sort((a, b) => a.schedule_at - b.schedule_at);
  const key = items.map(i => i.id + ':' + i.schedule_at + ':' + i.name).join(',');
  if (ul.dataset.key === key) return;
  ul.dataset.key = key;
  ul.innerHTML = items.length ? items.map(i => `<li data-id="${i.id}"><div class="sn"><b>${esc(i.name)}</b><small>${fmtDate(i.schedule_at)}</small></div>
    <button class="icon-btn" data-a="sched" title="Időpont módosítása"><svg viewBox="0 0 24 24"><circle cx="12" cy="13" r="8"/><path d="M12 9v4l2.5 2.5"/></svg></button>
    <button class="icon-btn" data-a="resume" title="Indítás most"><svg viewBox="0 0 24 24"><path d="m7 4 13 8-13 8z"/></svg></button></li>`).join('')
    : '<li class="empty">Nincs időzített letöltés. Hozzáadáskor kapcsold be az „Időzített indítás”-t.</li>';
}
$('#schedList').addEventListener('click', e => { const b = e.target.closest('[data-a]'); if (b) action(b.dataset.a, +b.closest('li').dataset.id); });

function drawClock() {
  const svg = $('#clock');
  const toMin = t => { const [h, m] = String(t || '0:0').split(':').map(Number); return (h || 0) * 60 + (m || 0); };
  const a = toMin(S.sched_from), b = toMin(S.sched_to);
  const R = 80, C = 2 * Math.PI * R;
  const span = ((b - a + 1440) % 1440) || 1440;
  const now = new Date(), nm = now.getHours() * 60 + now.getMinutes();
  const ang = m => (m / 1440) * 360 - 90;
  let ticks = '', nums = '';
  for (let h = 0; h < 24; h++) {
    const t = ang(h * 60) * Math.PI / 180, r1 = 96, r2 = h % 6 ? 92 : 88;
    ticks += `<line class="tick" x1="${100 + r1 * Math.cos(t)}" y1="${100 + r1 * Math.sin(t)}" x2="${100 + r2 * Math.cos(t)}" y2="${100 + r2 * Math.sin(t)}"/>`;
    if (h % 6 === 0) nums += `<text class="num" x="${100 + 108 * Math.cos(t)}" y="${100 + 108 * Math.sin(t)}">${h}</text>`;
  }
  const ht = ang(nm) * Math.PI / 180;
  svg.classList.toggle('off', !S.sched_enabled);
  svg.innerHTML = `<defs><linearGradient id="arcGrad" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="#7c5cff"/><stop offset="1" stop-color="#22d3ee"/></linearGradient></defs>
    <circle class="ring" cx="100" cy="100" r="${R}"/>
    <circle class="arc" cx="100" cy="100" r="${R}" stroke-dasharray="${span / 1440 * C} ${C}" transform="rotate(${ang(a)} 100 100)"/>
    ${ticks}${nums}
    <line class="hand" x1="100" y1="100" x2="${100 + 62 * Math.cos(ht)}" y2="${100 + 62 * Math.sin(ht)}"/><circle class="ctr" cx="100" cy="100" r="4"/>
    <text class="now" x="100" y="136">${now.toLocaleTimeString('hu-HU', { hour: '2-digit', minute: '2-digit' })}</text>
    <text class="sub" x="100" y="152">${S.sched_enabled ? (snap.in_window ? 'idősávban' : 'idősávon kívül') : 'kikapcsolva'}</text>`;
  $('#schedHint').textContent = S.sched_enabled
    ? `A várólistán lévő letöltések ${S.sched_from} és ${S.sched_to} között futnak. A sávon kívül a futók szünetelnek és a következő sávban folytatódnak. Amit kézzel indítasz, az mindig fut.`
    : 'Kikapcsolva: a letöltések azonnal indulnak.';
}

/* ================= beállítások ================= */
const LIMITS = [0, 128, 256, 512, 1024, 2048, 3072, 5120, 8192, 10240, 15360, 20480, 30720, 51200, 76800, 102400]; // KB/s
const limitLabel = kb => kb ? fmtSpeed(kb * 1024) : 'Korlátlan';
let saveT;
function pushSettings() { clearTimeout(saveT); saveT = setTimeout(() => api.call('set_settings', { settings: S }).catch(e => toast(errMsg(e), 'bad')), 250); }

function bindSettings() {
  const rng = (id, out, get, set, fmt) => {
    const el = $(id); el.value = get(); $(out).textContent = fmt(get()); FX.fillRange(el);
    el.oninput = () => { set(+el.value); $(out).textContent = fmt(get()); };
    el.onchange = pushSettings;
  };
  rng('#setConns', '#setConnsOut', () => S.conns, v => S.conns = v, v => v);
  rng('#setLimit', '#setLimitOut', () => Math.max(0, LIMITS.findIndex(x => x >= S.speed_limit)), v => S.speed_limit = LIMITS[v], () => limitLabel(S.speed_limit));
  rng('#maxActive', '#maxActiveOut', () => S.max_active, v => S.max_active = v, v => v);
  $('#setDir').value = S.dir;
  $('#setDir').onchange = e => { S.dir = e.target.value.trim(); pushSettings(); };
  $('#setDirPick').onclick = async () => { const d = await api.call('pick_dir', { current: S.dir }).catch(() => null); if (d) { S.dir = d; $('#setDir').value = d; pushSettings(); } };
  $('#setDirOpen').onclick = () => api.call('open_dir', { path: S.dir }).catch(e => toast(errMsg(e), 'bad'));
  $('#setSort').checked = S.sort_folders; $('#setSort').onchange = e => { S.sort_folders = e.target.checked; pushSettings(); };
  $('#setQuality').value = S.video_quality; $('#setQuality').onchange = e => { S.video_quality = e.target.value; pushSettings(); };
  $('#doneAction').value = S.done_action; $('#doneAction').onchange = e => { S.done_action = e.target.value; pushSettings(); if (S.done_action === 'shutdown') toast('A gép 60 mp-cel az utolsó letöltés után leáll (megszakítható)'); };
  $('#schedOn').checked = S.sched_enabled;
  $('#schedFrom').value = S.sched_from; $('#schedTo').value = S.sched_to;
  $('#schedOn').onchange = e => { S.sched_enabled = e.target.checked; pushSettings(); drawClock(); };
  $('#schedFrom').onchange = e => { S.sched_from = e.target.value || '01:00'; pushSettings(); drawClock(); };
  $('#schedTo').onchange = e => { S.sched_to = e.target.value || '07:00'; pushSettings(); drawClock(); };
  // előnézet alapértékek
  $('#pvDir').value = S.dir;
  $('#pvConns').value = S.conns; $('#pvConnsOut').textContent = S.conns; FX.fillRange($('#pvConns'));
  // megjelenés
  $('#setFx').checked = U.fx; FX.setParticles(U.fx);
  $('#setFx').onchange = e => { U.fx = e.target.checked; FX.setParticles(U.fx); saveUi(); };
  $('#setTilt').checked = U.tilt; FX.setTilt(U.tilt);
  $('#setTilt').onchange = e => { U.tilt = e.target.checked; FX.setTilt(U.tilt); saveUi(); };
  drawClock();
}

async function refreshTools() {
  try {
    const t = await api.call('tools_status');
    $('#ytDot').className = 'dot ' + (t.ytdlp ? 'ok' : 'warn');
    $('#ytText').textContent = t.ytdlp ? 'Telepítve' + (t.ytdlp_version ? ' · ' + t.ytdlp_version : '') : 'Még nincs letöltve (~18 MB)';
    $('#ffDot').className = 'dot ' + (t.ffmpeg ? 'ok' : 'warn');
    $('#ffText').textContent = t.ffmpeg ? 'Telepítve' : 'Még nincs letöltve (~100 MB, 1080p feletti videókhoz és MP3-hoz)';
  } catch {}
}
$('#toolsInstall').onclick = async () => {
  const b = $('#toolsInstall'); b.classList.add('loading'); b.disabled = true;
  try { await api.call('install_tools'); toast('A videós eszközök készen állnak', 'ok'); }
  catch (e) { toast('Nem sikerült: ' + errMsg(e), 'bad'); }
  b.classList.remove('loading'); b.disabled = false; $('#toolBar').classList.add('hidden'); refreshTools();
};
$('#ytUpdate').onclick = async () => {
  const b = $('#ytUpdate'); b.classList.add('loading'); b.disabled = true;
  try { const r = await api.call('update_ytdlp'); toast(r || 'yt-dlp frissítve', 'ok'); }
  catch (e) { toast('Nem sikerült: ' + errMsg(e), 'bad'); }
  b.classList.remove('loading'); b.disabled = false; refreshTools();
};
api.on('tool:progress', p => {
  const bar = $('#toolBar');
  if (p.finished) { bar.classList.add('hidden'); refreshTools(); return; }
  bar.classList.remove('hidden');
  bar.firstElementChild.style.width = (p.total ? p.done / p.total * 100 : 30) + '%';
  ($(p.label === 'FFmpeg' ? '#ffText' : '#ytText')).textContent = `Letöltés… ${fmtBytes(p.done)}${p.total ? ' / ' + fmtBytes(p.total) : ''}`;
});

/* ================= navigáció ================= */
function goView(v) { const b = $(`.nav-btn[data-view="${v}"]`); if (b && !b.classList.contains('active')) b.click(); }
$$('.nav-btn').forEach((b, i) => b.onclick = () => {
  $$('.nav-btn').forEach(x => x.classList.toggle('active', x === b));
  $('.nav-indicator').style.transform = `translateY(${i * 60}px)`;
  $$('.view').forEach(v => v.classList.toggle('active', v.id === 'view-' + b.dataset.view));
  if (b.dataset.view === 'settings') refreshTools();
  if (b.dataset.view === 'sched' && S) drawClock();
  $$('#view-' + b.dataset.view + ' .reveal').forEach(el => { el.style.animation = 'none'; void el.offsetWidth; el.style.animation = ''; });
});
$$('[data-win]').forEach(b => b.onclick = () => ({ min: api.minimize, max: api.maximize, close: api.close })[b.dataset.win]());
document.addEventListener('visibilitychange', () => FX.pause(document.hidden));
document.addEventListener('keydown', e => {
  if (e.ctrlKey && e.key.toLowerCase() === 'v' && document.activeElement.tagName !== 'INPUT') { goView('home'); urlIn.focus(); }
  if (e.key === 'Escape') { closeModal($('#removeModal')); closeModal($('#schedModal')); }
});

/* ================= események ================= */
api.on('dl:snapshot', s => { snap = s; render(); });
api.on('dl:done', p => toast('Kész: ' + p.name, 'ok'));
api.on('dl:error', p => toast(`Hiba (${p.name}): ${p.error}`, 'bad'));
api.on('dl:alldone', a => toast(a === 'shutdown' ? 'Minden kész – a gép 60 mp múlva leáll' : 'Minden kész – alvó állapot…', 'ok'));

/* ================= frissítések (GitHub Releases) ================= */
let pendingUpdate = null;
function normRepo(v) { v = String(v || '').trim().replace(/\.git$/, '').replace(/\/+$/, ''); const m = /github\.com\/([^/]+\/[^/]+)/i.exec(v); return m ? m[1] : v; }
function verNum(v) { return String(v || '').replace(/^v/i, '').split(/[.\-+]/).slice(0, 3).map(x => parseInt(x, 10) || 0); }
function newer(a, b) { const x = verNum(a), y = verNum(b); for (let i = 0; i < 3; i++) { if (x[i] !== y[i]) return x[i] > y[i]; } return false; }
async function checkUpdate(manual) {
  const repo = normRepo(U.updateRepo);
  const st = $('#updStatus');
  if (!/^[\w.-]+\/[\w.-]+$/.test(repo)) { if (manual) st.textContent = 'Add meg a GitHub tárolót (felhasználó/tároló).'; return; }
  if (manual) st.textContent = 'Keresés…';
  try {
    const r = await fetch(`https://api.github.com/repos/${repo}/releases/latest`, { headers: { Accept: 'application/vnd.github+json' } });
    if (r.status === 404) { st.textContent = 'Még nincs kiadás (Release) ebben a tárolóban.'; return; }
    if (!r.ok) throw new Error('HTTP ' + r.status);
    const rel = await r.json();
    const asset = (rel.assets || []).find(a => /^glassdownload.*\.exe$/i.test(a.name));
    if (!newer(rel.tag_name, appVersion)) { st.textContent = `A legfrissebb verziót használod (v${appVersion}).`; return; }
    if (!asset) { st.textContent = `Van új kiadás (${rel.tag_name}), de nincs benne GlassDownload.exe.`; return; }
    pendingUpdate = { tag: rel.tag_name, url: asset.browser_download_url, notes: (rel.name || '').trim() };
    st.textContent = `Új verzió: ${rel.tag_name}`;
    $('#ubTitle').textContent = `Új verzió érhető el: ${rel.tag_name}`;
    $('#ubSub').textContent = `Jelenlegi: v${appVersion}${pendingUpdate.notes && pendingUpdate.notes !== rel.tag_name ? ' · ' + pendingUpdate.notes : ''}`;
    $('#updBanner').classList.remove('hidden');
  } catch (e) { if (manual) st.textContent = 'Nem sikerült ellenőrizni: ' + e.message; }
}
$('#ubLater').onclick = () => $('#updBanner').classList.add('hidden');
$('#ubInstall').onclick = async () => {
  if (!pendingUpdate) return;
  const b = $('#ubInstall');
  b.classList.add('loading'); b.querySelector('.btn-label').textContent = 'Letöltés';
  try { await api.call('install_update', { url: pendingUpdate.url }); }
  catch (e) { b.classList.remove('loading'); b.querySelector('.btn-label').textContent = 'Frissítés'; toast('Frissítés sikertelen: ' + errMsg(e), 'bad'); }
};
$('#checkUpd').onclick = () => { U.updateRepo = normRepo($('#setRepo').value); $('#setRepo').value = U.updateRepo; saveUi(); checkUpdate(true); };

/* ================= indulás ================= */
(async () => {
  setSeg($('#filterSeg'), U.filter);
  try {
    const info = await api.call('app_info');
    appVersion = info.version || appVersion;
    $('#about').textContent = `GlassDownload v${appVersion} · Tauri + Rust · adatok: ${info.data_dir}`;
  } catch {}
  const st = await api.call('get_state');
  S = st.settings; snap = st.snapshot;
  $('#setRepo').value = U.updateRepo;
  bindSettings();
  render();
  setInterval(() => { if ($('#view-sched').classList.contains('active')) drawClock(); }, 20000);
  setTimeout(() => checkUpdate(false), 4000);
  setInterval(() => checkUpdate(false), 6 * 3600 * 1000);
})();
