# GlassDownload

Gyorsított letöltéskezelő a GlassShare üveges stílusában (Tauri + Rust).

## Tudás
- **Gyorsítás:** fájlonként 1–32 párhuzamos kapcsolat, dinamikus szelet-felosztással (ha egy szelet kész, átveszi a leglassabb felét).
- **Szünet / folytatás:** bármikor, akár a program bezárása után is (a félkész fájl `.gdpart` kiterjesztésű).
- **Ütemezés:** egyedi indítási időpont letöltésenként, és globális idősáv (pl. 01:00–07:00), várólista (egyszerre futók száma), "ha minden kész: alvás / leállítás".
- **Sebességkorlát:** közös felső határ minden letöltésre.
- **Videó:** YouTube és ~1800 más oldal a yt-dlp segítségével (minőségválasztás, csak hang MP3/M4A, lejátszási listák). A yt-dlp.exe és az FFmpeg az első videóletöltéskor magától letöltődik ide: `%LOCALAPPDATA%\GlassDownload\bin`.
- **WAV:** a legjobb elérhető hangsáv veszteségmentes WAV-ba alakítva (a minőség nem lehet jobb a forrásnál, pl. YouTube-on ~160 kbit/s Opus).
- **Spotify:** szám, album és lejátszási lista link. A program a Spotify-ról csak az adatokat olvassa (cím, előadó, album, borító), a hangot a YouTube-on keresi meg (a hossz alapján egyeztetve), és Spotify címkékkel, borítóval menti MP3/M4A/WAV formában. A Spotify másolásvédett hangját nem tölti le.
- **Húzd-és-ejtsd:** linket az ablakra húzva azonnal elemzi.
- **Frissítés:** GitHub Releases-ből (alapértelmezés: `BSBlackone/GlassDownload`). A kiadás tagje legyen nagyobb a jelenlegi verziónál (pl. `v1.0.1`), és legyen benne `GlassDownload.exe` nevű fájl.

## Indítás
`GlassDownload.exe` – egyetlen fájl, telepítés nélkül fut (WebView2 kell, Windows 10/11-en alapból megvan).

Adatok és napló: `%LOCALAPPDATA%\GlassDownload\` (`downloads.json`, `glassdownload.log`).

## Fordítás
```
cd src-tauri
cargo build --release --target x86_64-pc-windows-gnu   # Linuxról (mingw-w64)
cargo build --release                                  # Windowson
```
Új verziónál a `src-tauri/Cargo.toml` és a `src-tauri/tauri.conf.json` verziószámát is emeld.
