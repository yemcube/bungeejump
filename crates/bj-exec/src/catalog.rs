//! App catalog: what is installed on this PC and how to launch it.
//!
//! On macOS: the .app bundles in the Applications folders, Steam and Epic games.
//!
//! Sources: the Start menu (`Get-StartApps`), Steam libraries (appmanifest files), the Epic
//! Games Launcher (manifest .item files) and GOG Galaxy (registry). Built once and cached in
//! `%LOCALAPPDATA%\bungeejump\catalog.json`; a stale cache (over 12 h) is used as is and
//! refreshed in the background by `bj catalog refresh`. Nothing here leaves the PC.

use anyhow::{bail, Context, Result};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Entry {
    pub name: String,
    /// How to start it: `shell:AppsFolder\<AppID>`, a URI (steam://, com.epicgames.launcher://),
    /// or an .exe path.
    pub launch: String,
    /// start | steam | epic | gog
    pub source: String,
    /// game, music, video, browser, chat, editor, or "" when unknown.
    pub category: String,
    /// Unix seconds the launcher last saw it played (Steam only), 0 if unknown.
    #[serde(default)]
    pub last_played: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Catalog {
    pub built: i64,
    pub entries: Vec<Entry>,
}

const STALE: Duration = Duration::from_secs(12 * 3600);

fn dir() -> PathBuf {
    std::env::var("BJ_DATA_DIR").map(PathBuf::from).unwrap_or_else(|_| {
        bj_platform::data_dir()
    })
}

pub fn now_secs() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// Lower case, letters and digits only, single spaces ("Hades II™" -> "hades ii").
pub fn norm(s: &str) -> String {
    let t: String = s.to_lowercase().chars().map(|c| if c.is_alphanumeric() { c } else { ' ' }).collect();
    t.split_whitespace().collect::<Vec<_>>().join(" ")
}

impl Catalog {
    pub fn path() -> PathBuf {
        dir().join("catalog.json")
    }

    /// The cached catalog; built now if there is none. A stale cache is returned at once and a
    /// background `bj catalog refresh` is started.
    pub fn load() -> Catalog {
        if let Ok(text) = std::fs::read_to_string(Self::path()) {
            if let Ok(c) = serde_json::from_str::<Catalog>(&text) {
                if now_secs() - c.built > STALE.as_secs() as i64 {
                    refresh_in_background();
                }
                return c;
            }
        }
        Self::refresh().unwrap_or_default()
    }

    /// Scan every source and rewrite the cache.
    pub fn refresh() -> Result<Catalog> {
        let mut entries = Vec::new();
        #[cfg(not(target_os = "macos"))]
        let ps = powershell_scan().unwrap_or(Value::Null);
        #[cfg(target_os = "macos")]
        let ps = Value::Null;
        // Launcher games first: they win name clashes with their Start-menu shortcuts.
        if let Some(steam) = ps["steam"].as_str().filter(|s| !s.is_empty()) {
            entries.extend(steam_games(Path::new(steam)));
        }
        #[cfg(not(target_os = "macos"))]
        entries.extend(epic_games(Path::new(r"C:\ProgramData\Epic\EpicGamesLauncher\Data\Manifests")));
        #[cfg(target_os = "macos")]
        {
            let support = PathBuf::from(std::env::var("HOME").unwrap_or_default()).join("Library").join("Application Support");
            entries.extend(steam_games(&support.join("Steam")));
            entries.extend(epic_games(&support.join("Epic").join("EpicGamesLauncher").join("Data").join("Manifests")));
            for a in bj_platform::mac::apps::all() {
                if skip_start_entry(&a.name) {
                    continue;
                }
                let category = category_of(&a.name, &a.id);
                entries.push(Entry { name: a.name, launch: a.id, source: "start".into(), category, last_played: 0 });
            }
        }
        for g in ps["gog"].as_array().into_iter().flatten() {
            let (Some(n), Some(exe)) = (g["n"].as_str(), g["exe"].as_str()) else { continue };
            entries.push(Entry { name: n.into(), launch: exe.into(), source: "gog".into(), category: "game".into(), last_played: 0 });
        }
        for a in ps["start"].as_array().into_iter().flatten() {
            let (Some(n), Some(id)) = (a["n"].as_str(), a["id"].as_str()) else { continue };
            if skip_start_entry(n) {
                continue;
            }
            let launch = if id.starts_with("steam://") || id.starts_with("com.epicgames") { id.to_string() } else { format!("shell:AppsFolder\\{id}") };
            let category = category_of(n, id);
            entries.push(Entry { name: n.into(), launch, source: "start".into(), category, last_played: 0 });
        }
        // One entry per name (launcher entries came first).
        let mut seen = std::collections::HashSet::new();
        entries.retain(|e| seen.insert(norm(&e.name)));
        let c = Catalog { built: now_secs(), entries };
        let _ = std::fs::create_dir_all(dir());
        std::fs::write(Self::path(), serde_json::to_string_pretty(&c)?).context("write catalog")?;
        Ok(c)
    }

    pub fn by_category(&self, cat: &str) -> Vec<&Entry> {
        self.entries.iter().filter(|e| e.category == cat).collect()
    }

    /// The entry a name refers to: an exact (normalised) match, else the only entry whose name
    /// contains every word of the query.
    pub fn find(&self, query: &str) -> Option<&Entry> {
        let q = norm(query);
        if q.is_empty() {
            return None;
        }
        if let Some(e) = self.entries.iter().find(|e| norm(&e.name) == q) {
            return Some(e);
        }
        let words: Vec<&str> = q.split(' ').collect();
        let hits: Vec<&Entry> = self.entries.iter()
            .filter(|e| {
                let n = norm(&e.name);
                let nw: Vec<&str> = n.split(' ').collect();
                words.iter().all(|w| nw.contains(w))
            })
            .collect();
        // Prefer games when a query hits a game and its launcher shortcut (e.g. "Hades" twice).
        match hits.len() {
            1 => Some(hits[0]),
            0 => None,
            _ => {
                let games: Vec<&&Entry> = hits.iter().filter(|e| e.category == "game").collect();
                (games.len() == 1).then(|| *games[0])
            }
        }
    }
}

fn refresh_in_background() {
    if let Ok(exe) = std::env::current_exe() {
        if exe.file_stem().and_then(|s| s.to_str()) == Some("bj") {
            let mut c = std::process::Command::new(exe);
            c.args(["catalog", "refresh"]).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                c.creation_flags(0x0800_0000 | 0x0000_0008);
            }
            let _ = c.spawn();
        }
    }
}

/// Start-menu entries that are never what anyone means by "open X".
fn skip_start_entry(name: &str) -> bool {
    let n = name.to_lowercase();
    ["uninstall", "readme", "release notes", "help", "documentation", "website", "license", "manual", "support", "redistributable"]
        .iter()
        .any(|w| n.contains(w))
}

/// Best-effort category from the name and AppID. Launcher games are tagged where they are read.
pub fn category_of(name: &str, id: &str) -> String {
    let n = norm(name);
    let idl = id.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| n == *w || n.starts_with(&format!("{w} ")) || n.ends_with(&format!(" {w}")) || n.contains(&format!(" {w} ")));
    let cat = if idl.starts_with("steam://") || idl.starts_with("com.epicgames") || idl.contains("steamapps") || idl.contains("epic games\\")
        || idl.contains("minecraft") || idl.contains("solitairecollection") || idl.contains("roblox") || idl.contains("riot")
        || has(&["minecraft", "solitaire", "roblox", "fortnite", "valorant", "league of legends", "genshin impact", "chess", "mahjong", "minesweeper", "sudoku"])
    {
        "game"
    } else if has(&["steam", "epic games launcher", "gog galaxy", "xbox", "ea", "ea app", "ubisoft connect", "battle net", "riot client", "rockstar games launcher", "playnite"]) {
        "launcher"
    } else if has(&["spotify", "music", "itunes", "tidal", "deezer", "amazon music", "youtube music", "winamp", "foobar2000", "musicbee", "audacious"]) {
        "music"
    } else if has(&["vlc media player", "vlc", "netflix", "prime video", "disney", "movies tv", "media player", "mpc hc", "mpv", "plex", "kodi", "potplayer", "youtube"]) {
        "video"
    } else if has(&["google chrome", "chrome", "microsoft edge", "edge", "firefox", "mozilla firefox", "brave", "opera", "opera gx browser", "vivaldi", "arc", "tor browser", "zen browser"]) {
        "browser"
    } else if has(&["discord", "whatsapp", "telegram", "telegram desktop", "slack", "microsoft teams", "teams", "signal", "zoom", "zoom workplace", "skype", "messenger"]) {
        "chat"
    } else if has(&["visual studio code", "notepad", "notepad++", "sublime text", "cursor", "zed", "obsidian", "notion", "word", "vim", "intellij idea", "pycharm", "android studio"]) {
        "editor"
    } else {
        ""
    };
    cat.to_string()
}

/// Start-menu apps, GOG games (registry) and the Steam path, from one PowerShell call.
#[cfg(not(target_os = "macos"))]
fn powershell_scan() -> Result<Value> {
    const SCRIPT: &str = r#"
$ErrorActionPreference='SilentlyContinue'
[Console]::OutputEncoding=[Text.Encoding]::UTF8
$o=[ordered]@{}
$o.start=@(Get-StartApps | ForEach-Object { [ordered]@{n=$_.Name; id=$_.AppID} })
$o.gog=@(Get-ChildItem 'HKLM:\SOFTWARE\WOW6432Node\GOG.com\Games' | ForEach-Object { $p=Get-ItemProperty $_.PSPath; [ordered]@{n=$p.gameName; exe=$p.exe} })
$o.steam=[string](Get-ItemProperty 'HKCU:\Software\Valve\Steam').SteamPath
$o | ConvertTo-Json -Depth 4 -Compress
"#;
    let mut c = std::process::Command::new("powershell");
    c.args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", SCRIPT]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000);
    }
    let out = c.output().context("run powershell")?;
    let text = String::from_utf8_lossy(&out.stdout);
    let text = text.trim_start_matches('\u{feff}').trim();
    Ok(serde_json::from_str(text)?)
}

/// Steam tools and runtimes that are installed like games but are not games.
fn steam_noise(name: &str) -> bool {
    let n = name.to_lowercase();
    ["redistributable", "steamworks", "proton", "steam linux runtime", "steamvr", "soundtrack", "dedicated server", " sdk", "benchmark", "wallpaper engine"]
        .iter()
        .any(|w| n.contains(w))
}

pub fn steam_libraries(steam_root: &Path) -> Vec<PathBuf> {
    let mut libs = vec![steam_root.to_path_buf()];
    if let Ok(vdf) = std::fs::read_to_string(steam_root.join("steamapps").join("libraryfolders.vdf")) {
        let re = Regex::new(r#""path"\s+"([^"]+)""#).unwrap();
        for c in re.captures_iter(&vdf) {
            let p = PathBuf::from(c[1].replace("\\\\", "\\"));
            if !libs.iter().any(|l| l.to_string_lossy().to_lowercase() == p.to_string_lossy().to_lowercase()) {
                libs.push(p);
            }
        }
    }
    libs
}

/// One Steam appmanifest_*.acf -> (appid, name, last played).
pub fn parse_acf(text: &str) -> Option<(String, String, i64)> {
    let get = |k: &str| {
        Regex::new(&format!(r#"(?m)^\s*"{k}"\s+"([^"]*)""#)).ok()?.captures(text).map(|c| c[1].to_string())
    };
    let id = get("appid")?;
    let name = get("name")?;
    let last = get("LastPlayed").and_then(|x| x.parse().ok()).unwrap_or(0);
    Some((id, name, last))
}

fn steam_games(root: &Path) -> Vec<Entry> {
    let mut out = Vec::new();
    for lib in steam_libraries(root) {
        let Ok(rd) = std::fs::read_dir(lib.join("steamapps")) else { continue };
        for f in rd.flatten() {
            let fname = f.file_name().to_string_lossy().to_string();
            if !(fname.starts_with("appmanifest_") && fname.ends_with(".acf")) {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(f.path()) else { continue };
            let Some((id, name, last)) = parse_acf(&text) else { continue };
            if id == "228980" || steam_noise(&name) {
                continue;
            }
            out.push(Entry { name, launch: format!("steam://rungameid/{id}"), source: "steam".into(), category: "game".into(), last_played: last });
        }
    }
    out
}

fn epic_games(manifests: &Path) -> Vec<Entry> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(manifests) else { return out };
    for f in rd.flatten() {
        if f.path().extension().and_then(|e| e.to_str()) != Some("item") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(f.path()) else { continue };
        let Ok(v) = serde_json::from_str::<Value>(&text) else { continue };
        if v["bIsIncompleteInstall"].as_bool() == Some(true) {
            continue;
        }
        let cats: Vec<&str> = v["AppCategories"].as_array().into_iter().flatten().filter_map(|c| c.as_str()).collect();
        if !cats.is_empty() && !cats.contains(&"games") {
            continue;
        }
        let (Some(name), Some(app), Some(ns), Some(item)) = (v["DisplayName"].as_str(), v["AppName"].as_str(), v["CatalogNamespace"].as_str(), v["CatalogItemId"].as_str()) else { continue };
        out.push(Entry {
            name: name.into(),
            launch: format!("com.epicgames.launcher://apps/{ns}%3A{item}%3A{app}?action=launch&silent=true"),
            source: "epic".into(),
            category: "game".into(),
            last_played: 0,
        });
    }
    out
}

/// Start an entry. Returns at once: games can take a long time to show a window.
pub fn launch(e: &Entry) -> Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use std::process::{Command, Stdio};
        const DETACHED: u32 = 0x0000_0008;
        let mut c = if e.launch.starts_with("shell:") {
            let mut c = Command::new("explorer.exe");
            c.arg(&e.launch);
            c
        } else if e.launch.contains("://") {
            // No shell parsing of the URI (Epic URIs contain '&').
            let mut c = Command::new("rundll32.exe");
            c.args(["url.dll,FileProtocolHandler", &e.launch]);
            c
        } else {
            let p = Path::new(&e.launch);
            if !p.is_file() {
                bail!("{} is not installed at {}", e.name, e.launch);
            }
            let mut c = Command::new(p);
            if let Some(d) = p.parent() {
                c.current_dir(d);
            }
            c
        };
        c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).creation_flags(DETACHED);
        c.spawn().with_context(|| format!("launch {}", e.name))?;
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        // LaunchServices opens .app bundles and launcher URIs (steam://, com.epicgames.launcher://).
        use std::process::{Command, Stdio};
        if !e.launch.contains("://") && !Path::new(&e.launch).exists() {
            bail!("{} is not installed at {}", e.name, e.launch);
        }
        Command::new("/usr/bin/open")
            .arg(&e.launch)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .with_context(|| format!("launch {}", e.name))?;
        Ok(())
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        bail!("launching {} is not supported on this OS yet", e.name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn acf_and_find() {
        let acf = "\"AppState\"\n{\n\t\"appid\"\t\t\"1145360\"\n\t\"name\"\t\t\"Hades\"\n\t\"LastPlayed\"\t\t\"1797000000\"\n}";
        assert_eq!(parse_acf(acf), Some(("1145360".into(), "Hades".into(), 1797000000)));
        let e = |n: &str, c: &str| Entry { name: n.into(), launch: String::new(), source: "x".into(), category: c.into(), last_played: 0 };
        let cat = Catalog { built: 0, entries: vec![e("Hades", "game"), e("Hades II", "game"), e("Rocket League®", "game"), e("Notepad", "editor")] };
        assert_eq!(cat.find("hades").map(|e| e.name.as_str()), Some("Hades"));
        assert_eq!(cat.find("rocket league").map(|e| e.name.as_str()), Some("Rocket League®"));
        assert_eq!(cat.find("league").map(|e| e.name.as_str()), Some("Rocket League®"));
        assert_eq!(cat.find("ii").map(|e| e.name.as_str()), Some("Hades II"));
        assert!(cat.find("doom").is_none());
        assert_eq!(category_of("Spotify", "Spotify.exe"), "music");
        assert_eq!(category_of("Microsoft Edge", "MSEdge"), "browser");
        assert_eq!(category_of("Calculator", "Microsoft.WindowsCalculator"), "");
    }
}
